//! The model step: one logical model request inside a turn.
//!
//! Persistence rules (G03 §49): short transactions only. TX1 persists the
//! request, a second short transaction marks it dispatched, the network call
//! happens outside any transaction, and the final result commit lives in
//! [`super::response_commit`] / [`super::failure_commit`].

use crate::cancellation::in_flight::InFlightCancelWatch;
use crate::cancellation::registry::{ActiveTurn, CancelRegistration};
use crate::error::AgentError;
use crate::events::{payload, EventPointer, EventSpec};
use crate::execution::execution_context::TurnStepContext;
use crate::facade::AgentRuntime;
use crate::ports::model_port::{ConsumeOutcome, ModelError, ModelOutcome, ModelStreamConsumer};
use crate::ports::turn_repository::{
    DispatchModelStepRequest, NewModelRequest, StartModelStepRequest,
};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use wind_kernel::{Clock, CorrelationId, SessionId, Timestamp, TurnId};
use wind_model::domain::{
    CancelToken, GenerationOptions, ModelCapability, ModelRequest, ModelStreamEvent, ProviderError,
    RequestTimeouts, TokenBudget, ToolSchema,
};

/// Everything a model step needs after the context was built.
pub(crate) struct ModelStepPlan {
    pub(crate) request_id: String,
    pub(crate) request: ModelRequest,
    pub(crate) turn_id: TurnId,
    pub(crate) session_id: SessionId,
    pub(crate) correlation: CorrelationId,
    pub(crate) assigned_ordinal: u64,
    pub(crate) model_id: String,
    pub(crate) provider: String,
    pub(crate) provider_model_id: String,
    pub(crate) instance_id: String,
    pub(crate) strategy: String,
    pub(crate) estimated_input_tokens: u64,
    pub(crate) coding_step: bool,
    /// Runner that owns this step's turn lease (P01).
    pub(crate) lease_owner: String,
}

/// Result of the out-of-transaction model call.
pub(crate) struct ModelStream {
    pub(crate) result: Result<ModelOutcome, ModelError>,
    pub(crate) partial_text: String,
    /// When the request first streamed visible output, if it ever did. `None`
    /// for a request that died before any user-facing token, which is the
    /// signal P40 needed and could not get.
    pub(crate) first_token_at: Option<Timestamp>,
    /// Wall time from entering the provider to that first visible token.
    /// Measured here rather than derived from a timestamp difference because
    /// the two stamps come from different clocks: `started_at` is taken before
    /// TX2 and the stream, and the transport is the only thing in between.
    pub(crate) time_to_first_token: Option<Duration>,
}

impl AgentRuntime {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn plan_model_step(
        &self,
        context: &TurnStepContext,
        turn_id: &TurnId,
        tool_schemas: &[ToolSchema],
        correlation_id: &CorrelationId,
        coding_step: bool,
        timeouts: Option<RequestTimeouts>,
        lease_owner: &str,
    ) -> Result<ModelStepPlan, AgentError> {
        let request_id = self.next_request_id();
        let mut capabilities = vec![ModelCapability::Text, ModelCapability::Streaming];
        if !tool_schemas.is_empty() {
            capabilities.push(ModelCapability::Tools);
        }
        let model_request = ModelRequest {
            request_id: request_id.clone(),
            session_id: context.turn.session_id.clone(),
            turn_id: turn_id.clone(),
            model: self.config.model_id.clone(),
            required_capabilities: capabilities,
            messages: context.built.messages.clone(),
            tools: tool_schemas.to_vec(),
            structured_output: None,
            generation: GenerationOptions {
                max_output_tokens: if self.config.reserved_output_tokens > 0 {
                    Some(self.config.reserved_output_tokens as u32)
                } else {
                    None
                },
                ..GenerationOptions::default()
            },
            provider_options: None,
            // Phase C: the coding loop supplies a deadline derived from the
            // turn's remaining budget; without it the configured timeouts
            // stand.
            timeouts: timeouts.unwrap_or(self.config.timeouts),
            token_budget: TokenBudget {
                max_input_tokens: Some(context.built.estimated_input_tokens),
                max_output_tokens: None,
                max_total_tokens: None,
            },
            correlation_id: correlation_id.as_str().to_string(),
        };
        let assigned_ordinal = self.next_message_ordinal(turn_id)?;
        let strategy = self.config.strategy.as_str().to_string();
        let model_id = context.resolved.model_id.clone();
        let provider = context.resolved.provider_id.clone();
        let provider_model_id = context.resolved.provider_model_id.clone();
        let instance_id = self
            .model
            .instance_id_for_model(&model_id)
            .unwrap_or_else(|| "unconfigured".to_string());
        Ok(ModelStepPlan {
            request_id,
            request: model_request,
            turn_id: turn_id.clone(),
            session_id: context.turn.session_id.clone(),
            correlation: correlation_id.clone(),
            assigned_ordinal,
            model_id,
            provider,
            provider_model_id,
            instance_id,
            strategy,
            estimated_input_tokens: context.built.estimated_input_tokens,
            coding_step,
            lease_owner: lease_owner.to_string(),
        })
    }

