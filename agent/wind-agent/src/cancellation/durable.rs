//! Durable cancellation used by the `turn.cancel` command path (no active
//! runner in this process). The caller owns the transaction; the agent drives
//! it through the [`TurnTransaction`] port.

use crate::domain::state::TurnState;
use crate::domain::turn::TurnCancellation;
use crate::error::AgentError;
use crate::events::{payload, EventSpec};
use crate::facade::AgentRuntime;
use crate::ports::turn_repository::TurnTransaction;
use serde_json::{json, Map};
use wind_kernel::{CorrelationId, DomainError, ErrorCode, RuntimeError, TurnId};

impl AgentRuntime {
    pub fn cancel_turn_in_tx(
        &self,
        tx: &mut dyn TurnTransaction,
        turn_id: &TurnId,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<TurnCancellation, AgentError> {
        let Some(turn) = tx.turn(turn_id)? else {
            return Err(RuntimeError::new(
                ErrorCode::NotFound,
                format!("entity not found: turn {turn_id}"),
                correlation_id.as_str(),
            )
            .into());
        };
        if turn.state.is_terminal() {
            return Err(DomainError::Conflict {
                reason: format!("turn {turn_id} is already {}", turn.state),
            }
            .into());
        }
        let now = self.clock.now();
        let finished = tx.finish_turn(turn_id, TurnState::Cancelled, now)?;
        if !finished {
            return Err(DomainError::Conflict {
                reason: format!("turn {turn_id} reached a terminal state concurrently"),
            }
            .into());
        }
        let mut events = Vec::new();
        let mut cancelled_requests = Vec::new();
        for request in tx.requests_for_turn(turn_id)? {
            if is_request_terminal(&request.state) {
                continue;
            }
            if tx.cancel_request(&request.request_id, now)? {
                cancelled_requests.push(request.request_id.clone());
                events.push(tx.append_event(
                    &request.session_id,
                    correlation_id,
                    EventSpec::new(
                        "model.request.cancelled",
                        payload([
                            ("request_id", json!(request.request_id)),
                            ("reason", json!("turn_cancelled")),
                        ]),
                    ),
                )?);
            }
        }
        let mut event_payload = Map::new();
        event_payload.insert("turn_id".to_string(), json!(turn_id.as_str()));
        if let Some(reason) = reason {
            event_payload.insert("reason".to_string(), json!(reason));
        }
        events.push(tx.append_event(
            &turn.session_id,
            correlation_id,
            EventSpec::new("turn.cancelled", event_payload),
        )?);
        Ok(TurnCancellation {
            turn_id: turn_id.clone(),
            cancelled_requests,
            events,
        })
    }
}

fn is_request_terminal(state: &str) -> bool {
    matches!(state, "COMPLETED" | "FAILED" | "CANCELLED" | "INTERRUPTED")
}
