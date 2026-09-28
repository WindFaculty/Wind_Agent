//! Final commit of a successful model response: state/phase decision, request
//! and usage persistence, transcript message, normalized tool calls and the
//! terminal event for direct turns.

use crate::completion::classifier::{completion_output, unusable_completion_error};
use crate::domain::state::{TurnPhase, TurnState};
use crate::domain::turn_state::TransitionIntent;
use crate::error::AgentError;
use crate::events::{payload, EventPointer, EventSpec};
use crate::execution::execute_turn::{TurnOutcome, TurnRunReport};
use crate::execution::execution_context::TurnStepContext;
use crate::execution::model_step::ModelStepPlan;
use crate::execution::transition::{completion_action, CompletionAction};
use crate::facade::AgentRuntime;
use crate::ports::model_port::ModelOutcome;
use crate::ports::turn_repository::{
    CompleteResponseRequest, ModelToolCall, RequestRoute, TurnMessage, UsageRecord,
};
use serde_json::json;
use std::time::{Duration, Instant};
use wind_kernel::{ErrorCode, RuntimeError, Timestamp, TurnId};
use wind_model::domain::{ContentBlock, ModelResponse, ToolCallStatus};

impl AgentRuntime {
    pub(crate) fn commit_successful_response(
        &self,
        plan: &ModelStepPlan,
        context: &TurnStepContext,
        outcome: ModelOutcome,
        partial_text: String,
        first_token_at: Option<Timestamp>,
        time_to_first_token: Option<Duration>,
        mut report_events: Vec<EventPointer>,
        started: Instant,
    ) -> Result<TurnRunReport, AgentError> {
        let response = outcome.response;
        let committed = response.commitment.is_committed();
        let finish_reason = response.finish_reason.as_str().to_string();
        let output = completion_output(&response);
        let direct_unusable = !plan.coding_step && !output.is_usable();
        let (failure_kind, failure_code, failure_message) =
            unusable_completion_error(output, &finish_reason);
        let failure_message_for_event = failure_message.clone();
        let usage = response.usage.clone().reconciled();
        let attempt_records = outcome.attempts.clone();
        let message_id = format!(
            "msg_{}_{}",
            plan.turn_id.as_str().trim_start_matches(TurnId::PREFIX),
            plan.assigned_ordinal
        );
        let blocks_json = response_blocks_json(&response)?;
        let response_json = serde_json::to_string(&response).map_err(|error| {
            RuntimeError::new(ErrorCode::Internal, error.to_string(), "corr_agent")
        })?;
        let pricing = self.model.pricing(&context.resolved.model_id);
        let pricing_source = pricing.as_ref().map(|pricing| pricing.source.clone());
        let pricing_version = pricing.as_ref().and_then(|pricing| pricing.version.clone());
        let tool_calls = response.tool_calls.clone();
        let recorded_at = self.clock.now();
        let usage_row = UsageRecord {
            request_id: plan.request_id.clone(),
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            cache_read_tokens: usage.cache_read_tokens,
            cache_write_tokens: usage.cache_write_tokens,
            reasoning_tokens: usage.reasoning_tokens,
            total_tokens: usage.total_tokens,
            cost_usd: usage.cost_usd,
            cost_source: usage.cost_source.clone(),
            pricing_source,
            pricing_version,
            recorded_at,
        };
        let action = completion_action(plan.coding_step, !tool_calls.is_empty(), direct_unusable);
        let transition = match action {
            CompletionAction::WaitForTools => {
                TransitionIntent::PhaseIfRunning(TurnPhase::WaitingTool)
            }
            CompletionAction::Verify => TransitionIntent::PhaseIfRunning(TurnPhase::Verifying),
            CompletionAction::FailUnusable => TransitionIntent::Finish(TurnState::Failed),
            CompletionAction::Complete => TransitionIntent::Finish(TurnState::Completed),
        };
        let mut tool_call_events = Vec::with_capacity(tool_calls.len());
        for call in &tool_calls {
            tool_call_events.push(EventSpec::new(
                "tool.call.normalized",
                payload([
                    ("call_id", json!(call.call_id.as_str())),
                    ("tool_name", json!(call.tool_name)),
                    ("request_id", json!(plan.request_id.as_str())),
                    ("status", json!(tool_call_status(call.status))),
                ]),
            ));
        }
        let response_event = EventSpec::new(
            "model.response.completed",
            payload([
                ("request_id", json!(plan.request_id.as_str())),
                ("finish_reason", json!(finish_reason)),
                ("committed", json!(committed)),
                ("usage_complete", json!(usage_row.total_tokens.is_some())),
                // G0: this event was the only terminal signal a successful
                // request emitted, and it carried no duration — so a completed
                // request's latency had nowhere to live and the gateway cap was
                // set from a single TTFT number instead of a distribution.
                ("elapsed_ms", json!(started.elapsed().as_millis() as u64)),
                (
                    "ttft_ms",
                    json!(time_to_first_token.map(|d| d.as_millis() as u64)),
                ),
                // `model_requests.attempt` is structurally always 1: the loop
                // opens a new request per model step. The gateway's own retries
                // are invisible in that column, so the per-attempt record has
                // to reach the event stream or a run that retried four times
                // looks exactly like one that did not.
                ("attempts", json!(attempt_records.len())),
                (
                    "attempt_details",
                    json!(attempt_records
                        .iter()
                        .map(|attempt| json!({
                            "attempt": attempt.attempt,
                            "instance_id": attempt.instance_id,
                            "model_id": attempt.model_id,
                            "fallback": attempt.fallback,
                            "committed": attempt.committed,
                            "elapsed_ms": attempt.elapsed_ms,
                        }))
                        .collect::<Vec<_>>()),
                ),
            ]),
        );
        let terminal_event = match action {
            // A durable `turn.completed` is only emitted for a direct turn
            // with a usable answer. Coding turns emit theirs from the
            // verification finalizer, and an unusable direct answer emits
            // `turn.failed` instead.
            CompletionAction::FailUnusable => Some(EventSpec::new(
                "turn.failed",
                payload([
                    ("turn_id", json!(plan.turn_id.as_str())),
                    ("request_id", json!(plan.request_id.as_str())),
                    ("error_kind", json!(failure_kind)),
                    ("error_code", json!(failure_code)),
                    ("message", json!(failure_message_for_event)),
                ]),
            )),
            CompletionAction::Complete => Some(EventSpec::new(
                "turn.completed",
                payload([
                    ("turn_id", json!(plan.turn_id.as_str())),
                    ("request_id", json!(plan.request_id.as_str())),
                    ("finish_reason", json!(finish_reason)),
                ]),
            )),
            CompletionAction::WaitForTools | CompletionAction::Verify => None,
        };
        let request = CompleteResponseRequest {
            turn_id: plan.turn_id.clone(),
            session_id: plan.session_id.clone(),
            correlation_id: plan.correlation.clone(),
            transition,
            request_id: plan.request_id.clone(),
            committed,
            route: RequestRoute {
                instance_id: outcome.instance_id.clone(),
                provider: response.provider.provider.clone(),
                model_id: response.provider.model_id.clone(),
                provider_model_id: response.provider.provider_model_id.clone(),
            },
            finish_reason: finish_reason.clone(),
            first_token_at,
            response_json,
            usage: usage_row,
            assistant_message: TurnMessage {
                message_id: message_id.clone(),
                session_id: plan.session_id.clone(),
                turn_id: plan.turn_id.clone(),
                ordinal: plan.assigned_ordinal,
                role: "assistant".to_string(),
                blocks_json,
                partial: false,
                created_at: recorded_at,
            },
            tool_calls: tool_calls
                .iter()
                .map(|call| ModelToolCall {
                    call_id: call.call_id.as_str().to_string(),
                    request_id: plan.request_id.clone(),
                    turn_id: plan.turn_id.clone(),
                    provider_call_id: call.provider_call_id.clone(),
                    tool_name: call.tool_name.clone(),
                    arguments_json: serde_json::to_string(&call.arguments).unwrap_or_default(),
                    status: tool_call_status(call.status),
                    created_at: recorded_at,
                })
                .collect(),
            tool_call_events,
            response_event,
            terminal_event,
        };
        let commit = self.repository.complete_response(request)?;
        report_events.extend(commit.events);
        self.events.publish(&report_events);
        let outcome = if direct_unusable {
            TurnOutcome::Failed {
                request_id: plan.request_id.clone(),
                error_kind: failure_kind.to_string(),
                error_code: failure_code.to_string(),
                message_safe: failure_message.to_string(),
                partial_text: partial_text.clone(),
                committed,
                elapsed_ms: started.elapsed().as_millis() as u64,
            }
        } else {
            TurnOutcome::Completed {
                request_id: plan.request_id.clone(),
                message_id,
                finish_reason,
                committed,
                output,
            }
        };
        Ok(TurnRunReport {
            turn_id: plan.turn_id.clone(),
            outcome,
            usage,
            model_id: plan.model_id.clone(),
            provider: plan.provider.clone(),
            instance_id: plan.instance_id.clone(),
            attempts: attempt_records,
            events: report_events,
            estimated_input_tokens: context.built.estimated_input_tokens,
            dropped_history: context.built.dropped_history,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }
}

/// Serialize the assistant transcript blocks from a model response.
fn response_blocks_json(response: &ModelResponse) -> Result<String, AgentError> {
    let mut blocks = Vec::new();
    if !response.reasoning.is_empty() {
        blocks.push(ContentBlock::Reasoning {
            text: response.reasoning.clone(),
        });
    }
    if !response.text.is_empty() {
        blocks.push(ContentBlock::Text {
            text: response.text.clone(),
        });
    }
    for call in &response.tool_calls {
        blocks.push(ContentBlock::ToolCall {
            provider_call_id: call.provider_call_id.clone(),
            tool_name: call.tool_name.clone(),
            arguments: call.arguments.clone(),
        });
    }
    serde_json::to_string(&blocks).map_err(|error| {
        RuntimeError::new(ErrorCode::Internal, error.to_string(), "corr_agent").into()
    })
}

fn tool_call_status(status: ToolCallStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "invalid".to_string())
}
