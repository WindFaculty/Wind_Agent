use crate::persistence::agent::task::{
    DelegatedTaskRow, TaskAttemptRepository, TaskAttemptRow, TaskRepository, TASK_TERMINAL_STATES,
};
use crate::persistence::rows::{corrupt, state_parse, Result};
use rusqlite::OptionalExtension;
use wind_agent::tasks::{AttemptState, LeaseState};
use wind_agent::{Assignment, AssignmentId, TaskEdge, TaskState, WorkerResult};
use wind_kernel::{TaskId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

use super::{encode, Fence, FenceLoss};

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
    /// Orderable dispatch deadline. Written to BOTH the `lease_expires_at` audit
    /// copy and the `lease_expires_at_ms` integer (0011:69-83) — a writer that
    /// sets only one leaves the two columns disagreeing about one instant.
    ///
    /// It is a DEADLINE, not a liveness signal, and nothing consults it as one.
    /// It is written once here, at dispatch, and never extended: a worker that
    /// renews its lease for an hour does not move this number. No query in the
    /// tree compares it to "now" — the authority on whether a lease is still
    /// held is the in-memory `LeaseTable` plus the generation/epoch CAS in
    /// [`DelegationWriter::advance_state`], which is durable on its own
    /// (`task_assignments.state`, `UNIQUE(task_id, generation)`).
    ///
    /// The consequence an operator must understand: a healthy task running ten
    /// times the TTL shows a `lease_expires_at_ms` long in the past, and that is
    /// CORRECT, not a leak. Any future reaper that reads this column as liveness
    /// will fence live workers. If one is ever written, the first thing it owes
    /// is a renewal that extends this column in the same transaction.
    ///
    /// `task_assignments_lease_idx` (0011:154-156) is the index this column was
    /// given and it currently serves ZERO production queries; only a migration
    /// test asserts that a sweep "must be an index scan" that no code issues.
    /// It is not dropped — 0011 is released (ADR-012) — but the index is not
    /// evidence that a reaper exists.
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

        let lease_ms = request
            .lease_expires_at
            .unix_seconds()
            .saturating_mul(1_000);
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

    /// The one durable transition a PARENT's own verification settles, and it is
    /// not [`DelegationWriter::advance_state`]: a parent's assignment is
    /// `RELEASED` at terminal commit (`delegation/core.rs:203`), so the
    /// `state = 'ACTIVE'` half of `advance_state` can never hold for it.
    ///
    /// `ParentJoin::finish` (`agent/wind-agent/src/join/parent.rs:571-575`)
    /// mutates the in-memory `Scheduler` only, so without this method a parent
    /// that reached verification sits in `VERIFYING` durably forever.
    ///
    /// `to` is [`TaskState::Completed`] or [`TaskState::Failed`] and nothing
    /// else. The real table allows `Verifying -> {Completed, Failed,
    /// RetryPending, Blocked, Cancelled}` (`tasks/contract.rs:320`), and the
    /// other three are left out on purpose: a REJECTED verdict requeues the
    /// CHILDREN and leaves the parent in `VERIFYING` (`finish` returns
    /// `JoinStep::Requeue` without touching the parent), and the retry the
    /// scheduler does on a failed verdict is a TWO-hop chain
    /// `RetryPending -> Queued` (`scheduler/dispatch.rs:742`) that a
    /// `VERIFYING`-pinned single-hop writer cannot express. Admitting them here
    /// would let a caller write a state no scheduler agreed to.
    ///
    /// An illegal `to` is an `Err`, not a `Refused`: nothing raced, the caller
    /// asked for something this method does not do, and folding that into a
    /// lost-race verdict is how a caller retries a verdict it never had.
    ///
    /// # The fence
    ///
    /// `state = 'VERIFYING'` alone is unsound. Startup recovery requeues a
    /// leased task and the replacement is dispatched at `MAX(generation) + 1`
    /// (`recovery.rs:49-114`), so a verifier still holding a verdict from the
    /// pre-restart attempt would complete the re-dispatched task's row. The
    /// presented generation must therefore still be the newest this task ever
    /// issued.
    ///
    /// That is read from `task_assignments`, not from a column on `tasks`:
    /// `UNIQUE(task_id, generation)` (0006:57) makes `MAX` well-defined, and
    /// `dispatch` already refuses to re-issue a generation at or below the
    /// current one (`writer.rs:157-163`), so `MAX` IS the task's current
    /// generation. A column would be a second copy of a fact that is already
    /// durable and unique, written by a second writer, free to drift — and
    /// migrations 0011-0013 are released (ADR-012).
    ///
    /// The two generation clauses are one fact stated twice; the `EXISTS` is
    /// what makes the predicate readable as "the generation this verification
    /// was issued under still exists", and it costs one index lookup on
    /// `UNIQUE(task_id, generation)`.
    pub fn verify_parent(
        &self,
        tx: &WriteTx<'_>,
        task_id: &TaskId,
        verifying_generation: u64,
        to: TaskState,
        now: Timestamp,
    ) -> Result<Fence> {
        if !matches!(to, TaskState::Completed | TaskState::Failed) {
            return Err(StorageError::Invariant(format!(
                "verify_parent settles a parent in VERIFYING to COMPLETED or FAILED, not {}",
                to.as_str()
            )));
        }
        let changed = tx
            .raw()
            .execute(
                &format!(
                    "UPDATE tasks
                     SET state = ?2, revision = revision + 1, updated_at = ?3
                     WHERE task_id = ?1
                       AND state = 'VERIFYING'
                       AND state NOT IN ({TASK_TERMINAL_STATES})
                       AND ?4 = (SELECT MAX(a.generation) FROM task_assignments a
                                 WHERE a.task_id = ?1)
                       AND EXISTS (SELECT 1 FROM task_assignments b
                                   WHERE b.task_id = ?1 AND b.generation = ?4)"
                ),
                rusqlite::params![
                    task_id.as_str(),
                    to.as_str(),
                    now.to_rfc3339_utc(),
                    verifying_generation as i64,
                ],
            )
            .map_err(StorageError::from)?;
        if changed == 1 {
            return Ok(Fence::Applied);
        }
        // House idiom: only a lost write pays for the read-back that names why.
        let conn = tx.as_read();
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
            return Ok(Fence::Refused(FenceLoss::LostRace));
        };
        if TaskState::parse(&state).is_some_and(|state| state.is_terminal()) {
            return Ok(Fence::Refused(FenceLoss::Terminal));
        }
        let current = self.current_generation(&conn, task_id)?;
        Ok(Fence::Refused(if current > verifying_generation {
            FenceLoss::StaleGeneration {
                presented: verifying_generation,
                current,
            }
        } else {
            FenceLoss::LostRace
        }))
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
    /// release contract: a released lease has no time left in it. The `state`
    /// column is what actually fences the released assignment; NULLing the
    /// clocks is what removes the row from `task_assignments_lease_idx` for
    /// whoever ends up reading that index.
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

    /// The `role` the newest assignment of a task was issued under.
    ///
    /// `worker_results` (0006) has no role column, so this is the only place the
    /// role a worker *actually ran under* is observable. `None` for a task that
    /// has never been dispatched — which is a fact, not a missing read.
    pub fn latest_role(&self, conn: &ReadConn<'_>, task_id: &TaskId) -> Result<Option<String>> {
        Ok(conn
            .raw()
            .query_row(
                "SELECT role FROM task_assignments
                 WHERE task_id = ?1 ORDER BY generation DESC LIMIT 1",
                rusqlite::params![task_id.as_str()],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .map_err(StorageError::from)?)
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
        wind_agent::WorkerStatus::Failed | wind_agent::WorkerStatus::Unknown => {
            AttemptState::Failed
        }
    }
}
