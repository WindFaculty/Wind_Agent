//! `session <command>`: apply a lifecycle command to an existing session.

use super::{payload, SessionService};
use crate::domain::{session_transition, SessionCommand, SessionMutation};
use crate::error::SessionError;
use serde_json::{json, Map};
use wind_domain::{CorrelationId, SessionId};
use wind_storage::{SessionRepository, TurnRepository};

impl SessionService {
    /// Apply a lifecycle command to an existing session.
    pub fn apply_command(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        session_id: &SessionId,
        command: SessionCommand,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        let row = self.load(tx, session_id)?;
        let transition = session_transition(row.state, command)?;
        if transition.archived && row.archived_at.is_some() {
            return Err(wind_domain::DomainError::Conflict {
                reason: format!("session {session_id} is already archived"),
            }
            .into());
        }
        if command == SessionCommand::Complete {
            let turns = TurnRepository.list_by_session(&tx.as_read(), session_id)?;
            let nonterminal = turns
                .iter()
                .filter(|turn| turn.state.is_nonterminal())
                .count();
            if nonterminal > 0 {
                return Err(wind_domain::DomainError::Conflict {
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
        SessionRepository.update_lifecycle(tx, session_id, transition.state, archived_at, now)?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);
        let payload = match command {
            SessionCommand::Archive => payload([("state", json!(transition.state.as_str()))]),
            _ => Map::new(),
        };
        let event = self.events.append(
            tx,
            self.events
                .draft(command.event_kind(), session_id, correlation_id, payload)
                .map_err(SessionError::from)?,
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
