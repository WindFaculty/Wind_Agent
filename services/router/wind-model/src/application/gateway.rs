//! Model gateway service (G03-05): the single production entry point for model
//! requests. Moved from `wind-model-gateway` at P05 and split with
//! [`super::attempt`] and [`super::dispatch`].
//!
//! Pipeline (G03 §25):
//!
//! ```text
//! validate contract -> resolve provider instance -> resolve model
//!   -> capability check -> budget check -> validate provider options
//!   -> reserve concurrency -> resolve credential -> adapter -> transport
//!   -> normalize stream -> usage reconcile
//! ```
//!
//! Retry and fallback are only allowed before stream commitment (G03 §42/§79)
//! and only in the directions the canonical failure kind permits (P35).

use super::config::{GatewayConfig, ProviderInstanceConfig};
use super::error::{AttemptRecord, GatewayError};
use super::limits::BoundedSemaphore;
use super::metrics::GatewayMetrics;
use super::profile_instrumentation::ModelProfileInstrumentation;
use super::worker_support::PermitReaper;
use crate::catalog::{ResolvedModel, StaticModelCatalog};
use crate::domain::{
    CancelToken, CredentialError, CredentialMaterial, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderErrorKind,
};
use crate::ports::{CredentialResolver, ProviderPort};
use crate::routing::access::ModelAccessPolicyHandle;
use crate::routing::candidate::build_candidates;
use crate::routing::health::{ProviderHealthStore, ProviderHealthTracker};
use crate::routing::{provider_options_protocol, PolicySnapshot, ReliabilityPolicy};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use wind_kernel::IdSource;

/// Consumer of canonical stream events (CLI renderer, tests).
pub trait GatewayConsumer: Send {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsumeOutcome {
    Continue,
    Stop,
}

/// Successful gateway execution.
#[derive(Debug, Clone)]
pub struct GatewayOutcome {
    pub response: ModelResponse,
    pub instance_id: String,
    pub attempts: Vec<AttemptRecord>,
    pub committed: bool,
}

/// The gateway. Provider ports are selected by protocol; credentials are
/// resolved per attempt through the [`CredentialResolver`] port and never
/// retained.
pub struct ModelGatewayService {
    catalog: Arc<StaticModelCatalog>,
    instances: BTreeMap<String, ProviderInstanceConfig>,
    /// Adapter per `(protocol, provider)` so two OpenAI-compatible providers
    /// (KiraAI, OpenRouter, ...) never share one endpoint/credential route.
    pub(crate) provider_adapters: BTreeMap<(String, String), Arc<dyn ProviderPort>>,
    /// Protocol-level fallback when no provider-specific adapter exists.
    pub(crate) adapters: BTreeMap<String, Arc<dyn ProviderPort>>,
    credentials: Arc<dyn CredentialResolver>,
    pub(crate) ids: Arc<dyn IdSource>,
    limits: crate::application::config::GatewayLimits,
    pub(crate) retry: crate::application::config::RetryPolicy,
    fallback_enabled: bool,
    pub(crate) buffer_events: usize,
    limiter: Arc<BoundedSemaphore>,
    pub(crate) metrics: Arc<GatewayMetrics>,
    pub(crate) reliability: ReliabilityPolicy,
    pub(crate) health: Arc<ProviderHealthTracker>,
    /// P36 cost/access policy. Each logical request snapshots one revision;
    /// reliability retries/fallbacks never bypass it.
    pub(crate) access: Arc<ModelAccessPolicyHandle>,
    /// P3.2 per-model regression telemetry. Every physical attempt made by
    /// [`dispatch_candidates`](crate::application::dispatch) is folded into
    /// this, so a profile reflects real model calls rather than a caller's
    /// good intentions.
    pub(crate) profiles: Arc<ModelProfileInstrumentation>,
}

impl ModelGatewayService {
    pub fn new(
        catalog: Arc<StaticModelCatalog>,
        config: GatewayConfig,
        adapters: Vec<Arc<dyn ProviderPort>>,
        credentials: Arc<dyn CredentialResolver>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        let mut protocol_adapters: BTreeMap<String, Arc<dyn ProviderPort>> = BTreeMap::new();
        let mut provider_adapters: BTreeMap<(String, String), Arc<dyn ProviderPort>> =
            BTreeMap::new();
        for adapter in adapters {
            let protocol = adapter.protocol().as_str().to_string();
            let provider = adapter.provider_id().to_string();
            provider_adapters.insert((protocol.clone(), provider), Arc::clone(&adapter));
            protocol_adapters.insert(protocol, adapter);
        }
        let limiter = Arc::new(BoundedSemaphore::new(config.limits.max_concurrent_requests));
        let health = Arc::new(ProviderHealthTracker::new(config.reliability.health));
        let access = Arc::new(ModelAccessPolicyHandle::new(config.access.clone()));
        Self {
            catalog,
            instances: config.instances_by_id(),
            provider_adapters,
            adapters: protocol_adapters,
            credentials,
            ids,
            limits: config.limits,
            retry: config.retry,
            fallback_enabled: config.fallback_enabled,
            buffer_events: config.buffer_events.max(1),
            limiter,
            metrics: Arc::new(GatewayMetrics::default()),
            reliability: config.reliability,
            health,
            access,
            profiles: Arc::new(ModelProfileInstrumentation::new()),
        }
    }

