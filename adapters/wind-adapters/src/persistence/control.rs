//! Control execution queue (FX01 durable acceptance).
//!
//! Rows of `control_executions` belong to the control-plane capability, but the
//! SQL lives here: the composition root must not import SQLite directly
//! (architecture guardrail `capability_crates_do_not_import_foreign_infrastructure`).
//! Repositories persist inside the caller's unit of work and never decide
//! lifecycle transitions.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_platform::database::{ReadConn, StorageError, WriteTx};

/// A new queued execution. Inserted in the same transaction as the turn and
/// command idempotency record so acceptance cannot survive without its queue
/// row, and a queue row cannot exist without its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlExecutionInsert {
    pub operation_id: String,
    pub scope: String,
    pub idempotency_key: String,
    pub payload_hash: String,
    pub session_id: String,
    pub turn_id: String,
    pub workspace_root: String,
    pub goal: String,
    pub verify_json: Option<String>,
}

/// The identity a worker claimed, with its fencing generation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlExecutionClaimRow {
    pub operation_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub workspace_root: String,
    pub goal: String,
    pub verify_json: Option<String>,
    pub generation: u64,
}

/// Read model for `execution.get`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlExecutionViewRow {
    pub operation_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub state: String,
    pub claim_generation: u64,
    pub result_json: Option<String>,
    pub failure_safe: Option<String>,
    pub accepted_at: String,
    pub updated_at: String,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ControlExecutionRepository;

impl ControlExecutionRepository {
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ControlExecutionInsert) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO control_executions(
                    operation_id, scope, idempotency_key, payload_hash,
                    session_id, turn_id, workspace_root, goal, verify_json,
                    state, accepted_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 'QUEUED',
                         strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                         strftime('%Y-%m-%dT%H:%M:%fZ','now'))",
                rusqlite::params![
                    row.operation_id,
                    row.scope,
                    row.idempotency_key,
                    row.payload_hash,
                    row.session_id,
                    row.turn_id,
                    row.workspace_root,
                    row.goal,
                    row.verify_json,
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Atomically claim QUEUED work. A RUNNING execution is never reclaimed:
    /// an expired lease cannot prove the prior mutator stopped.
    pub fn claim(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        owner: &str,
        lease_seconds: u64,
    ) -> Result<Option<ControlExecutionClaimRow>> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET state='RUNNING', claim_owner=?2,
                     claim_generation=claim_generation+1,
                     lease_expires_at=datetime('now', '+' || ?3 || ' seconds'),
                     heartbeat_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     started_at=COALESCE(started_at,strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND state='QUEUED'",
                rusqlite::params![operation_id, owner, lease_seconds as i64],
            )
            .map_err(StorageError::from)?;
        if changed != 1 {
            return Ok(None);
        }
        tx.raw()
            .query_row(
                "SELECT operation_id, session_id, turn_id, workspace_root, goal,
                        verify_json, claim_generation
                 FROM control_executions WHERE operation_id=?1",
                rusqlite::params![operation_id],
                |row| {
                    Ok(ControlExecutionClaimRow {
                        operation_id: row.get(0)?,
                        session_id: row.get(1)?,
                        turn_id: row.get(2)?,
                        workspace_root: row.get(3)?,
                        goal: row.get(4)?,
                        verify_json: row.get(5)?,
                        generation: row.get::<_, i64>(6)? as u64,
                    })
                },
            )
            .map(Some)
            .map_err(StorageError::from)
    }

    /// Fenced terminal commit; false when a newer generation already won.
    pub fn finish(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        generation: u64,
        state: &str,
        result_json: Option<&str>,
        failure_safe: Option<&str>,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET state=?3, result_json=?4, failure_safe=?5,
                     completed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     lease_expires_at=NULL,
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND claim_generation=?2
                   AND state IN ('RUNNING','CANCEL_REQUESTED')",
                rusqlite::params![
                    operation_id,
                    generation as i64,
                    state,
                    result_json,
                    failure_safe
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Fenced lease heartbeat; false when the generation is stale.
    pub fn heartbeat(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        generation: u64,
        lease_seconds: u64,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET lease_expires_at=datetime('now', '+' || ?3 || ' seconds'),
                     heartbeat_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND claim_generation=?2
                   AND state IN ('RUNNING','CANCEL_REQUESTED')",
                rusqlite::params![operation_id, generation as i64, lease_seconds as i64],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        operation_id: &str,
    ) -> Result<Option<ControlExecutionViewRow>> {
        conn.raw()
            .query_row(
                "SELECT operation_id, session_id, turn_id, state, claim_generation,
                        result_json, failure_safe, accepted_at, updated_at
                 FROM control_executions WHERE operation_id=?1",
                rusqlite::params![operation_id],
                |row| {
                    Ok(ControlExecutionViewRow {
                        operation_id: row.get(0)?,
                        session_id: row.get(1)?,
                        turn_id: row.get(2)?,
                        state: row.get(3)?,
                        claim_generation: row.get::<_, i64>(4)? as u64,
                        result_json: row.get(5)?,
                        failure_safe: row.get(6)?,
                        accepted_at: row.get(7)?,
                        updated_at: row.get(8)?,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
    }

    /// Startup recovery: queued work is safe to claim; work that was RUNNING or
    /// CANCEL_REQUESTED becomes NEEDS_RECONCILIATION because an arbitrary tool
    /// may already have produced an effect without a durable result.
    pub fn recover(&self, tx: &WriteTx<'_>) -> Result<Vec<String>> {
        tx.raw()
            .execute(
                "UPDATE control_executions
                 SET state='NEEDS_RECONCILIATION', lease_expires_at=NULL,
                     failure_safe='host restarted while execution may have had external effects',
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE state IN ('RUNNING','CANCEL_REQUESTED')",
                [],
            )
            .map_err(StorageError::from)?;
        let mut statement = tx
            .raw()
            .prepare(
                "SELECT operation_id FROM control_executions
                 WHERE state='QUEUED' ORDER BY accepted_at, operation_id",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(StorageError::from)?;
        let mut ids = Vec::new();
        for row in rows {
            ids.push(row.map_err(StorageError::from)?);
        }
        Ok(ids)
    }
}
