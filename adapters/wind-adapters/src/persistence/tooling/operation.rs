//! Tool operations ledger.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{
    OperationId, PrincipalId, SessionId, TaskId, Timestamp, ToolCallId, TurnId, WorkspaceId,
};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_tooling::lifecycle::ToolOperationState;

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
        tx.raw()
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
        conn.raw()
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
        tx.raw()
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
            .raw()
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
        tx.raw()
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
            .raw()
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
    let mut statement = conn.raw().prepare(&sql).map_err(StorageError::from)?;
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
