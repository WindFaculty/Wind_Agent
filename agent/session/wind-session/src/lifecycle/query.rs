//! Session reads: load in a transaction, show/list and event history.
//!
//! `history` is the REAL event-log read (`session history`); the folder
//! `src/history/` is the derived projection instead. See that module's docs.

use super::SessionService;
use crate::domain::rows::SessionRow;
use crate::domain::{SessionSummary, SessionView};
use crate::error::SessionError;
use wind_kernel::{PrincipalId, SessionId};
use wind_platform::database::{StorageError, WriteTx};

impl SessionService {
    /// Load a session inside a transaction or fail with NOT_FOUND.
    pub fn load(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
    ) -> Result<SessionRow, SessionError> {
        self.store
            .get_session(&tx.as_read(), session_id)?
            .ok_or_else(|| {
                StorageError::NotFound {
                    kind: "session",
                    id: session_id.to_string(),
                }
                .into()
            })
    }

    pub fn show_session(&self, session_id: &SessionId) -> Result<SessionView, SessionError> {
        let session = session_id.clone();
        let view = self.storage.read(move |conn| {
            let row =
                self.store
                    .get_session(conn, &session)?
                    .ok_or_else(|| StorageError::NotFound {
                        kind: "session",
                        id: session.to_string(),
                    })?;
            let turns = self.store.list_turns(conn, &session)?;
            let tasks = self.store.list_tasks(conn, &session)?;
            let agents = self.store.list_agents(conn, &session)?;
            let last_sequence = self.store.last_event_sequence(conn, &session)?;
            Ok(SessionView {
                session_id: row.session_id.clone(),
                principal_id: row.principal_id.clone(),
                workspace_id: row.workspace_id.clone(),
                state: row.state,
                revision: row.revision,
                mode: row.mode,
                forked_from_session_id: row.forked_from_session_id.clone(),
                archived_at: row.archived_at,
                created_at: row.created_at,
                updated_at: row.updated_at,
                last_sequence,
                nonterminal_turns: turns
                    .iter()
                    .filter(|turn| turn.state.is_nonterminal())
                    .count() as u64,
                turns,
                tasks,
                agents,
                // Placeholder, see `SessionView::artifacts` — this capability
                // cannot count artifacts and must not pretend it did.
                artifacts: 0,
            })
        })?;
        Ok(view)
    }

    pub fn list_sessions(
        &self,
        principal_id: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionSummary>, SessionError> {
        let principal = principal_id.clone();
        let sessions = self.storage.read(move |conn| {
            let rows = self
                .store
                .list_sessions_by_principal(conn, &principal, include_archived)?;
            // One batched cursor read for the whole page. The previous
            // `for row in rows { last_event_sequence(..) }` issued one query per
            // row, so a 50-session list cost 51 round trips.
            let cursors = self.store.last_event_sequences(
                conn,
                &rows
                    .iter()
                    .map(|row| row.session_id.clone())
                    .collect::<Vec<_>>(),
            )?;
            let mut summaries = Vec::with_capacity(rows.len());
            for row in rows {
                // A store that answers the batch authoritatively omits a
                // session it has no cursor for; a missing entry means "no
                // events yet" (sequence 0), not "unknown".
                let last_sequence = cursors.get(&row.session_id).copied().unwrap_or(0);
                summaries.push(SessionSummary {
                    session_id: row.session_id,
                    state: row.state,
                    revision: row.revision,
                    workspace_id: row.workspace_id,
                    archived_at: row.archived_at,
                    last_sequence,
                    created_at: row.created_at,
                    updated_at: row.updated_at,
                });
            }
            Ok(summaries)
        })?;
        Ok(sessions)
    }

    pub fn history(
        &self,
        session_id: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<wind_protocol::EventEnvelope>, SessionError> {
        // Ensure the session exists so history of an unknown ID is NOT_FOUND.
        let session = session_id.clone();
        let exists = self
            .storage
            .read(move |conn| Ok(self.store.get_session(conn, &session)?.is_some()))?;
        if !exists {
            return Err(StorageError::NotFound {
                kind: "session",
                id: session_id.to_string(),
            }
            .into());
        }
        self.events.read_after(session_id, after_sequence, limit)
    }

    /// Aggregate counts used by recovery and `doctor`.
    pub fn nonterminal_sessions(&self) -> Result<Vec<SessionRow>, SessionError> {
        self.storage
            .read(|conn| self.store.list_nonterminal_sessions(conn))
            .map_err(SessionError::from)
    }
}
