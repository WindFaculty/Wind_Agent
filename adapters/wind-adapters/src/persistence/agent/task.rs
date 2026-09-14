//! Tasks and task attempts.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_domain::{SessionId, TaskAttemptId, TaskId, TaskState, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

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

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskRepository;

impl TaskRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &TaskRow) -> Result<()> {
        tx.raw()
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
        conn.raw()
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
            .raw()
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
            .raw()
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
            .raw()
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
        tx.raw()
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
        conn.raw()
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
