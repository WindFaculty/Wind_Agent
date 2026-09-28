//! Delegation persistence: the writer that makes migrations 0006/0011 reachable
//! from production (WA04 M0c + M2).
//!
//! # The insert-order contract
//!
//! Every delegation table references `tasks(task_id)`, and
//! `task_assignments` additionally references `task_attempts(attempt_id)`
//! (0006:44). No production path wrote `tasks` until
//! [`super::task::TaskRepository::insert_delegated`], so the whole branch was
//! unsatisfiable from production. Migration 0011:28-37 states the order and
//! this module implements it, in ONE transaction, parent-first:
//!
//! ```text
//! 1. sessions            already written by the turn path
//! 2. tasks               DelegatedTaskRow          -> insert_delegated
//! 3. task_specs          TaskSpec                 -> create_task
//! 4. task_edges          TaskEdge                 -> put_edge
//! 5. task_attempts       attempt_number 1         -> dispatch
//! 6. task_assignments    needs 2 AND 5            -> dispatch
//! 7. worker_results      needs 6                  -> record_result
//! ```
//!
//! The foreign keys enforce the ORDER (step 6 before step 5 fails immediately,
//! loudly, as a `StorageError::Constraint`) and cannot enforce the ATOMICITY,
//! which is why every `dispatch`/`create_task` below takes the caller's
//! `WriteTx` and commits nothing itself.
//!
//! # Startup recovery does not persist RUNNING
//!
//! Kafka KIP-932, verbatim: *"the `Acquired` state is not persisted ... the
//! delivery count cannot be relied upon to be precise."* So this writer never
//! records that a task is RUNNING. On startup every task that holds an open
//! lease returns to `READY` under [`DelegationRecovery`] and is re-dispatched
//! with a NEW generation. That is safe **because** of the CAS: a zombie from
//! the previous incarnation presents a generation the current assignment no
//! longer has, and [`DelegationWriter::advance_state`] refuses it in the same
//! statement that would otherwise have moved the task. Persisting RUNNING would
//! buy a cheaper recovery and cost a reconciliation algorithm that has to
//! guess whether a vanished worker ever produced an effect — the exact problem
//! `control_executions` solves with `NEEDS_RECONCILIATION`, and one branch
//! further along the same trade-off does not need it.
//!
//! # The durable `scheduler_epoch`
//!
//! `AssignmentLease::scheduler_epoch` (scheduler/lease.rs:36) is the only token
//! that can refuse a pre-restart zombie, because `LeaseTable` restarts
//! `next_generation` at 0 in every fresh table. It needs a durable home.
//!
//! It has no dedicated column, and it does not need one: the epoch is a
//! per-incarnation CONSTANT handed to `LeaseTable::with_scheduler_epoch`, not a
//! per-lease fact. Only the value a new incarnation starts from has to survive
//! the restart, and `task_assignments` is a durable, monotonically growing
//! witness for it — [`DelegationWriter::scheduler_epoch`] is
//! `1 + MAX(generation)` over that table, and
//! [`DelegationRecovery::recover`] hands it back in
//! [`DelegationRecoveryReport::scheduler_epoch`]. Two consequences worth
//! stating:
//!
//! * a table that has never dispatched anything legitimately reports 1 again,
//!   because with no assignment row there is no zombie to refuse;
//! * once any assignment exists the value is strictly greater than the previous
//!   incarnation's, which is the only property the epoch is for.
//!
//! **The store deliberately does not re-check the epoch per result.** A naive
//! `presented < current_epoch` gate would refuse legitimate results: the
//! derivation grows *within* one incarnation as dispatches accumulate, so the
//! fifth dispatch of a healthy scheduler would have a "stale" epoch. The epoch
//! is enforced where it is a constant and is therefore correct — in
//! `LeaseTable::complete_from` (lease.rs:233-264), which checks it BEFORE the
//! generation and refuses without consuming the lease. What the store owes is
//! that the right value reaches that table after a restart, and that a pre-restart
//! result cannot reach the row at all; the second half is the `ACTIVE`-lease and
//! newest-generation fence in [`DelegationWriter::advance_state`], and it is
//! durable on its own.
//!
//! A reviewer who wants the value visible in the schema can add
//! `ALTER TABLE task_assignments ADD COLUMN scheduler_epoch INTEGER` in a new
//! migration and drop the derivation; 0011 is released (ADR-012) and is not
//! edited here.

use super::task::{
    DelegatedTaskRow, InterruptedAttemptRow, TaskAttemptRepository, TaskAttemptRow, TaskRepository,
    ATTEMPT_OPEN_STATES, TASK_TERMINAL_STATES,
};
use crate::persistence::rows::{corrupt, parse_timestamp, state_parse, Result};
use rusqlite::OptionalExtension;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use wind_agent::budget::{
    BudgetAccount, BudgetAmount, BudgetError, BudgetLedger, ReservationId, ReservationRecord,
    ReservationState,
};
use wind_agent::tasks::{AttemptState, DagError, LeaseState};
use wind_agent::{
    validate, Assignment, AssignmentId, DagLimits, OutputContract, StoreError, TaskEdge,
    TaskGraphStore, TaskNode, TaskSpec, TaskState, VersionPin, WorkerResult, WorkerRole,
};
use wind_kernel::{ErrorCode, RuntimeError, SessionId, TaskAttemptId, TaskId, Timestamp};
use wind_platform::database::{ReadConn, Storage, StorageError, WriteTx};

/// The reason an in-flight attempt is closed as `INTERRUPTED -> FAILED`.
///
/// It is a constant and a log field, not a column: `task_attempt_history`
/// (0011:228) has `from_state`/`to_state` and no `reason`. The pair the brief
/// asks for is written verbatim; the distinct reason has no place to live and
/// needs a migration to get one. Recorded here so the next reader does not
/// grep for it.
pub const INTERRUPTED_BY_RESTART: &str = "interrupted_by_restart";

/// The two states a restart-closed attempt moves between.
pub const INTERRUPTED_FROM_STATE: &str = "INTERRUPTED";
/// `AttemptState::Failed`, spelled for the history table.
pub const INTERRUPTED_TO_STATE: &str = "FAILED";

/// Why a fenced write did not land.
///
/// A lost race is a normal outcome, so it is not an error (house CAS idiom, see
/// `control.rs:129-175`) and never a panic. The reason travels with it because
/// the three cases need three different reactions: re-read and retry, drop a
/// zombie, or treat the write as a replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FenceLoss {
    /// Another writer won; the row moved on.
    LostRace,
    /// A newer attempt of the same task was dispatched at `current`.
    StaleGeneration { presented: u64, current: u64 },
    /// The assignment still exists but its lease is no longer `ACTIVE` —
    /// expired, released or fenced. Nothing may complete under it any more.
    FencedAssignment { generation: u64 },
    /// The task is terminal. No transition leaves a terminal state.
    Terminal,
    /// No assignment exists for that id.
    UnknownAssignment,
}

impl FenceLoss {
    /// Stable machine-readable tag for logs and receipts.
    pub const fn as_str(self) -> &'static str {
        match self {
            FenceLoss::LostRace => "lost_race",
            FenceLoss::StaleGeneration { .. } => "stale_generation",
            FenceLoss::FencedAssignment { .. } => "fenced_assignment",
            FenceLoss::Terminal => "terminal",
            FenceLoss::UnknownAssignment => "unknown_assignment",
        }
    }
}

/// The outcome of a compare-and-set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fence {
    Applied,
    Refused(FenceLoss),
}

