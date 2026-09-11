//! Repository layer (G02-03): the only place that knows the SQLite schema.
//!
//! Repositories never commit and never decide lifecycle transitions: domain and
//! application services decide, repositories persist inside the caller's unit
//! of work.

use crate::error::StorageError;
use crate::reader::ReadConn;
use crate::writer::WriteTx;
use rusqlite::{Connection, OptionalExtension};
use wind_domain::{
    AgentId, AgentRunId, AgentState, ArtifactId, CommandId, CorrelationId, EventId, IdempotencyKey,
    PrincipalId, SessionId, SessionMode, SessionState, SnapshotId, TaskAttemptId, TaskId,
    TaskState, Timestamp, TurnId, TurnPhase, TurnState, WorkspaceId,
};

type Result<T> = std::result::Result<T, StorageError>;

fn corrupt(field: &str, value: String) -> StorageError {
    StorageError::Corrupt(format!("invalid {field} value in database: {value:?}"))
}

fn parse_timestamp(value: String) -> Result<Timestamp> {
    Timestamp::parse(&value).map_err(|_| corrupt("timestamp", value))
}

fn parse_optional_timestamp(value: Option<String>) -> Result<Option<Timestamp>> {
    value.map(parse_timestamp).transpose()
}

fn state_parse<T>(value: String, parse: impl Fn(&str) -> Option<T>, field: &str) -> Result<T> {
    parse(&value).ok_or_else(|| corrupt(field, value))
}

