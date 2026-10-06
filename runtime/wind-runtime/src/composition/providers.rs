//! Model runtime composition (G03): catalog, provider adapters, credential
//! resolver, gateway and the direct-strategy agent runtime.
//!
//! Clients never see provider handles, credentials or the gateway internals;
//! they use the `models` facade. P05: the model capability moved to
//! `services/router/wind-model`; this module implements its `CredentialResolver`
//! port over the concrete secret store (the composition-root bridge).

use crate::bootstrap::error::AppError;
use std::collections::BTreeMap;
use std::sync::Arc;
use wind_adapters::agent::{
    context::ContextCorePort, context_measurement::ContextMeasurementTap,
    events::EventBusPublisher, model::GatewayModelPort, planner::IntelligencePlanner,
    repository::StorageTurnRepository, sessions::StorageSessionReader,
};
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::model::{
    AttemptRetentionRunner, ModelAttemptRetention, SqliteModelAttemptSink,
};
use wind_adapters::providers::{
    OpenRouterAdapter, ProviderAdapter, ScriptedAdapter, ScriptedScenario,
    SqliteProviderHealthStore,
};
use wind_adapters::secrets::{
    EnvSecretStore, LayeredSecretStore, OsCredentialStore, SecretRef, SecretStore,
};
use wind_agent::ports::model_port::ModelPort;
use wind_agent::{AgentConfig, AgentRuntime, ContextStrategy};
use wind_kernel::{Clock, IdSource};
use wind_model::application::{
    GatewayConfig, GatewayLimits, ModelGatewayService, ModelProfileInstrumentation,
    ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::RequestTimeouts;
use wind_model::domain::{
    CostRoutingMode, CredentialError, CredentialMaterial, CredentialReference,
    PaidModelAuthorization, ProviderError, ProviderErrorKind, UnknownCostPolicy,
    DEFAULT_PRICING_TTL_MS,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{
    HealthPolicy, InMemoryProviderHealthStore, ModelAccessPolicy, PolicySnapshot,
    ProviderHealthStore, ReliabilityPolicy, RoutingBudgetPolicy,
};
use wind_platform::configuration::provider::MODEL_ROUTE_IN_PROCESS;
use wind_platform::configuration::{ConfigError, ProviderConfig};
use wind_platform::database::Storage;
use wind_platform::messaging::EventBus;
use wind_router::{RouterModelPort, RouterProgressSink};

/// Standalone-router selection for the composition root (ADR-017 Phase 6).
///
/// When present, the agent talks to the router service through
/// [`RouterModelPort`] instead of the in-process gateway. Provider adapters and
/// the secret resolver stay on the service side; Wind never holds a key.
pub struct RouterSettings {
    pub base_url: String,
    pub token: Option<String>,
    /// Optional secret-free progress observer (CLI renderer, diagnostics).
    pub progress: Option<Arc<dyn RouterProgressSink>>,
}

/// Resolve the router endpoint from the environment.
///
/// `WIND_ROUTER_URL` (full base URL) wins over `WIND_ROUTER_ADDR`
/// (`host:port`, expanded to `http://host:port`); `WIND_ROUTER_TOKEN` is the
/// optional local auth token. Absent/blank values are ignored.
pub fn resolve_router_endpoint(env: &BTreeMap<String, String>) -> Option<(String, Option<String>)> {
    let base_url = env
        .get("WIND_ROUTER_URL")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .or_else(|| {
            env.get("WIND_ROUTER_ADDR")
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(|value| format!("http://{value}"))
        })?;
    let token = env
        .get("WIND_ROUTER_TOKEN")
        .map(|value| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_string);
    Some((base_url, token))
}

/// Composition-root adapter: resolves `wind-model` credential references over
/// the concrete layered secret store. The resolved value never leaves the
/// gateway call as a plain string.
pub struct SecretStoreCredentialResolver {
    store: Arc<dyn SecretStore>,
}

impl SecretStoreCredentialResolver {
    pub fn new(store: Arc<dyn SecretStore>) -> Self {
        Self { store }
    }
}

fn map_secret_error(error: wind_adapters::secrets::SecretError) -> CredentialError {
    match error {
        wind_adapters::secrets::SecretError::InvalidReference(name) => {
            CredentialError::InvalidReference(name)
        }
        wind_adapters::secrets::SecretError::NotFound(name) => CredentialError::NotFound(name),
        wind_adapters::secrets::SecretError::Backend(message) => CredentialError::Backend(message),
        wind_adapters::secrets::SecretError::Unsupported(message) => {
            CredentialError::Unsupported(message)
        }
    }
}

impl CredentialResolver for SecretStoreCredentialResolver {
    fn resolve(
        &self,
        reference: &CredentialReference,
    ) -> Result<CredentialMaterial, CredentialError> {
        let secret_ref = SecretRef::parse(&reference.as_string()).map_err(map_secret_error)?;
        self.store
            .resolve(&secret_ref)
            .map(|value| CredentialMaterial::new(value.expose()))
            .map_err(map_secret_error)
    }
}

struct RouterRequiredModelPort {
    metadata: Arc<GatewayModelPort>,
}

impl wind_agent::ports::model_port::ModelPort for RouterRequiredModelPort {
    fn resolve(
        &self,
        model_id: &str,
    ) -> Result<wind_agent::ports::model_port::ResolvedModelInfo, wind_kernel::RuntimeError> {
        self.metadata.resolve(model_id)
    }

    fn instance_id_for_model(&self, model_id: &str) -> Option<String> {
        self.metadata.instance_id_for_model(model_id)
    }

    fn pricing(&self, model_id: &str) -> Option<wind_agent::ports::model_port::PricingInfo> {
        self.metadata.pricing(model_id)
    }

    fn stream(
        &self,
        _request: &wind_model::domain::ModelRequest,
        _consumer: &mut dyn wind_agent::ports::model_port::ModelStreamConsumer,
        _cancel: &wind_model::domain::CancelToken,
    ) -> Result<
        wind_agent::ports::model_port::ModelOutcome,
        wind_agent::ports::model_port::ModelError,
    > {
        let mut error = ProviderError::new(
            ProviderErrorKind::ProviderInternal,
            "live model provider requires the standalone router",
        );
        error.retryable = false;
        Err(wind_agent::ports::model_port::ModelError {
            error,
            committed: false,
            commitment_reason: None,
            attempts: Vec::new(),
        })
    }
}

/// ADR-017 Phase 6: a live (non-`scripted`) provider instance makes the
/// standalone router mandatory, because the router is the single retry and
/// fallback owner. `agent.model_route = "in_process"` is the operator-declared
/// opt-out for single-process deployments that ship no router; the `scripted`
/// exemption is unchanged.
fn requires_router(providers: &ProviderConfig) -> bool {
    if providers.agent.model_route == MODEL_ROUTE_IN_PROCESS {
        return false;
    }
    providers
        .instances
        .iter()
        .any(|instance| !instance.protocol.eq_ignore_ascii_case("scripted"))
}

/// Install the agent's ModelPort (ADR-017 Phase 6): the router client when a
/// router is configured, the in-process gateway otherwise, and the fail-closed
/// `RouterRequiredModelPort` when a live provider has neither.
fn select_model_port(
    gateway: Arc<ModelGatewayService>,
    catalog: Arc<StaticModelCatalog>,
    router: Option<RouterSettings>,
    requires_router: bool,
) -> Result<Arc<dyn ModelPort>, AppError> {
    match router {
        Some(settings) => {
            let mut port = RouterModelPort::new(settings.base_url, settings.token)
                .map_err(|error| AppError::Model(format!("router client: {error}")))?;
            if let Some(progress) = settings.progress {
                port = port.with_progress_sink(progress);
            }
            Ok(Arc::new(port))
        }
        None if requires_router => Ok(Arc::new(RouterRequiredModelPort {
            metadata: Arc::new(GatewayModelPort::new(
                Arc::clone(&gateway),
                Arc::clone(&catalog),
            )),
        })),
        None => Ok(Arc::new(GatewayModelPort::new(
            Arc::clone(&gateway),
            Arc::clone(&catalog),
        ))),
    }
}

/// The model the agent asks for: the explicit `[agent] model` pin, else the
/// default instance's model.
fn selected_model_id(providers: &ProviderConfig) -> String {
    providers
        .agent
        .model
        .clone()
        .or_else(|| {
            providers
                .resolved_default_instance()
                .map(|instance| instance.model.clone())
        })
        .unwrap_or_default()
}

/// The instance that owns `model_id`.
///
/// The timeouts an agent request runs under must come from THIS instance, not
/// from the default one: `AgentConfig.timeouts` is copied into every
/// `ModelRequest` (`agent/wind-agent/src/execution/model_step.rs:94`) and then
/// dispatched to the instance that serves `model_id`. Borrowing instance A's
/// deadlines for instance B's request would cut — or stall — B on a number the
/// operator never chose for it, which is the silent misconfiguration this
/// function exists to prevent.
///
/// `None` means no instance can be attributed: an empty model with no default
/// instance, or an `[agent] model` that matches no declared instance. The caller
/// then keeps `RequestTimeouts::default()` and lets the error surface — the
/// gateway's own instance-level timeouts still apply, and `wind doctor` reports
/// the unattributable model as a `provider_timeouts` FAIL. Falling back to a
/// neighbouring instance's deadlines would trade a loud failure for a silent
/// wrong deadline.
fn instance_for_model<'a>(
    providers: &'a ProviderConfig,
    model_id: &str,
) -> Option<&'a wind_platform::configuration::ProviderInstanceSettings> {
    if model_id.is_empty() {
        return None;
    }
    // `wind_model::routing::select_instance` breaks an exact-model tie by
    // instance id (it scans a `BTreeMap` keyed by id, returning the first
    // match). Mirror that order so the deadlines come from the instance that
    // will actually be selected; two instances declaring one model is legal.
    providers
        .instances
        .iter()
        .filter(|instance| instance.model == model_id)
        .min_by(|left, right| left.id.cmp(&right.id))
}

