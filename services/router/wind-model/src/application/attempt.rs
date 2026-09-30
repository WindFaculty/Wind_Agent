//! One physical provider attempt: worker thread, bounded bridge channel,
//! timeout enforcement and permit retention. Split from the gateway service
//! at P05 without behavior changes.

use super::error::FailurePhase;
use super::timeout_gate::TimeoutGate;
use super::worker_support::{ChannelSink, PermitReaper};
use super::ModelGatewayService;
use crate::domain::{
    CancelToken, CommitmentReason, CredentialMaterial, ModelRequest, ModelResponse,
    ModelStreamEvent, ProviderError, ProviderErrorKind, RequestTimeouts,
};
use crate::ports::{AdapterRequest, ProviderPort};
use crate::streaming::StreamAssembler;
use std::sync::mpsc::{sync_channel, RecvTimeoutError};
use std::sync::Arc;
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

/// How often the cancel bridge re-checks whether the attempt is over.
///
/// This is a *lifetime* bound for the bridge thread, not a latency one: the
/// bridge returns the moment the caller's token fires, because
/// `CancelToken::wait_timeout` is condvar-backed and wakes on the signal. All
/// this decides is how long a bridge whose request already finished lingers
/// before it notices `worker_cancel` was set at the end of `run_attempt`.
const CANCEL_BRIDGE_POLL: Duration = Duration::from_millis(50);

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

        // P2.1c: the caller's cancel has to reach the *provider*, not only the
        // loop below.
        //
        // The loop wakes at least every 50 ms (`wait = remaining.min(50ms)`
        // feeding `recv_timeout`) and only reads the flag at the top of each
        // pass, so a cancel is seen within one slice — but the provider keeps
        // streaming for that whole slice. `runtime/wind-runtime/tests/
        // p04_cancel_unwind.rs` put numbers on it: a cross-thread cancel took
        // 67 ms at p50, and the 50 ms cap is most of that. A provider that *is*
        // told to stop stops in 10–20 ms — `providers/scripted.rs` polls its
        // token every 10 ms a slice, `providers/openrouter.rs` every 20 ms — and
        // providers already honour that token, because `worker_cancel` is what
        // sets when the loop ends for any other reason. All that was missing was
        // something to set it when the *caller* cancels.
        //
        // The diagnosis above is measured, not assumed. With this bridge in
        // place, n=20 per arm on the same machine and the same `slow` scenario:
        // `cross_thread` p50 67.25 ms -> 10.87 ms, `hot_thread` 68.10 ms ->
        // 10.89 ms, worst observed 80.05 ms -> 15.89 ms. The ~56 ms that
        // disappeared is one 50 ms slice, which is what the comment claimed
        // would go; had the slice not been the cost, the bridge would have
        // changed nothing. Both arms now sit on the `in_flight` floor
        // (11.54 ms p50), so the poll is no longer on the cancel path at all
        // and `CANCEL_BRIDGE_POLL` is now only a liveness bound on this thread.
        //
        // The shape is the one Codex uses: the interrupt propagates down to
        // whatever is actually blocked, and the parent's timed wait degrades to
        // a backstop for a provider that ignores its token rather than being the
        // mechanism.
        //
        // Two properties this must not change, and does not:
        //
        // * The bridge holds no sender, so `RecvTimeoutError::Disconnected` at
        //   the bottom of the loop still means exactly what it meant before —
        //   the provider's own stream ended. The wake is the channel closing,
        //   which was already the signal.
        // * No event is sent. A provider returning `Err(Cancelled)` still sends
        //   no terminal event (see the `Err(error)` arm of the worker closure
        //   above), so the "exactly one terminal event" contract pinned by
        //   `tests/stream_invariants.rs` is untouched.
        //
        // Two lifetime facts, both load-bearing:
        //
        // * Spawned *after* the worker on purpose. The bridge's only exit
        //   condition is `worker.is_cancelled()`, and the spawn above is the
        //   last `?` before the loop — so there is no path that returns from
        //   `run_attempt` with the bridge still running and `worker_cancel`
        //   never set. Put the spawn before it and a failed worker spawn leaks
        //   the bridge for the life of the process.
        // * The handle is intentionally not joined. `worker_cancel` is set on
        //   every exit path, so the bridge is gone within one
        //   `CANCEL_BRIDGE_POLL`; joining it would put that poll on the unwind
        //   path of every request, in order to reclaim a thread that is already
        //   on its way out.
        let _cancel_bridge = {
            let caller = cancel.clone();
            let worker = worker_cancel.clone();
            std::thread::Builder::new()
                .name("wind-cancel-bridge".to_string())
                .spawn(move || {
                    while !worker.is_cancelled() {
                        if caller.wait_timeout(CANCEL_BRIDGE_POLL) {
                            worker.cancel();
                            return;
                        }
                    }
                })
                .map_err(|error| AttemptFailure {
                    error: ProviderError::new(
                        ProviderErrorKind::ProviderInternal,
                        format!("cannot spawn cancel bridge: {error}"),
                    ),
                    committed: false,
                    commitment_reason: None,
                    elapsed_ms: 0,
                    phase: FailurePhase::NotDispatched,
                })?
        };

        let first_token_timeout =
            Duration::from_millis(timeouts.first_token_timeout_ms.unwrap_or(30_000));
        let idle_timeout = Duration::from_millis(timeouts.idle_timeout_ms.unwrap_or(60_000));
        let mut last_activity = Instant::now();
        let mut consumer_stopped = false;
        let mut timeout_hit: Option<TimeoutGate> = None;
        let mut terminal_error: Option<ProviderError> = None;
        let mut first_token_recorded = false;

        loop {
            if cancel.is_cancelled() {
                consumer_stopped = true;
                break;
            }
            if Instant::now() >= deadline {
                timeout_hit = Some(TimeoutGate::OverallDeadline);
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
                    // First token means something the user can see — text or a
                    // tool call — so this gate reads `saw_visible_output`, not
                    // `saw_activity`. Reasoning is billed and forwarded, but a
                    // model that thinks for five minutes before its first token
                    // has not produced one; armed off `saw_activity` (which
                    // reasoning sets on the first delta) this branch was dead
                    // code for every reasoning model, and the only way to bound
                    // them was to shrink `overall_timeout_ms`, killing healthy
                    // streams too. `Started` is excluded from both flags, so a
                    // provider that accepted the request and went silent still
                    // dies here rather than waiting out the idle budget.
                    if !assembler.saw_visible_output()
                        && last_activity.elapsed() >= first_token_timeout
                    {
                        timeout_hit = Some(TimeoutGate::FirstToken);
                        break;
                    }
                    // Idle keeps the looser notion on purpose: reasoning counts
                    // as activity, so a model that is visibly working through a
                    // long silent stretch is never killed here. Switching this
                    // branch to `saw_visible_output` too would reintroduce the
                    // original bug for any model that thinks longer than the
                    // idle budget.
                    if assembler.saw_activity() && last_activity.elapsed() >= idle_timeout {
                        timeout_hit = Some(TimeoutGate::Idle);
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
        } else if let Some(gate) = timeout_hit {
            // A deadline that fires after minutes of streamed reasoning is not
            // free: the provider billed those tokens. Dropping them on the
            // floor made a run's cost invisible to accounting, so a request
            // could burn 362 s and leave no usage row behind. `details_safe`
            // carries the partial usage up; the agent persists it. Which of
            // the three timeouts fired rides along in the message, because the
            // kind is `Timeout` either way.
            Some(
                ProviderError::new(ProviderErrorKind::Timeout, gate.message())
                    .with_details(partial_usage_details(&assembler, elapsed_ms, gate)),
            )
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

/// Whatever usage the stream had accumulated when it died, packaged for the
/// error's `details_safe`.
///
/// An attempt that runs to its deadline after streaming reasoning has already
/// been billed for those tokens. Without this, the caller sees a timeout and no
/// cost, and a turn can burn its whole budget with nothing in `model_usage` to
/// show for it — the failure looked free.
///
/// The usage is serialized exactly as the assembler holds it, all-null fields
/// included. A caller that wants "the provider reported nothing" can read
/// `is_empty` on the parsed value; collapsing that into an absent block here
/// would make it indistinguishable from an error that carried no usage at all.
///
/// `gate` is recorded as its own field, not only inside the message: a
/// classifier reading structured details should never have to substring-match
/// prose to learn which timeout fired.
fn partial_usage_details(
    assembler: &StreamAssembler,
    elapsed_ms: u64,
    gate: TimeoutGate,
) -> serde_json::Value {
    let usage = assembler.usage();
    let mut details = serde_json::Map::new();
    details.insert(
        "partial_usage".to_string(),
        serde_json::to_value(usage).unwrap_or(serde_json::Value::Null),
    );
    details.insert("elapsed_ms".to_string(), serde_json::json!(elapsed_ms));
    details.insert("timeout_gate".to_string(), serde_json::json!(gate.as_str()));
    details.insert(
        "saw_visible_output".to_string(),
        serde_json::json!(assembler.saw_visible_output()),
    );
    serde_json::Value::Object(details)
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
