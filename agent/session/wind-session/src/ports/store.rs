//! Session persistence port (P13).
//!
//! Exactly the repository operations the session capability uses. Rows are
//! owned by [`crate::domain::rows`]; the adapter maps them to SQL.

use crate::domain::rows::{AgentRow, AgentRunRow, SessionRow, SnapshotRow, TaskRow, TurnRow};
use crate::domain::state::SessionState;
use wind_agent::{TurnPhase, TurnState};
use wind_kernel::{PrincipalId, SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

/// Repository operations the session lifecycle needs. Implemented by the
/// persistence adapter; never by the capability itself.
pub trait SessionStore: Send + Sync {
    fn insert_session(&self, tx: &WriteTx<'_>, row: &SessionRow) -> Result<(), StorageError>;

    fn get_session(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<SessionRow>, StorageError>;

    fn list_sessions_by_principal(
        &self,
        conn: &ReadConn<'_>,
        principal_id: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionRow>, StorageError>;

    fn list_nonterminal_sessions(
        &self,
        conn: &ReadConn<'_>,
    ) -> Result<Vec<SessionRow>, StorageError>;

    fn update_session_lifecycle(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        state: SessionState,
        archived_at: Option<Timestamp>,
        updated_at: Timestamp,
    ) -> Result<(), StorageError>;

    fn list_turns(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRow>, StorageError>;

    fn max_turn_ordinal(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<u64, StorageError>;

    fn insert_turn(&self, tx: &WriteTx<'_>, row: &TurnRow) -> Result<(), StorageError>;

    fn update_turn_state_phase(
        &self,
        tx: &WriteTx<'_>,
        turn_id: &TurnId,
        state: TurnState,
        execution_phase: Option<TurnPhase>,
        updated_at: Timestamp,
    ) -> Result<(), StorageError>;

    fn list_tasks(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<TaskRow>, StorageError>;

    fn insert_task(&self, tx: &WriteTx<'_>, row: &TaskRow) -> Result<(), StorageError>;

    fn list_agents(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<AgentRow>, StorageError>;

    fn insert_agent(&self, tx: &WriteTx<'_>, row: &AgentRow) -> Result<(), StorageError>;

    fn insert_agent_run(&self, tx: &WriteTx<'_>, row: &AgentRunRow) -> Result<(), StorageError>;

    fn latest_snapshot(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<SnapshotRow>, StorageError>;

    fn insert_snapshot(&self, tx: &WriteTx<'_>, row: &SnapshotRow) -> Result<(), StorageError>;

    fn last_event_sequence(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<u64, StorageError>;

    /// Batched sibling of [`SessionStore::last_event_sequence`].
    ///
    /// `list_sessions` needs a cursor for every row it returns, so calling the
    /// singular method per row is an N+1 round trip — one `MAX(sequence)` query
    /// per session, on top of the page query. A store that can answer the whole
    /// page in one statement overrides this.
    ///
    /// The default body loops over the singular method, so a store that has not
    /// overridden it keeps the old behaviour and stays correct. The override is
    /// an optimisation seam, not a correctness requirement — and the capability
    /// must not depend on it, which is why the loop lives here and not in
    /// `lifecycle::query`.
    fn last_event_sequences(
        &self,
        conn: &ReadConn<'_>,
        session_ids: &[SessionId],
    ) -> Result<std::collections::BTreeMap<SessionId, u64>, StorageError> {
        let mut sequences = std::collections::BTreeMap::new();
        for session_id in session_ids {
            sequences.insert(
                session_id.clone(),
                self.last_event_sequence(conn, session_id)?,
            );
        }
        Ok(sequences)
    }
}
