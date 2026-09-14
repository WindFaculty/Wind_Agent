//! Approval requests and decisions.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{OperationId, PrincipalId, Timestamp, WorkspaceId};
use wind_platform::database::{ReadConn, StorageError, WriteTx};
use wind_security::ports::ApprovalStore;
use wind_security::{ApprovalDecisionRow, ApprovalRequestRow, ApprovalState};

#[derive(Debug, Default, Clone, Copy)]
pub struct ApprovalRequestRepository;

impl ApprovalRequestRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ApprovalRequestRow) -> Result<()> {
        tx.raw()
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
        conn.raw()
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
        conn.raw()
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
            .raw()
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
            .raw()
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
            .raw()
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

#[derive(Debug, Default, Clone, Copy)]
pub struct ApprovalDecisionRepository;

impl ApprovalDecisionRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ApprovalDecisionRow) -> Result<()> {
        tx.raw()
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
        conn.raw()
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
            .raw()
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

/// SQLite implementation of the approval persistence port.
#[derive(Debug, Default, Clone, Copy)]
pub struct SqliteApprovalStore;

impl ApprovalStore for SqliteApprovalStore {
    fn latest_request_for_operation(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &OperationId,
    ) -> Result<Option<ApprovalRequestRow>> {
        ApprovalRequestRepository.latest_for_operation(conn, operation_id)
    }

    fn insert_request(&self, tx: &WriteTx<'_>, row: &ApprovalRequestRow) -> Result<()> {
        ApprovalRequestRepository.insert(tx, row)
    }

    fn transition_request(
        &self,
        tx: &WriteTx<'_>,
        approval_id: &str,
        from: ApprovalState,
        to: ApprovalState,
        at: Timestamp,
    ) -> Result<bool> {
        ApprovalRequestRepository.transition(tx, approval_id, from, to, at)
    }

    fn expire_due_requests(&self, tx: &WriteTx<'_>, now: Timestamp) -> Result<Vec<String>> {
        ApprovalRequestRepository.expire_due(tx, now)
    }

    fn list_pending_requests(&self, conn: &ReadConn<'_>) -> Result<Vec<ApprovalRequestRow>> {
        ApprovalRequestRepository.list_pending(conn)
    }

    fn get_request(
        &self,
        conn: &ReadConn<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalRequestRow>> {
        ApprovalRequestRepository.get(conn, approval_id)
    }

    fn insert_decision(&self, tx: &WriteTx<'_>, row: &ApprovalDecisionRow) -> Result<()> {
        ApprovalDecisionRepository.insert(tx, row)
    }

    fn decision_for_approval(
        &self,
        conn: &ReadConn<'_>,
        approval_id: &str,
    ) -> Result<Option<ApprovalDecisionRow>> {
        ApprovalDecisionRepository.get_by_approval(conn, approval_id)
    }

    fn consume_decision(&self, tx: &WriteTx<'_>, approval_id: &str, at: Timestamp) -> Result<bool> {
        ApprovalDecisionRepository.consume(tx, approval_id, at)
    }

    fn transition_tool_operation(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &OperationId,
        from: wind_tooling::ToolOperationState,
        to: wind_tooling::ToolOperationState,
        at: Timestamp,
    ) -> Result<bool> {
        crate::persistence::tooling::ToolOperationRepository.transition(
            tx,
            operation_id,
            from,
            to,
            at,
        )
    }
}
