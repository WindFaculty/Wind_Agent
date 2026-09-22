//! Control-execution lifecycle: cancel acknowledgement, effect-stop state and
//! evidence-based reconciliation (P01).
//!
//! Lifecycle rules:
//!
//! * a cancel acknowledgement records a request; it is never proof the effect
//!   stopped (`effect_state` stays `STOPPING` until the worker writes a
//!   terminal state);
//! * `QUEUED` cancel is safe because no worker can have started an effect;
//! * a quarantined execution (`NEEDS_RECONCILIATION`) is resolved from durable
//!   evidence: unresolved tool effects keep it for a human, a requested cancel
//!   is honoured, a terminal turn projects its outcome, and a crash before any
//!   effect queues the same turn for a new worker generation.

use crate::bootstrap::error::AppError;
use crate::composition::recovery::operation_blocks_resume;
use crate::evolution::SecretRedactor;
use crate::facade::agents::{
    append_execution_event, event_payload, AgentFacade, CodingExecutionView,
};
use serde_json::{json, Value};
use wind_adapters::persistence::{
    ControlCancelOutcome, ControlExecutionRepository, ModelRequestRepository,
    ToolOperationRepository, VerificationRunRepository, VerificationRunRow,
};
use wind_kernel::{ErrorCode, RuntimeError, SessionId, TurnId};
use wind_tooling::ToolOperationState;

/// Acknowledgement of a durable cancel request.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodingExecutionCancelAck {
    /// True when a running worker still has to observe the request; the caller
    /// signals its cancellation token after this durable record.
    #[serde(default)]
    pub signal_required: bool,
    pub execution: CodingExecutionView,
}

/// Durable reconcile decision for one quarantined execution.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodingExecutionReconcileView {
    pub operation_id: String,
    /// `requeued`, `cancelled`, `resolved`, `needs_attention`, `terminal` or a
    /// previously recorded decision.
    pub decision: String,
    pub state: String,
    pub reason: Option<String>,
    pub execution: CodingExecutionView,
}

impl AgentFacade {
    /// Record a durable cancel request and report whether the in-process worker
    /// still needs to be signalled. The ACK never claims the effect stopped.
    pub fn cancel_coding_execution(
        &self,
        operation_id: &str,
        reason: Option<&str>,
    ) -> Result<CodingExecutionCancelAck, AppError> {
        let current = self
            .coding_execution(operation_id)?
            .ok_or_else(|| self.execution_not_found(operation_id))?;
        let session_id = SessionId::new(current.session_id.clone())
            .map_err(|error| self.execution_internal(error.to_string()))?;
        let turn_id = current.turn_id.clone();
        let events = self.core.events.clone();
        let correlation = self.core.correlation_id.clone();
        let id = operation_id.to_string();
        let reason_owned = reason.map(str::to_string);
        let outcome = self
            .core
            .storage
            .commit(move |tx| {
                let outcome = ControlExecutionRepository.request_cancel(tx, &id)?;
                let kind = match &outcome {
                    ControlCancelOutcome::CancelledBeforeStart => {
                        Some("control.execution.cancelled")
                    }
                    ControlCancelOutcome::Requested => Some("control.execution.cancel_requested"),
                    _ => None,
                };
                if let Some(kind) = kind {
                    append_execution_event(
                        &events,
                        tx,
                        kind,
                        &session_id,
                        &correlation,
                        event_payload(&[
                            ("operation_id", json!(id)),
                            ("turn_id", json!(turn_id)),
                            ("reason", json!(reason_owned)),
                        ]),
                    )?;
                }
                Ok(outcome)
            })
            .map_err(AppError::from)?;
        let view = self
            .coding_execution(operation_id)?
            .ok_or_else(|| self.execution_not_found(operation_id))?;
        Ok(CodingExecutionCancelAck {
            signal_required: matches!(outcome, ControlCancelOutcome::Requested),
            execution: view,
        })
    }

