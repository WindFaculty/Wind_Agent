//! Tool attempts ledger.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{OperationId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_tooling::lifecycle::ToolAttemptState;

#[derive(Debug, Clone, PartialEq)]
pub struct ToolAttemptRow {
    pub attempt_id: String,
    pub operation_id: OperationId,
    pub attempt_number: u32,
    pub state: ToolAttemptState,
    pub runtime_generation: String,
    pub dispatch_marker_at: Option<Timestamp>,
    pub process_id: Option<String>,
    pub os_pid: Option<u32>,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub execution_outcome: Option<String>,
    pub effect_status: Option<String>,
    pub exit_code: Option<i64>,
    pub output_json: Option<String>,
    pub error_json: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ToolAttemptRepository;

impl ToolAttemptRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ToolAttemptRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO tool_attempts(attempt_id, operation_id, attempt_number, state,
                    runtime_generation, dispatch_marker_at, process_id, os_pid, started_at,
                    finished_at, execution_outcome, effect_status, exit_code, output_json, error_json)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
                rusqlite::params![
                    row.attempt_id,
                    row.operation_id.as_str(),
                    row.attempt_number,
                    row.state.as_str(),
                    row.runtime_generation,
                    row.dispatch_marker_at.map(Timestamp::to_rfc3339_utc),
                    row.process_id,
                    row.os_pid,
                    row.started_at.map(Timestamp::to_rfc3339_utc),
                    row.finished_at.map(Timestamp::to_rfc3339_utc),
                    row.execution_outcome,
                    row.effect_status,
                    row.exit_code,
                    row.output_json,
                    row.error_json,
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, attempt_id: &str) -> Result<Option<ToolAttemptRow>> {
        conn.raw()
            .query_row(
                "SELECT attempt_id, operation_id, attempt_number, state, runtime_generation,
                        dispatch_marker_at, process_id, os_pid, started_at, finished_at,
                        execution_outcome, effect_status, exit_code, output_json, error_json
                 FROM tool_attempts WHERE attempt_id = ?1",
                rusqlite::params![attempt_id],
                map_attempt,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn latest_for_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Option<ToolAttemptRow>> {
        conn.raw()
            .query_row(
                "SELECT attempt_id, operation_id, attempt_number, state, runtime_generation,
                        dispatch_marker_at, process_id, os_pid, started_at, finished_at,
                        execution_outcome, effect_status, exit_code, output_json, error_json
                 FROM tool_attempts WHERE operation_id = ?1
                 ORDER BY attempt_number DESC LIMIT 1",
                rusqlite::params![operation_id.as_str()],
                map_attempt,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Vec<ToolAttemptRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT attempt_id, operation_id, attempt_number, state, runtime_generation,
                        dispatch_marker_at, process_id, os_pid, started_at, finished_at,
                        execution_outcome, effect_status, exit_code, output_json, error_json
                 FROM tool_attempts WHERE operation_id = ?1 ORDER BY attempt_number",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![operation_id.as_str()], map_attempt)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    /// Persist the dispatch marker *before* the side effect begins.
    pub fn mark_dispatching(
        &self,
        tx: &WriteTx<'_>,
        attempt_id: &str,
        from: ToolAttemptState,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE tool_attempts
                 SET state = 'DISPATCHING', dispatch_marker_at = ?3, started_at = COALESCE(started_at, ?3)
                 WHERE attempt_id = ?1 AND state = ?2",
                rusqlite::params![attempt_id, from.as_str(), at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    pub fn mark_running(
        &self,
        tx: &WriteTx<'_>,
        attempt_id: &str,
        process_id: Option<&str>,
        os_pid: Option<u32>,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE tool_attempts
                 SET state = 'RUNNING', process_id = ?2, os_pid = ?3, started_at = COALESCE(started_at, ?4)
                 WHERE attempt_id = ?1 AND state = 'DISPATCHING'",
                rusqlite::params![attempt_id, process_id, os_pid, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Persist the terminal attempt record. `outcome`/`effect` are nullable so
    /// an UNKNOWN result can be recorded honestly.
    #[allow(clippy::too_many_arguments)]
    pub fn finish(
        &self,
        tx: &WriteTx<'_>,
        attempt_id: &str,
        state: ToolAttemptState,
        outcome: Option<&str>,
        effect: Option<&str>,
        exit_code: Option<i64>,
        output_json: Option<&str>,
        error_json: Option<&str>,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE tool_attempts
                 SET state = ?2, execution_outcome = ?3, effect_status = ?4, exit_code = ?5,
                     output_json = ?6, error_json = ?7, finished_at = ?8
                 WHERE attempt_id = ?1 AND state IN ('PREPARED','DISPATCHING','RUNNING')",
                rusqlite::params![
                    attempt_id,
                    state.as_str(),
                    outcome,
                    effect,
                    exit_code,
                    output_json,
                    error_json,
                    at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }
}

fn map_attempt(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ToolAttemptRow>> {
    let attempt_id: String = row.get(0)?;
    let operation_id: String = row.get(1)?;
    let attempt_number: i64 = row.get(2)?;
    let state: String = row.get(3)?;
    let runtime_generation: String = row.get(4)?;
    let dispatch_marker_at: Option<String> = row.get(5)?;
    let process_id: Option<String> = row.get(6)?;
    let os_pid: Option<i64> = row.get(7)?;
    let started_at: Option<String> = row.get(8)?;
    let finished_at: Option<String> = row.get(9)?;
    let execution_outcome: Option<String> = row.get(10)?;
    let effect_status: Option<String> = row.get(11)?;
    let exit_code: Option<i64> = row.get(12)?;
    let output_json: Option<String> = row.get(13)?;
    let error_json: Option<String> = row.get(14)?;
    Ok((|| {
        Ok(ToolAttemptRow {
            attempt_id,
            operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
            attempt_number: attempt_number as u32,
            state: parse_state(state, ToolAttemptState::parse, "tool_attempt.state")?,
            runtime_generation,
            dispatch_marker_at: parse_optional_timestamp(dispatch_marker_at)?,
            process_id,
            os_pid: os_pid.map(|value| value as u32),
            started_at: parse_optional_timestamp(started_at)?,
            finished_at: parse_optional_timestamp(finished_at)?,
            execution_outcome,
            effect_status,
            exit_code,
            output_json,
            error_json,
        })
    })())
}
