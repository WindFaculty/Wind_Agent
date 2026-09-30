//! Durable cancellation used by the `turn.cancel` command path (no active
//! runner in this process). The caller owns the transaction; the agent drives
//! it through the [`TurnTransaction`] port.
//!
//! P2.1a: this records a *request*. A chat turn runs in the foreground process
//! (`facade/agents.rs::chat` calls `AgentRuntime::run_turn` in-process), so
//! `wind cancel` is always a different process and `signal_cancel` — a
//! process-local registry — is always `false` here. The runner never saw the
//! old `finish_turn(Cancelled)` write, and only ever asks an in-memory
//! `CancelToken`, so the turn kept streaming against a row that already said
//! `CANCELLED`; the next model step then failed `TurnNotRunnable` instead of
//! stopping. Now the request is durable, the running loop notices it at its
//! next model step, and the turn's own `finalize` writes the terminal state —
//! one authority, one path, the same as an in-process cancel.

use crate::domain::turn::TurnCancellation;
use crate::error::AgentError;
use crate::events::EventSpec;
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
        // `false` here means the turn reached a terminal state between the read
        // above and this write. The turn is finished, so a request to stop it
        // is meaningless — report the conflict rather than record a flag on a
        // row nobody will read.
        let recorded = tx.request_turn_cancel(turn_id, reason, now)?;
        if !recorded {
            return Err(DomainError::Conflict {
                reason: format!("turn {turn_id} reached a terminal state concurrently"),
            }
            .into());
        }
        let mut events = Vec::new();
        // Only the request is marked here. Marking a `model_requests` row
        // CANCELLED from here asserts the provider stopped, and this process
        // has no way to know that — the runner is the only one that does. The
        // runner cancels its own request when it acts on the flag.
        let cancelled_requests = Vec::new();
        let mut event_payload = Map::new();
        event_payload.insert("turn_id".to_string(), json!(turn_id.as_str()));
        if let Some(reason) = reason {
            event_payload.insert("reason".to_string(), json!(reason));
        }
        // `turn.cancel_requested`, not `turn.cancelled`: the second name is
        // reserved for the runner's own terminal transition
        // (`turn_state.rs::terminal_event_kind`), and reusing it here is what
        // let a request be read as a decision.
        events.push(tx.append_event(
            &turn.session_id,
            correlation_id,
            EventSpec::new("turn.cancel_requested", event_payload),
        )?);
        Ok(TurnCancellation {
            turn_id: turn_id.clone(),
            cancelled_requests,
            events,
        })
    }
}
