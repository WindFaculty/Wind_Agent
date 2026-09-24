//! Production composition for the standalone service (ADR-017 Phase 7).
//!
//! `WIND_ROUTER_CONFIG=<path.json>` loads a declarative router configuration —
//! provider instances, credential pool, quota policy, cost/access policy,
//! timeout/dispatch profiles and retention — and builds a [`RouterService`]
//! whose backend dispatches through the real `wind-model` gateway. Without the
//! variable the binary keeps the deterministic scripted backend.
//!
//! Secrets never appear in the file: credentials are `env://NAME` (or OS
//! credential store) references resolved on the service side only. Each pool
//! credential gets its own gateway whose instances of the credential's provider
//! carry that credential's reference, so pool selection actually chooses the
//! key while provider fallback stays inside the gateway.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use wind_adapters::providers::{
    OpenRouterAdapter, ProviderPort, ScriptedAdapter, ScriptedScenario, SqliteProviderHealthStore,
};
use wind_adapters::secrets::{
    EnvSecretStore, LayeredSecretStore, OsCredentialStore, SecretError, SecretRef, SecretStore,
};
use wind_kernel::IdSource;
use wind_model::application::{
    GatewayConfig, GatewayLimits, ModelGatewayService, ProviderInstanceConfig, RetryPolicy,
};
use wind_model::catalog::{ProviderProtocol, StaticModelCatalog};
use wind_model::domain::{
    CostRoutingMode, CredentialError, CredentialMaterial, CredentialReference,
    PaidModelAuthorization, ProviderInstanceId, RequestTimeouts, UnknownCostPolicy,
    DEFAULT_PRICING_TTL_MS,
};
use wind_model::ports::CredentialResolver;
use wind_model::routing::{InMemoryProviderHealthStore, ModelAccessPolicy, ReliabilityPolicy};
use wind_security::CapabilityBroker;

use crate::budget::{
    BudgetLedger, BudgetPolicy, CatalogCostEstimator, DEFAULT_BUDGET_CAP_USD, DEFAULT_MAX_INFLIGHT,
};
use crate::dispatch::DispatchPolicy;
use crate::ids::RouterIdSource;
use crate::network::build_network_broker;
use crate::pool::{CredentialConfig, CredentialPool, QuotaPolicy};
use crate::retention::RetentionPolicy;
use crate::router::{RouterBackend, RouterService};
use crate::timeout::TimeoutProfile;