    /// TX1: request persisted (REQUESTED) + turn RUNNING/WAITING_MODEL.
    pub(crate) fn start_model_step(
        &self,
        plan: &ModelStepPlan,
    ) -> Result<Vec<EventPointer>, AgentError> {
        let request = StartModelStepRequest {
            turn_id: plan.turn_id.clone(),
            session_id: plan.session_id.clone(),
            lease_owner: plan.lease_owner.clone(),
            request: NewModelRequest {
                request_id: plan.request_id.clone(),
                session_id: plan.session_id.clone(),
                turn_id: plan.turn_id.clone(),
                provider_instance: plan.instance_id.clone(),
                provider: plan.provider.clone(),
                model_id: plan.model_id.clone(),
                provider_model_id: plan.provider_model_id.clone(),
                strategy: plan.strategy.clone(),
                correlation_id: plan.correlation.clone(),
                requested_at: self.clock.now(),
            },
            event: EventSpec::new(
                "model.request.started",
                payload([
                    ("request_id", json!(plan.request_id.as_str())),
                    ("model_id", json!(plan.model_id)),
                    ("provider", json!(plan.provider)),
                    ("provider_instance", json!(plan.instance_id)),
                    ("strategy", json!(plan.strategy)),
                    ("estimated_input_tokens", json!(plan.estimated_input_tokens)),
                ]),
            ),
        };
        let result = self.repository.start_model_step(request)?;
        if !result.started {
            // A live foreign lease is a different event from a terminal turn:
            // the caller must stop this run without finalizing the turn (P01),
            // and it needs the owner's name to say who has it.
            if let Some(owner) = result.leased_by {
                return Err(AgentError::TurnLeased {
                    turn_id: plan.turn_id.to_string(),
                    owner,
                });
            }
            return Err(AgentError::TurnNotRunnable {
                turn_id: plan.turn_id.to_string(),
                state: "TERMINAL".to_string(),
            });
        }
        Ok(result.events)
    }

    /// TX2: mark dispatched before transport. A false result means the request
    /// reached a terminal state (for example a durable cancel) between TX1 and
    /// TX2; the provider must not be called.
    pub(crate) fn dispatch_model_step(
        &self,
        plan: &ModelStepPlan,
        report_events: &mut Vec<EventPointer>,
    ) -> Result<(), AgentError> {
        let result = self
            .repository
            .dispatch_model_step(DispatchModelStepRequest {
                request_id: plan.request_id.clone(),
                session_id: plan.session_id.clone(),
                correlation_id: plan.correlation.clone(),
                event: EventSpec::new(
                    "model.request.dispatched",
                    payload([("request_id", json!(plan.request_id.as_str()))]),
                ),
            })?;
        if let Some(pointer) = result.event {
            report_events.push(pointer);
        }
        if !result.dispatched {
            return Err(AgentError::TurnNotRunnable {
                turn_id: plan.turn_id.to_string(),
                state: "TERMINAL".to_string(),
            });
        }
        Ok(())
    }

