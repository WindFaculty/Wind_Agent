//! `session <command>`: apply a lifecycle command to an existing session.

use super::{payload, SessionService};
use crate::domain::{session_transition, SessionCommand, SessionMutation};
use crate::error::SessionError;
use serde_json::{json, Map};
use wind_kernel::{CorrelationId, SessionId};
use wind_platform::database::{crash_if, FaultPoint, WriteTx};

impl SessionService {
    /// Apply a lifecycle command to an existing session.
    pub fn apply_command(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        command: SessionCommand,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let row = self.load(tx, session_id)?;
        let transition = session_transition(row.state, command)?;
        if transition.archived && row.archived_at.is_some() {
            return Err(wind_kernel::DomainError::Conflict {
                reason: format!("session {session_id} is already archived"),
            }
            .into());
        }
        if command == SessionCommand::Complete {
            let turns = self.store.list_turns(&tx.as_read(), session_id)?;
            let nonterminal = turns
                .iter()
                .filter(|turn| turn.state.is_nonterminal())
                .count();
            if nonterminal > 0 {
                return Err(wind_kernel::DomainError::Conflict {
                    reason: format!("session {session_id} has {nonterminal} non-terminal turn(s)"),
                }
                .into());
            }
        }
        let archived_at = if transition.archived {
            Some(self.clock.now())
        } else {
            row.archived_at
        };
        let now = self.clock.now();
        self.store
            .update_session_lifecycle(tx, session_id, transition.state, archived_at, now)?;
        crash_if(FaultPoint::AfterMutation);
        let payload = match command {
            SessionCommand::Archive => payload([("state", json!(transition.state.as_str()))]),
            _ => Map::new(),
        };
        let event = self.events.append(
            tx,
            self.events
                .draft(command.event_kind(), session_id, correlation_id, payload)?,
        )?;
        Ok(SessionMutation {
            session_id: session_id.clone(),
            state: transition.state,
            revision: row.revision + 1,
            archived_at,
            event,
        })
    }
}
