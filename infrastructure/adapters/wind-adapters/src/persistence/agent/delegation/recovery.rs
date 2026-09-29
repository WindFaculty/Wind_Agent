use crate::persistence::agent::task::{
    InterruptedAttemptRow, TaskAttemptRepository, ATTEMPT_OPEN_STATES, TASK_TERMINAL_STATES,
};
use super::{
    AttemptHistoryRow, DelegationWriter, TaskAttemptHistoryRepository, INTERRUPTED_BY_RESTART,
    INTERRUPTED_FROM_STATE, INTERRUPTED_TO_STATE,
};
use crate::persistence::rows::{corrupt, Result};
use wind_kernel::{TaskId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

// ---------------------------------------------------------------------------
// Startup recovery
// ---------------------------------------------------------------------------

/// A task put back on the due queue, and the generation its next dispatch must
/// be issued at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequeuedTask {
    pub task_id: TaskId,
    /// `1 + MAX(generation)` over this task's assignments.
    pub next_generation: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DelegationRecoveryReport {
    /// Incarnation token this scheduler must stamp its leases with.
    pub scheduler_epoch: u64,
    /// Attempts closed as `INTERRUPTED -> FAILED` because the process stopped.
    pub interrupted: Vec<InterruptedAttemptRow>,
    /// Tasks returned to `READY` for a new generation.
    pub requeued: Vec<RequeuedTask>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DelegationRecovery;

impl DelegationRecovery {
    /// One statement per concern, no reconciliation algorithm — see the module
    /// header for why nothing here persists or trusts a `RUNNING` state.
    ///
    /// Ordering inside the caller's transaction:
    /// 1. read the open attempts (with the generation each was working under);
    /// 2. requeue the leased tasks — BEFORE the leases are released, because the
    ///    requeue's `EXISTS` is exactly "this task still holds a lease";
    /// 3. close every open attempt as FAILED, one statement;
    /// 4. release every held lease, one statement, NULLing both clocks;
    /// 5. append the `INTERRUPTED -> FAILED` history, one row per attempt.
    pub fn recover(
        &self,
        tx: &WriteTx<'_>,
        dispatch_at_ms: u64,
        now: Timestamp,
    ) -> Result<DelegationRecoveryReport> {
        let writer = DelegationWriter;
        let interrupted = TaskAttemptRepository.list_interrupted(&tx.as_read())?;

        let leased = leased_tasks(&tx.as_read())?;
        for task in &leased {
            tx.raw()
                .execute(
                    &format!(
                        "UPDATE tasks
                         SET state = 'READY', revision = revision + 1,
                             dispatch_at_ms = ?2, updated_at = ?3
                         WHERE task_id = ?1
                           AND state NOT IN ({TASK_TERMINAL_STATES})
                           AND EXISTS (SELECT 1 FROM task_assignments a
                                        WHERE a.task_id = tasks.task_id
                                          AND a.lease_expires_at_ms IS NOT NULL)"
                    ),
                    rusqlite::params![
                        task.as_str(),
                        dispatch_at_ms as i64,
                        now.to_rfc3339_utc()
                    ],
                )
                .map_err(StorageError::from)?;
        }

        tx.raw()
            .execute(
                &format!(
                    "UPDATE task_attempts SET state = 'FAILED', updated_at = ?1
                     WHERE state IN ({ATTEMPT_OPEN_STATES})"
                ),
                rusqlite::params![now.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;

        tx.raw()
            .execute(
                "UPDATE task_assignments
                 SET state = 'EXPIRED', lease_expires_at = NULL, lease_expires_at_ms = NULL,
                     updated_at = ?1
                 WHERE lease_expires_at_ms IS NOT NULL",
                rusqlite::params![now.to_rfc3339_utc()],
            )
            .map_err(StorageError::from)?;

        let history = TaskAttemptHistoryRepository;
        for attempt in &interrupted {
            history.append(
                tx,
                &AttemptHistoryRow {
                    task_id: attempt.task_id.clone(),
                    generation: attempt.generation,
                    attempt_id: attempt.attempt_id.clone(),
                    from_state: INTERRUPTED_FROM_STATE.to_string(),
                    to_state: INTERRUPTED_TO_STATE.to_string(),
                    // The reason is a column, not a log field (migration 0013).
                    // The `INTERRUPTED -> FAILED` pair is synthetic — nobody
                    // made that transition, the process stopped — so the pair
                    // alone would say an attempt failed and stop there.
                    reason: Some(INTERRUPTED_BY_RESTART.to_string()),
                    recorded_at_ms: dispatch_at_ms,
                },
            )?;
        }
        if !interrupted.is_empty() {
            tracing::warn!(
                component = "wind-adapters",
                event = "delegation.attempt_interrupted",
                reason = INTERRUPTED_BY_RESTART,
                attempts = interrupted.len() as u64,
                "the process restarted with attempts still in flight; each is recorded \
                 INTERRUPTED -> FAILED and its task is re-queued for a new generation"
            );
        }

        let mut requeued = Vec::with_capacity(leased.len());
        for task_id in leased {
            requeued.push(RequeuedTask {
                next_generation: writer.next_generation(&tx.as_read(), &task_id)?,
                task_id,
            });
        }
        Ok(DelegationRecoveryReport {
            scheduler_epoch: writer.scheduler_epoch(&tx.as_read())?,
            interrupted,
            requeued,
        })
    }
}

/// Tasks still holding a lease. Read before the requeue so the report can name
/// them, and so the requeue's `EXISTS` still has a lease to find.
fn leased_tasks(conn: &ReadConn<'_>) -> Result<Vec<TaskId>> {
    let mut statement = conn
        .raw()
        .prepare(&format!(
            "SELECT DISTINCT a.task_id FROM task_assignments a
             JOIN tasks t ON t.task_id = a.task_id
             WHERE a.lease_expires_at_ms IS NOT NULL
               AND t.state NOT IN ({TASK_TERMINAL_STATES})
             ORDER BY a.task_id"
        ))
        .map_err(StorageError::from)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(StorageError::from)?;
    let mut out = Vec::new();
    for row in rows {
        let task_id = row.map_err(StorageError::from)?;
        out.push(TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?);
    }
    Ok(out)
}
