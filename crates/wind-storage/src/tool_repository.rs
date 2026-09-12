//! G04 tool ledger repositories (migration 0004).
//!
//! Same rules as `repository.rs`: repositories never commit and never decide
//! lifecycle transitions; they persist inside the caller's unit of work.

use crate::error::StorageError;
use crate::reader::ReadConn;
use crate::writer::WriteTx;
use rusqlite::OptionalExtension;
use wind_domain::{
    ApprovalState, OperationId, PrincipalId, SessionId, TaskId, Timestamp, ToolAttemptState,
    ToolCallId, ToolOperationState, TurnId, VerificationState, WorkspaceId,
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

fn parse_state<T>(value: String, parse: impl Fn(&str) -> Option<T>, field: &str) -> Result<T> {
    parse(&value).ok_or_else(|| corrupt(field, value))
}

fn parse_id<T>(
    value: String,
    new: impl Fn(String) -> std::result::Result<T, wind_domain::IdError>,
    field: &str,
) -> Result<T> {
    new(value).map_err(|error| corrupt(field, error.to_string()))
}

// ---------------------------------------------------------------------------
// tool_operations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ToolOperationRow {
    pub operation_id: OperationId,
    pub tool_call_id: ToolCallId,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub task_id: Option<TaskId>,
    pub tool_id: String,
    pub tool_version: u32,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub arguments_json: String,
    pub arguments_hash: String,
    pub side_effect_class: String,
    pub state: ToolOperationState,
    pub policy_outcome: Option<String>,
    pub policy_reason: Option<String>,
    pub policy_version: Option<u32>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub authorized_at: Option<Timestamp>,
    pub dispatched_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub error_kind: Option<String>,
    pub error_code: Option<String>,
    pub error_message_safe: Option<String>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ToolOperationRepository;

impl ToolOperationRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ToolOperationRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO tool_operations(operation_id, tool_call_id, session_id, turn_id,
                    task_id, tool_id, tool_version, principal_id, workspace_id, arguments_json,
                    arguments_hash, side_effect_class, state, policy_outcome, policy_reason,
                    policy_version, created_at, updated_at, authorized_at, dispatched_at,
                    finished_at, error_kind, error_code, error_message_safe)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                         ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)",
                rusqlite::params![
                    row.operation_id.as_str(),
                    row.tool_call_id.as_str(),
                    row.session_id.as_str(),
                    row.turn_id.as_ref().map(TurnId::as_str),
                    row.task_id.as_ref().map(TaskId::as_str),
                    row.tool_id,
                    row.tool_version,
                    row.principal_id.as_str(),
                    row.workspace_id.as_str(),
                    row.arguments_json,
                    row.arguments_hash,
                    row.side_effect_class,
                    row.state.as_str(),
                    row.policy_outcome,
                    row.policy_reason,
                    row.policy_version,
                    row.created_at.to_rfc3339_utc(),
                    row.updated_at.to_rfc3339_utc(),
                    row.authorized_at.map(Timestamp::to_rfc3339_utc),
                    row.dispatched_at.map(Timestamp::to_rfc3339_utc),
                    row.finished_at.map(Timestamp::to_rfc3339_utc),
                    row.error_kind,
                    row.error_code,
                    row.error_message_safe,
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, id: &OperationId) -> Result<Option<ToolOperationRow>> {
        conn.connection
            .query_row(
                "SELECT operation_id, tool_call_id, session_id, turn_id, task_id, tool_id,
                        tool_version, principal_id, workspace_id, arguments_json, arguments_hash,
                        side_effect_class, state, policy_outcome, policy_reason, policy_version,
                        created_at, updated_at, authorized_at, dispatched_at, finished_at,
                        error_kind, error_code, error_message_safe
                 FROM tool_operations WHERE operation_id = ?1",
                rusqlite::params![id.as_str()],
                map_operation,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn get_tx(&self, tx: &WriteTx<'_>, id: &OperationId) -> Result<Option<ToolOperationRow>> {
        self.get(&tx.as_read(), id)
    }

    /// Record the policy decision on the operation (audit provenance).
    pub fn set_policy(
        &self,
        tx: &WriteTx<'_>,
        id: &OperationId,
        outcome: &str,
        reason: &str,
        version: u32,
        at: Timestamp,
    ) -> Result<()> {
        tx.connection
            .execute(
                "UPDATE tool_operations
                 SET policy_outcome = ?2, policy_reason = ?3, policy_version = ?4, updated_at = ?5
                 WHERE operation_id = ?1",
                rusqlite::params![id.as_str(), outcome, reason, version, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Compare-and-set state transition. Returns `false` when the operation was
    /// not in `from` (another actor won) or does not exist.
    pub fn transition(
        &self,
        tx: &WriteTx<'_>,
        id: &OperationId,
        from: ToolOperationState,
        to: ToolOperationState,
        at: Timestamp,
    ) -> Result<bool> {
        let finished = if to.is_terminal() {
            Some(at.to_rfc3339_utc())
        } else {
            None
        };
        let changed = tx
            .connection
            .execute(
                "UPDATE tool_operations
                 SET state = ?3, updated_at = ?4, finished_at = COALESCE(?5, finished_at),
                     authorized_at = CASE WHEN ?3 = 'AUTHORIZED' THEN ?4 ELSE authorized_at END,
                     dispatched_at = CASE WHEN ?3 IN ('DISPATCHING','DISPATCHED') THEN ?4 ELSE dispatched_at END
                 WHERE operation_id = ?1 AND state = ?2",
                rusqlite::params![
                    id.as_str(),
                    from.as_str(),
                    to.as_str(),
                    at.to_rfc3339_utc(),
                    finished
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    pub fn set_error(
        &self,
        tx: &WriteTx<'_>,
        id: &OperationId,
        kind: &str,
        code: &str,
        message_safe: &str,
        at: Timestamp,
    ) -> Result<()> {
        tx.connection
            .execute(
                "UPDATE tool_operations
                 SET error_kind = ?2, error_code = ?3, error_message_safe = ?4, updated_at = ?5
                 WHERE operation_id = ?1",
                rusqlite::params![id.as_str(), kind, code, message_safe, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_nonterminal(&self, conn: &ReadConn<'_>) -> Result<Vec<ToolOperationRow>> {
        query_operations(
            conn,
            "WHERE state NOT IN ('SUCCEEDED','FAILED','DENIED','CANCELLED')
             ORDER BY created_at, operation_id",
            rusqlite::params![],
        )
    }

    /// Operations that may have produced a side effect and need reconciliation.
    pub fn list_may_have_side_effects(&self, conn: &ReadConn<'_>) -> Result<Vec<ToolOperationRow>> {
        query_operations(
            conn,
            "WHERE state IN ('DISPATCHING','DISPATCHED','OUTCOME_UNKNOWN')
             ORDER BY created_at, operation_id",
            rusqlite::params![],
        )
    }

    pub fn list_by_turn(
        &self,
        conn: &ReadConn<'_>,
        turn: &TurnId,
    ) -> Result<Vec<ToolOperationRow>> {
        query_operations(
            conn,
            "WHERE turn_id = ?1 ORDER BY created_at, operation_id",
            rusqlite::params![turn.as_str()],
        )
    }

    pub fn list_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<Vec<ToolOperationRow>> {
        query_operations(
            conn,
            "WHERE session_id = ?1 ORDER BY created_at, operation_id",
            rusqlite::params![session.as_str()],
        )
    }

    pub fn count_nonterminal_by_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<u64> {
        let count: i64 = conn
            .connection
            .query_row(
                "SELECT COUNT(*) FROM tool_operations
                 WHERE session_id = ?1
                   AND state NOT IN ('SUCCEEDED','FAILED','DENIED','CANCELLED')",
                rusqlite::params![session.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(count as u64)
    }
}

fn query_operations(
    conn: &ReadConn<'_>,
    tail: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<ToolOperationRow>> {
    let sql = format!(
        "SELECT operation_id, tool_call_id, session_id, turn_id, task_id, tool_id,
                tool_version, principal_id, workspace_id, arguments_json, arguments_hash,
                side_effect_class, state, policy_outcome, policy_reason, policy_version,
                created_at, updated_at, authorized_at, dispatched_at, finished_at,
                error_kind, error_code, error_message_safe
         FROM tool_operations {tail}"
    );
    let mut statement = conn.connection.prepare(&sql).map_err(StorageError::from)?;
    let rows = statement
        .query_map(params, map_operation)
        .map_err(StorageError::from)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)??);
    }
    Ok(out)
}

fn map_operation(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ToolOperationRow>> {
    let operation_id: String = row.get(0)?;
    let tool_call_id: String = row.get(1)?;
    let session_id: String = row.get(2)?;
    let turn_id: Option<String> = row.get(3)?;
    let task_id: Option<String> = row.get(4)?;
    let tool_id: String = row.get(5)?;
    let tool_version: i64 = row.get(6)?;
    let principal_id: String = row.get(7)?;
    let workspace_id: String = row.get(8)?;
    let arguments_json: String = row.get(9)?;
    let arguments_hash: String = row.get(10)?;
    let side_effect_class: String = row.get(11)?;
    let state: String = row.get(12)?;
    let policy_outcome: Option<String> = row.get(13)?;
    let policy_reason: Option<String> = row.get(14)?;
    let policy_version: Option<i64> = row.get(15)?;
    let created_at: String = row.get(16)?;
    let updated_at: String = row.get(17)?;
    let authorized_at: Option<String> = row.get(18)?;
    let dispatched_at: Option<String> = row.get(19)?;
    let finished_at: Option<String> = row.get(20)?;
    let error_kind: Option<String> = row.get(21)?;
    let error_code: Option<String> = row.get(22)?;
    let error_message_safe: Option<String> = row.get(23)?;
    Ok((|| {
        Ok(ToolOperationRow {
            operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
            tool_call_id: parse_id(tool_call_id, ToolCallId::new, "tool_call_id")?,
            session_id: parse_id(session_id, SessionId::new, "session_id")?,
            turn_id: turn_id
                .map(|value| parse_id(value, TurnId::new, "turn_id"))
                .transpose()?,
            task_id: task_id
                .map(|value| parse_id(value, TaskId::new, "task_id"))
                .transpose()?,
            tool_id,
            tool_version: tool_version as u32,
            principal_id: parse_id(principal_id, PrincipalId::new, "principal_id")?,
            workspace_id: parse_id(workspace_id, WorkspaceId::new, "workspace_id")?,
            arguments_json,
            arguments_hash,
            side_effect_class,
            state: parse_state(state, ToolOperationState::parse, "tool_operation.state")?,
            policy_outcome,
            policy_reason,
            policy_version: policy_version.map(|value| value as u32),
            created_at: parse_timestamp(created_at)?,
            updated_at: parse_timestamp(updated_at)?,
            authorized_at: parse_optional_timestamp(authorized_at)?,
            dispatched_at: parse_optional_timestamp(dispatched_at)?,
            finished_at: parse_optional_timestamp(finished_at)?,
            error_kind,
            error_code,
            error_message_safe,
        })
    })())
}

// ---------------------------------------------------------------------------
// tool_attempts
// ---------------------------------------------------------------------------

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
        tx.connection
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
        conn.connection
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
        conn.connection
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
            .connection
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
            .connection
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
            .connection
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
            .connection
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

// ---------------------------------------------------------------------------
// tool_results
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ToolResultRow {
    pub result_id: String,
    pub tool_call_id: String,
    pub operation_id: OperationId,
    pub attempt_id: Option<String>,
    pub execution_outcome: String,
    pub effect_status: String,
    pub output_json: String,
    pub evidence_json: String,
    pub final_result: bool,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ToolResultRepository;

impl ToolResultRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ToolResultRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO tool_results(result_id, tool_call_id, operation_id, attempt_id,
                    execution_outcome, effect_status, output_json, evidence_json, final, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.result_id,
                    row.tool_call_id,
                    row.operation_id.as_str(),
                    row.attempt_id,
                    row.execution_outcome,
                    row.effect_status,
                    row.output_json,
                    row.evidence_json,
                    if row.final_result { 1 } else { 0 },
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get_by_call(
        &self,
        conn: &ReadConn<'_>,
        tool_call_id: &ToolCallId,
    ) -> Result<Option<ToolResultRow>> {
        conn.connection
            .query_row(
                "SELECT result_id, tool_call_id, operation_id, attempt_id, execution_outcome,
                        effect_status, output_json, evidence_json, final, created_at
                 FROM tool_results WHERE tool_call_id = ?1",
                rusqlite::params![tool_call_id.as_str()],
                map_result,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Vec<ToolResultRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT result_id, tool_call_id, operation_id, attempt_id, execution_outcome,
                        effect_status, output_json, evidence_json, final, created_at
                 FROM tool_results WHERE operation_id = ?1 ORDER BY created_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![operation_id.as_str()], map_result)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

fn map_result(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ToolResultRow>> {
    let result_id: String = row.get(0)?;
    let tool_call_id: String = row.get(1)?;
    let operation_id: String = row.get(2)?;
    let attempt_id: Option<String> = row.get(3)?;
    let execution_outcome: String = row.get(4)?;
    let effect_status: String = row.get(5)?;
    let output_json: String = row.get(6)?;
    let evidence_json: String = row.get(7)?;
    let final_result: i64 = row.get(8)?;
    let created_at: String = row.get(9)?;
    Ok((|| {
        Ok(ToolResultRow {
            result_id,
            tool_call_id,
            operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
            attempt_id,
            execution_outcome,
            effect_status,
            output_json,
            evidence_json,
            final_result: final_result != 0,
            created_at: parse_timestamp(created_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// approval_requests / approval_decisions
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequestRow {
    pub approval_id: String,
    pub operation_id: OperationId,
    pub tool_id: String,
    pub tool_version: u32,
    pub arguments_hash: String,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub scope: String,
    pub state: ApprovalState,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ApprovalRequestRepository;

impl ApprovalRequestRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ApprovalRequestRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO approval_requests(approval_id, operation_id, tool_id, tool_version,
                    arguments_hash, principal_id, workspace_id, scope, state, created_at,
                    expires_at, resolved_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                rusqlite::params![
                    row.approval_id,
                    row.operation_id.as_str(),
                    row.tool_id,
                    row.tool_version,
                    row.arguments_hash,
                    row.principal_id.as_str(),
                    row.workspace_id.as_str(),
                    row.scope,
                    row.state.as_str(),
                    row.created_at.to_rfc3339_utc(),
                    row.expires_at.to_rfc3339_utc(),
                    row.resolved_at.map(Timestamp::to_rfc3339_utc),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalRequestRow>> {
        conn.connection
            .query_row(
                "SELECT approval_id, operation_id, tool_id, tool_version, arguments_hash,
                        principal_id, workspace_id, scope, state, created_at, expires_at, resolved_at
                 FROM approval_requests WHERE approval_id = ?1",
                rusqlite::params![approval_id],
                map_approval_request,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn get_tx(
        &self,
        tx: &WriteTx<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalRequestRow>> {
        self.get(&tx.as_read(), approval_id)
    }

    pub fn latest_for_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Option<ApprovalRequestRow>> {
        conn.connection
            .query_row(
                "SELECT approval_id, operation_id, tool_id, tool_version, arguments_hash,
                        principal_id, workspace_id, scope, state, created_at, expires_at, resolved_at
                 FROM approval_requests WHERE operation_id = ?1
                 ORDER BY created_at DESC LIMIT 1",
                rusqlite::params![operation_id.as_str()],
                map_approval_request,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_pending(&self, conn: &ReadConn<'_>) -> Result<Vec<ApprovalRequestRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT approval_id, operation_id, tool_id, tool_version, arguments_hash,
                        principal_id, workspace_id, scope, state, created_at, expires_at, resolved_at
                 FROM approval_requests WHERE state = 'PENDING' ORDER BY created_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], map_approval_request)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    /// Compare-and-set state transition, used for concurrent decisions.
    pub fn transition(
        &self,
        tx: &WriteTx<'_>,
        approval_id: &str,
        from: ApprovalState,
        to: ApprovalState,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .connection
            .execute(
                "UPDATE approval_requests SET state = ?3, resolved_at = ?4
                 WHERE approval_id = ?1 AND state = ?2",
                rusqlite::params![approval_id, from.as_str(), to.as_str(), at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Expire every undecided or approved request whose deadline has passed.
    /// Returns the expired approval ids.
    pub fn expire_due(&self, tx: &WriteTx<'_>, now: Timestamp) -> Result<Vec<String>> {
        let mut statement = tx
            .connection
            .prepare(
                "SELECT approval_id, state FROM approval_requests
                 WHERE state IN ('PENDING','APPROVED') AND expires_at <= ?1",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![now.to_rfc3339_utc()], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(StorageError::from)?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row.map_err(StorageError::from)?);
        }
        drop(statement);
        let mut ids = Vec::new();
        for (id, state) in &entries {
            let from = ApprovalState::parse(state)
                .ok_or_else(|| corrupt("approval.state", state.clone()))?;
            if self.transition(tx, id, from, ApprovalState::Expired, now)? {
                ids.push(id.clone());
            }
        }
        Ok(ids)
    }
}

fn map_approval_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ApprovalRequestRow>> {
    let approval_id: String = row.get(0)?;
    let operation_id: String = row.get(1)?;
    let tool_id: String = row.get(2)?;
    let tool_version: i64 = row.get(3)?;
    let arguments_hash: String = row.get(4)?;
    let principal_id: String = row.get(5)?;
    let workspace_id: String = row.get(6)?;
    let scope: String = row.get(7)?;
    let state: String = row.get(8)?;
    let created_at: String = row.get(9)?;
    let expires_at: String = row.get(10)?;
    let resolved_at: Option<String> = row.get(11)?;
    Ok((|| {
        Ok(ApprovalRequestRow {
            approval_id,
            operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
            tool_id,
            tool_version: tool_version as u32,
            arguments_hash,
            principal_id: parse_id(principal_id, PrincipalId::new, "principal_id")?,
            workspace_id: parse_id(workspace_id, WorkspaceId::new, "workspace_id")?,
            scope,
            state: parse_state(state, ApprovalState::parse, "approval.state")?,
            created_at: parse_timestamp(created_at)?,
            expires_at: parse_timestamp(expires_at)?,
            resolved_at: parse_optional_timestamp(resolved_at)?,
        })
    })())
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalDecisionRow {
    pub decision_id: String,
    pub approval_id: String,
    pub approved: bool,
    pub principal_id: PrincipalId,
    pub reason: Option<String>,
    pub decided_at: Timestamp,
    pub consumed_at: Option<Timestamp>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ApprovalDecisionRepository;

impl ApprovalDecisionRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ApprovalDecisionRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO approval_decisions(decision_id, approval_id, approved, principal_id,
                    reason, decided_at, consumed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                rusqlite::params![
                    row.decision_id,
                    row.approval_id,
                    if row.approved { 1 } else { 0 },
                    row.principal_id.as_str(),
                    row.reason,
                    row.decided_at.to_rfc3339_utc(),
                    row.consumed_at.map(Timestamp::to_rfc3339_utc),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get_by_approval(
        &self,
        conn: &ReadConn<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalDecisionRow>> {
        conn.connection
            .query_row(
                "SELECT decision_id, approval_id, approved, principal_id, reason, decided_at,
                        consumed_at
                 FROM approval_decisions WHERE approval_id = ?1",
                rusqlite::params![approval_id],
                map_approval_decision,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    /// Consume a one-shot approval. Returns `false` when it was already used.
    pub fn consume(&self, tx: &WriteTx<'_>, approval_id: &str, at: Timestamp) -> Result<bool> {
        let changed = tx
            .connection
            .execute(
                "UPDATE approval_decisions SET consumed_at = ?2
                 WHERE approval_id = ?1 AND approved = 1 AND consumed_at IS NULL",
                rusqlite::params![approval_id, at.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }
}

fn map_approval_decision(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ApprovalDecisionRow>> {
    let decision_id: String = row.get(0)?;
    let approval_id: String = row.get(1)?;
    let approved: i64 = row.get(2)?;
    let principal_id: String = row.get(3)?;
    let reason: Option<String> = row.get(4)?;
    let decided_at: String = row.get(5)?;
    let consumed_at: Option<String> = row.get(6)?;
    Ok((|| {
        Ok(ApprovalDecisionRow {
            decision_id,
            approval_id,
            approved: approved != 0,
            principal_id: parse_id(principal_id, PrincipalId::new, "principal_id")?,
            reason,
            decided_at: parse_timestamp(decided_at)?,
            consumed_at: parse_optional_timestamp(consumed_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// verification_runs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct VerificationRunRow {
    pub verification_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub task_id: Option<TaskId>,
    pub plan_version: u32,
    pub state: VerificationState,
    pub criteria_json: String,
    pub result_json: Option<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct VerificationRunRepository;

impl VerificationRunRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &VerificationRunRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO verification_runs(verification_id, session_id, turn_id, task_id,
                    plan_version, state, criteria_json, result_json, started_at, finished_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    row.verification_id,
                    row.session_id.as_str(),
                    row.turn_id.as_str(),
                    row.task_id.as_ref().map(TaskId::as_str),
                    row.plan_version,
                    row.state.as_str(),
                    row.criteria_json,
                    row.result_json,
                    row.started_at.to_rfc3339_utc(),
                    row.finished_at.map(Timestamp::to_rfc3339_utc),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        verification_id: &str,
    ) -> Result<Option<VerificationRunRow>> {
        conn.connection
            .query_row(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE verification_id = ?1",
                rusqlite::params![verification_id],
                map_verification,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn latest_for_turn(
        &self,
        conn: &ReadConn<'_>,
        turn_id: &TurnId,
    ) -> Result<Option<VerificationRunRow>> {
        conn.connection
            .query_row(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE turn_id = ?1
                 ORDER BY started_at DESC LIMIT 1",
                rusqlite::params![turn_id.as_str()],
                map_verification,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    /// Latest verification run for a session (recovery presentation).
    pub fn latest_for_session(
        &self,
        conn: &ReadConn<'_>,
        session_id: &SessionId,
    ) -> Result<Option<VerificationRunRow>> {
        conn.connection
            .query_row(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE session_id = ?1
                 ORDER BY started_at DESC LIMIT 1",
                rusqlite::params![session_id.as_str()],
                map_verification,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn list_by_turn(
        &self,
        conn: &ReadConn<'_>,
        turn_id: &TurnId,
    ) -> Result<Vec<VerificationRunRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT verification_id, session_id, turn_id, task_id, plan_version, state,
                        criteria_json, result_json, started_at, finished_at
                 FROM verification_runs WHERE turn_id = ?1 ORDER BY started_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![turn_id.as_str()], map_verification)
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }

    pub fn finish(
        &self,
        tx: &WriteTx<'_>,
        verification_id: &str,
        state: VerificationState,
        result_json: &str,
        at: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .connection
            .execute(
                "UPDATE verification_runs SET state = ?2, result_json = ?3, finished_at = ?4
                 WHERE verification_id = ?1 AND state IN ('NOT_STARTED','RUNNING')",
                rusqlite::params![
                    verification_id,
                    state.as_str(),
                    result_json,
                    at.to_rfc3339_utc()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }
}

fn map_verification(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<VerificationRunRow>> {
    let verification_id: String = row.get(0)?;
    let session_id: String = row.get(1)?;
    let turn_id: String = row.get(2)?;
    let task_id: Option<String> = row.get(3)?;
    let plan_version: i64 = row.get(4)?;
    let state: String = row.get(5)?;
    let criteria_json: String = row.get(6)?;
    let result_json: Option<String> = row.get(7)?;
    let started_at: String = row.get(8)?;
    let finished_at: Option<String> = row.get(9)?;
    Ok((|| {
        Ok(VerificationRunRow {
            verification_id,
            session_id: parse_id(session_id, SessionId::new, "session_id")?,
            turn_id: parse_id(turn_id, TurnId::new, "turn_id")?,
            task_id: task_id
                .map(|value| parse_id(value, TaskId::new, "task_id"))
                .transpose()?,
            plan_version: plan_version as u32,
            state: parse_state(state, VerificationState::parse, "verification.state")?,
            criteria_json,
            result_json,
            started_at: parse_timestamp(started_at)?,
            finished_at: parse_optional_timestamp(finished_at)?,
        })
    })())
}

// ---------------------------------------------------------------------------
// file_checkpoints
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct FileCheckpointRow {
    pub checkpoint_id: String,
    pub operation_id: OperationId,
    pub path: String,
    pub before_hash: Option<String>,
    pub before_exists: bool,
    pub artifact_id: Option<String>,
    pub size_bytes: Option<i64>,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct FileCheckpointRepository;

impl FileCheckpointRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &FileCheckpointRow) -> Result<()> {
        tx.connection
            .execute(
                "INSERT INTO file_checkpoints(checkpoint_id, operation_id, path, before_hash,
                    before_exists, artifact_id, size_bytes, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    row.checkpoint_id,
                    row.operation_id.as_str(),
                    row.path,
                    row.before_hash,
                    if row.before_exists { 1 } else { 0 },
                    row.artifact_id,
                    row.size_bytes,
                    row.created_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn list_by_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Vec<FileCheckpointRow>> {
        let mut statement = conn
            .connection
            .prepare(
                "SELECT checkpoint_id, operation_id, path, before_hash, before_exists,
                        artifact_id, size_bytes, created_at
                 FROM file_checkpoints WHERE operation_id = ?1 ORDER BY created_at",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![operation_id.as_str()], |row| {
                let checkpoint_id: String = row.get(0)?;
                let operation_id: String = row.get(1)?;
                let path: String = row.get(2)?;
                let before_hash: Option<String> = row.get(3)?;
                let before_exists: i64 = row.get(4)?;
                let artifact_id: Option<String> = row.get(5)?;
                let size_bytes: Option<i64> = row.get(6)?;
                let created_at: String = row.get(7)?;
                Ok::<Result<FileCheckpointRow>, rusqlite::Error>((|| {
                    Ok(FileCheckpointRow {
                        checkpoint_id,
                        operation_id: parse_id(operation_id, OperationId::new, "operation_id")?,
                        path,
                        before_hash,
                        before_exists: before_exists != 0,
                        artifact_id,
                        size_bytes,
                        created_at: parse_timestamp(created_at)?,
                    })
                })())
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------
// process_registry
// ---------------------------------------------------------------------------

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
        tx.connection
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
        conn.connection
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
            .connection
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
            .connection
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
            .connection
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
