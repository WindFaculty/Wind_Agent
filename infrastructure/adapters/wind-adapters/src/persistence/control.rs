//! Control execution queue (FX01 durable acceptance, P01 lifecycle).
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlExecutionRecoveryRow {
    pub operation_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ControlExecutionRecovery {
    pub queued: Vec<String>,
    pub quarantined: Vec<ControlExecutionRecoveryRow>,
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
    pub cancel_requested_at: Option<String>,
    pub reconciled_at: Option<String>,
    pub reconcile_json: Option<String>,
}

/// What a `cancel` request durably recorded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCancelOutcome {
    /// Queued work cancelled before any worker claimed it: no effect started.
    CancelledBeforeStart,
    /// A running worker was asked to stop. This is a request, never proof the
    /// effect stopped.
    Requested,
    /// The cancel request was already durably recorded.
    AlreadyRequested,
    /// Terminal or reconciliation-only state: nothing was changed.
    NotCancellable { state: String },
}

/// What a `reconcile` decision did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlReconcileOutcome {
    /// No unresolved effect: the row is QUEUED again for a new generation.
    Requeued,
    /// A previously requested cancel is honoured without replaying anything.
    Cancelled,
    /// Durable turn evidence resolved the execution terminally.
    Resolved { state: String },
    /// Ambiguous external effect: the row stays quarantined for a human.
    NeedsAttention { reason: String },
    /// The row was already reconciled; the previous decision is reported.
    AlreadyReconciled { decision: String, state: String },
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
        if !matches!(state, "COMPLETED" | "FAILED" | "CANCELLED") {
            return Err(StorageError::Invariant(format!(
                "control execution cannot finish in non-terminal state {state}"
            )));
        }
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

    pub fn wait_for_approval(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        generation: u64,
        result_json: &str,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET state='WAITING_APPROVAL', result_json=?3, failure_safe=NULL,
                     completed_at=NULL, lease_expires_at=NULL,
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND claim_generation=?2
                   AND state IN ('RUNNING','CANCEL_REQUESTED')",
                rusqlite::params![operation_id, generation as i64, result_json],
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

    /// Durable cancel request.
    ///
    /// * `QUEUED` becomes `CANCELLED` because no effect can have started;
    /// * `RUNNING` becomes `CANCEL_REQUESTED` — an acknowledgement that a
    ///   request was recorded, not evidence the worker stopped;
    /// * `CANCEL_REQUESTED` is idempotent;
    /// * terminal and quarantined rows are left untouched.
    pub fn request_cancel(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
    ) -> Result<ControlCancelOutcome> {
        let state = self.state(tx, operation_id)?;
        let Some(state) = state else {
            return Ok(ControlCancelOutcome::NotCancellable {
                state: "NOT_FOUND".to_string(),
            });
        };
        match state.as_str() {
            "QUEUED" | "WAITING_APPROVAL" => {
                self.transition(
                    tx,
                    operation_id,
                    "UPDATE control_executions
                     SET state='CANCELLED',
                         cancel_requested_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                         completed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                         lease_expires_at=NULL,
                         updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE operation_id=?1 AND state IN ('QUEUED','WAITING_APPROVAL')",
                )?;
                Ok(ControlCancelOutcome::CancelledBeforeStart)
            }
            "RUNNING" => {
                let changed = self.transition(
                    tx,
                    operation_id,
                    "UPDATE control_executions
                     SET state='CANCEL_REQUESTED',
                         cancel_requested_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                         updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                     WHERE operation_id=?1 AND state='RUNNING'",
                )?;
                if changed {
                    Ok(ControlCancelOutcome::Requested)
                } else {
                    // The worker committed a terminal result in the race.
                    let state = self.state(tx, operation_id)?.unwrap_or_default();
                    Ok(ControlCancelOutcome::NotCancellable { state })
                }
            }
            "CANCEL_REQUESTED" => Ok(ControlCancelOutcome::AlreadyRequested),
            other => Ok(ControlCancelOutcome::NotCancellable {
                state: other.to_string(),
            }),
        }
    }

    /// Reconcile decision: no unresolved effect, queue the row again so a new
    /// worker generation can resume the accepted turn. The claim generation
    /// still fences the old worker's late terminal write.
    pub fn reconcile_requeue(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        decision_json: &str,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET state='QUEUED', claim_owner=NULL, lease_expires_at=NULL,
                     reconciled_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     reconcile_json=?2,
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND state='NEEDS_RECONCILIATION'
                   AND reconciled_at IS NULL",
                rusqlite::params![operation_id, decision_json],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Reconcile decision: honour a cancel that was requested before the crash
    /// and for which no unresolved effect exists.
    pub fn reconcile_cancelled(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        decision_json: &str,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET state='CANCELLED',
                     completed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     lease_expires_at=NULL,
                     reconciled_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     reconcile_json=?2,
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND state='NEEDS_RECONCILIATION'
                   AND reconciled_at IS NULL",
                rusqlite::params![operation_id, decision_json],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Reconcile decision: durable turn/verification evidence resolves the
    /// execution terminally without replaying any effect.
    pub fn reconcile_resolved(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        state: &str,
        result_json: Option<&str>,
        failure_safe: Option<&str>,
        decision_json: &str,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET state=?2, result_json=?3, failure_safe=?4,
                     completed_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     lease_expires_at=NULL,
                     reconciled_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     reconcile_json=?5,
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND state='NEEDS_RECONCILIATION'
                   AND reconciled_at IS NULL",
                rusqlite::params![
                    operation_id,
                    state,
                    result_json,
                    failure_safe,
                    decision_json
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Reconcile decision: an unresolved external effect may exist. The row
    /// stays quarantined and records why a human must decide.
    pub fn reconcile_needs_attention(
        &self,
        tx: &WriteTx<'_>,
        operation_id: &str,
        decision_json: &str,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE control_executions
                 SET reconciled_at=strftime('%Y-%m-%dT%H:%M:%fZ','now'),
                     reconcile_json=?2,
                     updated_at=strftime('%Y-%m-%dT%H:%M:%fZ','now')
                 WHERE operation_id=?1 AND state='NEEDS_RECONCILIATION'
                   AND reconciled_at IS NULL",
                rusqlite::params![operation_id, decision_json],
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
                        result_json, failure_safe, accepted_at, updated_at,
                        cancel_requested_at, reconciled_at, reconcile_json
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
                        cancel_requested_at: row.get(9)?,
                        reconciled_at: row.get(10)?,
                        reconcile_json: row.get(11)?,
                    })
                },
            )
            .optional()
            .map_err(StorageError::from)
    }

    /// Startup recovery: queued work is safe to claim; work that was RUNNING or
    /// CANCEL_REQUESTED becomes NEEDS_RECONCILIATION because an arbitrary tool
    /// may already have produced an effect without a durable result.
    pub fn recover(&self, tx: &WriteTx<'_>) -> Result<ControlExecutionRecovery> {
        let mut quarantined = Vec::new();
        {
            let mut statement = tx
                .raw()
                .prepare(
                    "SELECT operation_id, session_id FROM control_executions
                     WHERE state IN ('RUNNING','CANCEL_REQUESTED')
                     ORDER BY accepted_at, operation_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], |row| {
                    Ok(ControlExecutionRecoveryRow {
                        operation_id: row.get(0)?,
                        session_id: row.get(1)?,
                    })
                })
                .map_err(StorageError::from)?;
            for row in rows {
                quarantined.push(row.map_err(StorageError::from)?);
            }
        }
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
        let mut queued = Vec::new();
        for row in rows {
            queued.push(row.map_err(StorageError::from)?);
        }
        Ok(ControlExecutionRecovery {
            queued,
            quarantined,
        })
    }

    fn state(&self, tx: &WriteTx<'_>, operation_id: &str) -> Result<Option<String>> {
        tx.raw()
            .query_row(
                "SELECT state FROM control_executions WHERE operation_id=?1",
                rusqlite::params![operation_id],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(StorageError::from)
    }

    fn transition(&self, tx: &WriteTx<'_>, operation_id: &str, sql: &str) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(sql, rusqlite::params![operation_id])
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }
}