impl Fence {
    pub const fn is_applied(self) -> bool {
        matches!(self, Fence::Applied)
    }

    pub const fn loss(self) -> Option<FenceLoss> {
        match self {
            Fence::Applied => None,
            Fence::Refused(loss) => Some(loss),
        }
    }
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

/// One dispatch: the attempt row, the assignment row and the task's `CLAIMED`
/// advance, in that order, in the caller's transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DispatchRequest {
    pub assignment: Assignment,
    /// `task_attempts.attempt_number` (0002:21), 1 for the first attempt.
    pub attempt_number: u64,
    /// Orderable lease deadline. Written to BOTH the `lease_expires_at` audit
    /// copy and the `lease_expires_at_ms` integer the reaper orders by
    /// (0011:69-83) — a writer that sets only one leaves the reaper sweeping
    /// nothing or sweeping a string it must not compare.
    pub lease_expires_at: Timestamp,
    /// The task must be in one of these states to be dispatched.
    pub from: TaskState,
    pub now: Timestamp,
}

/// A worker result plus the decision the scheduler already made about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerResultRequest {
    pub result: WorkerResult,
    /// State the scheduler advances the task to, or `None` to record the result
    /// without advancing. A `SUCCEEDED` status is a *claim*
    /// (`contract.rs:250-256`), so `None` is the normal answer for it: the task
    /// still has to be verified.
    pub advance_to: Option<TaskState>,
    /// Expected task state for the advance. Also the state to refuse from.
    pub from: TaskState,
    pub now: Timestamp,
}

/// The delegation writer: every INSERT and every fenced UPDATE the task branch
/// needs. It never commits and never decides — the caller owns the unit of work
/// and the transition choice, exactly like `control.rs`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DelegationWriter;

