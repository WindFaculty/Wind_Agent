//! SQLite implementation of the session persistence port (P13).
//!
//! Thin delegation: the capability decides, the repositories map rows, and
//! this type only connects the port to them.

use crate::persistence::{
    AgentRepository, AgentRunRepository, EventRepository, SessionRepository, SnapshotRepository,
    TaskRepository, TurnRepository,
};
use wind_agent::{TurnPhase, TurnState};
use wind_kernel::{PrincipalId, SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_session::domain::rows::{
    AgentRow, AgentRunRow, SessionRow, SnapshotRow, TaskRow, TurnRow,
};
use wind_session::domain::state::SessionState;
use wind_session::ports::SessionStore;

/// SQLite implementation of the session persistence port.
#[derive(Debug, Default, Clone, Copy)]
pub struct SqliteSessionStore;

impl SessionStore for SqliteSessionStore {
    fn insert_session(&self, tx: &WriteTx<'_>, row: &SessionRow) -> Result<(), StorageError> {
        SessionRepository.insert(tx, row)
    }

    fn get_session(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<SessionRow>, StorageError> {
        SessionRepository.get(conn, session_id)
    }

    fn list_sessions_by_principal(
        &self,
        conn: &ReadConn<'_>,
        principal_id: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionRow>, StorageError> {
        SessionRepository.list_by_principal(conn, principal_id, include_archived)
    }

    fn list_nonterminal_sessions(
        &self,
        conn: &ReadConn<'_>,
    ) -> Result<Vec<SessionRow>, StorageError> {
        SessionRepository.list_nonterminal(conn)
    }

    fn update_session_lifecycle(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        state: SessionState,
        archived_at: Option<Timestamp>,
        updated_at: Timestamp,
    ) -> Result<(), StorageError> {
        SessionRepository.update_lifecycle(tx, session_id, state, archived_at, updated_at)
    }

    fn list_turns(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<TurnRow>, StorageError> {
        TurnRepository.list_by_session(conn, session_id)
    }

    fn max_turn_ordinal(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<u64, StorageError> {
        TurnRepository.max_ordinal(conn, session_id)
    }

    fn insert_turn(&self, tx: &WriteTx<'_>, row: &TurnRow) -> Result<(), StorageError> {
        TurnRepository.insert(tx, row)
    }

    fn update_turn_state_phase(
        &self,
        tx: &WriteTx<'_>,
        turn_id: &TurnId,
        state: TurnState,
        execution_phase: Option<TurnPhase>,
        updated_at: Timestamp,
    ) -> Result<(), StorageError> {
        TurnRepository.update_state_phase(tx, turn_id, state, execution_phase, updated_at)
    }

    fn list_tasks(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<TaskRow>, StorageError> {
        TaskRepository.list_by_session(conn, session_id)
    }

    fn insert_task(&self, tx: &WriteTx<'_>, row: &TaskRow) -> Result<(), StorageError> {
        TaskRepository.insert(tx, row)
    }

    fn list_agents(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Vec<AgentRow>, StorageError> {
        AgentRepository.list_by_session(conn, session_id)
    }

    fn insert_agent(&self, tx: &WriteTx<'_>, row: &AgentRow) -> Result<(), StorageError> {
        AgentRepository.insert(tx, row)
    }

    fn insert_agent_run(&self, tx: &WriteTx<'_>, row: &AgentRunRow) -> Result<(), StorageError> {
        AgentRunRepository.insert(tx, row)
    }

    fn latest_snapshot(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<SnapshotRow>, StorageError> {
        SnapshotRepository.latest_for_session(conn, session_id)
    }

    fn insert_snapshot(&self, tx: &WriteTx<'_>, row: &SnapshotRow) -> Result<(), StorageError> {
        SnapshotRepository.insert(tx, row)
    }

    fn last_event_sequence(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<u64, StorageError> {
        EventRepository.last_sequence_read(conn, session_id)
    }
}
