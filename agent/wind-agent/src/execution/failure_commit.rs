//! Final commit of a failed (or cancelled) model stream: the turn transition
//! the agent decided, request outcome and the matching events.
//!
//! Phase A: a request that died before committing anything does not finalize
//! the turn — see [`failure_outcome`]. Only the request-level event is emitted
//! in that case, so an operator reading the log sees a failed request inside a
//! turn that is still running.

use crate::domain::state::TurnState;
use crate::error::AgentError;
use crate::events::{payload, EventPointer, EventSpec};
use crate::execution::execute_turn::{StreamObservation, TurnOutcome, TurnRunReport};
use crate::execution::execution_context::TurnStepContext;
use crate::execution::model_step::ModelStepPlan;
use crate::execution::transition::{failure_outcome, failure_terminal_state};
use crate::facade::AgentRuntime;
use crate::ports::model_port::ModelError;
use crate::ports::turn_repository::{FailOutcome, FailResponseRequest, UsageRecord};
use serde_json::json;
use std::time::Instant;
use wind_kernel::Timestamp;
use wind_model::domain::{ProviderError, Usage};

impl AgentRuntime {
    pub(crate) fn commit_failed_response(
        &self,
        plan: &ModelStepPlan,
        context: &TurnStepContext,
        error: ModelError,
        observation: StreamObservation,
        mut report_events: Vec<EventPointer>,
        started: Instant,
    ) -> Result<TurnRunReport, AgentError> {
        // A failure carries no timing row, so `time_to_first_token` is dropped
        // here rather than threaded through a path that never reports it.
        let StreamObservation {
            partial_text,
            first_token_at,
            ..
        } = observation;
        let outcome_decision = failure_outcome(plan.coding_step, &error);
        let terminal_state = failure_terminal_state(&error);
        let (outcome, terminal_state) = if terminal_state == TurnState::Cancelled {
            (
                TurnOutcome::Cancelled {
                    request_id: plan.request_id.clone(),
                    partial_text: partial_text.clone(),
                    committed: error.committed,
                },
                TurnState::Cancelled,
            )
        } else {
            let runtime = error.to_runtime_error(plan.correlation.as_str());
            (
                TurnOutcome::Failed {
                    request_id: plan.request_id.clone(),
                    error_kind: error.error.kind.as_str().to_string(),
                    error_code: runtime.code.as_str().to_string(),
                    message_safe: runtime.message_safe.clone(),
                    partial_text: partial_text.clone(),
                    committed: error.committed,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                },
                TurnState::Failed,
            )
        };
        let error_kind = error.error.kind.as_str().to_string();
        let error_code = error.error.kind.public_code().as_str().to_string();
        let message_safe = error.error.message_safe.clone();
        let committed = error.committed;
        let attempt_records = error.attempts.clone();
        let cancelled = terminal_state == TurnState::Cancelled;
        let request_event = EventSpec::new(
            if cancelled {
                "model.request.cancelled"
            } else {
                "model.request.failed"
            },
            payload([
                ("request_id", json!(plan.request_id.as_str())),
                ("committed", json!(committed)),
                ("error_kind", json!(error_kind.clone())),
                ("error_code", json!(error_code.clone())),
                // A failure is where the retry question actually lives: this
                // is how many candidates the gateway burned before the request
                // died, and how long each took. `model_requests.attempt` cannot
                // answer it — that column counts model steps, not attempts.
                ("attempts", json!(attempt_records.len())),
                (
                    "attempts_total_ms",
                    json!(attempt_records
                        .iter()
                        .map(|attempt| attempt.elapsed_ms)
                        .sum::<u64>()),
                ),
                ("had_first_token", json!(first_token_at.is_some())),
            ]),
        );
        // A surviving turn has no terminal event: there is no turn to report.
        let turn_event = (outcome_decision != FailOutcome::KeepRunning).then(|| {
            EventSpec::new(
                if cancelled {
                    "turn.cancelled"
                } else {
                    "turn.failed"
                },
                payload([
                    ("turn_id", json!(plan.turn_id.as_str())),
                    ("request_id", json!(plan.request_id.as_str())),
                    ("committed", json!(committed)),
                    ("partial_text", json!(partial_text)),
                ]),
            )
        });
        let commit = self.repository.fail_response(FailResponseRequest {
            turn_id: plan.turn_id.clone(),
            session_id: plan.session_id.clone(),
            correlation_id: plan.correlation.clone(),
            outcome: outcome_decision,
            request_id: plan.request_id.clone(),
            committed,
            first_token_at,
            partial_usage: partial_usage_from_error(
                &error.error,
                &plan.request_id,
                self.clock.now(),
            ),
            error_kind,
            error_code,
            message_safe,
            request_event,
            turn_event,
        })?;
        report_events.extend(commit.events);
        self.events.publish(&report_events);
        Ok(TurnRunReport {
            turn_id: plan.turn_id.clone(),
            outcome,
            usage: Usage::default(),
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

/// Recover the usage a dying stream had already accumulated.
///
/// The gateway attaches it to the error's `details_safe` because a request that
/// runs to its deadline after streaming reasoning has already been billed. If
/// the provider reported nothing, this returns `None` rather than a row of
/// nulls: "no cost" and "no measurement" are different facts, and a zero row
/// would make the second look like the first.
fn partial_usage_from_error(
    error: &ProviderError,
    request_id: &str,
    recorded_at: Timestamp,
) -> Option<UsageRecord> {
    let usage = error.details_safe.as_ref()?.get("partial_usage")?;
    let field = |name: &str| -> Option<u64> { usage.get(name).and_then(serde_json::Value::as_u64) };
    let all_unknown = [
        "input_tokens",
        "output_tokens",
        "total_tokens",
        "reasoning_tokens",
    ]
    .iter()
    .all(|name| field(name).is_none());
    if all_unknown {
        return None;
    }
    Some(UsageRecord {
        request_id: request_id.to_string(),
        input_tokens: field("input_tokens"),
        output_tokens: field("output_tokens"),
        cache_read_tokens: field("cache_read_tokens"),
        cache_write_tokens: field("cache_write_tokens"),
        reasoning_tokens: field("reasoning_tokens"),
        total_tokens: field("total_tokens"),
        cost_usd: usage.get("cost_usd").and_then(serde_json::Value::as_f64),
        cost_source: usage
            .get("cost_source")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        pricing_source: None,
        pricing_version: None,
        recorded_at,
    })
}
