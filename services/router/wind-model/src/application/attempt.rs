//! One physical provider attempt: worker thread, bounded bridge channel,
//! timeout enforcement and permit retention. Split from the gateway service
//! at P05 without behavior changes.

use super::error::FailurePhase;
use super::limits::Permit;
use super::ModelGatewayService;
use crate::domain::{
    CancelToken, CommitmentReason, CredentialMaterial, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderErrorKind, RequestTimeouts,
};
use crate::ports::{AdapterRequest, ProviderPort, SinkOutcome, StreamSink};
use crate::streaming::StreamAssembler;
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub(crate) struct AttemptFailure {
    pub error: ProviderError,
    pub committed: bool,
    pub commitment_reason: Option<CommitmentReason>,
    pub elapsed_ms: u64,
    /// Where in the stream lifecycle the failure happened (stream-safety
    /// policy input: tool-call emission is terminal).
    pub phase: FailurePhase,
}

impl ModelGatewayService {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn run_attempt(
        &self,
        request: &ModelRequest,
        resolved: &crate::catalog::ResolvedModel,
        instance: &super::config::ProviderInstanceConfig,
        adapter: Arc<dyn ProviderPort>,
        credential: Option<CredentialMaterial>,
        attempt: u32,
        deadline: Instant,
        timeouts: RequestTimeouts,
        consumer: &mut dyn super::GatewayConsumer,
        cancel: &CancelToken,
        reaper: &mut PermitReaper,
    ) -> Result<ModelResponse, AttemptFailure> {
        let started = Instant::now();
        let mut assembler = StreamAssembler::new(request.request_id.clone(), Arc::clone(&self.ids))
            .with_pricing(resolved.model.pricing.clone());
        // Seeds the input side of the usage estimate (Phase 5 §6.3).
        assembler.note_request(request);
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
                phase: FailurePhase::NotDispatched,
            })?;

        let first_token_timeout =
            Duration::from_millis(timeouts.first_token_timeout_ms.unwrap_or(30_000));
        let idle_timeout = Duration::from_millis(timeouts.idle_timeout_ms.unwrap_or(60_000));
        let mut last_activity = Instant::now();
        let mut consumer_stopped = false;
        let mut timeout_hit = false;
        let mut terminal_error: Option<ProviderError> = None;
        let mut first_token_recorded = false;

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
                    match assembler.observe(event) {
                        Ok(forwarded) => {
                            for event in forwarded {
                                if matches!(event, ModelStreamEvent::Error { .. }) {
                                    // The gateway owns terminal error
                                    // surfacing: exactly one Error event per
                                    // logical request, not one per failed
                                    // attempt (retries and fallbacks included).
                                    continue;
                                }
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
                                    Ok(super::ConsumeOutcome::Continue) => {}
                                    Ok(super::ConsumeOutcome::Stop) => {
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
                        break;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    // The assembler owns the notion of activity and excludes
                    // `Started`, so a provider that accepted the request then
                    // went silent dies at the first-token timeout, not the idle one.
                    if !assembler.saw_activity() && last_activity.elapsed() >= first_token_timeout {
                        timeout_hit = true;
                        break;
                    }
                    if assembler.saw_activity() && last_activity.elapsed() >= idle_timeout {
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
                component = "wind-model",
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

        // Stream-safety phase. Ordered from least to most advanced: tool-call
        // emission and visible output are terminal, everything before that may
        // be retried or routed elsewhere.
        let phase = if committed {
            FailurePhase::PartialOutput
        } else if assembler.saw_tool_calls() {
            FailurePhase::ToolCallEmitted
        } else if assembler.saw_visible_output() {
            FailurePhase::PartialOutput
        } else if assembler.saw_activity() {
            FailurePhase::StreamStarted
        } else if assembler.saw_started() {
            FailurePhase::RequestSent
        } else {
            FailurePhase::NotDispatched
        };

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
                phase,
            }),
            Some(error) => {
                if error.kind == ProviderErrorKind::Cancelled {
                    // Cancellation is a clean terminal outcome: surface exactly
                    // one `Cancelled` event (never an Error, never a fabricated
                    // completion). If a `Completed` event was already forwarded
                    // we add nothing, so a race with cancellation still yields
                    // exactly one terminal event.
                    if !assembler.saw_completed() {
                        report_undelivered_terminal(
                            consumer.on_event(&ModelStreamEvent::Cancelled),
                            "cancelled",
                            &request.request_id,
                        );
                    }
                } else if !assembler.saw_completed() && !consumer_stopped && committed {
                    // `!saw_completed()` first, mirroring the Cancelled branch: a
                    // provider may emit `Completed` and *then* fail, and `Completed`
                    // was already delivered as the terminal outcome, so adding
                    // `Error` would hand the consumer two terminal events. The other
                    // two are the pre-existing preconditions for surfacing a
                    // post-commitment failure, which is never retried or stitched.
                    report_undelivered_terminal(
                        consumer.on_event(&ModelStreamEvent::Error {
                            error: error.clone(),
                        }),
                        "error",
                        &request.request_id,
                    );
                }
                Err(AttemptFailure {
                    error,
                    committed,
                    commitment_reason,
                    elapsed_ms,
                    phase,
                })
            }
        }
    }
}

/// A terminal event the consumer refused to accept is not a stream outcome we
/// can recover from, but swallowing it makes a failed delivery (full disk,
/// closed SSE pipe) indistinguishable from a landed request. The attempt still
/// returns its own `AttemptFailure`; the delivery failure only reaches the
/// diagnostic channel, so alerting can see that the consumer never learned the
/// outcome.
fn report_undelivered_terminal(
    result: Result<super::ConsumeOutcome, ProviderError>,
    terminal: &'static str,
    request_id: &str,
) {
    if let Err(error) = result {
        tracing::error!(
            component = "wind-model",
            event = "consumer.terminal_event_undelivered",
            terminal,
            request_id,
            error = %error,
            "consumer rejected the terminal stream event; the request outcome is invisible downstream"
        );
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
            // Same cancel check as `send`: on a full channel the retry loop
            // would otherwise spin for the whole grace window on a worker whose
            // request nobody is waiting for any more.
            if self.cancel.is_cancelled() {
                return;
            }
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
pub(crate) struct PermitReaper {
    permit: Option<Permit>,
    workers: Vec<JoinHandle<Result<(), ProviderError>>>,
}

impl PermitReaper {
    pub(crate) fn new(permit: Permit) -> Self {
        Self {
            permit: Some(permit),
            workers: Vec::new(),
        }
    }

    pub(crate) fn detach(&mut self, worker: JoinHandle<Result<(), ProviderError>>) {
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
                component = "wind-model",
                event = "provider.reaper_spawn_failed",
                error = %error,
                "cannot spawn provider worker reaper; concurrency slot may be released early"
            );
        }
    }
}