    pub fn catalog(&self) -> &Arc<StaticModelCatalog> {
        &self.catalog
    }

    /// Replace the default process-local health tracker with one backed by a
    /// shared store (P37). Consuming builder: the composition root constructs
    /// the gateway once and injects the store, so existing callers keep using
    /// [`ModelGatewayService::new`] unchanged.
    pub fn with_health_store(mut self, store: Arc<dyn ProviderHealthStore>) -> Self {
        self.health = Arc::new(ProviderHealthTracker::with_store(
            self.reliability.health,
            store,
        ));
        self
    }

    /// P3.2 per-model instrumentation (diagnostics and tests). The gateway
    /// already records every attempt into it; this only hands out the handle.
    pub fn profiles(&self) -> &Arc<ModelProfileInstrumentation> {
        &self.profiles
    }

    /// Replace the default process-local profile instrumentation. Consuming
    /// builder, mirroring [`ModelGatewayService::with_health_store`], so a
    /// composition root can share one profile view across gateways without
    /// changing every call site.
    pub fn with_profiles(mut self, profiles: Arc<ModelProfileInstrumentation>) -> Self {
        self.profiles = profiles;
        self
    }

    /// Shared health key (provider + credential/account identity) for one
    /// configured instance id; `None` when the instance is unknown. Diagnostics
    /// and tests use this instead of assuming instance ids are health keys.
    pub fn health_key_for(&self, instance_id: &str) -> Option<String> {
        self.instances
            .get(instance_id)
            .map(crate::routing::health::provider_health_key)
    }

    pub fn metrics(&self) -> Arc<GatewayMetrics> {
        Arc::clone(&self.metrics)
    }

    /// Shared provider health state (diagnostics and tests).
    pub fn health(&self) -> &Arc<ProviderHealthTracker> {
        &self.health
    }

    /// Current cost/access policy snapshot (diagnostics and the settings
    /// contract for a future UI).
    pub fn access_policy(&self) -> PolicySnapshot {
        self.access.snapshot()
    }

    /// Shared access-policy handle: a settings/UI layer can publish a new
    /// revision; in-flight requests keep their snapshot.
    pub fn access_handle(&self) -> Arc<ModelAccessPolicyHandle> {
        Arc::clone(&self.access)
    }

    pub fn instances(&self) -> impl Iterator<Item = &ProviderInstanceConfig> {
        self.instances.values()
    }

    pub fn instance(&self, instance_id: &str) -> Option<&ProviderInstanceConfig> {
        self.instances.get(instance_id)
    }

    /// Whether the configured credential reference for an instance resolves.
    /// Returns metadata only; the value is never exposed.
    pub fn credential_present(&self, instance_id: &str) -> Option<bool> {
        let instance = self.instances.get(instance_id)?;
        let reference = instance.credential_ref.as_ref()?;
        match self.credentials.resolve(reference) {
            Ok(_) => Some(true),
            Err(_) => Some(false),
        }
    }

    /// Run the full pipeline for one logical request.
    ///
    /// Declares no caller identity. Use [`Self::stream_with_provenance`] when the
    /// caller knows who it is — this signature is the one every existing caller
    /// already holds, so it keeps working unchanged and keeps declaring nothing.
    pub fn stream(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.stream_with_provenance(request, None, consumer, cancel)
    }