    /// Resolve a quarantined execution from durable evidence. Idempotent: a
    /// second call reports the recorded decision without changing state.
    pub fn reconcile_coding_execution(
        &self,
        operation_id: &str,
    ) -> Result<CodingExecutionReconcileView, AppError> {
        let current = self
            .coding_execution(operation_id)?
            .ok_or_else(|| self.execution_not_found(operation_id))?;
        if is_terminal_execution(&current.state) {
            return Ok(reconcile_view("terminal", None, current));
        }
        if current.reconciled_at.is_some() {
            let decision = current
                .reconcile
                .as_ref()
                .and_then(|value| value.get("decision"))
                .and_then(Value::as_str)
                .unwrap_or("needs_attention")
                .to_string();
            let reason = current
                .reconcile
                .as_ref()
                .and_then(|value| value.get("reason"))
                .and_then(Value::as_str)
                .map(str::to_string);
            return Ok(reconcile_view(&decision, reason, current));
        }
        if current.state != "NEEDS_RECONCILIATION" {
            return Err(self.decision_rejected(
                ErrorCode::InvalidTransition,
                format!(
                    "execution {operation_id} is {} and does not require reconciliation",
                    current.state
                ),
            ));
        }

        let session_id = SessionId::new(current.session_id.clone())
            .map_err(|error| self.execution_internal(error.to_string()))?;
        let turn_id = TurnId::new(current.turn_id.clone())
            .map_err(|error| self.execution_internal(error.to_string()))?;
        let turn = self.core.model.agent().turn_snapshot(&turn_id)?;
        let id = turn_id.clone();
        let operations = self
            .core
            .storage
            .read(move |conn| ToolOperationRepository.list_by_turn(conn, &id))?;
        let id = turn_id.clone();
        let live_requests = self
            .core
            .storage
            .read(move |conn| ModelRequestRepository.count_nonterminal_by_turn(conn, &id))?;
        let id = turn_id.clone();
        let verification = self
            .core
            .storage
            .read(move |conn| VerificationRunRepository.latest_for_turn(conn, &id))?;

        // A quarantined execution is only safe to move on when no external
        // effect is unresolved and no model request may still be in flight.
        let blocking = operations
            .iter()
            .find(|operation| operation_blocks_resume(operation.state));
        let waiting = operations
            .iter()
            .find(|operation| operation.state == ToolOperationState::WaitingApproval);
        let decision = if let Some(operation) = blocking {
            Decision::NeedsAttention {
                reason: format!(
                    "operation {} may have an unresolved external effect ({})",
                    operation.operation_id,
                    operation.state.as_str()
                ),
            }
        } else if let Some(operation) = waiting {
            Decision::NeedsAttention {
                reason: format!(
                    "operation {} is waiting for an approval decision",
                    operation.operation_id
                ),
            }
        } else if live_requests > 0 {
            Decision::NeedsAttention {
                reason: format!(
                    "turn {turn_id} still has {live_requests} non-terminal model request(s)"
                ),
            }
        } else if current.cancel_requested {
            Decision::Cancelled
        } else if let Some(turn) = &turn {
            match turn.state {
                wind_agent::TurnState::Completed => Decision::Resolved {
                    state: "COMPLETED",
                    delivery: resolved_delivery(
                        &session_id,
                        &turn_id,
                        "COMPLETED",
                        verification.as_ref(),
                    ),
                    failure: None,
                },
                wind_agent::TurnState::Cancelled => Decision::Resolved {
                    state: "CANCELLED",
                    delivery: resolved_delivery(
                        &session_id,
                        &turn_id,
                        "CANCELLED",
                        verification.as_ref(),
                    ),
                    failure: None,
                },
                wind_agent::TurnState::Failed => Decision::Resolved {
                    state: "FAILED",
                    delivery: resolved_delivery(&session_id, &turn_id, "FAILED", None),
                    failure: Some(format!(
                        "turn {turn_id} failed before its durable execution result committed"
                    )),
                },
                wind_agent::TurnState::Created | wind_agent::TurnState::Running => {
                    Decision::Requeued
                }
            }
        } else {
            Decision::NeedsAttention {
                reason: format!("turn {turn_id} was not found for execution {operation_id}"),
            }
        };

        let decision_json = decision.to_json().to_string();
        let events = self.core.events.clone();
        let correlation = self.core.correlation_id.clone();
        let id = operation_id.to_string();
        let turn_for_event = current.turn_id.clone();
        let resolved_state = decision.state_name().to_string();
        let resolved_result = match &decision {
            Decision::Resolved { delivery, .. } => Some(delivery.to_string()),
            _ => None,
        };
        let resolved_failure = match &decision {
            Decision::Resolved { failure, .. } => failure.clone(),
            Decision::NeedsAttention { reason } => Some(reason.clone()),
            _ => None,
        };
        let decision_name = decision.name().to_string();
        let decision_reason = decision.reason().map(str::to_string);
        let event_decision = decision_name.clone();
        let event_reason = decision_reason.clone();
        self.core
            .storage
            .commit(move |tx| {
                let changed = match &decision {
                    Decision::Requeued => {
                        ControlExecutionRepository.reconcile_requeue(tx, &id, &decision_json)?
                    }
                    Decision::Cancelled => {
                        ControlExecutionRepository.reconcile_cancelled(tx, &id, &decision_json)?
                    }
                    Decision::Resolved { .. } => ControlExecutionRepository.reconcile_resolved(
                        tx,
                        &id,
                        &resolved_state,
                        resolved_result.as_deref(),
                        resolved_failure.as_deref(),
                        &decision_json,
                    )?,
                    Decision::NeedsAttention { .. } => ControlExecutionRepository
                        .reconcile_needs_attention(tx, &id, &decision_json)?,
                };
                if !changed {
                    return Err(wind_platform::database::StorageError::Invariant(format!(
                        "execution {id} was reconciled concurrently"
                    )));
                }
                append_execution_event(
                    &events,
                    tx,
                    "control.execution.reconciled",
                    &session_id,
                    &correlation,
                    event_payload(&[
                        ("operation_id", json!(id)),
                        ("turn_id", json!(turn_for_event)),
                        ("decision", json!(event_decision)),
                        ("reason", json!(event_reason)),
                    ]),
                )?;
                Ok(())
            })
            .map_err(AppError::from)?;

        let view = self
            .coding_execution(operation_id)?
            .ok_or_else(|| self.execution_not_found(operation_id))?;
        Ok(reconcile_view(&decision_name, decision_reason, view))
    }

