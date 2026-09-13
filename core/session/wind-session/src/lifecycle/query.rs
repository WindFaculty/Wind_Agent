//! Session reads: load in a transaction, show/list and event history.

use super::SessionService;
use crate::domain::{SessionSummary, SessionView};
use crate::error::SessionError;
use wind_domain::{PrincipalId, SessionId};
use wind_storage::{SessionRepository, SessionRow, StorageError, TurnRepository};

impl SessionService {
    /// Load a session inside a transaction or fail with NOT_FOUND.
    pub fn load(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        session_id: &SessionId,
    ) -> Result<SessionRow, SessionError> {
        SessionRepository
            .get(&tx.as_read(), session_id)?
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
                SessionRepository
                    .get(conn, &session)?
                    .ok_or_else(|| StorageError::NotFound {
                        kind: "session",
                        id: session.to_string(),
                    })?;
            let turns = TurnRepository.list_by_session(conn, &session)?;
            let tasks = wind_storage::TaskRepository.list_by_session(conn, &session)?;
            let agents = wind_storage::AgentRepository.list_by_session(conn, &session)?;
            let last_sequence = wind_storage::EventRepository.last_sequence_read(conn, &session)?;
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
            let rows = SessionRepository.list_by_principal(conn, &principal, include_archived)?;
            let mut summaries = Vec::with_capacity(rows.len());
            for row in rows {
                let last_sequence =
                    wind_storage::EventRepository.last_sequence_read(conn, &row.session_id)?;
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
    ) -> Result<Vec<wind_contracts::EventEnvelope>, SessionError> {
        // Ensure the session exists so history of an unknown ID is NOT_FOUND.
        let session = session_id.clone();
        let exists = self
            .storage
            .read(move |conn| Ok(SessionRepository.get(conn, &session)?.is_some()))?;
        if !exists {
            return Err(StorageError::NotFound {
                kind: "session",
                id: session_id.to_string(),
            }
            .into());
        }
        Ok(self.events.read_after(session_id, after_sequence, limit)?)
    }

    /// Aggregate counts used by recovery and `doctor`.
    pub fn nonterminal_sessions(&self) -> Result<Vec<SessionRow>, SessionError> {
        self.storage
            .read(|conn| SessionRepository.list_nonterminal(conn))
            .map_err(SessionError::from)
    }
}