    /// [`Self::stream`] plus the identity the caller states for this request
    /// (P3.4).
    ///
    /// `provenance` is optional and inert with respect to routing: it is carried
    /// into the raw per-attempt facts ([`crate::application::ModelAttemptEvent`])
    /// so a reader can tell which agent build, tool contract and task class a
    /// measurement belongs to. It selects no candidate, permits no retry, changes
    /// no timeout and re-keys no profile — those decisions read the model, the
    /// instance and the canonical failure kind, exactly as before.
    ///
    /// Why the identity is a separate argument rather than a field on
    /// [`ModelRequest`]: the request is the frozen provider-facing protocol
    /// (`src/schema.rs`, gated against `schemas/model-protocol.schema.json` by
    /// `tests/model_schema_drift.rs`), and adding an optional field to it would
    /// renegotiate that contract to carry a diagnostic. `None` — this entry
    /// point, and [`Self::stream`] above it — is exactly what every caller did
    /// before this existed.
    pub fn stream_with_provenance(
        &self,
        request: &ModelRequest,
        provenance: Option<&crate::domain::CallerProvenance>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.metrics.request_started();
        let result = self.stream_inner(request, provenance, consumer, cancel);
        self.metrics.request_finished();
        match &result {
            Ok(outcome) => {
                self.metrics.completed();
                self.metrics.observe_usage(&outcome.response.usage);
            }
            Err(_) => self.metrics.failed(),
        }
        result
    }

    fn stream_inner(
        &self,
        request: &ModelRequest,
        provenance: Option<&crate::domain::CallerProvenance>,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        // 1. Contract validation.
        request.validate()?;

        // 2/3. Resolve model and provider instance.
        let resolved = self.catalog.resolve(&request.model).map_err(|error| {
            ProviderError::new(ProviderErrorKind::InvalidRequest, error.to_string())
        })?;

        // 4. Capability gate: reject before any network call.
        self.catalog
            .capability_check(&resolved.model.model_id, &request.required_capabilities)?;

        let primary = crate::routing::select_instance(
            &self.instances,
            &self.catalog,
            &request.model,
            &resolved,
        );
        let Some(primary) = primary else {
            return Err(GatewayError::from(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                format!(
                    "no provider instance is configured for model {}",
                    resolved.model.model_id
                ),
            )));
        };

        // 5. Budget checks.
        self.check_budget(request, &resolved)?;

        // 6. Provider option protocol agreement (values were validated).
        if let Err(error) = provider_options_protocol(request.provider_options.as_ref(), primary) {
            return Err(GatewayError::from(error));
        }

        // Candidate order: primary, then configured fallbacks (if enabled).
        // Capability and budget gates run here, before any dispatch. P36: the
        // access policy is snapshotted once per logical request so a policy
        // change mid-request cannot alter retries/fallbacks.
        let access = self.access.snapshot();
        let candidates = build_candidates(
            &self.instances,
            &self.catalog,
            &access,
            request.provider_options.as_ref(),
            &request.model,
            &resolved,
            &request.required_capabilities,
            self.fallback_enabled,
            |fallback| self.check_budget(request, fallback),
        );
        if candidates.is_empty() {
            return Err(GatewayError::from(ProviderError::new(
                ProviderErrorKind::InvalidRequest,
                format!(
                    "no provider instance is configured for model {}",
                    resolved.model.model_id
                ),
            )));
        }

        // 7. Reserve concurrency before credential resolution/transport. The
        // permit is held until every provider worker has actually terminated
        // (see `PermitReaper`), so a non-cooperative adapter cannot accumulate
        // live workers beyond the configured bound.
        let Some(permit) = self
            .limiter
            .acquire_timeout(Duration::from_millis(self.limits.acquire_timeout_ms))
        else {
            let mut error = ProviderError::new(
                ProviderErrorKind::Unknown,
                "model concurrency limit reached; request was not dispatched",
            );
            error.retryable = true;
            return Err(GatewayError::from(error));
        };
        let mut reaper = PermitReaper::new(permit);

        let requested_overall_ms = request
            .timeouts
            .overall_timeout_ms
            .unwrap_or(self.limits.max_request_duration_ms);
        let overall_timeout_ms = requested_overall_ms.min(self.limits.max_request_duration_ms);
        if overall_timeout_ms < requested_overall_ms {
            // A gateway cap that silently overrides an explicit deadline is
            // indistinguishable from a slow provider: the request dies at the
            // cap and nothing says the configured deadline never applied. The
            // qwen3.8-flash campaign lost 28/49 tasks to exactly this — an
            // instance `overall_timeout_ms = 600_000` clamped to 120_000.
            tracing::warn!(
                component = "wind-model",
                event = "gateway.overall_timeout_capped",
                requested_ms = requested_overall_ms,
                effective_ms = overall_timeout_ms,
                cap_ms = self.limits.max_request_duration_ms,
                "overall request deadline capped by gateway.max_request_duration_ms"
            );
        }
        let deadline = Instant::now() + Duration::from_millis(overall_timeout_ms);

