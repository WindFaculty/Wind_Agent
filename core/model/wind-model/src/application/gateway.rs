//! Model gateway service (G03-05): the single production entry point for model
//! requests. Moved from `wind-model-gateway` at P05 and split with
//! [`super::attempt`].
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
//! Retry and fallback are only allowed before stream commitment (G03 §42/§79).

use super::attempt::PermitReaper;
use super::config::{GatewayConfig, ProviderInstanceConfig};
use super::error::{AttemptRecord, GatewayError};
use super::limits::BoundedSemaphore;
use super::metrics::GatewayMetrics;
use crate::catalog::{ResolvedModel, StaticModelCatalog};
use crate::domain::{
    CancelToken, CredentialError, CredentialMaterial, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderErrorKind,
};
use crate::ports::{CredentialResolver, ProviderPort};
use crate::routing::{
    backoff_sleep, effective_timeouts, provider_options_protocol, select_instance,
};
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
    adapters: BTreeMap<String, Arc<dyn ProviderPort>>,
    credentials: Arc<dyn CredentialResolver>,
    pub(crate) ids: Arc<dyn IdSource>,
    limits: crate::application::config::GatewayLimits,
    retry: crate::application::config::RetryPolicy,
    fallback_enabled: bool,
    pub(crate) buffer_events: usize,
    limiter: Arc<BoundedSemaphore>,
    pub(crate) metrics: Arc<GatewayMetrics>,
}

impl ModelGatewayService {
    pub fn new(
        catalog: Arc<StaticModelCatalog>,
        config: GatewayConfig,
        adapters: Vec<Arc<dyn ProviderPort>>,
        credentials: Arc<dyn CredentialResolver>,
        ids: Arc<dyn IdSource>,
    ) -> Self {
        let adapters = adapters
            .into_iter()
            .map(|adapter| (adapter.protocol().as_str().to_string(), adapter))
            .collect();
        let limiter = Arc::new(BoundedSemaphore::new(config.limits.max_concurrent_requests));
        Self {
            catalog,
            instances: config.instances_by_id(),
            adapters,
            credentials,
            ids,
            limits: config.limits,
            retry: config.retry,
            fallback_enabled: config.fallback_enabled,
            buffer_events: config.buffer_events.max(1),
            limiter,
            metrics: Arc::new(GatewayMetrics::default()),
        }
    }

    pub fn catalog(&self) -> &Arc<StaticModelCatalog> {
        &self.catalog
    }

