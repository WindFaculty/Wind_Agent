//! Model Gateway service (G03-05): the single production entry point for model
//! requests.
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

use crate::assembler::StreamAssembler;
use crate::config::{GatewayConfig, ProviderInstanceConfig};
use crate::error::{AttemptRecord, GatewayError};
use crate::limits::{BoundedSemaphore, Permit};
use crate::metrics::GatewayMetrics;
use std::collections::BTreeMap;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use wind_contracts::model::{
    CancelToken, CommitmentReason, ModelRequest, ModelResponse, ModelStreamEvent, ProviderError,
    ProviderErrorKind, ProviderOptions, RequestTimeouts,
};
use wind_contracts::IdSource;
use wind_model_catalog::{CostEstimate, ProviderProtocol, ResolvedModel, StaticModelCatalog};
use wind_providers::{AdapterRequest, ProviderAdapter, SinkOutcome, StreamSink};
use wind_secrets::{SecretError, SecretStore, SecretValue};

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

struct AttemptFailure {
    error: ProviderError,
    committed: bool,
    commitment_reason: Option<CommitmentReason>,
    elapsed_ms: u64,
}

/// The gateway. Provider adapters are selected by protocol; credentials are
/// resolved per attempt from the secret store and never retained.
pub struct ModelGatewayService {
    catalog: Arc<StaticModelCatalog>,
    instances: BTreeMap<String, ProviderInstanceConfig>,
    adapters: BTreeMap<String, Arc<dyn ProviderAdapter>>,
    secrets: Arc<dyn SecretStore>,
    ids: Arc<dyn IdSource>,
    limits: crate::config::GatewayLimits,
    retry: crate::config::RetryPolicy,
    fallback_enabled: bool,
    buffer_events: usize,
    limiter: Arc<BoundedSemaphore>,
    metrics: Arc<GatewayMetrics>,
}