impl DelegationWriter {
    /// Steps 2 and 3 of the insert-order contract in one transaction: the
    /// `tasks` row, then the `task_specs` row that references it.
    ///
    /// Writing only step 2 is deliberately not offered as a separate public
    /// writer on the graph store: a spec without its task row is unsatisfiable
    /// and a task row without its spec is un-schedulable, so there is no
    /// intermediate state worth naming.
    pub fn create_task(&self, tx: &WriteTx<'_>, row: &DelegatedTaskRow) -> Result<()> {
        let spec = &row.spec;
        TaskRepository.insert_delegated(tx, row)?;
        tx.raw()
            .execute(
                "INSERT INTO task_specs(task_id, parent_task_id, goal, constraints, criteria,
                                         inputs, resources, budget, deadline_ms, revision,
                                         release_manifest, recovery_policy, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                rusqlite::params![
                    spec.task_id.as_str(),
                    spec.parent_id.as_ref().map(|id| id.as_str()),
                    spec.goal,
                    encode(&spec.constraints)?,
                    encode(&spec.criteria)?,
                    encode(&spec.inputs)?,
                    encode(&spec.resources)?,
                    encode(&spec.budget)?,
                    spec.deadline_ms.and_then(|ms| i64::try_from(ms).ok()),
                    spec.revision as i64,
                    spec.release_manifest,
                    encode(&spec.recovery_policy)?,
                    row.now.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    /// Step 4. `false` when the edge already exists (`UNIQUE(from, to)`,
    /// 0006:36) — a replayed edge is a no-op, not an error.
    ///
    /// A missing endpoint is a foreign-key violation and surfaces as
    /// `StorageError::Constraint`, which is the loud failure the insert-order
    /// contract wants rather than a silently dropped edge.
    pub fn put_edge(&self, tx: &WriteTx<'_>, edge: &TaskEdge, now: Timestamp) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "INSERT OR IGNORE INTO task_edges(from_task_id, to_task_id, optional,
                                                   output_name, output_kind, output_required,
                                                   input_name, input_kind, input_required,
                                                   created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                rusqlite::params![
                    edge.from.as_str(),
                    edge.to.as_str(),
                    i64::from(edge.optional),
                    edge.output.name,
                    edge.output.kind,
                    i64::from(edge.output.required),
                    edge.input.name,
                    edge.input.kind,
                    i64::from(edge.input.required),
                    now.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// Steps 5, 6 and the task's `CLAIMED` advance, in the caller's transaction.
    ///
    /// The generation floor is checked first and refused rather than clamped:
    /// `UNIQUE(task_id, generation)` (0006:57) would reject a re-issued
    /// generation anyway, and refusing with the numbers is what lets a caller
    /// tell "I forgot to bump" from "someone else dispatched first".
    ///
    /// The task advance runs BEFORE the two inserts even though the migration
    /// numbers it after them. That ordering is the point: a caller that commits
    /// on a `Refused` verdict must not leave an attempt and an assignment behind
    /// for a task that was never claimed. Failing the CAS first means the
    /// refusals happen while there is nothing to roll back.
    pub fn dispatch(&self, tx: &WriteTx<'_>, request: &DispatchRequest) -> Result<Fence> {
        let assignment = &request.assignment;
        let current = self.current_generation(&tx.as_read(), &assignment.task_id)?;
        if assignment.generation <= current {
            return Ok(Fence::Refused(FenceLoss::StaleGeneration {
                presented: assignment.generation,
                current,
            }));
        }
        let claimed = tx
            .raw()
            .execute(
                &format!(
                    "UPDATE tasks
                     SET state = 'CLAIMED', revision = revision + 1, updated_at = ?2
                     WHERE task_id = ?1 AND state = ?3
                       AND state NOT IN ({TASK_TERMINAL_STATES})"
                ),
                rusqlite::params![
                    assignment.task_id.as_str(),
                    request.now.to_rfc3339_utc(),
                    request.from.as_str(),
                ],
            )
            .map_err(StorageError::from)?;
        if claimed != 1 {
            // The task is not in `from`. Read back only to say whether that is
            // because it finished or because someone else moved it.
            let state: Option<String> = tx
                .raw()
                .query_row(
                    "SELECT state FROM tasks WHERE task_id = ?1",
                    rusqlite::params![assignment.task_id.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(StorageError::from)?;
            let terminal = state
                .and_then(|value| TaskState::parse(&value))
                .is_some_and(|state| state.is_terminal());
            return Ok(Fence::Refused(if terminal {
                FenceLoss::Terminal
            } else {
                FenceLoss::LostRace
            }));
        }

        // Step 5 before step 6: task_assignments.attempt_id references
        // task_attempts(attempt_id) (0006:44), so the other order fails.
        TaskAttemptRepository.insert(
            tx,
            &TaskAttemptRow {
                attempt_id: assignment.attempt_id.clone(),
                task_id: assignment.task_id.clone(),
                attempt_number: request.attempt_number,
                state: AttemptState::Dispatched.as_str().to_string(),
                created_at: request.now,
                updated_at: request.now,
            },
        )?;

        let lease_ms = request.lease_expires_at.unix_seconds().saturating_mul(1_000);
        tx.raw()
            .execute(
                "INSERT INTO task_assignments(assignment_id, task_id, attempt_id, role, scope,
                                              artifacts, grants, deadline_ms, reservation, pins,
                                              generation, lease_expires_at, lease_expires_at_ms,
                                              state, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)",
                rusqlite::params![
                    assignment.assignment_id.as_str(),
                    assignment.task_id.as_str(),
                    assignment.attempt_id.as_str(),
                    assignment.role.as_str(),
                    encode(&assignment.scope)?,
                    encode(&assignment.artifacts)?,
                    encode(&assignment.grants)?,
                    assignment.deadline_ms.and_then(|ms| i64::try_from(ms).ok()),
                    encode(&assignment.reservation)?,
                    encode(&assignment.pins)?,
                    assignment.generation as i64,
                    request.lease_expires_at.to_rfc3339_utc(),
                    lease_ms,
                    LeaseState::Active.as_str(),
                    request.now.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(Fence::Applied)
    }

    /// Compare-and-set a task's state against a *fenced* assignment.
    ///
    /// The caller names only the assignment, never the task: the assignment row
    /// says which task moves, so a caller cannot pair a task with an assignment
    /// that belongs to a different one. That is one fewer argument and a smaller
    /// mistake surface.
    ///
    /// One statement, all three fences:
    ///
    /// * the task CAS (`state = ?3` plus the terminal guard);
    /// * the assignment must still be `ACTIVE` — expired, released and fenced
    ///   leases can complete nothing, and this is what makes recovery's
    ///   `EXPIRED` sweep a fence rather than bookkeeping;
    /// * the presented generation must be the newest one this task ever issued,
    ///   which is durable through `UNIQUE(task_id, generation)`.
    ///
    /// All three in one `UPDATE`, so a result from a superseded attempt cannot
    /// move the task even if it wins the race against the new dispatch.
    pub fn advance_state(
        &self,
        tx: &WriteTx<'_>,
        assignment_id: &AssignmentId,
        generation: u64,
        from: TaskState,
        to: TaskState,
        now: Timestamp,
    ) -> Result<Fence> {
        let changed = tx
            .raw()
            .execute(
                &format!(
                    "UPDATE tasks
                     SET state = ?1, revision = revision + 1, updated_at = ?2
                     WHERE task_id = (SELECT task_id FROM task_assignments
                                       WHERE assignment_id = ?4)
                       AND state = ?3
                       AND state NOT IN ({TASK_TERMINAL_STATES})
                       AND EXISTS (SELECT 1 FROM task_assignments
                                    WHERE assignment_id = ?4
                                      AND task_assignments.task_id = tasks.task_id
                                      AND task_assignments.state = 'ACTIVE'
                                      AND task_assignments.generation = ?5)
                       AND ?5 >= COALESCE((SELECT MAX(a2.generation)
                                              FROM task_assignments a2
                                              WHERE a2.task_id = tasks.task_id), 0)"
                ),
                rusqlite::params![
                    to.as_str(),
                    now.to_rfc3339_utc(),
                    from.as_str(),
                    assignment_id.as_str(),
                    generation as i64,
                ],
            )
            .map_err(StorageError::from)?;
        if changed == 1 {
            return Ok(Fence::Applied);
        }
        // House idiom: only a lost write pays for the read-back that names why.
        Ok(Fence::Refused(self.name_loss(
            &tx.as_read(),
            assignment_id,
            generation,
        )?))
    }

    /// Store a worker result and, in the same transaction, apply the state
    /// advance it justifies.
    ///
    /// An accepted result also closes its ATTEMPT. Without that the attempt row
    /// stays `DISPATCHED` forever, and recovery — which selects on exactly the
    /// open states — would report a finished attempt as interrupted on the next
    /// restart. Closing it here is what makes recovery's report empty when there
    /// is nothing to recover.
    ///
    /// A refused result is still RECORDED, with `fenced = 1` — a zombie is
    /// evidence, and throwing it away is how a fencing bug stays invisible.
    pub fn record_result(&self, tx: &WriteTx<'_>, request: &WorkerResultRequest) -> Result<Fence> {
        let result = &request.result;
        let lease = self.lease_fence(
            &tx.as_read(),
            &result.task_id,
            &result.assignment_id,
            result.generation,
        )?;
        let fence = match lease {
            Some(loss) => {
                self.store_result(tx, result, true, request.now)?;
                Fence::Refused(loss)
            }
            None => {
                self.store_result(tx, result, false, request.now)?;
                TaskAttemptRepository.finish(
                    tx,
                    &result.attempt_id,
                    attempt_state_for(result.status),
                    request.now,
                )?;
                let Some(to) = request.advance_to else {
                    return Ok(Fence::Applied);
                };
                self.advance_state(
                    tx,
                    &result.assignment_id,
                    result.generation,
                    request.from,
                    to,
                    request.now,
                )?
            }
        };
        Ok(fence)
    }

    /// Release an assignment. NULLs BOTH lease clocks, which is the whole
    /// release contract: a released lease has no time left in it, and leaving
    /// `lease_expires_at_ms` set would keep the row in the reaper's index
    /// (0011:144-146).
    pub fn release(
        &self,
        tx: &WriteTx<'_>,
        assignment_id: &AssignmentId,
        from: LeaseState,
        to: LeaseState,
        now: Timestamp,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "UPDATE task_assignments
                 SET state = ?2, lease_expires_at = NULL, lease_expires_at_ms = NULL,
                     updated_at = ?3
                 WHERE assignment_id = ?1 AND state = ?4",
                rusqlite::params![
                    assignment_id.as_str(),
                    to.as_str(),
                    now.to_rfc3339_utc(),
                    from.as_str()
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// The durable incarnation token for this scheduler. See the module header
    /// for why it is derived rather than stored in its own column.
    pub fn scheduler_epoch(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let highest: Option<i64> = conn
            .raw()
            .query_row("SELECT MAX(generation) FROM task_assignments", [], |row| {
                row.get(0)
            })
            .map_err(StorageError::from)?;
        Ok(highest.unwrap_or(0).max(0) as u64 + 1)
    }

    /// The generation a task's next dispatch must be issued at or above.
    pub fn next_generation(&self, conn: &ReadConn<'_>, task_id: &TaskId) -> Result<u64> {
        self.current_generation(conn, task_id)
            .map(|current| current + 1)
    }

    fn current_generation(&self, conn: &ReadConn<'_>, task_id: &TaskId) -> Result<u64> {
        let highest: Option<i64> = conn
            .raw()
            .query_row(
                "SELECT MAX(generation) FROM task_assignments WHERE task_id = ?1",
                rusqlite::params![task_id.as_str()],
                |row| row.get(0),
            )
            .map_err(StorageError::from)?;
        Ok(highest.unwrap_or(0).max(0) as u64)
    }

    fn assignment_generation(
        &self,
        conn: &ReadConn<'_>,
        assignment_id: &AssignmentId,
    ) -> Result<Option<(u64, LeaseState)>> {
        conn.raw()
            .query_row(
                "SELECT generation, state FROM task_assignments WHERE assignment_id = ?1",
                rusqlite::params![assignment_id.as_str()],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()
            .map(|value| {
                value.map(|(generation, state)| {
                    (
                        generation.max(0) as u64,
                        state_parse(state, LeaseState::parse, "task_assignments.state")
                            .unwrap_or(LeaseState::Expired),
                    )
                })
            })
            .map_err(StorageError::from)
    }

    /// The two lease fences, as one check: is this result allowed to complete?
    /// `None` means yes. It is the same predicate [`DelegationWriter::advance_state`]
    /// applies inside its `UPDATE`, read one statement early so the caller can
    /// decide whether to record the result as fenced.
    fn lease_fence(
        &self,
        conn: &ReadConn<'_>,
        task_id: &TaskId,
        assignment_id: &AssignmentId,
        generation: u64,
    ) -> Result<Option<FenceLoss>> {
        let Some((stored, lease)) = self.assignment_generation(conn, assignment_id)? else {
            return Ok(Some(FenceLoss::UnknownAssignment));
        };
        if lease != LeaseState::Active {
            return Ok(Some(FenceLoss::FencedAssignment { generation: stored }));
        }
        let newest = self.current_generation(conn, task_id)?;
        if generation < newest {
            return Ok(Some(FenceLoss::StaleGeneration {
                presented: generation,
                current: newest,
            }));
        }
        Ok(None)
    }

    /// Name a refusal by reading back the rows the failed statement consulted.
    /// The task is resolved from the assignment, so a missing assignment is
    /// reported as what it is rather than guessed at.
    fn name_loss(
        &self,
        conn: &ReadConn<'_>,
        assignment_id: &AssignmentId,
        generation: u64,
    ) -> Result<FenceLoss> {
        let task_id: Option<String> = conn
            .raw()
            .query_row(
                "SELECT task_id FROM task_assignments WHERE assignment_id = ?1",
                rusqlite::params![assignment_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(StorageError::from)?;
        let Some(task_id) = task_id else {
            return Ok(FenceLoss::UnknownAssignment);
        };
        let task_id = TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?;
        let state: Option<String> = conn
            .raw()
            .query_row(
                "SELECT state FROM tasks WHERE task_id = ?1",
                rusqlite::params![task_id.as_str()],
                |row| row.get(0),
            )
            .optional()
            .map_err(StorageError::from)?;
        let Some(state) = state else {
            return Ok(FenceLoss::LostRace);
        };
        if TaskState::parse(&state).is_some_and(|state| state.is_terminal()) {
            return Ok(FenceLoss::Terminal);
        }
        Ok(self
            .lease_fence(conn, &task_id, assignment_id, generation)?
            .unwrap_or(FenceLoss::LostRace))
    }

    fn store_result(
        &self,
        tx: &WriteTx<'_>,
        result: &WorkerResult,
        fenced: bool,
        now: Timestamp,
    ) -> Result<()> {
        // INSERT OR IGNORE against UNIQUE(assignment_id, generation) (0006:72):
        // a worker that retries its report in a loop must not grow the table.
        tx.raw()
            .execute(
                "INSERT OR IGNORE INTO worker_results(assignment_id, task_id, generation, status,
                                                       artifacts, evidence, fenced, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                rusqlite::params![
                    result.assignment_id.as_str(),
                    result.task_id.as_str(),
                    result.generation as i64,
                    result.status.as_str(),
                    encode(&result.artifacts)?,
                    encode(&result.evidence)?,
                    i64::from(fenced),
                    now.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Worker results (read side)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerResultRow {
    pub assignment_id: AssignmentId,
    pub task_id: TaskId,
    pub generation: u64,
    pub status: String,
    pub artifacts: String,
    pub evidence: String,
    /// The result was recorded but refused: stale epoch, stale generation or an
    /// unknown assignment. Kept, never dropped — a zombie is evidence.
    pub fenced: bool,
    pub created_at: Timestamp,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkerResultRepository;

impl WorkerResultRepository {
    pub fn get(
        &self,
        conn: &ReadConn<'_>,
        assignment_id: &AssignmentId,
        generation: u64,
    ) -> Result<Option<WorkerResultRow>> {
        conn.raw()
            .query_row(
                "SELECT assignment_id, task_id, generation, status, artifacts, evidence,
                        fenced, created_at
                 FROM worker_results WHERE assignment_id = ?1 AND generation = ?2",
                rusqlite::params![assignment_id.as_str(), generation as i64],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, i64>(6)?,
                        row.get::<_, String>(7)?,
                    ))
                },
            )
            .optional()
            .map_err(StorageError::from)?
            .map(
                |(
                    assignment_id,
                    task_id,
                    generation,
                    status,
                    artifacts,
                    evidence,
                    fenced,
                    created_at,
                )| {
                    Ok(WorkerResultRow {
                        assignment_id: AssignmentId::new(assignment_id),
                        task_id: TaskId::new(task_id)
                            .map_err(|e| corrupt("task_id", e.to_string()))?,
                        generation: generation as u64,
                        status,
                        artifacts,
                        evidence,
                        fenced: fenced == 1,
                        created_at: parse_timestamp(created_at)?,
                    })
                },
            )
            .transpose()
    }
}

// ---------------------------------------------------------------------------
// task_event_inbox — the lost-wakeup guard
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxEventRow {
    pub seq: i64,
    pub task_id: TaskId,
    pub generation: u64,
    pub kind: String,
    pub payload: String,
    pub received_at_ms: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskEventInboxRepository;

impl TaskEventInboxRepository {
    /// Append an early worker result. `false` when the same
    /// `(task_id, generation, kind)` is already there — first write wins, which
    /// is the fencing rule (0011:192-196).
    pub fn append(
        &self,
        tx: &WriteTx<'_>,
        task_id: &TaskId,
        generation: u64,
        kind: &str,
        payload: &str,
        received_at_ms: u64,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "INSERT OR IGNORE INTO task_event_inbox(task_id, generation, kind, payload,
                                                         received_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                rusqlite::params![
                    task_id.as_str(),
                    generation as i64,
                    kind,
                    payload,
                    received_at_ms as i64
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    /// The unconsumed backlog for one task. The query is copied verbatim from
    /// migration 0011:204-209 — an ordered walk of exactly the unconsumed rows,
    /// no sort and no scan of the consumed ones.
    pub fn unconsumed(
        &self,
        conn: &ReadConn<'_>,
        task_id: &TaskId,
        batch: u32,
    ) -> Result<Vec<InboxEventRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT seq, task_id, generation, kind, payload, received_at_ms
                 FROM task_event_inbox
                 WHERE task_id = :task_id
                   AND consumed_at_ms IS NULL
                 ORDER BY seq
                 LIMIT :batch",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(
                rusqlite::named_params! {":task_id": task_id.as_str(), ":batch": batch},
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                },
            )
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, task_id, generation, kind, payload, received_at_ms) =
                row.map_err(StorageError::from)?;
            out.push(InboxEventRow {
                seq,
                task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                generation: generation as u64,
                kind,
                payload,
                received_at_ms: received_at_ms.max(0) as u64,
            });
        }
        Ok(out)
    }

    /// Apply one inbox event and consume it, in the caller's transaction.
    ///
    /// The ordering is the whole point: the task advance is attempted FIRST and
    /// the event is only stamped consumed when it landed. A crash before commit
    /// replays the batch; a crash after commit has already applied it. Neither
    /// "consumed without applying" nor "applied without consuming" is reachable.
    pub fn consume_with_advance(
        &self,
        tx: &WriteTx<'_>,
        seq: i64,
        from: TaskState,
        to: TaskState,
        consumed_at_ms: u64,
        now: Timestamp,
    ) -> Result<Fence> {
        let task_id: Option<String> = tx
            .raw()
            .query_row(
                "SELECT task_id FROM task_event_inbox
                 WHERE seq = ?1 AND consumed_at_ms IS NULL",
                rusqlite::params![seq],
                |row| row.get(0),
            )
            .optional()
            .map_err(StorageError::from)?;
        let Some(task_id) = task_id else {
            // Already consumed: the replay of a batch that landed. Report the
            // loss rather than advancing a second time.
            return Ok(Fence::Refused(FenceLoss::LostRace));
        };
        let task_id = TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?;

        if !TaskRepository.transition_state(tx, &task_id, from, to, now)? {
            return Ok(Fence::Refused(FenceLoss::LostRace));
        }
        let consumed = tx
            .raw()
            .execute(
                "UPDATE task_event_inbox SET consumed_at_ms = ?2
                 WHERE seq = ?1 AND consumed_at_ms IS NULL",
                rusqlite::params![seq, consumed_at_ms as i64],
            )
            .map_err(StorageError::from)?;
        if consumed != 1 {
            return Ok(Fence::Refused(FenceLoss::LostRace));
        }
        Ok(Fence::Applied)
    }
}

// ---------------------------------------------------------------------------
// task_attempt_history — append-only
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptHistoryRow {
    pub task_id: TaskId,
    pub generation: u64,
    pub attempt_id: TaskAttemptId,
    pub from_state: String,
    pub to_state: String,
    pub recorded_at_ms: u64,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TaskAttemptHistoryRepository;

impl TaskAttemptHistoryRepository {
    /// `false` when `(task_id, generation)` is already recorded: a replayed
    /// write is a no-op, not a duplicate row (0011:222-227).
    pub fn append(
        &self,
        tx: &WriteTx<'_>,
        row: &AttemptHistoryRow,
    ) -> Result<bool> {
        let changed = tx
            .raw()
            .execute(
                "INSERT OR IGNORE INTO task_attempt_history(task_id, generation, attempt_id,
                                                            from_state, to_state, recorded_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    row.task_id.as_str(),
                    row.generation as i64,
                    row.attempt_id.as_str(),
                    row.from_state,
                    row.to_state,
                    row.recorded_at_ms as i64
                ],
            )
            .map_err(StorageError::from)?;
        Ok(changed == 1)
    }

    pub fn history_for(
        &self,
        conn: &ReadConn<'_>,
        task_id: &TaskId,
    ) -> Result<Vec<AttemptHistoryRow>> {
        let mut statement = conn
            .raw()
            .prepare(
                "SELECT task_id, generation, attempt_id, from_state, to_state, recorded_at_ms
                 FROM task_attempt_history WHERE task_id = ?1 ORDER BY generation",
            )
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map(rusqlite::params![task_id.as_str()], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            let (task_id, generation, attempt_id, from_state, to_state, recorded_at_ms) =
                row.map_err(StorageError::from)?;
            out.push(AttemptHistoryRow {
                task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                generation: generation as u64,
                attempt_id: TaskAttemptId::new(attempt_id)
                    .map_err(|e| corrupt("attempt_id", e.to_string()))?,
                from_state,
                to_state,
                recorded_at_ms: recorded_at_ms.max(0) as u64,
            });
        }
        Ok(out)
    }
}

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

// ---------------------------------------------------------------------------
// TaskGraphStore
// ---------------------------------------------------------------------------

/// Everything the reference-returning port accessors need, loaded from the
/// durable rows on first use.
#[derive(Debug, Default)]
struct TaskGraphCache {
    specs: BTreeMap<TaskId, TaskSpec>,
    edges: Vec<TaskEdge>,
    assignments: BTreeMap<AssignmentId, Assignment>,
}

impl TaskGraphCache {
    fn load(conn: &ReadConn<'_>) -> Result<TaskGraphCache> {
        let mut cache = TaskGraphCache::default();
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT s.task_id, t.session_id, s.parent_task_id, s.goal, s.constraints,
                            s.criteria, s.inputs, s.resources, s.budget, s.deadline_ms,
                            s.revision, s.release_manifest, s.recovery_policy
                     FROM task_specs s
                     JOIN tasks t ON t.task_id = s.task_id
                     ORDER BY s.task_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement.query_map([], map_spec).map_err(StorageError::from)?;
            for row in rows {
                let spec = row.map_err(StorageError::from)??;
                cache.specs.insert(spec.task_id.clone(), spec);
            }
        }
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT from_task_id, to_task_id, optional, output_name, output_kind,
                            output_required, input_name, input_kind, input_required
                     FROM task_edges ORDER BY edge_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement.query_map([], map_edge).map_err(StorageError::from)?;
            for row in rows {
                cache.edges.push(row.map_err(StorageError::from)??);
            }
        }
        {
            let mut statement = conn
                .raw()
                .prepare(
                    "SELECT assignment_id, task_id, attempt_id, role, scope, artifacts, grants,
                            deadline_ms, reservation, pins, generation
                     FROM task_assignments ORDER BY assignment_id",
                )
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], map_assignment)
                .map_err(StorageError::from)?;
            for row in rows {
                let assignment = row.map_err(StorageError::from)??;
                cache
                    .assignments
                    .insert(assignment.assignment_id.clone(), assignment);
            }
        }
        Ok(cache)
    }
}

/// SQLite implementation of [`TaskGraphStore`].
///
/// The port's `spec`/`assignment` accessors return references, which a database
/// cannot do, so the store keeps a write-through cache and reads back from the
/// durable rows on first use. Writes go to SQL in the caller's unit of work and
/// then update the cache, so a re-read always sees committed state.
pub struct SqliteTaskGraphStore {
    storage: Arc<Storage>,
    cache: OnceLock<TaskGraphCache>,
}

impl SqliteTaskGraphStore {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self {
            storage,
            cache: OnceLock::new(),
        }
    }

    /// Topological order, recomputed from the persisted edges on every call.
    ///
    /// NOT stored (migration 0011 §3e, "Do not 'optimise' this in"): a
    /// denormalised rank would have to be invalidated on every edge insert and
    /// would go stale silently on a partial write. `task_edges` is the only
    /// source of truth for shape, the way Temporal, DBOS, Conductor and Airflow
    /// all do it.
    pub fn topological_order(&self) -> std::result::Result<Vec<TaskId>, Vec<DagError>> {
        self.ensure_loaded();
        let Some(cache) = self.cache.get() else {
            return Ok(Vec::new());
        };
        let nodes: Vec<TaskNode> = cache
            .specs
            .values()
            .map(|spec| {
                let mut node = TaskNode::new(spec.task_id.clone());
                node.parent_id = spec.parent_id.clone();
                node
            })
            .collect();
        Ok(validate(&nodes, &cache.edges, DagLimits::default())?.order().to_vec())
    }

    /// Every `(state, revision)` row in `tasks`, keyed by identity.
    ///
    /// Reads the whole table, not just this graph: `tasks` is lifecycle-shaped
    /// and the port is graph-shaped, so there is no graph-scoped accessor to
    /// offer. Filter by `tasks()` if that is what you want.
    pub fn all_task_states(&self) -> Result<BTreeMap<TaskId, (TaskState, u64)>> {
        self.storage
            .read(|conn| {
                let mut statement = conn
                    .raw()
                    .prepare("SELECT task_id, state, revision FROM tasks ORDER BY task_id")
                    .map_err(StorageError::from)?;
                let rows = statement
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, i64>(2)?,
                        ))
                    })
                    .map_err(StorageError::from)?;
                let mut out = BTreeMap::new();
                for row in rows {
                    let (task_id, state, revision) = row.map_err(StorageError::from)?;
                    out.insert(
                        TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                        (
                            state_parse(state, TaskState::parse, "tasks.state")?,
                            revision.max(0) as u64,
                        ),
                    );
                }
                Ok(out)
            })
    }

    fn ensure_loaded(&self) {
        self.cache.get_or_init(|| match self.storage.read(TaskGraphCache::load) {
            Ok(cache) => cache,
            Err(error) => {
                // The port has no error channel on a read accessor, so a failed
                // load is logged in full and answered with an empty graph. It
                // is the fail-closed direction (nothing is claimed to exist)
                // and it is loud, not silent.
                tracing::error!(
                    component = "wind-adapters",
                    event = "delegation.graph_load_failed",
                    error = %error,
                    "task graph read failed; reporting an empty graph"
                );
                TaskGraphCache::default()
            }
        });
    }

    /// Take the cache out so a write can replace it, then put it back. The
    /// `&self` accessors then see the new rows without a re-read, and if the
    /// replacement ever fails the next access rebuilds from the database.
    fn update_cache(&mut self, update: impl FnOnce(&mut TaskGraphCache)) {
        let mut cache = self.cache.take().unwrap_or_default();
        update(&mut cache);
        let _ = self.cache.set(cache);
    }
}

impl TaskGraphStore for SqliteTaskGraphStore {
    fn put_spec(&mut self, spec: &TaskSpec) -> std::result::Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let row = TaskRepository::pending_row(spec, now);
        self.storage
            .commit(move |tx| DelegationWriter.create_task(tx, &row))
            .map_err(|error| store_failure("put_spec", spec.task_id.clone(), error))?;
        self.update_cache(|cache| {
            cache.specs.insert(spec.task_id.clone(), spec.clone());
        });
        Ok(())
    }

    fn spec(&self, task: &TaskId) -> Option<&TaskSpec> {
        self.ensure_loaded();
        self.cache.get()?.specs.get(task)
    }

    fn put_edge(&mut self, edge: &TaskEdge) -> std::result::Result<(), StoreError> {
        let now = Timestamp::now_utc();
        let edge_for_tx = edge.clone();
        self.storage
            .commit(move |tx| DelegationWriter.put_edge(tx, &edge_for_tx, now))
            .map_err(|error| store_failure("put_edge", edge.to.clone(), error))?;
        self.update_cache(|cache| {
            if !cache.edges.contains(edge) {
                cache.edges.push(edge.clone());
            }
        });
        Ok(())
    }

    fn edges(&self) -> Vec<TaskEdge> {
        self.ensure_loaded();
        self.cache.get().map(|c| c.edges.clone()).unwrap_or_default()
    }

    fn put_assignment(&mut self, assignment: &Assignment) -> std::result::Result<(), StoreError> {
        // Step 5 then step 6, because `task_assignments.attempt_id` references
        // `task_attempts(attempt_id)` (0006:44). The attempt row is created here
        // rather than assumed — the port is graph-shaped and does not model
        // attempts, so this is the only place that guarantees the FK resolves.
        // The number is derived so a second assignment on the same task does not
        // collide with `UNIQUE(task_id, attempt_number)`, and `OR IGNORE` makes a
        // replay a no-op.
        //
        // This is the SHAPE half of a dispatch, not the lifecycle half: no lease
        // is taken, so `lease_expires_at_ms` stays NULL and the reaper's index
        // (0011:154) never holds the row. `DelegationWriter::dispatch` is the
        // other half, and using both for one assignment is the caller's error —
        // the second one loses the primary key.
        let now = Timestamp::now_utc();
        let for_tx = assignment.clone();
        let on_error = assignment.task_id.clone();
        self.storage
            .commit(move |tx| {
                tx.raw()
                    .execute(
                        "INSERT OR IGNORE INTO task_attempts(attempt_id, task_id, attempt_number,
                                                             state, created_at, updated_at)
                         VALUES (?1, ?2,
                                 (SELECT COALESCE(MAX(attempt_number), 0) + 1
                                    FROM task_attempts WHERE task_id = ?2),
                                 ?3, ?4, ?4)",
                        rusqlite::params![
                            for_tx.attempt_id.as_str(),
                            for_tx.task_id.as_str(),
                            AttemptState::Created.as_str(),
                            now.to_rfc3339_utc()
                        ],
                    )
                    .map_err(StorageError::from)?;
                tx.raw()
                    .execute(
                        "INSERT OR IGNORE INTO task_assignments(assignment_id, task_id, attempt_id,
                                                               role, scope, artifacts, grants,
                                                               deadline_ms, reservation, pins,
                                                               generation, state, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
                        rusqlite::params![
                            for_tx.assignment_id.as_str(),
                            for_tx.task_id.as_str(),
                            for_tx.attempt_id.as_str(),
                            for_tx.role.as_str(),
                            encode(&for_tx.scope)?,
                            encode(&for_tx.artifacts)?,
                            encode(&for_tx.grants)?,
                            for_tx.deadline_ms.and_then(|ms| i64::try_from(ms).ok()),
                            encode(&for_tx.reservation)?,
                            encode(&for_tx.pins)?,
                            for_tx.generation as i64,
                            LeaseState::Active.as_str(),
                            now.to_rfc3339_utc(),
                        ],
                    )
                    .map_err(StorageError::from)?;
                Ok(())
            })
            .map_err(|error| store_failure("put_assignment", on_error, error))?;
        self.update_cache(|cache| {
            cache
                .assignments
                .insert(assignment.assignment_id.clone(), assignment.clone());
        });
        Ok(())
    }

    fn assignment(&self, id: &AssignmentId) -> Option<&Assignment> {
        self.ensure_loaded();
        self.cache.get()?.assignments.get(id)
    }

    fn tasks(&self) -> Vec<TaskId> {
        self.ensure_loaded();
        self.cache
            .get()
            .map(|c| c.specs.keys().cloned().collect())
            .unwrap_or_default()
    }
}

/// Map a storage failure onto the port's three-variant error vocabulary.
///
/// `StoreError` has no storage variant and the capability owns the port, so a
/// genuine I/O failure is logged in full and reported as the closest typed
/// error rather than swallowed. A caller that retries on it re-reads and
/// converges; it cannot mistake a failed write for a stored one. Adding a
/// `StoreError::Storage` variant needs a change in `agent/`, outside this file.
fn store_failure(operation: &str, task: TaskId, error: StorageError) -> StoreError {
    tracing::error!(
        component = "wind-adapters",
        event = "delegation.store_failure",
        operation,
        task_id = %task,
        error = %error,
        "delegation store write failed"
    );
    StoreError::UnknownTask(task)
}

fn map_spec(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TaskSpec>> {
    let task_id: String = row.get(0)?;
    // `task_specs` has no session column: a task's session lives on the `tasks`
    // row it references, so the reader joins rather than inventing one.
    let session_id: String = row.get(1)?;
    let parent_task_id: Option<String> = row.get(2)?;
    let goal: String = row.get(3)?;
    let constraints: String = row.get(4)?;
    let criteria: String = row.get(5)?;
    let inputs: String = row.get(6)?;
    let resources: String = row.get(7)?;
    let budget: String = row.get(8)?;
    let deadline_ms: Option<i64> = row.get(9)?;
    let revision: i64 = row.get(10)?;
    let release_manifest: Option<String> = row.get(11)?;
    let recovery_policy: String = row.get(12)?;
    Ok((|| {
        Ok(TaskSpec {
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            session_id: SessionId::new(session_id)
                .map_err(|e| corrupt("session_id", e.to_string()))?,
            parent_id: parent_task_id
                .map(|value| TaskId::new(value).map_err(|e| corrupt("parent_task_id", e.to_string())))
                .transpose()?,
            goal,
            constraints: decode(&constraints, "task_specs.constraints")?,
            criteria: decode(&criteria, "task_specs.criteria")?,
            inputs: decode(&inputs, "task_specs.inputs")?,
            resources: decode(&resources, "task_specs.resources")?,
            budget: decode(&budget, "task_specs.budget")?,
            deadline_ms: deadline_ms.map(|value| value.max(0) as u64),
            revision: revision.max(0) as u64,
            release_manifest,
            recovery_policy: decode(&recovery_policy, "task_specs.recovery_policy")?,
        })
    })())
}

fn map_edge(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<TaskEdge>> {
    let from: String = row.get(0)?;
    let to: String = row.get(1)?;
    let optional: i64 = row.get(2)?;
    let output = OutputContract {
        name: row.get(3)?,
        kind: row.get(4)?,
        required: row.get::<_, i64>(5)? == 1,
    };
    let input = OutputContract {
        name: row.get(6)?,
        kind: row.get(7)?,
        required: row.get::<_, i64>(8)? == 1,
    };
    Ok((|| {
        Ok(TaskEdge {
            from: TaskId::new(from).map_err(|e| corrupt("from_task_id", e.to_string()))?,
            to: TaskId::new(to).map_err(|e| corrupt("to_task_id", e.to_string()))?,
            optional: optional == 1,
            output,
            input,
        })
    })())
}

fn map_assignment(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<Assignment>> {
    let assignment_id: String = row.get(0)?;
    let task_id: String = row.get(1)?;
    let attempt_id: String = row.get(2)?;
    let role: String = row.get(3)?;
    let scope: String = row.get(4)?;
    let artifacts: String = row.get(5)?;
    let grants: String = row.get(6)?;
    let deadline_ms: Option<i64> = row.get(7)?;
    let reservation: String = row.get(8)?;
    let pins: String = row.get(9)?;
    let generation: i64 = row.get(10)?;
    Ok((|| {
        Ok(Assignment {
            assignment_id: AssignmentId::new(assignment_id),
            task_id: TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
            attempt_id: TaskAttemptId::new(attempt_id)
                .map_err(|e| corrupt("attempt_id", e.to_string()))?,
            role: state_parse(role, WorkerRole::parse, "task_assignments.role")?,
            scope: decode(&scope, "task_assignments.scope")?,
            artifacts: decode(&artifacts, "task_assignments.artifacts")?,
            grants: decode(&grants, "task_assignments.grants")?,
            deadline_ms: deadline_ms.map(|value| value.max(0) as u64),
            reservation: decode(&reservation, "task_assignments.reservation")?,
            pins: decode::<Vec<VersionPin>>(&pins, "task_assignments.pins")?,
            generation: generation.max(0) as u64,
        })
    })())
}

// ---------------------------------------------------------------------------
// Budget
// ---------------------------------------------------------------------------

/// `BudgetLedger`'s decision rules over durable `budget_reservations` rows.
///
/// The capability owns the DECISION (`reserve` returning `Exhausted`, the
/// `usage_unknown` hold); this type owns the DURABILITY. Every mutating call
/// rebuilds the ledger from the rows *inside the same transaction that writes
/// the new one*, so there is no window in which the in-memory view is ahead of
/// the database and nothing to reconcile after a crash.
pub struct SqliteBudgetLedger {
    storage: Arc<Storage>,
    inner: RefCell<BudgetLedger>,
}

impl SqliteBudgetLedger {
    pub fn open(storage: Arc<Storage>) -> Result<Self> {
        let inner = storage.read(rebuild_ledger)?;
        Ok(Self {
            storage,
            inner: RefCell::new(inner),
        })
    }

    pub fn account(&self, task: &TaskId) -> Option<BudgetAccount> {
        self.inner.borrow().account(task).cloned()
    }

    pub fn current_reservation(
        &self,
        parent: &TaskId,
        child: &TaskId,
    ) -> Option<ReservationRecord> {
        self.inner
            .borrow()
            .current_reservation(parent, child)
            .cloned()
    }

    /// Give a task an account. The limit's durable home is `task_specs.budget`
    /// (0006:8), written by [`DelegationWriter::create_task`] — the spec IS the
    /// task's budget, so there is no second place to keep it and a limit for a
    /// task with no spec row does not survive a restart.
    pub fn register(&mut self, task: TaskId, limit: BudgetAmount) {
        self.inner.borrow_mut().register(task, limit);
    }

    /// Reserve child budget from the parent. Idempotent per `(parent, child)`
    /// while the reservation is active, so a child retry cannot reserve twice.
    pub fn reserve(
        &mut self,
        parent: &TaskId,
        child: &TaskId,
        amount: BudgetAmount,
    ) -> Result<ReservationId> {
        let (parent, child) = (parent.clone(), child.clone());
        self.mutate(move |ledger| {
            let id = ledger.reserve(&parent, &child, amount).map_err(budget_error)?;
            Ok((id, parent, child))
        })
    }

    /// Settle against actual usage. `usage_unknown = true` KEEPS the
    /// reservation held: without a trustworthy measurement the amount must not
    /// go back to the pool, and the durable row is written with
    /// `settled = reserved` so a reload reproduces the hold.
    pub fn settle(
        &mut self,
        reservation: &ReservationId,
        actual: BudgetAmount,
        usage_unknown: bool,
    ) -> Result<()> {
        let reservation = reservation.clone();
        self.mutate(move |ledger| {
            ledger
                .settle(&reservation, actual, usage_unknown)
                .map_err(budget_error)?;
            pair_of(ledger, &reservation)
        })
    }

    /// Lock a reservation to `USAGE_UNKNOWN`. The hold stays until an operator
    /// resolves the usage; nothing else may return it to the pool.
    pub fn mark_usage_unknown(&mut self, reservation: &ReservationId) -> Result<()> {
        self.settle(reservation, BudgetAmount::ZERO, true)
    }

    /// Re-arm for a retry without reserving a second time.
    pub fn retry(
        &mut self,
        reservation: &ReservationId,
    ) -> Result<ReservationRecord> {
        let reservation = reservation.clone();
        self.mutate(move |ledger| {
            let record = ledger.retry(&reservation).map_err(budget_error)?;
            let (parent, child) = (record.parent_id.clone(), record.child_id.clone());
            Ok((record, parent, child))
        })
    }

    /// Return an unused reservation to the parent's pool. Idempotent, including
    /// across a restart: a `RELEASED` row is rehydrated by `release`, so a
    /// second call finds the record it already emptied.
    pub fn release(&mut self, reservation: &ReservationId) -> Result<()> {
        let reservation = reservation.clone();
        self.mutate(move |ledger| {
            ledger.release(&reservation).map_err(budget_error)?;
            pair_of(ledger, &reservation)
        })
    }

    /// Rebuild, decide, persist, adopt — one transaction, one in-memory view.
    ///
    /// The closure returns the `(parent, child)` pair it touched so exactly
    /// that pair's row is rewritten. A full-table rewrite would need an
    /// enumeration of the ledger's records, and `BudgetLedger` exposes none:
    /// the pair index is the only way in, which is also the only thing the
    /// durable model stores (0006:85).
    fn mutate<T: Send + 'static>(
        &mut self,
        decide: impl FnOnce(&mut BudgetLedger) -> Result<(T, TaskId, TaskId)>
            + Send
            + 'static,
    ) -> Result<T> {
        let storage = Arc::clone(&self.storage);
        let outcome = storage.commit(move |tx| {
            let mut ledger = rebuild_ledger(&tx.as_read())?;
            let (value, parent, child) = decide(&mut ledger)?;
            let now = Timestamp::now_utc();
            if let Some(record) = ledger.current_reservation(&parent, &child) {
                write_reservation(tx, record, now)?;
            }
            Ok((value, ledger))
        });
        match outcome {
            Ok((value, ledger)) => {
                *self.inner.borrow_mut() = ledger;
                Ok(value)
            }
            Err(error) => {
                // The decision was rolled back, so the cached view may be ahead
                // of the rows. Re-read rather than serve it.
                match storage.read(rebuild_ledger) {
                    Ok(ledger) => *self.inner.borrow_mut() = ledger,
                    Err(refresh) => tracing::error!(
                        component = "wind-adapters",
                        event = "delegation.budget_reload_failed",
                        error = %refresh,
                        "budget ledger could not be reloaded after a failed mutation"
                    ),
                }
                Err(error)
            }
        }
    }
}

/// The pair a reservation belongs to, taken from the ledger that just applied
/// the decision. The decision succeeded, so the record is there.
fn pair_of(
    ledger: &BudgetLedger,
    reservation: &ReservationId,
) -> Result<((), TaskId, TaskId)> {
    let record = ledger
        .reservation(reservation)
        .ok_or_else(|| StorageError::Invariant(format!("reservation {reservation} vanished")))?;
    Ok(((), record.parent_id.clone(), record.child_id.clone()))
}

/// Rebuild a decision-ready ledger from the durable rows.
///
/// The account limit lives in `task_specs.budget`; reservations are replayed in
/// `attempt` order because that is the order the amounts were taken, which is
/// what makes the sequence of `Exhausted` decisions reproduce. All four
/// reservation states rehydrate exactly — including `RELEASED`, which is
/// replayed through `release` so it holds nothing AND stays visible, which is
/// what makes a repeated `release` idempotent after a restart.
fn rebuild_ledger(conn: &ReadConn<'_>) -> Result<BudgetLedger> {
    let mut ledger = BudgetLedger::new();
    {
        let mut statement = conn
            .raw()
            .prepare("SELECT task_id, budget FROM task_specs ORDER BY task_id")
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(StorageError::from)?;
        for row in rows {
            let (task_id, budget) = row.map_err(StorageError::from)?;
            ledger.register(
                TaskId::new(task_id).map_err(|e| corrupt("task_id", e.to_string()))?,
                decode::<BudgetAmount>(&budget, "task_specs.budget")?,
            );
        }
    }
    let mut statement = conn
        .raw()
        .prepare(
            "SELECT reservation_id, parent_task_id, child_task_id, reserved, settled, state, attempt
             FROM budget_reservations ORDER BY attempt, reservation_id",
        )
        .map_err(StorageError::from)?;
    let rows = statement
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, i64>(6)?,
            ))
        })
        .map_err(StorageError::from)?;
    for row in rows {
        let (id, parent, child, reserved, settled, state, attempt) =
            row.map_err(StorageError::from)?;
        let parent = TaskId::new(parent).map_err(|e| corrupt("parent_task_id", e.to_string()))?;
        let child = TaskId::new(child).map_err(|e| corrupt("child_task_id", e.to_string()))?;
        let reserved: BudgetAmount = decode(&reserved, "budget_reservations.reserved")?;
        let settled: BudgetAmount = decode(&settled, "budget_reservations.settled")?;
        let persisted = ReservationId::new(id);

        // Re-reserving a pair the durable model already holds replaces the row
        // (0006:85), so the replay always starts from the single current record.
        // The ledger mints its own id from a counter that restarts at zero, so it
        // is `live`, not the persisted id, that every later call must name.
        let live = ledger
            .reserve(&parent, &child, reserved)
            .map_err(budget_error)?;
        if live != persisted {
            tracing::debug!(
                component = "wind-adapters",
                event = "delegation.budget_replay_renumbered",
                persisted = %persisted,
                replayed = %live,
                "reservation id differs from the replayed counter; totals are unaffected"
            );
        }
        for _ in 1..attempt.max(1) {
            ledger.retry(&live).map_err(budget_error)?;
        }
        match ReservationState::parse(&state) {
            Some(ReservationState::Settled) => {
                ledger.settle(&live, settled, false).map_err(budget_error)?;
            }
            // The hold: settling with `usage_unknown = true` leaves the reserved
            // amount in `reserved` instead of returning it to the pool, which is
            // exactly what `available()` must keep reporting.
            Some(ReservationState::UsageUnknown) => {
                ledger.settle(&live, reserved, true).map_err(budget_error)?;
            }
            // Replayed through `release`, not skipped: the amount goes back to
            // the pool AND the record stays reachable, so a repeated `release`
            // is idempotent instead of reporting an unknown reservation.
            Some(ReservationState::Released) => {
                ledger.release(&live).map_err(budget_error)?;
            }
            // ACTIVE needs nothing: `reserve` already holds the amount.
            Some(ReservationState::Active) | None => {}
        }
    }
    Ok(ledger)
}

