//! The model step: one logical model request inside a turn.
//!
//! Persistence rules (G03 §49): short transactions only. TX1 persists the
//! request, a second short transaction marks it dispatched, the network call
//! happens outside any transaction, and the final result commit lives in
//! [`super::response_commit`] / [`super::failure_commit`].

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
use wind_kernel::{CorrelationId, SessionId, TurnId};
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
}

/// Result of the out-of-transaction model call.
pub(crate) struct ModelStream {
    pub(crate) result: Result<ModelOutcome, ModelError>,
    pub(crate) partial_text: String,
}

impl AgentRuntime {
    pub(crate) fn plan_model_step(
        &self,
        context: &TurnStepContext,
        turn_id: &TurnId,
        tool_schemas: &[ToolSchema],
        correlation_id: &CorrelationId,
        coding_step: bool,
        timeouts: Option<RequestTimeouts>,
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
        };
        let result = self.model.stream(&plan.request, &mut run_consumer, &token);
        ModelStream {
            result,
            partial_text: run_consumer.text,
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

/// Wraps the caller's consumer to accumulate partial text.
struct RunConsumer<'a> {
    sink: &'a mut dyn ModelStreamConsumer,
    text: String,
}

impl ModelStreamConsumer for RunConsumer<'_> {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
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