/// The request timeouts the agent's `AgentConfig` will carry, plus the instance
/// they came from (`None` when no instance owns the selected model).
///
/// [`crate::diagnostics::doctor::run_doctor`] calls this too, so the doctor's
/// verdict describes the deadlines the runtime will actually use instead of
/// re-deriving them from a second copy of the rule.
pub(crate) fn agent_request_timeouts(
    providers: &ProviderConfig,
) -> (RequestTimeouts, Option<String>) {
    match instance_for_model(providers, &selected_model_id(providers)) {
        Some(instance) => (
            RequestTimeouts {
                connect_timeout_ms: instance.connect_timeout_ms,
                first_token_timeout_ms: instance.first_token_timeout_ms,
                idle_timeout_ms: instance.idle_timeout_ms,
                overall_timeout_ms: instance.overall_timeout_ms,
            },
            Some(instance.id.clone()),
        ),
        None => (RequestTimeouts::default(), None),
    }
}

/// Composed model runtime.
pub struct ModelRuntime {
    catalog: Arc<StaticModelCatalog>,
    gateway: Arc<ModelGatewayService>,
    agent: Arc<AgentRuntime>,
    providers: ProviderConfig,
    /// OS credential store handle for `wind auth` (P25): CRUD keyed by
    /// `<prefix>/<provider>`. Values never cross the facade.
    os_secrets: OsCredentialStore,
    /// ADR-017 Phase 6: base URL of the standalone router service when the agent
    /// is router-backed; `None` keeps the legacy in-process gateway.
    router_base_url: Option<String>,
    /// P3.1 retention gate. Held so its thread lives as long as the runtime and
    /// stops with it; dropping the runtime without stopping it would leave a
    /// thread holding a `Storage` this process is shutting down.
    _attempt_retention: AttemptRetentionRunner,
    /// P5: the observational context measurement tap the agent's `ContextPort`
    /// writes to. Read-only snapshots come out through `AgentFacade`.
    pub(crate) context_measurement: Arc<ContextMeasurementTap>,
}