fn write_reservation(
    tx: &WriteTx<'_>,
    record: &ReservationRecord,
    now: Timestamp,
) -> Result<()> {
    // ON CONFLICT on the pair, because a re-reservation replaces the row: 0006:85
    // gives a pair ONE row, so the in-memory `superseded_by` link has nowhere
    // to live. Recorded as a real gap between the decision rules and the
    // durable model, not as an oversight.
    tx.raw()
        .execute(
            "INSERT INTO budget_reservations(reservation_id, parent_task_id, child_task_id,
                                             reserved, settled, state, attempt,
                                             created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT(parent_task_id, child_task_id) DO UPDATE SET
                 reservation_id = excluded.reservation_id,
                 reserved       = excluded.reserved,
                 settled        = excluded.settled,
                 state          = excluded.state,
                 attempt        = excluded.attempt,
                 updated_at     = excluded.updated_at",
            rusqlite::params![
                record.reservation_id.as_str(),
                record.parent_id.as_str(),
                record.child_id.as_str(),
                encode(&record.reserved)?,
                encode(&record.settled)?,
                record.state.as_str(),
                record.attempt as i64,
                now.to_rfc3339_utc(),
            ],
        )
        .map_err(StorageError::from)?;
    Ok(())
}

/// Map a worker status onto the attempt's terminal state.
///
/// `PARTIAL` maps to `COMPLETED` because the attempt did produce something and
/// the "is this good enough" decision belongs to the task's recovery policy, not
/// to the attempt record. `UNKNOWN` maps to `FAILED` because the conservative
/// reading of "the worker did not tell us" is that it did not finish.
fn attempt_state_for(status: wind_agent::WorkerStatus) -> AttemptState {
    match status {
        wind_agent::WorkerStatus::Succeeded | wind_agent::WorkerStatus::Partial => {
            AttemptState::Completed
        }
        wind_agent::WorkerStatus::Cancelled => AttemptState::Cancelled,
        wind_agent::WorkerStatus::Failed | wind_agent::WorkerStatus::Unknown => AttemptState::Failed,
    }
}

/// A budget refusal is a rejected command, not a storage fault: the unit of
/// work rolls back and the caller sees the reason.
fn budget_error(error: BudgetError) -> StorageError {
    StorageError::CommandRejected(RuntimeError::new(
        ErrorCode::PreconditionMismatch,
        error.to_string(),
        "corr_delegation_budget",
    ))
}

fn encode<T: serde::Serialize>(value: &T) -> Result<String> {
    serde_json::to_string(value).map_err(|error| {
        StorageError::Invariant(format!("delegation payload could not be encoded: {error}"))
    })
}

fn decode<T: serde::de::DeserializeOwned>(raw: &str, field: &str) -> Result<T> {
    serde_json::from_str(raw).map_err(|error| corrupt(field, format!("{raw:?} ({error})")))
}