/// Configuration loading/building failures. Messages never contain secrets.
#[derive(Debug, thiserror::Error)]
pub enum ProductionError {
    #[error("cannot read router config {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid router config: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid router config: {0}")]
    Validation(String),
    #[error("router store: {0}")]
    Store(#[from] crate::persistence::StoreError),
    #[error("budget journal: {0}")]
    Budget(#[from] crate::budget::BudgetJournalError),
}

/// Declarative production configuration (`WIND_ROUTER_CONFIG`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RouterConfig {
    pub service: ServiceLayer,
    pub providers: Vec<ProviderLayer>,
    pub credentials: Vec<CredentialLayer>,
    pub quota: QuotaLayer,
    pub access: AccessLayer,
    pub gateway: GatewayLayer,
    pub budget: BudgetLayer,
}

/// Service-level knobs: token, retention, timeout and dispatch profiles.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ServiceLayer {
    /// Local auth token. `WIND_ROUTER_TOKEN` overrides it when set.
    pub token: Option<String>,
    pub retention: Option<RetentionLayer>,
    pub timeouts: TimeoutLayer,
    pub dispatch: DispatchLayer,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RetentionLayer {
    pub terminal_retention_ms: Option<u64>,
    pub max_terminal_requests: Option<usize>,
    pub prune_interval_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct TimeoutLayer {
    pub attempt_timeout_ms: Option<u64>,
    pub first_meaningful_event_timeout_ms: Option<u64>,
    pub stream_idle_timeout_ms: Option<u64>,
    pub transport_cleanup_grace_ms: Option<u64>,
    pub min_viable_attempt_budget_ms: Option<u64>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DispatchLayer {
    pub max_total_attempts: Option<u32>,
    pub max_attempts_per_key: Option<u32>,
    pub max_transport_slots: Option<usize>,
    pub max_pending_requests: Option<usize>,
    pub retry_max_attempts: Option<u32>,
    pub retry_base_backoff_ms: Option<u64>,
    pub retry_max_backoff_ms: Option<u64>,
}

/// One provider instance, mirroring the in-process gateway vocabulary.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderLayer {
    pub id: String,
    pub provider: String,
    #[serde(default)]
    pub protocol: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub credential_ref: Option<String>,
    pub model: String,
    #[serde(default)]
    pub scenario: Option<String>,
    #[serde(default)]
    pub fallback_models: Vec<String>,
    #[serde(default)]
    pub connect_timeout_ms: Option<u64>,
    #[serde(default)]
    pub first_token_timeout_ms: Option<u64>,
    #[serde(default)]
    pub idle_timeout_ms: Option<u64>,
    #[serde(default)]
    pub overall_timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}

/// One pool credential: identity, secret reference and quota scope.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CredentialLayer {
    pub credential_id: String,
    pub secret_ref: String,
    pub provider_id: String,
    pub quota_group: String,
    #[serde(default)]
    pub priority: Option<u32>,
    #[serde(default)]
    pub concurrency_limit: Option<u32>,
    #[serde(default)]
    pub allowed_models: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct QuotaLayer {
    pub default_rate_limit_cooldown_ms: Option<u64>,
    pub max_rate_limit_cooldown_ms: Option<u64>,
    pub auth_quarantine_ms: Option<u64>,
    pub probe_lease_ms: Option<u64>,
}

/// WP02 cost/budget knobs. Defaults to the $20 cap and 2 in-flight requests.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct BudgetLayer {
    pub cap_usd: Option<f64>,
    pub max_inflight: Option<usize>,
    /// Optional shared durable ledger path (P02 item 5/A07). Stable and beta
    /// point at the same file so one cap authority covers both channels; when
    /// absent the router database itself carries the durable ledger.
    pub shared_ledger_path: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AccessLayer {
    pub mode: Option<String>,
    pub unknown_model_policy: Option<String>,
    pub pricing_ttl_ms: Option<u64>,
    #[serde(default)]
    pub authorized_paid_models: Vec<PaidModelLayer>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct PaidModelLayer {
    pub provider: Option<String>,
    pub model: Option<String>,
    pub enabled: Option<bool>,
}

/// Gateway limits/retry/reliability knobs.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GatewayLayer {
    pub max_input_tokens: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub max_request_duration_ms: Option<u64>,
    pub max_concurrent_requests: Option<usize>,
    pub acquire_timeout_ms: Option<u64>,
    pub max_estimated_cost_usd: Option<f64>,
    pub retry_max_attempts: Option<u32>,
    pub retry_base_backoff_ms: Option<u64>,
    pub retry_max_backoff_ms: Option<u64>,
    pub fallback_enabled: Option<bool>,
    pub buffer_events: Option<usize>,
    pub router_max_total_attempts: Option<u32>,
    pub router_max_provider_switches: Option<u32>,
    pub router_max_model_switches: Option<u32>,
    pub circuit_breaker_enabled: Option<bool>,
    pub circuit_breaker_failure_threshold: Option<u32>,
    pub circuit_breaker_window_ms: Option<u64>,
    pub circuit_breaker_cooldown_ms: Option<u64>,
    pub rate_limit_cooldown_ms: Option<u64>,
}

impl RouterConfig {
    /// Load and parse the JSON configuration file.
    pub fn load(path: impl AsRef<Path>) -> Result<Self, ProductionError> {
        let path = path.as_ref();
        let raw = std::fs::read_to_string(path).map_err(|source| ProductionError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let config: RouterConfig = serde_json::from_str(&raw)?;
        Ok(config)
    }

    /// Effective retention policy (default when the section is absent).
    pub fn retention(&self) -> RetentionPolicy {
        match &self.service.retention {
            None => RetentionPolicy::default(),
            Some(layer) => {
                let defaults = RetentionPolicy::default();
                RetentionPolicy {
                    terminal_retention_ms: layer
                        .terminal_retention_ms
                        .or(defaults.terminal_retention_ms),
                    max_terminal_requests: layer
                        .max_terminal_requests
                        .or(defaults.max_terminal_requests),
                    prune_interval_ms: layer
                        .prune_interval_ms
                        .unwrap_or(defaults.prune_interval_ms),
                }
            }
        }
    }

    pub fn timeout_profile(&self) -> TimeoutProfile {
        let defaults = TimeoutProfile::default();
        let layer = &self.service.timeouts;
        TimeoutProfile {
            attempt_timeout_ms: layer
                .attempt_timeout_ms
                .unwrap_or(defaults.attempt_timeout_ms),
            first_meaningful_event_timeout_ms: layer
                .first_meaningful_event_timeout_ms
                .unwrap_or(defaults.first_meaningful_event_timeout_ms),
            stream_idle_timeout_ms: layer
                .stream_idle_timeout_ms
                .unwrap_or(defaults.stream_idle_timeout_ms),
            transport_cleanup_grace_ms: layer
                .transport_cleanup_grace_ms
                .unwrap_or(defaults.transport_cleanup_grace_ms),
            min_viable_attempt_budget_ms: layer
                .min_viable_attempt_budget_ms
                .unwrap_or(defaults.min_viable_attempt_budget_ms),
        }
    }

    pub fn dispatch_policy(&self) -> DispatchPolicy {
        let defaults = DispatchPolicy::default();
        let layer = &self.service.dispatch;
        DispatchPolicy {
            max_total_attempts: layer
                .max_total_attempts
                .unwrap_or(defaults.max_total_attempts),
            max_attempts_per_key: layer
                .max_attempts_per_key
                .unwrap_or(defaults.max_attempts_per_key),
            retry: RetryPolicy {
                max_attempts: layer
                    .retry_max_attempts
                    .unwrap_or(defaults.retry.max_attempts),
                base_backoff_ms: layer
                    .retry_base_backoff_ms
                    .unwrap_or(defaults.retry.base_backoff_ms),
                max_backoff_ms: layer
                    .retry_max_backoff_ms
                    .unwrap_or(defaults.retry.max_backoff_ms),
            },
            max_transport_slots: layer
                .max_transport_slots
                .unwrap_or(defaults.max_transport_slots),
            max_pending_requests: layer
                .max_pending_requests
                .unwrap_or(defaults.max_pending_requests),
        }
    }

    /// The local auth token, if the file declares one.
    pub fn token(&self) -> Option<&str> {
        self.service
            .token
            .as_deref()
            .filter(|token| !token.is_empty())
    }
}

/// Validate cross-references before anything is constructed.
pub fn validate_config(config: &RouterConfig) -> Result<(), ProductionError> {
    // ADR-017 §3.5(4) / ADR-018 §3.1: the router service owns physical retry,
    // fallback, health and cooldown. The gateway it embeds opens exactly one
    // attempt per dispatch, so gateway-level retry/fallback knobs would create
    // a second retry layer and are rejected instead of silently ignored.
    if config.gateway.retry_max_attempts.unwrap_or(1) > 1
        || config.gateway.retry_base_backoff_ms.is_some()
        || config.gateway.retry_max_backoff_ms.is_some()
    {
        return Err(ProductionError::Validation(
            "gateway.retry_* has no effect: the router owns retry; \
             configure service.dispatch.retry_max_attempts/retry_base_backoff_ms/retry_max_backoff_ms"
                .to_string(),
        ));
    }
    if config.gateway.fallback_enabled == Some(true) {
        return Err(ProductionError::Validation(
            "gateway.fallback_enabled has no effect: the router owns provider/model selection; \
             remove the fallback models or configure the router policy instead"
                .to_string(),
        ));
    }
    if config.providers.is_empty() {
        return Err(ProductionError::Validation(
            "at least one provider instance is required".to_string(),
        ));
    }
    // FND-08: provider identity and provider-instance identity are separate
    // axes. Many instances (one per model) may share one provider identity
    // (`xkiro`, `openrouter`, ...) and its credential/quota group; only the
    // instance `id` must be unique. Keying the duplicate check on
    // `provider.provider` rejected the multi-model-per-provider configuration
    // the role routing needs.
    let mut instance_ids = BTreeMap::new();
    let mut provider_identities = BTreeMap::new();
    for provider in &config.providers {
        if provider.id.trim().is_empty() || provider.provider.trim().is_empty() {
            return Err(ProductionError::Validation(
                "provider instance id/provider must be non-empty".to_string(),
            ));
        }
        if provider.model.trim().is_empty() {
            return Err(ProductionError::Validation(format!(
                "provider instance {} has an empty model",
                provider.id
            )));
        }
        if instance_ids.insert(provider.id.clone(), ()).is_some() {
            return Err(ProductionError::Validation(format!(
                "duplicate provider instance id {}",
                provider.id
            )));
        }
        provider_identities.insert(provider.provider.clone(), ());
        protocol_of(provider)?;
    }
    let mut credential_ids = BTreeMap::new();
    for credential in &config.credentials {
        if credential.credential_id.trim().is_empty() || credential.secret_ref.trim().is_empty() {
            return Err(ProductionError::Validation(
                "credential_id and secret_ref must be non-empty".to_string(),
            ));
        }
        if credential_ids
            .insert(credential.credential_id.clone(), ())
            .is_some()
        {
            return Err(ProductionError::Validation(format!(
                "duplicate credential_id {}",
                credential.credential_id
            )));
        }
        if !provider_identities.contains_key(&credential.provider_id) {
            return Err(ProductionError::Validation(format!(
                "credential {} references provider {} with no declared instance",
                credential.credential_id, credential.provider_id
            )));
        }
        // P02 item 6: the quota scope is explicit configuration, so a malformed
        // or empty scope is rejected before anything is built. Two keys with
        // the same canonical scope share one limiter; different scopes are only
        // independent because the configuration says so.
        crate::pool::QuotaScope::parse(&credential.quota_group).map_err(|error| {
            ProductionError::Validation(format!(
                "credential {} has an invalid quota_group {:?}: {error}",
                credential.credential_id, credential.quota_group
            ))
        })?;
    }
    if let Some(mode) = &config.access.mode {
        CostRoutingMode::from_str(mode)
            .ok_or_else(|| ProductionError::Validation(format!("unknown access.mode {mode:?}")))?;
    }
    if let Some(policy) = &config.access.unknown_model_policy {
        UnknownCostPolicy::from_str(policy).ok_or_else(|| {
            ProductionError::Validation(format!("unknown access.unknown_model_policy {policy:?}"))
        })?;
    }
    Ok(())
}

fn protocol_of(provider: &ProviderLayer) -> Result<ProviderProtocol, ProductionError> {
    let raw = provider
        .protocol
        .clone()
        .unwrap_or_else(|| "openrouter".to_string());
    ProviderProtocol::from_str(&raw).ok_or_else(|| {
        ProductionError::Validation(format!(
            "provider instance {} has unknown protocol {raw:?}",
            provider.id
        ))
    })
}

/// Backend that dispatches through the gateway built for the pool-selected
/// credential. `run` (no selection) uses the default gateway.
pub struct PooledGatewayBackend {
    gateways: BTreeMap<String, Arc<ModelGatewayService>>,
    default_gateway: Arc<ModelGatewayService>,
}

impl PooledGatewayBackend {
    pub fn gateways(&self) -> &BTreeMap<String, Arc<ModelGatewayService>> {
        &self.gateways
    }
}

impl RouterBackend for PooledGatewayBackend {
    fn run(
        &self,
        request: &wind_model::domain::ModelRequest,
        consumer: &mut dyn wind_model::application::GatewayConsumer,
        cancel: &wind_model::domain::CancelToken,
    ) -> Result<wind_model::application::GatewayOutcome, wind_model::application::GatewayError>
    {
        self.default_gateway.stream(request, consumer, cancel)
    }

    fn run_with_credential(
        &self,
        credential_id: Option<&str>,
        request: &wind_model::domain::ModelRequest,
        consumer: &mut dyn wind_model::application::GatewayConsumer,
        cancel: &wind_model::domain::CancelToken,
    ) -> Result<wind_model::application::GatewayOutcome, wind_model::application::GatewayError>
    {
        match credential_id.and_then(|id| self.gateways.get(id)) {
            Some(gateway) => gateway.stream(request, consumer, cancel),
            None => self.default_gateway.stream(request, consumer, cancel),
        }
    }
}

/// Resolves `wind-model` credential references over the layered secret store
/// (OS credential store first, environment second). Values never leave the
/// gateway call as plain strings.
struct LayeredCredentialResolver {
    store: Arc<dyn SecretStore>,
}

impl CredentialResolver for LayeredCredentialResolver {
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

fn map_secret_error(error: SecretError) -> CredentialError {
    match error {
        SecretError::InvalidReference(name) => CredentialError::InvalidReference(name),
        SecretError::NotFound(name) => CredentialError::NotFound(name),
        SecretError::Backend(message) => CredentialError::Backend(message),
        SecretError::Unsupported(message) => CredentialError::Unsupported(message),
    }
}

/// Build the production service from a validated configuration.
///
/// `env` supplies the `env://` secrets and the OS credential namespace; the
/// token is passed separately so the binary can apply `WIND_ROUTER_TOKEN`
/// precedence.
pub fn build_service(
    config: &RouterConfig,
    env: &BTreeMap<String, String>,
    db_path: &Path,
    token: Option<String>,
) -> Result<Arc<RouterService>, ProductionError> {
    build_service_with_config_path(config, env, db_path, token, None)
}

/// [`build_service`] with the source configuration path attached so the
/// `POST /v1/admin/reload` endpoint can re-read it (P02 item 8).
pub fn build_service_with_config_path(
    config: &RouterConfig,
    env: &BTreeMap<String, String>,
    db_path: &Path,
    token: Option<String>,
    config_path: Option<&Path>,
) -> Result<Arc<RouterService>, ProductionError> {
    validate_config(config)?;
    let broker = build_network_broker(db_path)?;

    let catalog = Arc::new(StaticModelCatalog::builtin());
    let ids: Arc<dyn IdSource> = Arc::new(RouterIdSource::new());
    let os_secrets = OsCredentialStore::new(
        env.get("WIND_CREDENTIAL_NAMESPACE")
            .map(String::as_str)
            .unwrap_or("WindAgent"),
    );
    let secrets: Arc<dyn SecretStore> = Arc::new(LayeredSecretStore::new(
        os_secrets,
        EnvSecretStore::from_map(env.clone()),
    ));
    let resolver: Arc<dyn CredentialResolver> =
        Arc::new(LayeredCredentialResolver { store: secrets });
    // WA01 B05: with the router in charge, provider health has exactly one
    // authority and one writer: this service. The store lives next to the
    // request store and is shared by every gateway instance of the service.
    // A store that cannot open degrades to process-local state rather than
    // blocking startup.
    let health_store: Arc<dyn wind_model::routing::ProviderHealthStore> =
        match SqliteProviderHealthStore::open(&health_store_path(db_path)) {
            Ok(store) => Arc::new(store),
            Err(error) => {
                tracing::warn!(
                    component = "wind-router",
                    event = "provider.health.store_unavailable",
                    error = %error,
                    "shared provider health store unavailable; using process-local state"
                );
                Arc::new(InMemoryProviderHealthStore::new())
            }
        };

    let default_gateway = Arc::new(build_gateway(
        config,
        None,
        &catalog,
        Arc::clone(&resolver),
        Arc::clone(&ids),
        Arc::clone(&health_store),
        Arc::clone(&broker),
    )?);
    let mut gateways = BTreeMap::new();
    for credential in &config.credentials {
        let gateway = build_gateway(
            config,
            Some(credential),
            &catalog,
            Arc::clone(&resolver),
            Arc::clone(&ids),
            Arc::clone(&health_store),
            Arc::clone(&broker),
        )?;
        gateways.insert(credential.credential_id.clone(), Arc::new(gateway));
    }
    let backend = Arc::new(PooledGatewayBackend {
        gateways,
        default_gateway,
    });

    let mut service = RouterService::open(backend, token, db_path)?
        .with_timeout_profile(config.timeout_profile())
        .with_dispatch_policy(config.dispatch_policy())
        .with_retention(config.retention());
    let pool = if config.credentials.is_empty() {
        None
    } else {
        Some(build_pool(config)?)
    };
    if let Some(pool) = &pool {
        service = service.with_pool(pool.clone());
    }
    // WP02: the shared budget ledger is always attached in production. The
    // scripted/free models estimate to zero, so this never blocks offline work;
    // a paid model whose verified pricing exceeds the cap is refused before the
    // first physical attempt.
    //
    // P02 item 5: the ledger is durable. `budget.shared_ledger_path` (or
    // `WIND_ROUTER_BUDGET_DB`) is the shared cap authority when stable and beta
    // point at the same file; otherwise the router database carries it, so a
    // restart still recovers settled spend and unresolved holds.
    let policy = budget_policy_of(config);
    let ledger_path = config
        .budget
        .shared_ledger_path
        .clone()
        .map(std::path::PathBuf::from)
        .or_else(|| {
            env.get("WIND_ROUTER_BUDGET_DB")
                .map(|value| value.trim())
                .filter(|value| !value.is_empty())
                .map(std::path::PathBuf::from)
        })
        .unwrap_or_else(|| db_path.to_path_buf());
    let journal = Arc::new(crate::budget_journal::SqliteBudgetJournal::open(
        &ledger_path,
    )?);
    let ledger = Arc::new(BudgetLedger::with_journal(policy, journal)?);
    service = service.with_budget(
        Arc::clone(&ledger),
        Arc::new(CatalogCostEstimator::new(catalog)),
    );
    if let Some(config_path) = config_path {
        service = service.with_reload(
            1,
            Arc::new(ConfigReloader {
                path: config_path.to_path_buf(),
                pool,
                ledger: Some(ledger),
                revision: AtomicU64::new(1),
            }),
        );
    }
    Ok(Arc::new(service))
}

/// Effective budget policy from the config layers.
fn budget_policy_of(config: &RouterConfig) -> BudgetPolicy {
    BudgetPolicy {
        cap_usd: config.budget.cap_usd.unwrap_or(DEFAULT_BUDGET_CAP_USD),
        max_inflight: config.budget.max_inflight.unwrap_or(DEFAULT_MAX_INFLIGHT),
    }
}

/// Production reload hook: re-read the configuration file, revalidate it and
/// apply the quota/budget policy for future admissions (P02 item 8). Already
/// admitted reservations and cooldowns are untouched.
struct ConfigReloader {
    path: std::path::PathBuf,
    pool: Option<CredentialPool>,
    ledger: Option<Arc<BudgetLedger>>,
    revision: AtomicU64,
}

impl crate::router::PolicyReload for ConfigReloader {
    fn reload(&self) -> Result<u64, String> {
        let config = RouterConfig::load(&self.path).map_err(|error| error.to_string())?;
        validate_config(&config).map_err(|error| error.to_string())?;
        if let Some(pool) = &self.pool {
            pool.apply_policy(quota_policy_of(&config));
        }
        if let Some(ledger) = &self.ledger {
            ledger.set_policy(budget_policy_of(&config));
        }
        Ok(self.revision.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

/// Build the credential pool from the config layers.
pub fn build_pool(config: &RouterConfig) -> Result<CredentialPool, ProductionError> {
    let credentials = config
        .credentials
        .iter()
        .map(|credential| CredentialConfig {
            credential_id: credential.credential_id.clone(),
            secret_ref: credential.secret_ref.clone(),
            provider_id: credential.provider_id.clone(),
            quota_group: credential.quota_group.clone(),
            priority: credential.priority.unwrap_or(0),
            concurrency_limit: credential.concurrency_limit.unwrap_or(1),
            allowed_models: credential.allowed_models.clone(),
            enabled: credential.enabled,
        })
        .collect::<Vec<_>>();
    Ok(CredentialPool::with_policy(
        credentials,
        quota_policy_of(config),
    ))
}

/// Effective quota policy from the config layers (single authority for the
/// pool and the embedded gateway route cooldowns).
fn quota_policy_of(config: &RouterConfig) -> QuotaPolicy {
    let quota_defaults = QuotaPolicy::default();
    QuotaPolicy {
        default_rate_limit_cooldown_ms: config
            .quota
            .default_rate_limit_cooldown_ms
            .unwrap_or(quota_defaults.default_rate_limit_cooldown_ms),
        max_rate_limit_cooldown_ms: config
            .quota
            .max_rate_limit_cooldown_ms
            .unwrap_or(quota_defaults.max_rate_limit_cooldown_ms),
        auth_quarantine_ms: config
            .quota
            .auth_quarantine_ms
            .unwrap_or(quota_defaults.auth_quarantine_ms),
        probe_lease_ms: config
            .quota
            .probe_lease_ms
            .unwrap_or(quota_defaults.probe_lease_ms),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_gateway(
    config: &RouterConfig,
    credential: Option<&CredentialLayer>,
    catalog: &Arc<StaticModelCatalog>,
    resolver: Arc<dyn CredentialResolver>,
    ids: Arc<dyn IdSource>,
    health_store: Arc<dyn wind_model::routing::ProviderHealthStore>,
    broker: Arc<CapabilityBroker>,
) -> Result<ModelGatewayService, ProductionError> {
    let mut instances = Vec::new();
    let mut adapters: Vec<Arc<dyn ProviderPort>> = Vec::new();
    for provider in &config.providers {
        let protocol = protocol_of(provider)?;
        let effective_ref = match credential {
            Some(credential) if credential.provider_id == provider.provider => {
                Some(credential.secret_ref.clone())
            }
            _ => provider.credential_ref.clone(),
        };
        let credential_ref = match effective_ref {
            Some(raw) => Some(CredentialReference::parse(&raw).map_err(|error| {
                ProductionError::Validation(format!(
                    "provider instance {} credential reference: {error}",
                    provider.id
                ))
            })?),
            None => None,
        };
        let endpoint = provider.endpoint.clone().unwrap_or_else(|| {
            "https://openrouter.ai".to_string()
        });
        let endpoint = if endpoint.contains("://") {
            endpoint
        } else {
            format!("https://{endpoint}")
        };
        if protocol != ProviderProtocol::Scripted {
            broker
                .network()
                .policy()
                .validate_endpoint(&endpoint)
                .map_err(|error| {
                    ProductionError::Validation(format!(
                        "network broker denied provider {}: {error}",
                        provider.id
                    ))
                })?;
        }
        instances.push(ProviderInstanceConfig {
            instance_id: ProviderInstanceId::new(provider.id.clone()),
            provider_id: provider.provider.clone(),
            protocol,
            endpoint: Some(endpoint.clone()),
            credential_ref,
            model_id: provider.model.clone(),
            fallback_model_ids: provider.fallback_models.clone(),
            timeouts: RequestTimeouts {
                connect_timeout_ms: provider.connect_timeout_ms,
                first_token_timeout_ms: provider.first_token_timeout_ms,
                idle_timeout_ms: provider.idle_timeout_ms,
                overall_timeout_ms: provider.overall_timeout_ms,
            },
            max_output_tokens: provider.max_output_tokens,
        });
        match protocol {
            ProviderProtocol::OpenRouter => adapters.push(Arc::new(
                OpenRouterAdapter::new(provider.provider.clone(), Some(endpoint.clone()))
                    .with_broker(Arc::clone(&broker)),
            )),
            ProviderProtocol::Scripted => {
                let scenario_id = provider
                    .scenario
                    .clone()
                    .unwrap_or_else(|| "text-basic".to_string());
                let scenario = ScriptedScenario::builtin(&scenario_id)
                    .unwrap_or_else(|| ScriptedScenario::slow(&scenario_id));
                adapters.push(Arc::new(ScriptedAdapter::new(
                    provider.provider.clone(),
                    scenario,
                )));
            }
            ProviderProtocol::Google => {
                // WP02: the Google wire path (native vs compatible) is not
                // probed/implemented yet. An offline metadata-only catalog
                // entry must not be dispatched through another protocol's
                // adapter just because the config parsed.
                return Err(ProductionError::Validation(format!(
                    "provider instance {} uses protocol \"google\": the Google wire path is not \
                     implemented; keep it as offline catalog metadata until WP02 probes it",
                    provider.id
                )));
            }
        }
    }

    let gateway = GatewayConfig {
        instances,
        default_instance_id: config.providers.first().map(|provider| provider.id.clone()),
        limits: gateway_limits(&config.gateway),
        // ADR-017 §3.5(4) / ADR-018 §3.1: one retry owner. The router's
        // dispatch loop owns retry/fallback; the gateway under it opens
        // exactly one physical attempt per dispatch.
        retry: RetryPolicy {
            max_attempts: 1,
            base_backoff_ms: 0,
            max_backoff_ms: 0,
        },
        fallback_enabled: false,
        buffer_events: config.gateway.buffer_events.unwrap_or(64),
        reliability: reliability_policy(config),
        access: access_policy(&config.access),
    };
    Ok(
        ModelGatewayService::new(Arc::clone(catalog), gateway, adapters, resolver, ids)
            .with_health_store(health_store),
    )
}

/// Health store owned by the service, next to its request store.
fn health_store_path(db_path: &Path) -> std::path::PathBuf {
    db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("provider_health.db")
}

fn gateway_limits(layer: &GatewayLayer) -> GatewayLimits {
    let defaults = GatewayLimits::default();
    GatewayLimits {
        max_input_tokens: layer.max_input_tokens.or(defaults.max_input_tokens),
        max_output_tokens: layer.max_output_tokens.or(defaults.max_output_tokens),
        max_request_duration_ms: layer
            .max_request_duration_ms
            .unwrap_or(defaults.max_request_duration_ms),
        max_concurrent_requests: layer
            .max_concurrent_requests
            .unwrap_or(defaults.max_concurrent_requests),
        acquire_timeout_ms: layer
            .acquire_timeout_ms
            .unwrap_or(defaults.acquire_timeout_ms),
        max_estimated_cost_usd: layer
            .max_estimated_cost_usd
            .or(defaults.max_estimated_cost_usd),
    }
}

fn reliability_policy(config: &RouterConfig) -> ReliabilityPolicy {
    let layer = &config.gateway;
    let mut policy = ReliabilityPolicy::default();
    if let Some(value) = layer.circuit_breaker_enabled {
        policy.health.circuit_breaker_enabled = value;
    }
    if let Some(value) = layer.circuit_breaker_failure_threshold {
        policy.health.failure_threshold = value;
    }
    if let Some(value) = layer.circuit_breaker_window_ms {
        policy.health.failure_window_ms = value;
    }
    if let Some(value) = layer.circuit_breaker_cooldown_ms {
        policy.health.cooldown_ms = value;
    }
    if let Some(value) = layer.rate_limit_cooldown_ms {
        policy.health.rate_limit_cooldown_ms = value;
    }
    if let Some(value) = layer.router_max_total_attempts {
        policy.budget.max_total_attempts = value;
    }
    if let Some(value) = layer.router_max_provider_switches {
        policy.budget.max_provider_switches = value;
    }
    if let Some(value) = layer.router_max_model_switches {
        policy.budget.max_model_switches = value;
    }

    // ADR-018: the router owns retry and provider admission. The embedded
    // gateway must not hold a second, longer route cooldown than the credential
    // pool: when the pool says a key is eligible again, the gateway route must
    // be eligible too. The quota layer is therefore the single cooldown
    // authority; the gateway knobs remain the fallback when it is absent.
    if let Some(value) = config.quota.default_rate_limit_cooldown_ms {
        policy.health.rate_limit_cooldown_ms = value;
    }
    if let Some(value) = config.quota.max_rate_limit_cooldown_ms {
        policy.health.rate_limit_cooldown_max_ms = value.max(policy.health.rate_limit_cooldown_ms);
    }
    if let Some(value) = config.quota.auth_quarantine_ms {
        policy.health.auth_cooldown_ms = value;
    }
    policy
}

fn access_policy(layer: &AccessLayer) -> ModelAccessPolicy {
    let mode = layer
        .mode
        .as_deref()
        .and_then(CostRoutingMode::from_str)
        .unwrap_or(CostRoutingMode::FreeOnly);
    let unknown = layer
        .unknown_model_policy
        .as_deref()
        .and_then(UnknownCostPolicy::from_str)
        .unwrap_or(UnknownCostPolicy::Deny);
    let authorizations = layer
        .authorized_paid_models
        .iter()
        .filter_map(|entry| {
            Some(PaidModelAuthorization {
                provider: entry.provider.clone()?,
                model: entry.model.clone()?,
                enabled: entry.enabled.unwrap_or(true),
            })
        })
        .collect::<Vec<_>>();
    ModelAccessPolicy::new(mode, unknown, authorizations)
        .with_pricing_ttl_ms(Some(layer.pricing_ttl_ms.unwrap_or(DEFAULT_PRICING_TTL_MS)))
}

/// Safe summary for startup logs: no secrets, no endpoints.
#[derive(Debug, Clone, Serialize)]
pub struct ConfigSummary {
    /// Configured provider *instances* (one per model).
    pub providers: usize,
    /// Distinct provider *identities* (FND-08: many instances may share one).
    pub provider_identities: usize,
    pub credentials: usize,
    pub quota_groups: usize,
    pub access_mode: String,
    pub retention_enabled: bool,
    pub budget_cap_usd: f64,
    pub budget_max_inflight: usize,
}

pub fn summarize(config: &RouterConfig) -> ConfigSummary {
    let groups: std::collections::BTreeSet<&str> = config
        .credentials
        .iter()
        .map(|credential| credential.quota_group.as_str())
        .collect();
    let identities: std::collections::BTreeSet<&str> = config
        .providers
        .iter()
        .map(|provider| provider.provider.as_str())
        .collect();
    ConfigSummary {
        providers: config.providers.len(),
        provider_identities: identities.len(),
        credentials: config.credentials.len(),
        quota_groups: groups.len(),
        access_mode: config
            .access
            .mode
            .clone()
            .unwrap_or_else(|| "free_only".to_string()),
        retention_enabled: config.retention().is_enabled(),
        budget_cap_usd: config.budget.cap_usd.unwrap_or(DEFAULT_BUDGET_CAP_USD),
        budget_max_inflight: config.budget.max_inflight.unwrap_or(DEFAULT_MAX_INFLIGHT),
    }
}
