//! Recovery hold: mark non-terminal turns without resetting budgets/attempts.

use super::{payload, SessionService};
use crate::error::SessionError;
use serde_json::json;
use wind_agent::TurnPhase;
use wind_kernel::{CorrelationId, SessionId};
use wind_platform::database::WriteTx;
use wind_platform::messaging::EventPointer;

impl SessionService {
    /// Mark non-terminal turns as `RECOVERY_HOLD` and record a durable
    /// `recovery.started` event. Budgets/attempts are never reset.
    pub fn mark_recovery_hold(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
    ) -> Result<Option<EventPointer>, SessionError> {
        let turns = self.store.list_turns(&tx.as_read(), session_id)?;
        let mut changed = false;
        for turn in &turns {
            if turn.state.is_nonterminal() && turn.execution_phase != Some(TurnPhase::RecoveryHold)
            {
                self.store.update_turn_state_phase(
                    tx,
                    &turn.turn_id,
                    turn.state,
                    Some(TurnPhase::RecoveryHold),
                    self.clock.now(),
                )?;
                changed = true;
            }
        }
        if !changed {
            return Ok(None);
        }
        let pointer = self.events.append(
            tx,
            self.events.draft(
                "recovery.started",
                session_id,
                correlation_id,
                payload([
                    ("reason", json!("startup_recovery")),
                    (
                        "nonterminal_turns",
                        json!(turns.iter().filter(|t| t.state.is_nonterminal()).count()),
                    ),
                ]),
            )?,
        )?;
        Ok(Some(pointer))
    }
}