impl ModelGatewayService {
    pub fn new(
        catalog: Arc<StaticModelCatalog>,
        config: GatewayConfig,
        adapters: Vec<Arc<dyn ProviderAdapter>>,
        secrets: Arc<dyn SecretStore>,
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
            secrets,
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
        match self.secrets.resolve(reference) {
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

        let primary = self
            .select_instance(&request.model, &resolved)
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
                if let Some(instance) = self.select_instance(fallback_model, &fallback) {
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
                        instance_id: instance.instance_id.clone(),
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
                        instance_id: instance.instance_id.clone(),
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
                            instance_id: instance.instance_id.clone(),
                            attempts,
                        });
                    }
                    Err(failure) => {
                        attempts.push(AttemptRecord {
                            instance_id: instance.instance_id.clone(),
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

    /// Resolve the instance that owns a model. Exact pins win over alias
    /// resolution so two instances sharing an alias never shadow each other.
    fn select_instance(
        &self,
        requested: &str,
        resolved: &ResolvedModel,
    ) -> Option<&ProviderInstanceConfig> {
        if let Some(instance) = self
            .instances
            .values()
            .find(|instance| instance.model_id == requested)
        {
            return Some(instance);
        }
        if let Some(instance) = self
            .instances
            .values()
            .find(|instance| instance.model_id == resolved.model.model_id)
        {
            return Some(instance);
        }
        for instance in self.instances.values() {
            if let Ok(instance_model) = self.catalog.resolve(&instance.model_id) {
                if instance_model.model.model_id == resolved.model.model_id {
                    return Some(instance);
                }
            }
        }
        None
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
                        CostEstimate::Known { usd } if usd > cap => {
                            return Err(ProviderError::new(
                                ProviderErrorKind::InvalidRequest,
                                format!(
                                    "estimated request cost {usd:.6} USD exceeds the cap {cap:.6} USD"
                                ),
                            ));
                        }
                        CostEstimate::Known { .. } => {}
                        CostEstimate::Unknown => {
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
    ) -> Result<Option<SecretValue>, ProviderError> {
        let Some(reference) = &instance.credential_ref else {
            return Ok(None);
        };
        match self.secrets.resolve(reference) {
            Ok(value) => Ok(Some(value)),
            Err(SecretError::NotFound(_)) => Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                format!(
                    "credential reference {} could not be resolved",
                    reference.name()
                ),
            )),
            Err(SecretError::Unsupported(_)) => Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "credential backend is unavailable on this platform",
            )),
            Err(SecretError::InvalidReference(_)) => Err(ProviderError::new(
                ProviderErrorKind::Authentication,
                "credential reference is invalid",
            )),
            Err(SecretError::Backend(message)) => Err(ProviderError::new(
                ProviderErrorKind::ProviderInternal,
                format!("credential backend failure: {message}"),
            )),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_attempt(
        &self,
        request: &ModelRequest,
        resolved: &ResolvedModel,
        instance: &ProviderInstanceConfig,
        adapter: Arc<dyn ProviderAdapter>,
        credential: Option<SecretValue>,
        attempt: u32,
        deadline: Instant,
        timeouts: RequestTimeouts,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
        reaper: &mut PermitReaper,
    ) -> Result<ModelResponse, AttemptFailure> {
        let started = Instant::now();
        let mut assembler = StreamAssembler::new(request.request_id.clone(), Arc::clone(&self.ids));
        let adapter_request = AdapterRequest {
            request_id: request.request_id.clone(),
            provider_instance_id: instance.instance_id.clone(),
            endpoint: instance.endpoint.clone(),
            protocol: instance.protocol,
            model_id: resolved.model.model_id.clone(),
            provider_model_id: resolved.model.provider_model_id.clone(),
            messages: request.messages.clone(),
            tools: request.tools.clone(),
            structured_output: request.structured_output.clone(),
            generation: request.generation.clone(),
            provider_options: request.provider_options.clone(),
            timeouts,
            attempt,
        };

        let (tx, rx) = sync_channel::<ModelStreamEvent>(self.buffer_events);
        let worker_cancel = CancelToken::new();
        let worker_cancel_clone = worker_cancel.clone();
        let handle = std::thread::Builder::new()
            .name("wind-provider-stream".to_string())
            .spawn(move || {
                let mut sink = ChannelSink {
                    tx,
                    cancel: worker_cancel_clone.clone(),
                };
                let result = adapter.stream(
                    &adapter_request,
                    credential.as_ref(),
                    &mut sink,
                    &worker_cancel_clone,
                );
                if let Err(error) = &result {
                    if error.kind != ProviderErrorKind::Cancelled
                        && !worker_cancel_clone.is_cancelled()
                    {
                        sink.send_terminal_error(error.clone());
                    }
                }
                result
            })
            .map_err(|error| AttemptFailure {
                error: ProviderError::new(
                    ProviderErrorKind::ProviderInternal,
                    format!("cannot spawn provider worker: {error}"),
                ),
                committed: false,
                commitment_reason: None,
                elapsed_ms: 0,
            })?;

        let first_token_timeout =
            Duration::from_millis(timeouts.first_token_timeout_ms.unwrap_or(30_000));
        let idle_timeout = Duration::from_millis(timeouts.idle_timeout_ms.unwrap_or(60_000));
        let mut saw_activity = false;
        let mut last_activity = Instant::now();
        let mut consumer_stopped = false;
        let mut timeout_hit = false;
        let mut terminal_error: Option<ProviderError> = None;
        let mut first_token_recorded = false;
        // True once the consumer already received a canonical Error event for
        // this attempt (the adapter can emit one itself); a terminal failure
        // must not be surfaced twice.
        let mut consumer_saw_error = false;

        loop {
            if cancel.is_cancelled() {
                consumer_stopped = true;
                break;
            }
            if Instant::now() >= deadline {
                timeout_hit = true;
                break;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let wait = remaining.min(Duration::from_millis(50));
            match rx.recv_timeout(wait) {
                Ok(event) => {
                    last_activity = Instant::now();
                    saw_activity = true;
                    match assembler.observe(event) {
                        Ok(forwarded) => {
                            for event in forwarded {
                                if !first_token_recorded
                                    && matches!(
                                        event,
                                        ModelStreamEvent::TextDelta { .. }
                                            | ModelStreamEvent::ToolCallStarted { .. }
                                    )
                                {
                                    first_token_recorded = true;
                                    self.metrics
                                        .observe_first_token(started.elapsed().as_millis() as u64);
                                }
                                match consumer.on_event(&event) {
                                    Ok(ConsumeOutcome::Continue) => {}
                                    Ok(ConsumeOutcome::Stop) => {
                                        consumer_stopped = true;
                                        break;
                                    }
                                    Err(error) => {
                                        terminal_error = Some(error);
                                        break;
                                    }
                                }
                            }
                        }
                        Err(error) => terminal_error = Some(error),
                    }
                    if consumer_stopped || terminal_error.is_some() {
                        break;
                    }
                    if let Some(error) = assembler.saw_error() {
                        terminal_error = Some(error.clone());
                        consumer_saw_error = true;
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if !saw_activity && last_activity.elapsed() >= first_token_timeout {
                        timeout_hit = true;
                        break;
                    }
                    if saw_activity && last_activity.elapsed() >= idle_timeout {
                        timeout_hit = true;
                        break;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        // Abort the transport and release the worker; never hold it open.
        worker_cancel.cancel();
        drop(rx);
        let mut worker_result: Option<Result<(), ProviderError>> = None;
        let join_deadline = Instant::now() + Duration::from_millis(1_000);
        while !handle.is_finished() && Instant::now() < join_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        if handle.is_finished() {
            worker_result = handle.join().ok();
        } else {
            tracing::warn!(
                component = "wind-model-gateway",
                event = "provider.worker_detached",
                request_id = %request.request_id,
                "provider worker did not stop within the grace window; the concurrency permit is retained until it terminates"
            );
            // The worker ignored cancellation past the grace window. Hand it
            // to the reaper so the concurrency slot is only returned once the
            // worker actually terminates; otherwise repeated requests could
            // accumulate live workers beyond `max_concurrent_requests`.
            reaper.detach(handle);
        }

        let committed = assembler.committed();
        let commitment_reason = assembler.commitment_reason();
        let elapsed_ms = started.elapsed().as_millis() as u64;
        self.metrics.observe_stream_duration(elapsed_ms);

        let error: Option<ProviderError> = if consumer_stopped {
            Some(ProviderError::cancelled())
        } else if timeout_hit {
            Some(ProviderError::new(
                ProviderErrorKind::Timeout,
                "model request timeout expired",
            ))
        } else if let Some(error) = terminal_error {
            Some(error)
        } else if let Some(Err(error)) = &worker_result {
            if error.kind == ProviderErrorKind::Cancelled {
                if cancel.is_cancelled() {
                    Some(ProviderError::cancelled())
                } else {
                    Some(ProviderError::new(
                        ProviderErrorKind::StreamInterrupted,
                        "provider stream was aborted before completion",
                    ))
                }
            } else {
                Some(error.clone())
            }
        } else if assembler.saw_completed() {
            None
        } else {
            Some(ProviderError::new(
                ProviderErrorKind::StreamInterrupted,
                "provider stream ended without a completion marker",
            ))
        };

        match error {
            None => assembler.build_response().map_err(|error| AttemptFailure {
                error,
                committed,
                commitment_reason,
                elapsed_ms,
            }),
            Some(error) => {
                if !consumer_stopped && committed && !consumer_saw_error {
                    // After commitment the stream cannot be retried or
                    // stitched, so the consumer learns about the terminal
                    // failure exactly once here. Uncommitted failures are
                    // either retried or surfaced once by `stream_inner`.
                    let _ = consumer.on_event(&ModelStreamEvent::Error {
                        error: error.clone(),
                    });
                }
                Err(AttemptFailure {
                    error,
                    committed,
                    commitment_reason,
                    elapsed_ms,
                })
            }
        }
    }
}

/// Bounded adapter -> gateway channel. `try_send` with a short retry loop gives
/// explicit backpressure without blocking cancellation.
struct ChannelSink {
    tx: SyncSender<ModelStreamEvent>,
    cancel: CancelToken,
}

impl ChannelSink {
    fn send(&self, event: ModelStreamEvent) -> SinkOutcome {
        loop {
            if self.cancel.is_cancelled() {
                return SinkOutcome::Stop;
            }
            match self.tx.try_send(event.clone()) {
                Ok(()) => return SinkOutcome::Continue,
                Err(TrySendError::Full(_)) => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(TrySendError::Disconnected(_)) => return SinkOutcome::Stop,
            }
        }
    }

    fn send_terminal_error(&self, error: ProviderError) {
        let event = ModelStreamEvent::Error { error };
        loop {
            match self.tx.try_send(event.clone()) {
                Ok(()) => return,
                Err(TrySendError::Full(_)) => std::thread::sleep(Duration::from_millis(2)),
                Err(TrySendError::Disconnected(_)) => return,
            }
        }
    }
}

impl StreamSink for ChannelSink {
    fn emit(&mut self, event: ModelStreamEvent) -> Result<SinkOutcome, ProviderError> {
        Ok(self.send(event))
    }
}

/// Retains the concurrency permit until every detached provider worker has
/// actually terminated. Without this, a worker that ignores cancellation past
/// the join grace window would release its slot while still running, letting
/// repeated requests accumulate live provider workers beyond
/// `max_concurrent_requests`.
struct PermitReaper {
    permit: Option<Permit>,
    workers: Vec<JoinHandle<Result<(), ProviderError>>>,
}

impl PermitReaper {
    fn new(permit: Permit) -> Self {
        Self {
            permit: Some(permit),
            workers: Vec::new(),
        }
    }

    fn detach(&mut self, worker: JoinHandle<Result<(), ProviderError>>) {
        self.workers.push(worker);
    }
}

impl Drop for PermitReaper {
    fn drop(&mut self) {
        if self.workers.is_empty() {
            return;
        }
        let permit = self.permit.take();
        let workers = std::mem::take(&mut self.workers);
        let spawned = std::thread::Builder::new()
            .name("wind-provider-reaper".to_string())
            .spawn(move || {
                for worker in workers {
                    let _ = worker.join();
                }
                drop(permit);
            });
        if let Err(error) = spawned {
            // Spawn failure is effectively resource exhaustion; log loudly.
            // The permit is dropped with the failed closure, the only path
            // where the slot can be returned before the worker terminated.
            tracing::error!(
                component = "wind-model-gateway",
                event = "provider.reaper_spawn_failed",
                error = %error,
                "cannot spawn provider worker reaper; concurrency slot may be released early"
            );
        }
    }
}

/// Provider options carry a protocol discriminator and may only be passed to an
/// instance speaking the same protocol. This gate applies to the primary and to
/// every fallback candidate (never forward another protocol's options).
fn provider_options_protocol(
    options: Option<&ProviderOptions>,
    instance: &ProviderInstanceConfig,
) -> Result<(), ProviderError> {
    let Some(options) = options else {
        return Ok(());
    };
    match ProviderProtocol::from_str(&options.protocol) {
        Some(protocol) if protocol == instance.protocol => Ok(()),
        _ => Err(ProviderError::new(
            ProviderErrorKind::InvalidRequest,
            format!(
                "provider options protocol {:?} does not match instance {} protocol {:?}",
                options.protocol,
                instance.instance_id,
                instance.protocol.as_str()
            ),
        )),
    }
}

fn effective_timeouts(
    request: &ModelRequest,
    instance: &ProviderInstanceConfig,
) -> RequestTimeouts {
    RequestTimeouts {
        connect_timeout_ms: request
            .timeouts
            .connect_timeout_ms
            .or(instance.timeouts.connect_timeout_ms),
        first_token_timeout_ms: request
            .timeouts
            .first_token_timeout_ms
            .or(instance.timeouts.first_token_timeout_ms),
        idle_timeout_ms: request
            .timeouts
            .idle_timeout_ms
            .or(instance.timeouts.idle_timeout_ms),
        overall_timeout_ms: request
            .timeouts
            .overall_timeout_ms
            .or(instance.timeouts.overall_timeout_ms),
    }
}

fn backoff_sleep(retry: crate::config::RetryPolicy, attempt: u32, cancel: &CancelToken) {
    let exponent = attempt.saturating_sub(1).min(10);
    let delay = retry
        .base_backoff_ms
        .saturating_mul(1u64 << exponent)
        .min(retry.max_backoff_ms);
    let mut remaining = delay;
    while remaining > 0 {
        if cancel.is_cancelled() {
            return;
        }
        let slice = remaining.min(10);
        std::thread::sleep(Duration::from_millis(slice));
        remaining -= slice;
    }
}