    /// Execute the model port outside any transaction, with the turn
    /// registered for in-process cancellation.
    pub(crate) fn stream_model_step(
        &self,
        plan: &ModelStepPlan,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> ModelStream {
        let key = plan.turn_id.as_str().to_string();
        let token = cancel.clone();
        if let Ok(mut registry) = self.cancellations.lock() {
            registry.insert(
                key.clone(),
                ActiveTurn {
                    token: token.clone(),
                },
            );
        }
        let _registration = CancelRegistration {
            runtime: self,
            key: key.clone(),
        };
        let mut run_consumer = RunConsumer {
            sink: consumer,
            text: String::new(),
            clock: self.clock.as_ref(),
            opened_at: Instant::now(),
            first_token_at: None,
            time_to_first_token: None,
        };
        // P2.1b: hold the watch for exactly the duration of the network call.
        // The reasoning, the interval, and the limit this does not remove are
        // in `cancellation::in_flight`; do not restate them here.
        //
        // The binding is declared after `_registration` on purpose. Rust drops
        // locals in reverse declaration order, so the watch — and the bounded
        // join in its `Drop` — runs *before* `_registration` releases the
        // registry mutex. Moving this line above `_registration` would hold
        // that lock across the join, which is the difference between a bounded
        // wait and a stall on the cancel path.
        let _durable_cancel_watch =
            InFlightCancelWatch::start(self.repository.clone(), &plan.turn_id, &token);
        let result = self.model.stream(&plan.request, &mut run_consumer, &token);
        ModelStream {
            result,
            partial_text: run_consumer.text,
            time_to_first_token: run_consumer.time_to_first_token,
            first_token_at: run_consumer.first_token_at,
        }
    }

    fn next_request_id(&self) -> String {
        let counter = REQUEST_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        model_request_id(self.clock.now().unix_seconds(), std::process::id(), counter)
    }
}

/// Process-wide monotonic model-request sequence. A runtime re-open inside the
/// same process must continue the sequence, not restart it (P02).
static REQUEST_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// P02: a model request id must stay unique when a runtime restarts inside the
/// same clock second. The process identity separates a restarted counter from
/// the crashed process's durable rows; without it the second insert collides on
/// `model_requests.request_id` and the resumed turn dies on a constraint
/// violation instead of running.
fn model_request_id(unix_seconds: i64, process_id: u32, counter: u64) -> String {
    format!("mreq_{unix_seconds}_{process_id:x}_{counter:x}")
}

/// Wraps the caller's consumer to accumulate partial text and to stamp the
/// moment the request first produced *visible* output.
///
/// The stamp is the measurement G0 asked for, and it is deliberately **not**
/// written from here: `record_first_token` needs a `&WriteTx`, and G03 §49 keeps
/// the network call outside every transaction. Writing per event would also
/// mean one SQLite transaction per stream chunk — the write amplification
/// `wind-router` already pays for. So the agent observes the moment here and the
/// commit transaction persists it.
///
/// "Visible" is text and tool traffic only. Reasoning deltas keep the transport
/// alive but reach no user, and P40's root-cause evidence (`first_token_at=None`
/// — no visible token yet, stream alive) could never be true or false because
/// the column was never written; recording them would only rebuild the same
/// ambiguity under a different name.
struct RunConsumer<'a> {
    sink: &'a mut dyn ModelStreamConsumer,
    text: String,
    clock: &'a dyn Clock,
    opened_at: Instant,
    first_token_at: Option<Timestamp>,
    time_to_first_token: Option<Duration>,
}

impl RunConsumer<'_> {
    /// Stamp the first visible token exactly once, on arrival. Both stamps are
    /// taken here, while the event is in hand; a later read of the clock would
    /// measure the end of the stream instead of its start.
    fn note_first_visible_token(&mut self) {
        if self.first_token_at.is_none() {
            self.first_token_at = Some(self.clock.now());
            self.time_to_first_token = Some(self.opened_at.elapsed());
        }
    }
}

impl ModelStreamConsumer for RunConsumer<'_> {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        match event {
            ModelStreamEvent::TextDelta { text } => {
                self.note_first_visible_token();
                self.text.push_str(text);
            }
            ModelStreamEvent::ToolCallStarted { .. }
            | ModelStreamEvent::ToolCallArgumentsDelta { .. } => {
                self.note_first_visible_token();
            }
            _ => {}
        }
        self.sink.on_event(event)
    }
}

#[cfg(test)]
mod tests {
    use super::model_request_id;

    #[test]
    fn request_ids_stay_unique_across_a_process_restart_in_the_same_second() {
        let crashed = model_request_id(1_800_000_000, 4_096, 0);
        let restarted = model_request_id(1_800_000_000, 8_192, 0);
        assert_ne!(
            crashed, restarted,
            "a restarted process must not reuse an id"
        );
        assert_ne!(
            model_request_id(1_800_000_000, 4_096, 0),
            model_request_id(1_800_000_001, 4_096, 0),
            "a later second must not collide either"
        );
        assert_ne!(
            model_request_id(1_800_000_000, 4_096, 0),
            model_request_id(1_800_000_000, 4_096, 1),
            "the in-process sequence still separates requests"
        );
    }
}
