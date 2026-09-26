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
use crate::execution::execute_turn::{TurnOutcome, TurnRunReport};
use crate::execution::execution_context::TurnStepContext;
use crate::execution::model_step::ModelStepPlan;
use crate::execution::transition::{failure_outcome, failure_terminal_state};
use crate::facade::AgentRuntime;
use crate::ports::model_port::ModelError;
use crate::ports::turn_repository::{FailOutcome, FailResponseRequest};
use serde_json::json;
use std::time::Instant;
use wind_model::domain::Usage;

impl AgentRuntime {
    pub(crate) fn commit_failed_response(
        &self,
        plan: &ModelStepPlan,
        context: &TurnStepContext,
        error: ModelError,
        partial_text: String,
        mut report_events: Vec<EventPointer>,
        started: Instant,
    ) -> Result<TurnRunReport, AgentError> {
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
