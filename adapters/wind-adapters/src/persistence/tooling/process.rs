//! Process registry used by the sandbox executor.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{OperationId, SessionId, Timestamp, TurnId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct ProcessRegistryRow {
    pub process_id: String,
    pub operation_id: OperationId,
    pub attempt_id: Option<String>,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub os_pid: u32,
    pub executable: String,
    pub state: String,
    pub started_at: Timestamp,
    pub ended_at: Option<Timestamp>,
    pub exit_code: Option<i64>,
    pub runtime_generation: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessRegistryRepository;

impl ProcessRegistryRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ProcessRegistryRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO process_registry(process_id, operation_id, attempt_id, session_id,
                    turn_id, os_pid, executable, state, started_at, ended_at, exit_code,
                    runtime_generation)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                rusqlite::params![
                    row.process_id,
                    row.operation_id.as_str(),
                    row.attempt_id,
                    row.session_id.as_str(),
                    row.turn_id.as_ref().map(TurnId::as_str),
                    row.os_pid,
                    row.executable,
                    row.state,
                    row.started_at.to_rfc3339_utc(),
                    row.ended_at.map(Timestamp::to_rfc3339_utc),
                    row.exit_code,
                    row.runtime_generation,
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, process_id: &str) -> Result<Option<ProcessRegistryRow>> {
        conn.raw()
            .query_row(
                "SELECT process_id, operation_id, attempt_id, session_id, turn_id, os_pid,
                        executable, state, started_at, ended_at, exit_code, runtime_generation
                 FROM process_registry WHERE process_id = ?1",
                rusqlite::params![process_id],
                map_process,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn mark_ended(
        &self,
        tx: &WriteTx<'_>,
        process_id: &str,
        state: &str,
        exit_code: Option<i64>,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE process_registry SET state = ?2, exit_code = ?3, ended_at = ?4
                 WHERE process_id = ?1 AND ended_at IS NULL",
                rusqlite::params![process_id, state, exit_code, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    pub fn list_live(&self, conn: &ReadConn<'_>) -> Result<Vec<ProcessRegistryRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT process_id, operation_id, attempt_id, session_id, turn_id, os_pid,
                        executable, state, started_at, ended_at, exit_code, runtime_generation
                 FROM process_registry WHERE ended_at IS NULL ORDER BY started_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_process)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn list_by_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Vec<ProcessRegistryRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT process_id, operation_id, attempt_id, session_id, turn_id, os_pid,
                        executable, state, started_at, ended_at, exit_code, runtime_generation
                 FROM process_registry WHERE operation_id = ?1 ORDER BY started_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![operation_id.as_str()], map_process)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_process(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ProcessRegistryRow>> {
    let process_id: String = row.get(0)?;
    let operation_id: String = row.get(1)?;
    let attempt_id: Option<String> = row.get(2)?;
    let session_id: String = row.get(3)?;
    let turn_id: Option<String> = row.get(4)?;
    let os_pid: i64 = row.get(5)?;
    let executable: String = row.get(6)?;
    let state: String = row.get(7)?;
    let started_at: String = row.get(8)?;
    let ended_at: Option<String> = row.get(9)?;
    let exit_code: Option<i64> = row.get(10)?;
    let runtime_generation: String = row.get(11)?;
    Ok((|| {
        Ok(ProcessRegistryRow {
            process_id,
            operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
            attempt_id,
            session_id: parse_id(session_id, SessionId::new, "session_id")?,
            turn_id: turn_id
                .map(|value| parse_id(value, TurnId::new, "turn_id"))
                .transpose()?,
            os_pid: os_pid as u32,
            executable,
            state,
            started_at: parse_timestamp(started_at)?,
            ended_at: parse_optional_timestamp(ended_at)?,
            exit_code,
            runtime_generation,
        })
    })())
}
