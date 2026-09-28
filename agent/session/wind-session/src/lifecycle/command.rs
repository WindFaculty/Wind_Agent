//! `session <command>`: apply a lifecycle command to an existing session.

use super::{payload, MutationOutcome, SessionService};
use crate::domain::{session_transition, SessionCommand, SessionMutation};
use crate::error::SessionError;
use serde_json::{json, Map};
use wind_kernel::{CorrelationId, SessionId};
use wind_platform::database::WriteTx;

impl SessionService {
    /// Apply an IN-PLACE lifecycle command to an existing session.
    ///
    /// # `Fork` is refused here on purpose
    ///
    /// This function mutates the row named by `session_id` and returns a
    /// mutation for that same id. `SessionCommand::Fork` mints a new session,
    /// so routing it through here could only ever write the *source* session.
    /// It is rejected before the first read so nothing is touched; use
    /// [`SessionService::fork_session`], which owns the child insert and the
    /// ownership check. The rejection is stated a second time inside
    /// [`session_transition`] so neither layer can drift into accepting it.
    pub fn apply_command(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        command: SessionCommand,
        correlation_id: &CorrelationId,
    ) -> Result<SessionMutation, SessionError> {
        if command == SessionCommand::Fork {
            return Err(crate::domain::state::fork_is_not_an_in_place_transition().into());
        }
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
        // Read the row back instead of computing `row.revision + 1`. The store
        // decides the new revision; deriving it here would hand the caller a
        // number this function never verified. Cheap: same transaction, PK hit.
        let persisted = self.load(tx, session_id)?;
        let payload = match command {
            SessionCommand::Archive => payload([("state", json!(persisted.state.as_str()))]),
            _ => Map::new(),
        };
        self.commit_mutation(
            tx,
            MutationOutcome {
                session_id: session_id.clone(),
                state: persisted.state,
                revision: persisted.revision,
                archived_at,
            },
            command.event_kind(),
            payload,
            correlation_id,
        )
    }
}
