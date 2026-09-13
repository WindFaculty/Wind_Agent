//! Recovery hold: mark non-terminal turns without resetting budgets/attempts.

use super::{payload, SessionService};
use crate::error::SessionError;
use serde_json::json;
use wind_domain::{CorrelationId, SessionId, TurnPhase};
use wind_event_runtime::EventPointer;
use wind_storage::TurnRepository;

impl SessionService {
    /// Mark non-terminal turns as `RECOVERY_HOLD` and record a durable
    /// `recovery.started` event. Budgets/attempts are never reset.
    pub fn mark_recovery_hold(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
    ) -> Result<Option<EventPointer>, SessionError> {
        let turns = TurnRepository.list_by_session(&tx.as_read(), session_id)?;
        let mut changed = false;
        for turn in &turns {
            if turn.state.is_nonterminal() && turn.execution_phase != Some(TurnPhase::RecoveryHold)
            {
                TurnRepository.update_state_phase(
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
            self.events
                .draft(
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
                )
                .map_err(SessionError::from)?,
        )?;
        Ok(Some(pointer))
    }
}