impl ModelRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        storage: Arc<Storage>,
        events: EventStore,
        bus: Arc<EventBus>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        providers: ProviderConfig,
        env: BTreeMap<String, String>,
        context_planner: Option<Arc<IntelligencePlanner>>,
        router: Option<RouterSettings>,
        broker: Arc<wind_security::CapabilityBroker>,
        // P3.1: how long a raw model-attempt row survives. `0` turns the
        // retention gate off, which is a real setting and not the default.
        model_attempt_retention_ms: u64,
    ) -> Result<Self, AppError> {
        let requires_router = requires_router(&providers);
        let catalog = Arc::new(StaticModelCatalog::builtin());

        let mut instances = Vec::new();
        let mut adapters: Vec<Arc<dyn ProviderAdapter>> = Vec::new();
        for instance in &providers.instances {
            let protocol = ProviderProtocol::from_str(&instance.protocol).ok_or_else(|| {
                AppError::Model(format!(
                    "instance {} has unknown protocol {}",
                    instance.id, instance.protocol
                ))
            })?;
            let credential_ref = match &instance.credential_ref {
                Some(raw) => Some(CredentialReference::parse(raw).map_err(|error| {
                    AppError::Model(format!(
                        "instance {} credential reference: {error}",
                        instance.id
                    ))
                })?),
                None => None,
            };
            let effective_endpoint = instance
                .endpoint
                .clone()
                .unwrap_or_else(|| "https://openrouter.ai".to_string());
            let effective_endpoint = if effective_endpoint.contains("://") {
                effective_endpoint
            } else {
                format!("https://{effective_endpoint}")
            };
            if protocol != ProviderProtocol::Scripted {
                broker
                    .network()
                    .policy()
                    .validate_endpoint(&effective_endpoint)
                    .map_err(|error| {
                        AppError::Model(format!(
                            "network broker denied provider {}: {error}",
                            instance.id
                        ))
                    })?;
            }
            instances.push(ProviderInstanceConfig {
                instance_id: wind_model::domain::ProviderInstanceId::new(instance.id.clone()),
                provider_id: instance.provider.clone(),
                protocol,
                endpoint: Some(effective_endpoint.clone()),
                credential_ref,
                model_id: instance.model.clone(),
                fallback_model_ids: instance.fallback_models.clone(),
                timeouts: RequestTimeouts {
                    connect_timeout_ms: instance.connect_timeout_ms,
                    first_token_timeout_ms: instance.first_token_timeout_ms,
                    idle_timeout_ms: instance.idle_timeout_ms,
                    overall_timeout_ms: instance.overall_timeout_ms,
                },
                max_output_tokens: instance.max_output_tokens,
            });
            match protocol {
                ProviderProtocol::OpenRouter => {
                    adapters.push(Arc::new(
                        OpenRouterAdapter::new(
                            instance.provider.clone(),
                            Some(effective_endpoint.clone()),
                        )
                        .with_broker(Arc::clone(&broker)),
                    ));
                }
                ProviderProtocol::Scripted => {
                    let scenario_id = instance
                        .scenario
                        .clone()
                        .unwrap_or_else(|| "text-basic".to_string());
                    let scenario = ScriptedScenario::builtin(&scenario_id)
                        .unwrap_or_else(|| ScriptedScenario::slow(&scenario_id));
                    adapters.push(Arc::new(ScriptedAdapter::new(
                        instance.provider.clone(),
                        scenario,
                    )));
                }
                ProviderProtocol::Google => {
                    return Err(AppError::Model(format!(
                        "instance {} uses protocol \"google\": the Google wire path is not \
                         implemented yet",
                        instance.id
                    )));
                }
            }
        }

        let os_secrets = OsCredentialStore::new(
            env.get("WIND_CREDENTIAL_NAMESPACE")
                .map(String::as_str)
                .unwrap_or("WindAgent"),
        );
        let secrets: Arc<dyn SecretStore> = Arc::new(LayeredSecretStore::new(
            os_secrets.clone(),
            EnvSecretStore::from_map(env),
        ));
        let credentials: Arc<dyn CredentialResolver> =
            Arc::new(SecretStoreCredentialResolver::new(secrets));

        let cost_policy = ModelAccessPolicy::new(
            CostRoutingMode::from_str(&providers.cost.mode).unwrap_or(CostRoutingMode::FreeOnly),
            UnknownCostPolicy::from_str(&providers.cost.unknown_model_policy)
                .unwrap_or(UnknownCostPolicy::Deny),
            providers
                .cost
                .authorized_paid_models
                .iter()
                .map(|entry| PaidModelAuthorization {
                    provider: entry.provider.clone(),
                    model: entry.model.clone(),
                    enabled: entry.enabled,
                })
                .collect(),
        )
        // P37: stale/absent pricing evidence downgrades a model to Unknown
        // (always denied). The config may shorten or lengthen the TTL; the
        // fail-closed default is 7 days.
        .with_pricing_ttl_ms(Some(
            providers
                .cost
                .pricing_ttl_ms
                .unwrap_or(DEFAULT_PRICING_TTL_MS),
        ));

        let gateway_config = GatewayConfig {
            instances: instances.clone(),
            default_instance_id: providers
                .resolved_default_instance()
                .map(|instance| instance.id.clone()),
            limits: GatewayLimits {
                max_input_tokens: providers.gateway.max_input_tokens,
                max_output_tokens: providers.gateway.max_output_tokens,
                max_request_duration_ms: providers.gateway.max_request_duration_ms,
                max_concurrent_requests: providers.gateway.max_concurrent_requests,
                acquire_timeout_ms: providers.gateway.acquire_timeout_ms,
                max_estimated_cost_usd: providers.gateway.max_estimated_cost_usd,
            },
            retry: RetryPolicy {
                max_attempts: providers.gateway.retry_max_attempts,
                base_backoff_ms: providers.gateway.retry_base_backoff_ms,
                max_backoff_ms: providers.gateway.retry_max_backoff_ms,
            },
            fallback_enabled: providers.gateway.fallback_enabled,
            buffer_events: providers.gateway.buffer_events,
            reliability: ReliabilityPolicy {
                health: HealthPolicy {
                    circuit_breaker_enabled: providers.gateway.circuit_breaker_enabled,
                    failure_threshold: providers.gateway.circuit_breaker_failure_threshold,
                    failure_window_ms: providers.gateway.circuit_breaker_window_ms,
                    cooldown_ms: providers.gateway.circuit_breaker_cooldown_ms,
                    rate_limit_cooldown_ms: providers.gateway.rate_limit_cooldown_ms,
                    ..HealthPolicy::default()
                },
                budget: RoutingBudgetPolicy {
                    max_total_attempts: providers.gateway.router_max_total_attempts,
                    max_provider_switches: providers.gateway.router_max_provider_switches,
                    max_model_switches: providers.gateway.router_max_model_switches,
                },
            },
            access: cost_policy,
        };

        // P37/WA01 B05: provider health authority follows the active route.
        // With a router configured the service owns provider health; the
        // in-process gateway here is diagnostics-only, so the runtime must not
        // open (or write) the shared runtime store in router mode. Without a
        // router the SQLite store stays the single local authority; a process
        // that cannot open it degrades to the process-local store rather than
        // failing model dispatch.
        let health_store: Arc<dyn ProviderHealthStore> = if router.is_some() {
            Arc::new(InMemoryProviderHealthStore::new())
        } else {
            match SqliteProviderHealthStore::open(
                &storage.paths().state_dir().join("provider_health.db"),
            ) {
                Ok(store) => Arc::new(store),
                Err(error) => {
                    tracing::warn!(
                        component = "wind-runtime",
                        event = "provider.health.store_unavailable",
                        error = %error,
                        "shared provider health store unavailable; using process-local state"
                    );
                    Arc::new(InMemoryProviderHealthStore::new())
                }
            }
        };

        // P3.1: raw per-attempt facts get a durable home, and the retention
        // gate that bounds it.
        //
        // The router-mode branch is the SAME governance rule the health store
        // above obeys, not a copy of it: with a router configured, the in-process
        // gateway is diagnostics-only, and the attempts it records are not the
        // attempts the user paid for. Writing them into the shared runtime
        // store would put a second, competing history of model calls next to
        // the agent layer's own `model_requests` rows -- and the two would
        // disagree, with nothing in the data saying which one answered the
        // user. So router mode keeps the process-local tail and no sink.
        //
        // Outside router mode there is no ambiguity: this gateway IS the one
        // serving the request, so its attempts are the real ones.
        let (profiles, attempt_retention) = if router.is_some() {
            (
                ModelProfileInstrumentation::new(),
                AttemptRetentionRunner::start(Arc::clone(&storage), ModelAttemptRetention::new(0)),
            )
        } else {
            (
                ModelProfileInstrumentation::new()
                    .with_sink(Arc::new(SqliteModelAttemptSink::new(Arc::clone(&storage)))),
                AttemptRetentionRunner::start(
                    Arc::clone(&storage),
                    ModelAttemptRetention::new(model_attempt_retention_ms),
                ),
            )
        };

        let gateway = Arc::new(
            ModelGatewayService::new(
                Arc::clone(&catalog),
                gateway_config,
                adapters,
                credentials,
                Arc::clone(&ids),
            )
            .with_health_store(health_store)
            .with_profiles(Arc::new(profiles)),
        );

        // ADR-017 Phase 6: the router service is the single retry/fallback
        // owner. When configured, the agent's ModelPort is the HTTP/SSE router
        // client; the in-process gateway is still built so diagnostics and the
        // legacy comparison path keep working, but it is not the agent's route.
        let router_base_url = router.as_ref().map(|settings| settings.base_url.clone());
        let model_port = select_model_port(
            Arc::clone(&gateway),
            Arc::clone(&catalog),
            router,
            requires_router,
        )?;

        let model_id = selected_model_id(&providers);
        let strategy = match providers.agent.context_strategy.as_str() {
            "drop_oldest_history" => ContextStrategy::DropOldestHistory,
            _ => ContextStrategy::Reject,
        };
        // G1: the request timeouts must come from the instance that owns
        // `model_id`. They used to be `RequestTimeouts::default()` here, which
        // discarded the `*_timeout_ms` parsed a few lines above at the
        // `ProviderInstanceConfig` literal and left every agent request with
        // no configured deadline of its own. Fail-closed: when no instance can
        // be attributed, this stays `default()` and the request falls through
        // to the gateway's own instance timeouts — never another instance's.
        let (timeouts, timeout_source) = agent_request_timeouts(&providers);
        if timeouts == RequestTimeouts::default() {
            tracing::debug!(
                component = "wind-runtime",
                event = "runtime.agent_timeouts.unattributed",
                model_id,
                "no provider instance owns the agent model; request timeouts stay at the \
                 built-in default",
            );
        } else if let Some(source) = timeout_source {
            tracing::debug!(
                component = "wind-runtime",
                event = "runtime.agent_timeouts.resolved",
                model_id,
                instance_id = source,
                connect_timeout_ms = ?timeouts.connect_timeout_ms,
                first_token_timeout_ms = ?timeouts.first_token_timeout_ms,
                idle_timeout_ms = ?timeouts.idle_timeout_ms,
                overall_timeout_ms = ?timeouts.overall_timeout_ms,
                "agent request timeouts resolved from the instance that owns the model",
            );
        }
        let agent_config = AgentConfig {
            model_id,
            strategy: wind_agent::AgentStrategy::Direct,
            product_instruction: providers
                .agent
                .product_instruction
                .clone()
                .unwrap_or_else(|| wind_agent::DEFAULT_PRODUCT_INSTRUCTION.to_string()),
            workspace_instruction: providers.agent.workspace_instruction.clone(),
            tool_schemas: Vec::new(),
            reserved_output_tokens: providers.agent.reserved_output_tokens,
            safety_reserve_tokens: providers.agent.safety_reserve_tokens,
            context_strategy: strategy,
            max_input_tokens: providers.gateway.max_input_tokens,
            timeouts,
        };
        // P5: the context port the agent uses is the production one, with an
        // observational measurement tap attached. The tap is created here, at
        // the composition root, and nothing else constructs one.
        let (context_port, context_measurement) =
            ContextCorePort::with_measurement(context_planner);
        let agent = Arc::new(AgentRuntime::new(
            Arc::new(StorageTurnRepository::new(
                Arc::clone(&storage),
                events.clone(),
                Arc::clone(&clock),
            )),
            Arc::new(StorageSessionReader::new(Arc::clone(&storage))),
            Arc::new(EventBusPublisher::new(bus)),
            model_port,
            Arc::new(context_port),
            ids,
            clock,
            agent_config,
        ));

        Ok(Self {
            catalog,
            gateway,
            agent,
            providers,
            os_secrets,
            router_base_url,
            _attempt_retention: attempt_retention,
            context_measurement,
        })
    }

    pub fn catalog(&self) -> &Arc<StaticModelCatalog> {
        &self.catalog
    }

    /// OS credential store used by `wind auth set|status|remove` (P25).
    pub fn os_credential_store(&self) -> &OsCredentialStore {
        &self.os_secrets
    }

    /// Human-diagnostic backend name of the credential store.
    pub fn credential_backend(&self) -> &'static str {
        self.os_secrets.backend()
    }

    pub fn gateway(&self) -> &Arc<ModelGatewayService> {
        &self.gateway
    }

    /// Current cost/access policy snapshot (P36 settings/UI contract).
    pub fn access_policy(&self) -> PolicySnapshot {
        self.gateway.access_policy()
    }

    /// Shared access-policy handle; publishing a new revision never changes an
    /// in-flight request.
    pub fn access_handle(&self) -> Arc<wind_model::routing::ModelAccessPolicyHandle> {
        self.gateway.access_handle()
    }

    pub fn agent(&self) -> &Arc<AgentRuntime> {
        &self.agent
    }

    pub fn providers_config(&self) -> &ProviderConfig {
        &self.providers
    }

    /// The model selected by configuration, if any.
    pub fn selected_model(&self) -> Option<&str> {
        let model = self.agent.config().model_id.as_str();
        (!model.is_empty()).then_some(model)
    }

    /// True when the agent dispatches through the standalone router service
    /// instead of the in-process gateway (ADR-017 Phase 6).
    pub fn router_backed(&self) -> bool {
        self.router_base_url.is_some()
    }

    /// Base URL of the router service the agent is bound to, when router-backed.
    pub fn router_base_url(&self) -> Option<&str> {
        self.router_base_url.as_deref()
    }
}