        self.dispatch_candidates(
            request,
            &candidates,
            &access,
            provenance,
            deadline,
            cancel,
            consumer,
            &mut reaper,
        )
    }

    fn check_budget(
        &self,
        request: &ModelRequest,
        resolved: &ResolvedModel,
    ) -> Result<(), ProviderError> {
        let requested_output = request.effective_max_output_tokens();
        if let (Some(requested), Some(limit)) = (requested_output, self.limits.max_output_tokens) {
            if requested > limit {
                return Err(ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    format!(
                        "requested output tokens {requested} exceed the configured maximum {limit}"
                    ),
                ));
            }
        }
        if let (Some(requested), Some(model_max)) =
            (requested_output, resolved.model.max_output_tokens)
        {
            if requested > model_max {
                return Err(ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    format!(
                        "requested output tokens {requested} exceed the model limit {model_max}"
                    ),
                ));
            }
        }
        if let Some(input_budget) = request.token_budget.max_input_tokens {
            if let Some(limit) = self.limits.max_input_tokens {
                if input_budget > limit {
                    return Err(ProviderError::new(
                        ProviderErrorKind::InvalidRequest,
                        format!(
                            "input token budget {input_budget} exceeds the configured maximum {limit}"
                        ),
                    ));
                }
            }
            if let Some(context) = resolved.model.context_limit {
                if input_budget > context {
                    return Err(ProviderError::new(
                        ProviderErrorKind::ContextOverflow,
                        format!(
                            "input token budget {input_budget} exceeds the model context limit {context}"
                        ),
                    ));
                }
            }
        }
        if let (Some(total), Some(context)) = (
            request.token_budget.max_total_tokens,
            resolved.model.context_limit,
        ) {
            if total > context {
                return Err(ProviderError::new(
                    ProviderErrorKind::ContextOverflow,
                    format!("total token budget {total} exceeds the model context limit {context}"),
                ));
            }
        }
        if let Some(cap) = self.limits.max_estimated_cost_usd {
            let input_budget = request
                .token_budget
                .max_input_tokens
                .or(self.limits.max_input_tokens);
            let output_budget = requested_output.or(self.limits.max_output_tokens);
            match (input_budget, output_budget) {
                (Some(input), Some(output)) => {
                    match self
                        .catalog
                        .estimate_cost(&resolved.model.model_id, input, output)
                    {
                        crate::domain::CostEstimate::Known { usd } if usd > cap => {
                            return Err(ProviderError::new(
                                ProviderErrorKind::InvalidRequest,
                                format!(
                                    "estimated request cost {usd:.6} USD exceeds the cap {cap:.6} USD"
                                ),
                            ));
                        }
                        crate::domain::CostEstimate::Known { .. } => {}
                        crate::domain::CostEstimate::Unknown => {
                            return Err(ProviderError::new(
                                ProviderErrorKind::InvalidRequest,
                                "cost cap is configured but pricing for this model is UNKNOWN; refusing to assume zero cost",
                            ));
                        }
                    }
                }
                _ => {
                    return Err(ProviderError::new(
                        ProviderErrorKind::InvalidRequest,
                        "cost cap is configured but input/output token budgets are unknown; cannot verify cost",
                    ));
                }
            }
        }
        Ok(())
    }

    pub(crate) fn resolve_credential(
        &self,
        instance: &ProviderInstanceConfig,
    ) -> Result<Option<CredentialMaterial>, ProviderError> {
        let Some(reference) = &instance.credential_ref else {
            return Ok(None);
        };
        match self.credentials.resolve(reference) {
            Ok(value) => Ok(Some(value)),
            Err(CredentialError::NotFound(_)) => Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                format!(
                    "credential reference {} could not be resolved",
                    reference.name()
                ),
            )),
            Err(CredentialError::Unsupported(_)) => Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "credential backend is unavailable on this platform",
            )),
            Err(CredentialError::InvalidReference(_)) => Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "credential reference is invalid",
            )),
            Err(CredentialError::Backend(message)) => Err(ProviderError::new(
                ProviderErrorKind::ProviderInternal,
                format!("credential backend failure: {message}"),
            )),
        }
    }
}
