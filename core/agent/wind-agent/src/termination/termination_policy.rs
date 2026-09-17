//! Turn finalization policy: what a terminal state is and which event it
//! emits. The repository performs the atomic compare-and-set; this module owns
//! the decision and the event payload.

use crate::domain::state::{TurnPhase, TurnState};
use crate::domain::turn_state::terminal_event_kind;
use crate::error::AgentError;
use crate::events::{payload, EventSpec};
use crate::facade::AgentRuntime;
use crate::ports::turn_repository::{ClearHoldRequest, FinalizeTurnRequest, SetPhaseRequest};
use serde_json::{json, Map};
use wind_kernel::{CorrelationId, TurnId};

impl AgentRuntime {
    /// Move a turn's execution phase without finalizing it.
    pub fn set_turn_phase(
        &self,
        turn_id: &TurnId,
        phase: TurnPhase,
        correlation_id: &CorrelationId,
    ) -> Result<(), AgentError> {
        let turn = self.load_turn(turn_id)?;
        let event = EventSpec::new(
            "turn.phase.changed",
            payload([
                ("turn_id", json!(turn_id.as_str())),
                ("phase", json!(phase.as_str())),
            ]),
        );
        let result = self.repository.set_turn_phase(SetPhaseRequest {
            turn_id: turn_id.clone(),
            session_id: turn.session_id.clone(),
            correlation_id: correlation_id.clone(),
            phase,
            event,
        })?;
        match result.event {
            Some(pointer) => {
                self.events.publish(&[pointer]);
                Ok(())
            }
            None => Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: "TERMINAL".to_string(),
            }),
        }
    }

    /// Finalize a turn that the coding loop controlled.
    pub fn finalize_turn(
        &self,
        turn_id: &TurnId,
        state: TurnState,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<bool, AgentError> {
        let turn = self.load_turn(turn_id)?;
        let mut event_payload = Map::new();
        event_payload.insert("turn_id".to_string(), json!(turn_id.as_str()));
        event_payload.insert("state".to_string(), json!(state.as_str()));
        if let Some(reason) = reason {
            event_payload.insert("reason".to_string(), json!(reason));
        }
        let event = EventSpec::new(terminal_event_kind(state), event_payload);
        let result = self.repository.finalize_turn(FinalizeTurnRequest {
            turn_id: turn_id.clone(),
            session_id: turn.session_id.clone(),
            correlation_id: correlation_id.clone(),
            state,
            event,
        })?;
        if let Some(pointer) = &result.event {
            self.events.publish(std::slice::from_ref(pointer));
        }
        Ok(result.changed)
    }

    /// WA01.P1.T3: clear a `RECOVERY_HOLD` so the same logical turn can
    /// continue from a non-interactive caller (retry with the same idempotency
    /// key). The caller is responsible for proving that no unresolved external
    /// effect blocks the resume; this method only owns the durable transition.
    ///
    /// Returns `false` when the turn was not held (already runnable or resumed
    /// by someone else); a terminal turn is refused, never resurrected.
    pub fn resume_held_turn(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
    ) -> Result<bool, AgentError> {
        let turn = self.load_turn(turn_id)?;
        if turn.state.is_terminal() {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: turn.state.as_str().to_string(),
            });
        }
        if turn.execution_phase != Some(TurnPhase::RecoveryHold) {
            return Ok(false);
        }
        let event = EventSpec::new(
            "turn.resumed",
            payload([
                ("turn_id", json!(turn_id.as_str())),
                ("reason", json!("non_interactive_retry")),
                ("previous_phase", json!(TurnPhase::RecoveryHold.as_str())),
            ]),
        );
        let result = self.repository.clear_turn_hold(ClearHoldRequest {
            turn_id: turn_id.clone(),
            session_id: turn.session_id.clone(),
            correlation_id: correlation_id.clone(),
            event,
        })?;
        if let Some(pointer) = &result.event {
            self.events.publish(std::slice::from_ref(pointer));
        }
        Ok(result.cleared)
    }
}