/// Validate provider configuration loaded from disk; kept next to the mapping
/// so `wind config check --providers` can reuse it.
pub fn validate_provider_config(config: &ProviderConfig) -> Result<(), ConfigError> {
    if config.instances.is_empty() {
        return Ok(());
    }
    for instance in &config.instances {
        if instance.model.trim().is_empty() {
            return Err(ConfigError::validation(
                format!("instance[{}].model", instance.id),
                "model must not be empty",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        AgentSettings, CostRoutingSettings, GatewaySettings, ProviderInstanceSettings,
        SystemIdSource,
    };
    use wind_agent::ports::model_port::{ConsumeOutcome, ModelStreamConsumer};
    use wind_kernel::{SessionId, TurnId};
    use wind_model::domain::{
        CancelToken, GenerationOptions, ModelRequest, ModelStreamEvent, TokenBudget,
    };
    use wind_platform::configuration::provider::MODEL_ROUTE_ROUTER;

    /// A gateway with no provider instance: it never dispatches, which is
    /// exactly what distinguishes it from the fail-closed port.
    fn empty_gateway() -> Arc<ModelGatewayService> {
        struct NoCredentials;
        impl CredentialResolver for NoCredentials {
            fn resolve(
                &self,
                _reference: &CredentialReference,
            ) -> Result<CredentialMaterial, CredentialError> {
                Err(CredentialError::NotFound("no-credentials".to_string()))
            }
        }

        Arc::new(ModelGatewayService::new(
            Arc::new(StaticModelCatalog::builtin()),
            GatewayConfig {
                instances: Vec::new(),
                default_instance_id: None,
                limits: GatewayLimits::default(),
                retry: RetryPolicy::default(),
                fallback_enabled: false,
                buffer_events: 1,
                reliability: ReliabilityPolicy::default(),
                access: ModelAccessPolicy::new(
                    CostRoutingMode::FreeOnly,
                    UnknownCostPolicy::Deny,
                    Vec::new(),
                ),
            },
            Vec::new(),
            Arc::new(NoCredentials),
            Arc::new(SystemIdSource::new()),
        ))
    }

    fn provider_config(protocol: &str, model_route: Option<&str>) -> ProviderConfig {
        let mut agent = AgentSettings::default();
        if let Some(route) = model_route {
            agent.model_route = route.to_string();
        }
        ProviderConfig {
            config_version: 1,
            default_instance: Some("main".to_string()),
            instances: vec![ProviderInstanceSettings {
                id: "main".to_string(),
                provider: protocol.to_string(),
                protocol: protocol.to_string(),
                endpoint: None,
                credential_ref: Some("secret://test".to_string()),
                model: "openai/gpt-4o-mini".to_string(),
                scenario: None,
                fallback_models: Vec::new(),
                connect_timeout_ms: None,
                first_token_timeout_ms: None,
                idle_timeout_ms: None,
                overall_timeout_ms: None,
                max_output_tokens: None,
            }],
            gateway: GatewaySettings::default(),
            agent,
            cost: CostRoutingSettings::default(),
            loaded_files: Vec::new(),
        }
    }

    /// The port the composition root installs for `config`, with no router.
    fn model_port_for(config: &ProviderConfig) -> Arc<dyn ModelPort> {
        select_model_port(
            empty_gateway(),
            Arc::new(StaticModelCatalog::builtin()),
            None,
            requires_router(config),
        )
        .expect("model port")
    }

    fn stream_error(port: &dyn ModelPort) -> String {
        struct Discard;
        impl ModelStreamConsumer for Discard {
            fn on_event(
                &mut self,
                _event: &ModelStreamEvent,
            ) -> Result<ConsumeOutcome, ProviderError> {
                Ok(ConsumeOutcome::Continue)
            }
        }

        let request = ModelRequest {
            request_id: "req-1".to_string(),
            session_id: SessionId::new("ses_test").expect("session id"),
            turn_id: TurnId::new("trn_test").expect("turn id"),
            model: String::new(),
            required_capabilities: Vec::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            structured_output: None,
            generation: GenerationOptions::default(),
            provider_options: None,
            timeouts: RequestTimeouts::default(),
            token_budget: TokenBudget::default(),
            correlation_id: "corr-1".to_string(),
        };
        let mut consumer = Discard;
        match port.stream(&request, &mut consumer, &CancelToken::new()) {
            Ok(_) => panic!("an unconfigured gateway never dispatches"),
            Err(error) => error.error.message_safe,
        }
    }

    /// ADR-017 Phase 6 opt-out: a live provider on the in-process route is
    /// served by the gateway, not by the always-failing router-required port.
    #[test]
    fn in_process_model_route_does_not_install_the_router_required_port() {
        let config = provider_config("openrouter", Some(MODEL_ROUTE_IN_PROCESS));
        assert!(!requires_router(&config));
        let error = stream_error(model_port_for(&config).as_ref());
        assert!(
            !error.contains("requires the standalone router"),
            "in_process route must not fail closed: {error}"
        );
    }

    /// Fail-closed default: an omitted `model_route` keeps ADR-017 Phase 6.
    #[test]
    fn default_model_route_still_installs_the_router_required_port() {
        let config = provider_config("openrouter", None);
        assert_eq!(config.agent.model_route, MODEL_ROUTE_ROUTER);
        assert!(requires_router(&config));
        assert_eq!(
            stream_error(model_port_for(&config).as_ref()),
            "live model provider requires the standalone router"
        );
    }

    /// The pre-existing `scripted` exemption is untouched by the new key.
    #[test]
    fn scripted_provider_never_requires_the_router() {
        assert!(!requires_router(&provider_config("scripted", None)));
        assert!(!requires_router(&provider_config(
            "scripted",
            Some(MODEL_ROUTE_IN_PROCESS)
        )));
    }

    /// Build a config whose `main` instance declares the benchmark harness's
    /// deadlines, so a test can say whether they reach the agent request.
    fn config_with_timeouts(
        agent_model: Option<&str>,
        timeouts: (Option<u64>, Option<u64>, Option<u64>, Option<u64>),
    ) -> ProviderConfig {
        let mut config = provider_config("openrouter", Some(MODEL_ROUTE_IN_PROCESS));
        config.agent.model = agent_model.map(str::to_string);
        let instance = &mut config.instances[0];
        instance.connect_timeout_ms = timeouts.0;
        instance.first_token_timeout_ms = timeouts.1;
        instance.idle_timeout_ms = timeouts.2;
        instance.overall_timeout_ms = timeouts.3;
        config
    }

    /// G1: the agent's request timeouts must be the ones configured on the
    /// instance that serves the agent's model. They used to be
    /// `RequestTimeouts::default()`, which threw away the values parsed a few
    /// lines above into the `ProviderInstanceConfig` literal — the operator's
    /// `first_token_timeout_ms` / `idle_timeout_ms` / `overall_timeout_ms` never
    /// entered the `ModelRequest`.
    #[test]
    fn agent_timeouts_come_from_the_instance_that_owns_the_model() {
        let (connect, first, idle, overall) =
            (Some(15_000), Some(300_000), Some(180_000), Some(300_000));

        // The harness shape: `[agent] model` names the same model the single
        // instance declares, so the deadlines must travel with it.
        let harness =
            config_with_timeouts(Some("openai/gpt-4o-mini"), (connect, first, idle, overall));
        assert_eq!(
            agent_request_timeouts(&harness).0,
            RequestTimeouts {
                connect_timeout_ms: connect,
                first_token_timeout_ms: first,
                idle_timeout_ms: idle,
                overall_timeout_ms: overall,
            },
            "the agent request must carry the instance's configured deadlines"
        );
        assert_eq!(agent_request_timeouts(&harness).1.as_deref(), Some("main"));

        // No `[agent] model`: `model_id` comes from the default instance, so the
        // default instance is the one whose deadlines apply.
        let unpinned = config_with_timeouts(None, (connect, first, idle, overall));
        assert_eq!(
            agent_request_timeouts(&unpinned).0,
            RequestTimeouts {
                connect_timeout_ms: connect,
                first_token_timeout_ms: first,
                idle_timeout_ms: idle,
                overall_timeout_ms: overall,
            }
        );
    }

    /// G1 fail-closed: when the agent's model belongs to no instance, the
    /// resolution must NOT borrow another instance's deadlines. Returning the
    /// default is the loud option — the doctor reports it and the request falls
    /// through to the gateway's own instance timeouts — whereas silently
    /// borrowing instance A's deadlines would bound instance B's request with a
    /// number the operator never chose for it.
    #[test]
    fn an_unattributable_model_fails_closed_instead_of_borrowing() {
        let deadlines = (Some(15_000), Some(300_000), Some(180_000), Some(300_000));
        let mut config = config_with_timeouts(Some("kira/deepseek-v4-flash-free"), deadlines);

        // The agent asks for a model no instance declares. The `main` instance
        // still carries a full set of deadlines — borrowing them would be the
        // silent-wrong-deadline bug.
        let (timeouts, source) = agent_request_timeouts(&config);
        assert_eq!(
            timeouts,
            RequestTimeouts::default(),
            "an unattributable model must fail closed, not borrow another instance's timeouts"
        );
        assert_eq!(source, None, "no instance owns the model");

        // Attributing the model to `main` is what makes the deadlines reachable.
        config.agent.model = Some("openai/gpt-4o-mini".to_string());
        let (timeouts, source) = agent_request_timeouts(&config);
        assert_eq!(timeouts.first_token_timeout_ms, Some(300_000));
        assert_eq!(source.as_deref(), Some("main"));
    }

    /// Two instances may declare the same model (a second account behind the same
    /// model). `wind_model::routing::select_instance` breaks that tie by
    /// instance id, so the timeouts must be taken from the SAME instance the
    /// dispatch will pick — not from whichever happened to be declared first.
    #[test]
    fn a_shared_model_takes_its_timeouts_from_the_instance_dispatch_selects() {
        let mut config = config_with_timeouts(
            Some("openai/gpt-4o-mini"),
            (Some(15_000), Some(300_000), Some(180_000), Some(300_000)),
        );
        let mut second = config.instances[0].clone();
        second.id = "aaa-earlier".to_string();
        second.first_token_timeout_ms = Some(7_000);
        config.instances.push(second);

        let (timeouts, source) = agent_request_timeouts(&config);
        assert_eq!(
            source.as_deref(),
            Some("aaa-earlier"),
            "the tie must break by instance id, exactly like select_instance"
        );
        assert_eq!(
            timeouts.first_token_timeout_ms,
            Some(7_000),
            "the deadlines must come from the selected instance, not the first declared"
        );
    }
}