    pub fn metrics(&self) -> Arc<GatewayMetrics> {
        Arc::clone(&self.metrics)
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
    pub fn stream(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<GatewayOutcome, GatewayError> {
        self.metrics.request_started();
        let result = self.stream_inner(request, consumer, cancel);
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

        let primary = select_instance(&self.instances, &self.catalog, &request.model, &resolved)
            .ok_or_else(|| {
                ProviderError::new(
                    ProviderErrorKind::InvalidRequest,
                    format!(
                        "no provider instance is configured for model {}",
                        resolved.model.model_id
                    ),
                )
            })?;

        // 5. Budget checks.
        self.check_budget(request, &resolved)?;

        // 6. Provider option protocol agreement (values were validated).
        if let Err(error) = provider_options_protocol(request.provider_options.as_ref(), primary) {
            return Err(GatewayError::from(error));
        }

        // Candidate order: primary, then configured fallbacks (if enabled).
        let mut candidates: Vec<(&ProviderInstanceConfig, bool)> = vec![(primary, false)];
        if self.fallback_enabled {
            for fallback_model in &primary.fallback_model_ids {
                let Ok(fallback) = self.catalog.resolve(fallback_model) else {
                    continue;
                };
                if let Some(instance) =
                    select_instance(&self.instances, &self.catalog, fallback_model, &fallback)
                {
                    if !candidates
                        .iter()
                        .any(|(existing, _)| existing.instance_id == instance.instance_id)
                    {
                        candidates.push((instance, true));
                    }
                }
            }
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

        let overall_timeout_ms = request
            .timeouts
            .overall_timeout_ms
            .unwrap_or(self.limits.max_request_duration_ms)
            .min(self.limits.max_request_duration_ms);
        let deadline = Instant::now() + Duration::from_millis(overall_timeout_ms);

        let mut attempts: Vec<AttemptRecord> = Vec::new();
        let mut last_error: Option<ProviderError> = None;

        for (candidate_index, (instance, is_fallback)) in candidates.iter().enumerate() {
            if *is_fallback {
                let Ok(fallback_resolved) = self.catalog.resolve(&instance.model_id) else {
                    continue;
                };
                if self
                    .catalog
                    .capability_check(
                        &fallback_resolved.model.model_id,
                        &request.required_capabilities,
                    )
                    .is_err()
                {
                    continue;
                }
                if self.check_budget(request, &fallback_resolved).is_err() {
                    continue;
                }
                // Provider options are protocol-specific: a fallback candidate
                // speaking another protocol must not receive the primary's
                // options. Reject the candidate instead of silently forwarding.
                if let Err(error) =
                    provider_options_protocol(request.provider_options.as_ref(), instance)
                {
                    attempts.push(AttemptRecord {
                        instance_id: instance.instance_id.to_string(),
                        model_id: instance.model_id.clone(),
                        provider_id: instance.provider_id.clone(),
                        attempt: 1,
                        committed: false,
                        error: Some(error.clone()),
                        elapsed_ms: 0,
                        fallback: true,
                    });
                    last_error = Some(error);
                    continue;
                }
            }
            if cancel.is_cancelled() {
                return Err(GatewayError {
                    error: ProviderError::cancelled(),
                    committed: false,
                    commitment_reason: None,
                    attempts,
                });
            }

            let Some(adapter) = self.adapters.get(instance.protocol.as_str()).cloned() else {
                last_error = Some(ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!(
                        "no adapter registered for protocol {}",
                        instance.protocol.as_str()
                    ),
                ));
                continue;
            };

            let credential = match self.resolve_credential(instance) {
                Ok(credential) => credential,
                Err(error) => {
                    attempts.push(AttemptRecord {
                        instance_id: instance.instance_id.to_string(),
                        model_id: instance.model_id.clone(),
                        provider_id: instance.provider_id.clone(),
                        attempt: 1,
                        committed: false,
                        error: Some(error.clone()),
                        elapsed_ms: 0,
                        fallback: *is_fallback,
                    });
                    last_error = Some(error);
                    continue;
                }
            };

            let resolved_for_instance = self
                .catalog
                .resolve(&instance.model_id)
                .unwrap_or_else(|_| resolved.clone());
            let effective_timeouts = effective_timeouts(request, instance);

            let mut attempt_no = 1u32;
            loop {
                if candidate_index > 0 || attempt_no > 1 {
                    self.metrics.fallback();
                }
                let attempt = self.run_attempt(
                    request,
                    &resolved_for_instance,
                    instance,
                    Arc::clone(&adapter),
                    credential.clone(),
                    attempt_no,
                    deadline,
                    effective_timeouts,
                    consumer,
                    cancel,
                    &mut reaper,
                );
                match attempt {
                    Ok(response) => {
                        return Ok(GatewayOutcome {
                            committed: response.commitment.is_committed(),
                            response,
                            instance_id: instance.instance_id.to_string(),
                            attempts,
                        });
                    }
                    Err(failure) => {
                        attempts.push(AttemptRecord {
                            instance_id: instance.instance_id.to_string(),
                            model_id: instance.model_id.clone(),
                            provider_id: instance.provider_id.clone(),
                            attempt: attempt_no,
                            committed: failure.committed,
                            error: Some(failure.error.clone()),
                            elapsed_ms: failure.elapsed_ms,
                            fallback: *is_fallback,
                        });
                        if failure.committed {
                            // After commitment: never retry or stitch another
                            // provider stream; terminate clearly. The terminal
                            // Error event was already surfaced once by
                            // `run_attempt`; do not duplicate it here.
                            return Err(GatewayError {
                                error: failure.error,
                                committed: true,
                                commitment_reason: failure.commitment_reason,
                                attempts,
                            });
                        }
                        if cancel.is_cancelled()
                            || failure.error.kind == ProviderErrorKind::Cancelled
                        {
                            return Err(GatewayError {
                                error: failure.error,
                                committed: false,
                                commitment_reason: None,
                                attempts,
                            });
                        }
                        let retryable = failure.error.retryable
                            && failure.error.kind != ProviderErrorKind::CapabilityUnsupported;
                        if retryable && attempt_no < self.retry.max_attempts {
                            backoff_sleep(self.retry, attempt_no, cancel);
                            attempt_no += 1;
                            continue;
                        }
                        last_error = Some(failure.error);
                        break;
                    }
                }
            }
        }

        let error = last_error.unwrap_or_else(|| {
            ProviderError::new(
                ProviderErrorKind::Unknown,
                "all provider candidates were rejected before dispatch",
            )
        });
        // Surface the final uncommitted failure exactly once (retries and
        // fallbacks are exhausted here). A cancellation is not an Error event.
        if error.kind != ProviderErrorKind::Cancelled && !cancel.is_cancelled() {
            let _ = consumer.on_event(&ModelStreamEvent::Error {
                error: error.clone(),
            });
        }
        Err(GatewayError {
            error,
            committed: false,
            commitment_reason: None,
            attempts,
        })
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

    fn resolve_credential(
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