// ---------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrincipalRow {
    pub principal_id: PrincipalId,
    pub kind: String,
    pub display_name: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceRow {
    pub workspace_id: WorkspaceId,
    pub principal_id: PrincipalId,
    pub canonical_root: String,
    pub created_at: Timestamp,
    pub archived_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRow {
    pub session_id: SessionId,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub state: SessionState,
    pub revision: u64,
    pub mode: SessionMode,
    pub forked_from_session_id: Option<SessionId>,
    pub archived_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnRow {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub ordinal: u64,
    pub state: TurnState,
    pub execution_phase: Option<TurnPhase>,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow {
    pub task_id: TaskId,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub state: TaskState,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskAttemptRow {
    pub attempt_id: TaskAttemptId,
    pub task_id: TaskId,
    pub attempt_number: u64,
    pub state: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    pub agent_id: AgentId,
    pub session_id: SessionId,
    pub state: AgentState,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRunRow {
    pub run_id: AgentRunId,
    pub agent_id: AgentId,
    pub turn_id: Option<TurnId>,
    pub state: AgentState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRow {
    pub event_id: EventId,
    pub session_id: SessionId,
    pub sequence: u64,
    pub kind: String,
    pub schema_version: u32,
    pub correlation_id: CorrelationId,
    pub causation_id: Option<String>,
    pub occurred_at: Timestamp,
    pub durability: String,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdempotencyRow {
    pub scope: String,
    pub idempotency_key: IdempotencyKey,
    pub command_id: CommandId,
    pub command_kind: String,
    pub payload_hash: String,
    pub disposition: String,
    pub committed_version: u64,
    pub event_cursor: Option<String>,
    pub result: Option<String>,
    pub received_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtifactRow {
    pub artifact_id: ArtifactId,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub kind: String,
    pub storage_key: String,
    pub size: u64,
    pub content_hash: String,
    pub mime_type: Option<String>,
    pub status: String,
    pub provenance: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRow {
    pub snapshot_id: SnapshotId,
    pub session_id: SessionId,
    pub snapshot_version: u32,
    pub schema_version: u32,
    pub event_cursor: u64,
    pub checksum: String,
    pub rel_path: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanRow {
    pub rel_path: String,
    pub kind: String,
    pub first_seen_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
}

// ---------------------------------------------------------------------------
// Principal
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct PrincipalRepository;

impl PrincipalRepository {
    pub fn upsert(&self, tx: &WriteTx<'_>, row: &PrincipalRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO principals(principal_id, kind, display_name, created_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(principal_id) DO UPDATE SET
                   kind = excluded.kind,
                   display_name = excluded.display_name",
                rusqlite::params![
                    row.principal_id.as_str(),
                    row.kind,
                    row.display_name,
                    row.created_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &PrincipalId) -> Result<Option<PrincipalRow>> {
        conn.connection
            .query_row(
                "SELECT principal_id, kind, display_name, created_at FROM principals WHERE principal_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, kind, display_name, created_at)| {
                Ok(PrincipalRow {
                    principal_id: PrincipalId::new(id)
                        .map_err(|e| corrupt("principal_id", e.to_string()))?,
                    kind,
                    display_name,
                    created_at: parse_timestamp(created_at)?,
                })
            })
            .transpose()
    }
}

// ---------------------------------------------------------------------------
// Workspace
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkspaceRepository;

impl WorkspaceRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &WorkspaceRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at, archived_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    row.workspace_id.as_str(),
                    row.principal_id.as_str(),
                    row.canonical_root,
                    row.created_at.to_rfc3339_utc(),
                    row.archived_at.map(|ts| ts.to_rfc3339_utc())
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &WorkspaceId) -> Result<Option<WorkspaceRow>> {
        conn.connection
            .query_row(
                "SELECT workspace_id, principal_id, canonical_root, created_at, archived_at
                 FROM workspaces WHERE workspace_id = ?1",
                rusqlite::params![id.as_str()],
                map_workspace_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn find_by_root(
        &self,
        conn: &ReadConn<'_>,
        canonical_root: &str,
    ) -> Result<Option<WorkspaceRow>> {
        conn.connection
            .query_row(
                "SELECT workspace_id, principal_id, canonical_root, created_at, archived_at
                 FROM workspaces WHERE canonical_root = ?1",
                rusqlite::params![canonical_root],
                map_workspace_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list(&self, conn: &ReadConn<'_>, principal: &PrincipalId) -> Result<Vec<WorkspaceRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT workspace_id, principal_id, canonical_root, created_at, archived_at
                 FROM workspaces WHERE principal_id = ?1 ORDER BY created_at, workspace_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![principal.as_str()], map_workspace_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_workspace_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<WorkspaceRow>> {
    let id: String = row.get(0)?;
    let principal: String = row.get(1)?;
    let canonical_root: String = row.get(2)?;
    let created_at: String = row.get(3)?;
    let archived_at: Option<String> = row.get(4)?;
    Ok((|| {
        Ok(WorkspaceRow {
            workspace_id: WorkspaceId::new(id)
                .map_err(|e| corrupt("workspace_id", e.to_string()))?,
            principal_id: PrincipalId::new(principal)
                .map_err(|e| corrupt("principal_id", e.to_string()))?,
            canonical_root,
            created_at: parse_timestamp(created_at)?,
            archived_at: parse_optional_timestamp(archived_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// Session
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct SessionRepository;

impl SessionRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &SessionRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision, mode,
                                      forked_from_session_id, archived_at, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.session_id.as_str(),
                    row.principal_id.as_str(),
                    row.workspace_id.as_str(),
                    row.state.as_str(),
                    row.revision as i64,
                    row.mode.as_str(),
                    row.forked_from_session_id.as_ref().map(|id| id.as_str()),
                    row.archived_at.map(|ts| ts.to_rfc3339_utc()),
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &SessionId) -> Result<Option<SessionRow>> {
        conn.connection
            .query_row(
                SESSION_SELECT,
                rusqlite::params![id.as_str()],
                map_session_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn update_lifecycle(
        &self,
        tx: &WriteTx<'_>,
        id: &SessionId,
        state: SessionState,
        archived_at: Option<Timestamp>,
        updated_at: Timestamp,
    ) -> Result<()> {
        let changed = tx
            .connection
            .execute(
                "UPDATE sessions
                 SET state = ?2, revision = revision + 1, archived_at = ?3, updated_at = ?4
                 WHERE session_id = ?1",
                rusqlite::params![
                    id.as_str(),
                    state.as_str(),
                    archived_at.map(|ts| ts.to_rfc3339_utc()),
                    updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                kind: "session",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn list_by_principal(
        &self,
        conn: &ReadConn<'_>,
        principal: &PrincipalId,
        include_archived: bool,
    ) -> Result<Vec<SessionRow>> {
        let sql = if include_archived {
            "SELECT session_id, principal_id, workspace_id, state, revision, mode,
                    forked_from_session_id, archived_at, created_at, updated_at
             FROM sessions WHERE principal_id = ?1 ORDER BY created_at, session_id"
        } else {
            "SELECT session_id, principal_id, workspace_id, state, revision, mode,
                    forked_from_session_id, archived_at, created_at, updated_at
             FROM sessions WHERE principal_id = ?1 AND archived_at IS NULL
             ORDER BY created_at, session_id"
        };
        let mut statement = conn.connection.prepare(sql).map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![principal.as_str()], map_session_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_nonterminal(&self, conn: &ReadConn<'_>) -> Result<Vec<SessionRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT session_id, principal_id, workspace_id, state, revision, mode,
                        forked_from_session_id, archived_at, created_at, updated_at
                 FROM sessions
                 WHERE state IN ('CREATED','ACTIVE','PAUSED')
                 ORDER BY created_at, session_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_session_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

const SESSION_SELECT: &str = "SELECT session_id, principal_id, workspace_id, state, revision, mode,
        forked_from_session_id, archived_at, created_at, updated_at
 FROM sessions WHERE session_id = ?1";

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SessionRow>> {
    let session_id: String = row.get(0)?;
    let principal_id: String = row.get(1)?;
    let workspace_id: String = row.get(2)?;
    let state: String = row.get(3)?;
    let revision: i64 = row.get(4)?;
    let mode: String = row.get(5)?;
    let forked_from: Option<String> = row.get(6)?;
    let archived_at: Option<String> = row.get(7)?;
    let created_at: String = row.get(8)?;
    let updated_at: String = row.get(9)?;
    Ok((|| {
        Ok(SessionRow {
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            principal_id: PrincipalId::new(principal_id)
                .map_err(|e| corrupt("principal_id", e.to_string()))?,
            workspace_id: WorkspaceId::new(workspace_id)
                .map_err(|e| corrupt("workspace_id", e.to_string()))?,
            state: state_parse(state, SessionState::parse, "session.state")?,
            revision: revision as u64,
            mode: state_parse(mode, SessionMode::parse, "session.mode")?,
            forked_from_session_id: forked_from
                .map(|value| {
                    SessionId::new(value).map_err(|e| corrupt("session_id", e.to_string()))
                })
                .transpose()?,
            archived_at: parse_optional_timestamp(archived_at)?,
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// Turn
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct TurnRepository;

impl TurnRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TurnRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO turns(turn_id, session_id, ordinal, state, execution_phase,
                                   revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.turn_id.as_str(),
                    row.session_id.as_str(),
                    row.ordinal as i64,
                    row.state.as_str(),
                    row.execution_phase.map(|phase| phase.as_str()),
                    row.revision as i64,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &TurnId) -> Result<Option<TurnRow>> {
        conn.connection
            .query_row(TURN_SELECT, rusqlite::params![id.as_str()], map_turn_row)
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<TurnRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT turn_id, session_id, ordinal, state, execution_phase, revision,
                        created_at, updated_at
                 FROM turns WHERE session_id = ?1 ORDER BY ordinal",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_turn_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn max_ordinal(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let value: Option<i64> = conn
            .connection
            .query_row(
                "SELECT MAX(ordinal) FROM turns WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.unwrap_or(0) as u64)
    }

    pub fn update_state_phase(
        &self,
        tx: &WriteTx<'_>,
        id: &TurnId,
        state: TurnState,
        phase: Option<TurnPhase>,
        updated_at: Timestamp,
    ) -> Result<()> {
        let changed = tx
            .connection
            .execute(
                "UPDATE turns
                 SET state = ?2, execution_phase = ?3, revision = revision + 1, updated_at = ?4
                 WHERE turn_id = ?1",
                rusqlite::params![
                    id.as_str(),
                    state.as_str(),
                    phase.map(|phase| phase.as_str()),
                    updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                kind: "turn",
                id: id.to_string(),
            });
        }
        Ok(())
    }
}

const TURN_SELECT: &str = "SELECT turn_id, session_id, ordinal, state, execution_phase, revision,
        created_at, updated_at FROM turns WHERE turn_id = ?1";

fn map_turn_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TurnRow>> {
    let turn_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let ordinal: i64 = row.get(2)?;
    let state: String = row.get(3)?;
    let phase: Option<String> = row.get(4)?;
    let revision: i64 = row.get(5)?;
    let created_at: String = row.get(6)?;
    let updated_at: String = row.get(7)?;
    Ok((|| {
        Ok(TurnRow {
            turn_id: TurnId::new(turn_id).map_err(|e| corrupt("turn_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            ordinal: ordinal as u64,
            state: state_parse(state, TurnState::parse, "turn.state")?,
            execution_phase: phase
                .map(|value| {
                    TurnPhase::parse(&value).ok_or_else(|| corrupt("turn.execution_phase", value))
                })
                .transpose()?,
            revision: revision as u64,
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// Task / attempt / agent / run
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskRepository;

impl TaskRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TaskRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO tasks(task_id, session_id, turn_id, state, revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    row.task_id.as_str(),
                    row.session_id.as_str(),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.state.as_str(),
                    row.revision as i64,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &TaskId) -> Result<Option<TaskRow>> {
        conn.connection
            .query_row(
                "SELECT task_id, session_id, turn_id, state, revision, created_at, updated_at
                 FROM tasks WHERE task_id = ?1",
                rusqlite::params![id.as_str()],
                map_task_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<TaskRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT task_id, session_id, turn_id, state, revision, created_at, updated_at
                 FROM tasks WHERE session_id = ?1 ORDER BY created_at, task_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_task_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn update_state(
        &self,
        tx: &WriteTx<'_>,
        id: &TaskId,
        state: TaskState,
        updated_at: Timestamp,
    ) -> Result<()> {
        let changed = tx
            .connection
            .execute(
                "UPDATE tasks SET state = ?2, revision = revision + 1, updated_at = ?3
                 WHERE task_id = ?1",
                rusqlite::params![id.as_str(), state.as_str(), updated_at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        if changed == 0 {
            return Err(StorageError::NotFound {
                kind: "task",
                id: id.to_string(),
            });
        }
        Ok(())
    }

    pub fn count_nonterminal(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row(
                "SELECT COUNT(*) FROM tasks
                 WHERE session_id = ?1 AND state NOT IN ('COMPLETED','FAILED','CANCELLED')",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn map_task_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TaskRow>> {
    let task_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let turn_id: Option<String> = row.get(2)?;
    let state: String = row.get(3)?;
    let revision: i64 = row.get(4)?;
    let created_at: String = row.get(5)?;
    let updated_at: String = row.get(6)?;
    Ok((|| {
        Ok(TaskRow {
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            turn_id: turn_id
                .map(|value| TurnId::new(value).map_err(|e| corrupt("turn_id", e.to_string())))
                .transpose()?,
            state: state_parse(state, TaskState::parse, "task.state")?,
            revision: revision as u64,
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
        })
    })())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskAttemptRepository;

impl TaskAttemptRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TaskAttemptRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO task_attempts(attempt_id, task_id, attempt_number, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.attempt_id.as_str(),
                    row.task_id.as_str(),
                    row.attempt_number as i64,
                    row.state,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &TaskAttemptId) -> Result<Option<TaskAttemptRow>> {
        conn.connection
            .query_row(
                "SELECT attempt_id, task_id, attempt_number, state, created_at, updated_at
                 FROM task_attempts WHERE attempt_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, task, number, state, created, updated)| {
                Ok(TaskAttemptRow {
                    attempt_id: TaskAttemptId::new(id)
                        .map_err(|e| corrupt("attempt_id", e.to_string()))?,
                    task_id: TaskId::new(task).map_err(|e| corrupt("task_id", e.to_string()))?,
                    attempt_number: number as u64,
                    state,
                    created_at: parse_timestamp(created)?,
                    updated_at: parse_timestamp(updated)?,
                })
            })
            .transpose()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AgentRepository;

impl AgentRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &AgentRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO agents(agent_id, session_id, state, revision, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.agent_id.as_str(),
                    row.session_id.as_str(),
                    row.state.as_str(),
                    row.revision as i64,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &AgentId) -> Result<Option<AgentRow>> {
        conn.connection
            .query_row(
                "SELECT agent_id, session_id, state, revision, created_at, updated_at
                 FROM agents WHERE agent_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, session, state, revision, created, updated)| {
                Ok(AgentRow {
                    agent_id: AgentId::new(id).map_err(|e| corrupt("agent_id", e.to_string()))?,
                    session_id: SessionId::new(session)
                        .map_err(|e| corrupt("session_id", e.to_string()))?,
                    state: state_parse(state, AgentState::parse, "agent.state")?,
                    revision: revision as u64,
                    created_at: parse_timestamp(created)?,
                    updated_at: parse_timestamp(updated)?,
                })
            })
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<AgentRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT agent_id, session_id, state, revision, created_at, updated_at
                 FROM agents WHERE session_id = ?1 ORDER BY created_at, agent_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, String>(5)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (id, session, state, revision, created, updated) =
                row.map_err(StorageError::from)?;
            out.push(AgentRow {
                agent_id: AgentId::new(id).map_err(|e| corrupt("agent_id", e.to_string()))?,
                session_id: SessionId::new(session)
                    .map_err(|e| corrupt("session_id", e.to_string()))?,
                state: state_parse(state, AgentState::parse, "agent.state")?,
                revision: revision as u64,
                created_at: parse_timestamp(created)?,
                updated_at: parse_timestamp(updated)?,
            });
        }
        Ok(out)
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct AgentRunRepository;

impl AgentRunRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &AgentRunRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO agent_runs(run_id, agent_id, turn_id, state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.run_id.as_str(),
                    row.agent_id.as_str(),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.state.as_str(),
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &AgentRunId) -> Result<Option<AgentRunRow>> {
        conn.connection
            .query_row(
                "SELECT run_id, agent_id, turn_id, state, created_at, updated_at
                 FROM agent_runs WHERE run_id = ?1",
                rusqlite::params![id.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(|(id, agent, turn, state, created, updated)| {
                Ok(AgentRunRow {
                    run_id: AgentRunId::new(id).map_err(|e| corrupt("run_id", e.to_string()))?,
                    agent_id: AgentId::new(agent)
                        .map_err(|e| corrupt("agent_id", e.to_string()))?,
                    turn_id: turn
                        .map(|value| {
                            TurnId::new(value).map_err(|e| corrupt("turn_id", e.to_string()))
                        })
                        .transpose()?,
                    state: state_parse(state, AgentState::parse, "agent_run.state")?,
                    created_at: parse_timestamp(created)?,
                    updated_at: parse_timestamp(updated)?,
                })
            })
            .transpose()
    }
}

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct EventRepository;

impl EventRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &EventRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO events(event_id, session_id, sequence, kind, schema_version,
                                    correlation_id, causation_id, occurred_at, durability, payload)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.event_id.as_str(),
                    row.session_id.as_str(),
                    row.sequence as i64,
                    row.kind,
                    row.schema_version,
                    row.correlation_id.as_str(),
                    row.causation_id,
                    row.occurred_at.to_rfc3339_utc(),
                    row.durability,
                    row.payload
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn last_sequence(&self, tx: &WriteTx<'_>, session: &SessionId) -> Result<u64> {
        let value: Option<i64> = tx
            .connection
            .query_row(
                "SELECT MAX(sequence) FROM events WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.unwrap_or(0) as u64)
    }

    pub fn last_sequence_read(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let value: Option<i64> = conn
            .connection
            .query_row(
                "SELECT MAX(sequence) FROM events WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(value.unwrap_or(0) as u64)
    }

    pub fn read_after(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
        after_sequence: u64,
        limit: u64,
    ) -> Result<Vec<EventRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT event_id, session_id, sequence, kind, schema_version, correlation_id,
                        causation_id, occurred_at, durability, payload
                 FROM events WHERE session_id = ?1 AND sequence > ?2
                 ORDER BY sequence LIMIT ?3",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(
                rusqlite::params![session.as_str(), after_sequence as i64, limit as i64],
                map_event_row,
            )
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn count(&self, conn: &ReadConn<'_>, session: &SessionId) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row(
                "SELECT COUNT(*) FROM events WHERE session_id = ?1",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }

    pub fn count_duplicate_sequences(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row(
                "SELECT COUNT(*) FROM (
                   SELECT session_id, sequence FROM events
                   GROUP BY session_id, sequence HAVING COUNT(*) > 1
                 )",
                [],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn map_event_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<EventRow>> {
    let event_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let sequence: i64 = row.get(2)?;
    let kind: String = row.get(3)?;
    let schema_version: u32 = row.get(4)?;
    let correlation_id: String = row.get(5)?;
    let causation_id: Option<String> = row.get(6)?;
    let occurred_at: String = row.get(7)?;
    let durability: String = row.get(8)?;
    let payload: String = row.get(9)?;
    Ok((|| {
        Ok(EventRow {
            event_id: EventId::new(event_id).map_err(|e| corrupt("event_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            sequence: sequence as u64,
            kind,
            schema_version,
            correlation_id: CorrelationId::new(correlation_id)
                .map_err(|e| corrupt("correlation_id", e.to_string()))?,
            causation_id,
            occurred_at: parse_timestamp(occurred_at)?,
            durability,
            payload,
        })
    })())
}

// ---------------------------------------------------------------------------
// Idempotency
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct CommandIdempotencyRepository;

impl CommandIdempotencyRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &IdempotencyRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO command_idempotency(scope, idempotency_key, command_id, command_kind,
                                                 payload_hash, disposition, committed_version,
                                                 event_cursor, result, received_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.scope,
                    row.idempotency_key.as_str(),
                    row.command_id.as_str(),
                    row.command_kind,
                    row.payload_hash,
                    row.disposition,
                    row.committed_version as i64,
                    row.event_cursor,
                    row.result,
                    row.received_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(
        &self,
        tx: &WriteTx<'_>,
        scope: &str,
        key: &IdempotencyKey,
    ) -> Result<Option<IdempotencyRow>> {
        tx.connection
            .query_row(
                "SELECT scope, idempotency_key, command_id, command_kind, payload_hash,
                        disposition, committed_version, event_cursor, result, received_at
                 FROM command_idempotency WHERE scope = ?1 AND idempotency_key = ?2",
                rusqlite::params![scope, key.as_str()],
                map_idempotency_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn get_read(
        &self,
        conn: &ReadConn<'_>,
        scope: &str,
        key: &IdempotencyKey,
    ) -> Result<Option<IdempotencyRow>> {
        conn.connection
            .query_row(
                "SELECT scope, idempotency_key, command_id, command_kind, payload_hash,
                        disposition, committed_version, event_cursor, result, received_at
                 FROM command_idempotency WHERE scope = ?1 AND idempotency_key = ?2",
                rusqlite::params![scope, key.as_str()],
                map_idempotency_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row("SELECT COUNT(*) FROM command_idempotency", [], |row| {
                row.get(0)
            })
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn map_idempotency_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<IdempotencyRow>> {
    let scope: String = row.get(0)?;
    let key: String = row.get(1)?;
    let command_id: String = row.get(2)?;
    let command_kind: String = row.get(3)?;
    let payload_hash: String = row.get(4)?;
    let disposition: String = row.get(5)?;
    let committed_version: i64 = row.get(6)?;
    let event_cursor: Option<String> = row.get(7)?;
    let result: Option<String> = row.get(8)?;
    let received_at: String = row.get(9)?;
    Ok((|| {
        Ok(IdempotencyRow {
            scope,
            idempotency_key: IdempotencyKey::new(key)
                .map_err(|e| StorageError::Corrupt(e.to_string()))?,
            command_id: CommandId::new(command_id)
                .map_err(|e| corrupt("command_id", e.to_string()))?,
            command_kind,
            payload_hash,
            disposition,
            committed_version: committed_version as u64,
            event_cursor,
            result,
            received_at: parse_timestamp(received_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// Artifact / snapshot / orphan ledger
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
pub struct ArtifactRepository;

impl ArtifactRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ArtifactRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO artifacts(artifact_id, session_id, turn_id, kind, storage_key, size,
                                       content_hash, mime_type, status, provenance, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                rusqlite::params![
                    row.artifact_id.as_str(),
                    row.session_id.as_ref().map(|id| id.as_str()),
                    row.turn_id.as_ref().map(|id| id.as_str()),
                    row.kind,
                    row.storage_key,
                    row.size as i64,
                    row.content_hash,
                    row.mime_type,
                    row.status,
                    row.provenance,
                    row.created_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &ArtifactId) -> Result<Option<ArtifactRow>> {
        conn.connection
            .query_row(
                "SELECT artifact_id, session_id, turn_id, kind, storage_key, size, content_hash,
                        mime_type, status, provenance, created_at
                 FROM artifacts WHERE artifact_id = ?1",
                rusqlite::params![id.as_str()],
                map_artifact_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<ArtifactRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT artifact_id, session_id, turn_id, kind, storage_key, size, content_hash,
                        mime_type, status, provenance, created_at
                 FROM artifacts WHERE session_id = ?1 ORDER BY created_at, artifact_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_artifact_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_all(&self, conn: &ReadConn<'_>) -> Result<Vec<ArtifactRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT artifact_id, session_id, turn_id, kind, storage_key, size, content_hash,
                        mime_type, status, provenance, created_at
                 FROM artifacts ORDER BY created_at, artifact_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_artifact_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn storage_key_exists(&self, conn: &ReadConn<'_>, key: &str) -> Result<bool> {
        let count: i64 = conn
            .connection
            .query_row(
                "SELECT COUNT(*) FROM artifacts WHERE storage_key = ?1",
                rusqlite::params![key],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count > 0)
    }
}

fn map_artifact_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ArtifactRow>> {
    let artifact_id: String = row.get(0)?;
    let session_id: Option<String> = row.get(1)?;
    let turn_id: Option<String> = row.get(2)?;
    let kind: String = row.get(3)?;
    let storage_key: String = row.get(4)?;
    let size: i64 = row.get(5)?;
    let content_hash: String = row.get(6)?;
    let mime_type: Option<String> = row.get(7)?;
    let status: String = row.get(8)?;
    let provenance: Option<String> = row.get(9)?;
    let created_at: String = row.get(10)?;
    Ok((|| {
        Ok(ArtifactRow {
            artifact_id: ArtifactId::new(artifact_id)
                .map_err(|e| corrupt("artifact_id", e.to_string()))?,
            session_id: session_id
                .map(|value| {
                    SessionId::new(value).map_err(|e| corrupt("session_id", e.to_string()))
                })
                .transpose()?,
            turn_id: turn_id
                .map(|value| TurnId::new(value).map_err(|e| corrupt("turn_id", e.to_string())))
                .transpose()?,
            kind,
            storage_key,
            size: size as u64,
            content_hash,
            mime_type,
            status,
            provenance,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SnapshotRepository;

impl SnapshotRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &SnapshotRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO snapshots(snapshot_id, session_id, snapshot_version, schema_version,
                                       event_cursor, checksum, rel_path, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.snapshot_id.as_str(),
                    row.session_id.as_str(),
                    row.snapshot_version,
                    row.schema_version,
                    row.event_cursor as i64,
                    row.checksum,
                    row.rel_path,
                    row.created_at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &SnapshotId) -> Result<Option<SnapshotRow>> {
        conn.connection
            .query_row(
                "SELECT snapshot_id, session_id, snapshot_version, schema_version, event_cursor,
                        checksum, rel_path, created_at
                 FROM snapshots WHERE snapshot_id = ?1",
                rusqlite::params![id.as_str()],
                map_snapshot_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn latest_for_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Option<SnapshotRow>> {
        conn.connection
            .query_row(
                "SELECT snapshot_id, session_id, snapshot_version, schema_version, event_cursor,
                        checksum, rel_path, created_at
                 FROM snapshots WHERE session_id = ?1 ORDER BY event_cursor DESC LIMIT 1",
                rusqlite::params![session.as_str()],
                map_snapshot_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<SnapshotRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT snapshot_id, session_id, snapshot_version, schema_version, event_cursor,
                        checksum, rel_path, created_at
                 FROM snapshots WHERE session_id = ?1 ORDER BY event_cursor",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![session.as_str()], map_snapshot_row)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_snapshot_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<SnapshotRow>> {
    let snapshot_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let snapshot_version: u32 = row.get(2)?;
    let schema_version: u32 = row.get(3)?;
    let event_cursor: i64 = row.get(4)?;
    let checksum: String = row.get(5)?;
    let rel_path: String = row.get(6)?;
    let created_at: String = row.get(7)?;
    Ok((|| {
        Ok(SnapshotRow {
            snapshot_id: SnapshotId::new(snapshot_id)
                .map_err(|e| corrupt("snapshot_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            snapshot_version,
            schema_version,
            event_cursor: event_cursor as u64,
            checksum,
            rel_path,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ArtifactOrphanRepository;

impl ArtifactOrphanRepository {
    pub fn record(
        &self,
        tx: &WriteTx<'_>,
        rel_path: &str,
        kind: &str,
        at: Timestamp,
    ) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO artifact_orphans(rel_path, kind, first_seen_at, resolved_at)
                 VALUES (?1, ?2, ?3, NULL)
                 ON CONFLICT(rel_path) DO UPDATE SET kind = excluded.kind",
                rusqlite::params![rel_path, kind, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn resolve(&self, tx: &WriteTx<'_>, rel_path: &str, at: Timestamp) -> Result<()> {
        tx.connection
            .execute(
                "UPDATE artifact_orphans SET resolved_at = ?2 WHERE rel_path = ?1",
                rusqlite::params![rel_path, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list(self, conn: &ReadConn<'_>) -> Result<Vec<OrphanRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT rel_path, kind, first_seen_at, resolved_at FROM artifact_orphans
                 ORDER BY first_seen_at, rel_path",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (rel_path, kind, first_seen, resolved) = row.map_err(StorageError::from)?;
            out.push(OrphanRow {
                rel_path,
                kind,
                first_seen_at: parse_timestamp(first_seen)?,
                resolved_at: parse_optional_timestamp(resolved)?,
            });
        }
        Ok(out)
    }

    pub fn unresolved_count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row(
                "SELECT COUNT(*) FROM artifact_orphans WHERE resolved_at IS NULL",
                [],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

// ---------------------------------------------------------------------------
// Helpers used by recovery/introspection
// ---------------------------------------------------------------------------

/// Verify a foreign key reference exists, returning a typed conflict when not.
pub fn require_foreign_key(
    connection: &Connection,
    table: &str,
    key: &str,
    value: &str,
) -> Result<()> {
    let sql = format!("SELECT COUNT(*) FROM {table} WHERE {key} = ?1");
    let count: i64 = connection
        .query_row(&sql, rusqlite::params![value], |row| row.get(0))
        .map_err(StorageError::from)?;
    if count == 0 {
        Err(StorageError::Constraint(format!(
            "{table}.{key} does not reference an existing row: {value}"
        )))
    } else {
        Ok(())
    }
}