    /// Latest durable verification evidence for a turn, bounded and redacted.
    pub fn verification_evidence(&self, turn_id: &TurnId) -> Result<Option<Value>, AppError> {
        let id = turn_id.clone();
        let row = self
            .core
            .storage
            .read(move |conn| VerificationRunRepository.latest_for_turn(conn, &id))?;
        Ok(row.as_ref().map(verification_evidence_json))
    }

    fn execution_not_found(&self, operation_id: &str) -> AppError {
        self.decision_rejected(
            ErrorCode::NotFound,
            format!("execution {operation_id} was not found"),
        )
    }

    fn execution_internal(&self, message: String) -> AppError {
        AppError::Rejected(RuntimeError::new(
            ErrorCode::Internal,
            message,
            self.core.correlation_id.as_str(),
        ))
    }

    fn decision_rejected(&self, code: ErrorCode, message: String) -> AppError {
        AppError::Rejected(RuntimeError::new(
            code,
            message,
            self.core.correlation_id.as_str(),
        ))
    }
}

/// Internal reconcile decisions.
enum Decision {
    Requeued,
    Cancelled,
    Resolved {
        state: &'static str,
        delivery: Value,
        failure: Option<String>,
    },
    NeedsAttention {
        reason: String,
    },
}

impl Decision {
    fn name(&self) -> &'static str {
        match self {
            Decision::Requeued => "requeued",
            Decision::Cancelled => "cancelled",
            Decision::Resolved { .. } => "resolved",
            Decision::NeedsAttention { .. } => "needs_attention",
        }
    }

    fn state_name(&self) -> &'static str {
        match self {
            Decision::Requeued => "QUEUED",
            Decision::Cancelled => "CANCELLED",
            Decision::Resolved { state, .. } => state,
            Decision::NeedsAttention { .. } => "NEEDS_RECONCILIATION",
        }
    }

    fn reason(&self) -> Option<&str> {
        match self {
            Decision::NeedsAttention { reason } => Some(reason.as_str()),
            Decision::Resolved { failure, .. } => failure.as_deref(),
            _ => None,
        }
    }

    fn to_json(&self) -> Value {
        json!({
            "decision": self.name(),
            "state": self.state_name(),
            "reason": self.reason(),
        })
    }
}

fn reconcile_view(
    decision: &str,
    reason: Option<String>,
    execution: CodingExecutionView,
) -> CodingExecutionReconcileView {
    CodingExecutionReconcileView {
        operation_id: execution.operation_id.clone(),
        decision: decision.to_string(),
        state: execution.state.clone(),
        reason,
        execution,
    }
}

fn is_terminal_execution(state: &str) -> bool {
    matches!(state, "COMPLETED" | "FAILED" | "CANCELLED")
}

fn resolved_delivery(
    session_id: &SessionId,
    turn_id: &TurnId,
    state: &str,
    verification: Option<&VerificationRunRow>,
) -> Value {
    json!({
        "session_id": session_id.as_str(),
        "turn_id": turn_id.as_str(),
        "state": state,
        "failure": Value::Null,
        "verification": verification
            .and_then(|row| row.result_json.as_deref())
            .and_then(|raw| serde_json::from_str::<Value>(raw).ok()),
        "verification_evidence": verification.is_some(),
        "patch": Value::Null,
        "report": Value::Null,
        "reconstructed": true,
        "reconciled_from": "durable turn state and verification evidence; no effect replayed",
    })
}

/// Bounded, redacted verification evidence for a delivery.
pub(crate) fn verification_evidence_json(row: &VerificationRunRow) -> Value {
    let result: Option<Value> = row
        .result_json
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok());
    let checks: Vec<Value> = result
        .as_ref()
        .and_then(|value| value.get("results"))
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .take(16)
                .map(|item| {
                    json!({
                        "criterion_id": item.get("criterion_id").cloned().unwrap_or(Value::Null),
                        "required": item.get("required").cloned().unwrap_or(Value::Bool(false)),
                        "passed": item.get("passed").cloned().unwrap_or(Value::Bool(false)),
                        "executed": item.get("executed").cloned().unwrap_or(Value::Bool(false)),
                        "detail": safe_excerpt(
                            item.get("detail").and_then(Value::as_str).unwrap_or(""),
                            600,
                        ),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "verification_id": row.verification_id,
        "state": row.state.as_str(),
        "finished_at": row.finished_at.as_ref().map(|at| at.to_rfc3339_utc()),
        "checks": checks,
    })
}

/// Truncate and redact free text before it enters a durable receipt.
pub(crate) fn safe_excerpt(text: &str, max_chars: usize) -> String {
    let redacted = SecretRedactor::new().redact(text).text;
    if redacted.chars().count() <= max_chars {
        return redacted;
    }
    let mut out: String = redacted.chars().take(max_chars).collect();
    out.push('…');
    out
}
