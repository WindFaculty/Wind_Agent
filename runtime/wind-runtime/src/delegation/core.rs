use std::collections::BTreeMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use wind_adapters::persistence::{
    DelegationWriter, Fence, SqliteBudgetLedger, SqliteInbox, TaskRepository, WorkerResultRequest,
};
use wind_agent::join::ParentJoin;
use wind_agent::scheduler::driver::{DriverError, TickReport};
use wind_agent::scheduler::Driver;
use wind_agent::tasks::LeaseState;
use wind_agent::{AssignmentId, JoinSpec, Scheduler, TaskState};
use wind_kernel::{SessionId, TaskId, Timestamp};
use wind_platform::database::{Storage, StorageError};

use super::supervisor::HeartbeatReport;
use super::{ChildPlan, DelegationCancels, DelegationConfig, SubAgentTurn};
use crate::WindRuntime;

/// The scheduler this runtime runs, plus the durable inbox that feeds it.
///
/// One machine, not two. `Driver::tick` is the only place the four phases are
/// ordered correctly (reap, drain the inbox, self-fence, dispatch), and the
/// phase that matters most here — the inbox — can only be applied to the SAME
/// scheduler that holds the leases. A second scheduler over the same graph would
/// be a split brain, so there is none: everything else borrows the scheduler
/// through [`DelegationCore::with_scheduler`].
pub type DelegationScheduler = Driver<SqliteInbox>;

/// The shared state every worker thread touches.
pub(crate) struct DelegationCore {
    pub runtime: Arc<WindRuntime>,
    pub storage: Arc<Storage>,
    /// The one scheduler, owned here for the whole life of the runtime. Nothing
    /// takes it: a parent-side join BORROWS it, one call at a time, so the driver
    /// loop and a join never contend for a machine.
    pub scheduler: Mutex<DelegationScheduler>,
    /// One [`ParentJoin`] per parent that has children, keyed by the parent.
    ///
    /// A join is pure join state — a roster, a roster of records, two clocks —
    /// and holds no scheduler, so this table is a `Mutex` of ordinary values and
    /// never participates in the scheduler's own borrow.
    pub joins: Mutex<BTreeMap<TaskId, ParentJoin>>,
    /// The specs the plan became, read once at `open` and kept because
    /// [`DelegationCore::seed_joins`] is called from the pump and the plan's
    /// edges — which the specs are a function of — do not survive `open`.
    pub specs: Mutex<BTreeMap<TaskId, JoinSpec>>,
    pub budget: Mutex<SqliteBudgetLedger>,
    pub cancels: Arc<DelegationCancels>,
    pub config: DelegationConfig,
    /// The turn body. Behind a mutex only so the composition root can swap it
    /// without rebuilding the runtime; reads are a pointer copy.
    pub turn: Mutex<Arc<dyn SubAgentTurn>>,
    /// The session every task in this runtime belongs to.
    pub session: SessionId,
    /// Plans by task, for the fields `Scheduler::dispatch` leaves empty.
    pub plans: Mutex<BTreeMap<TaskId, ChildPlan>>,
    /// The capability set actually handed to each worker. This, not the plan, is
    /// what a spawn request is checked against.
    pub issued_grants: Mutex<BTreeMap<TaskId, Vec<String>>>,
    /// The durable assignment identity each task was dispatched under.
    ///
    /// It differs from `Scheduler::assignment_of`, and has to: the scheduler's
    /// copy still carries the id its own `LeaseTable` minted, while the row in
    /// `task_assignments` carries the epoch-qualified one. Anything that
    /// addresses a durable assignment - the fence, the release - must use this
    /// map, not the scheduler's.
    pub issued_ids: Mutex<BTreeMap<TaskId, AssignmentId>>,
    /// How deep each admitted task sits, so a runtime spawn is bounded by the
    /// same cap the validated graph enforces.
    pub depth: Mutex<BTreeMap<TaskId, u32>>,
    /// What each worker's supervisor did, keyed by task. Written once at the end
    /// of a turn, read by operators and by the test that proves the heartbeat is
    /// not on the worker's thread.
    pub heartbeats: Mutex<BTreeMap<TaskId, HeartbeatReport>>,
    pub(super) live: (Mutex<usize>, Condvar),
    /// Released every time a join is stepped, so a parked verifier turn re-checks
    /// instead of polling. Paired with nothing the join holds: a waiter takes
    /// this lock and a join never does, so the two can never deadlock.
    pub(super) wake: (Mutex<()>, Condvar),
}

impl DelegationCore {
    /// Borrow the scheduler for exactly one operation.
    ///
    /// No guard escapes, on purpose: the driver loop, the supervisor thread and
    /// every worker thread take this same lock, and a caller that held a guard
    /// across a storage commit would be holding the one scheduler hostage to a
    /// second thread's turn. Every accessor below returns owned data for exactly
    /// that reason.
    pub fn with_scheduler<R>(&self, f: impl FnOnce(&mut Scheduler) -> R) -> R {
        f(self
            .scheduler
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .scheduler_mut())
    }

    /// Read one parent-side join, for exactly one operation. The same no-guard-
    /// escapes rule as [`DelegationCore::with_scheduler`], and for the same
    /// reason: a join is read by the driver loop and written by nobody else, so
    /// holding one across a scheduler borrow would be a lock the machine does not
    /// need.
    ///
    /// # Lock order
    ///
    /// `joins` before `scheduler`, never the other way round. The one place that
    /// builds joins ([`DelegationCore::seed_joins`]) collects them inside
    /// `with_scheduler` and inserts them AFTER the scheduler lock is released,
    /// which is what keeps the order total. A future caller that locks the
    /// scheduler first and then this table inverts it, and two threads doing that
    /// in opposite orders deadlock.
    pub fn join_of<R>(&self, task: &TaskId, f: impl FnOnce(Option<&ParentJoin>) -> R) -> R {
        f(self
            .joins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task))
    }

    /// [`DelegationCore::join_of`], mutably. Take the scheduler lock *inside*
    /// `f`, never before.
    pub fn join_mut<R>(&self, task: &TaskId, f: impl FnOnce(Option<&mut ParentJoin>) -> R) -> R {
        f(self
            .joins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get_mut(task))
    }

    /// Forget a join whose work is over.
    ///
    /// Not tidiness: a finished join answers `spawn` with
    /// [`JoinError::Finished`](wind_agent::join::JoinError::Finished) forever, so
    /// a runtime that kept one would re-walk it on every pump for the life of the
    /// process.
    pub fn drop_join(&self, task: &TaskId) {
        self.joins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(task);
    }

    /// The ids of every join this runtime holds. A snapshot, so the caller is
    /// never holding this table's lock across a scheduler borrow.
    pub fn join_parents(&self) -> Vec<TaskId> {
        self.joins
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .keys()
            .cloned()
            .collect()
    }

    /// Whether a verifier may answer about this parent yet: the join is asking
    /// for a verdict, or the parent is terminal and no answer will be read.
    ///
    /// Read by [`GatedTurn`](super::join_turn::GatedTurn) on a WORKER thread. It
    /// takes `joins` and then `scheduler`, which is the order
    /// [`DelegationCore::join_of`] states, and it takes neither for long.
    pub(super) fn verification_is_ready(&self, parent: &TaskId) -> bool {
        match self.join_of(parent, |join| join.map(|join| join.phase())) {
            Some(wind_agent::join::JoinPhase::Verifying) => return true,
            // A parent that may not spawn never has a join, so nothing will ever
            // read a verdict about it. Parking for one would hold a pool slot for
            // the life of the process.
            None if !self.is_fan_out(parent) => return true,
            None | Some(_) => {}
        }
        // Still waiting, or the join has not been seeded yet this tick. The
        // durable row is the tie-breaker: a fan-out that is already over — the
        // parent failed, the tree was cancelled — will never reach a verdict, and
        // a verifier waiting for one is a slot nobody ever gets back.
        self.read_task_state(parent)
            .ok()
            .flatten()
            .is_some_and(|state| state.is_terminal())
    }

    /// The lock [`DelegationCore::verification_is_ready`] is paired with.
    pub(super) fn wait_handle(&self) -> std::sync::MutexGuard<'_, ()> {
        self.wake
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The plan's entry for one task, cloned out of the table.
    pub fn plan_of(&self, task: &TaskId) -> Option<ChildPlan> {
        self.plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task)
            .cloned()
    }

    /// Whether this task fans out, by the same two halves
    /// [`DelegationRuntime::submit_child`](super::runtime::DelegationRuntime)
    /// requires: the role opted into spawning AND the issued grants carry the
    /// capability. A task that may not spawn is not a fan-out parent, so it gets
    /// no join and runs the configured turn unchanged.
    pub fn is_fan_out(&self, task: &TaskId) -> bool {
        let Some(role) = self
            .plans
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task)
            .map(|plan| plan.role)
        else {
            return false;
        };
        self.config.policy(role).may_spawn
            && self
                .issued_grants
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .get(task)
                .is_some_and(|grants| grants.iter().any(|grant| grant == super::SPAWN_SUBAGENT))
    }

    /// Replace a task's goal so the NEXT dispatch of it carries the new words.
    ///
    /// **In memory only, and the durable half is not done.** `task_specs.goal` is
    /// written by `wind-adapters`, whose delegation writer this change may not
    /// touch, and `wind-runtime` may not write parameter-bound SQL itself: DEP-001
    /// (`runtime/wind-runtime/tests/dependency_rules.rs`) forbids both the
    /// `rusqlite` dependency and the token in its source. So the column an
    /// operator reads in SQLite still shows the original goal until the plan is
    /// re-opened, and the thing that actually reaches the model — the goal
    /// [`DelegationRuntime::build_ticket`](super::runtime::DelegationRuntime)
    /// hands the next ticket — is rewritten here. Adding
    /// `DelegationWriter::rewrite_goal` is the one-line follow-up that closes it.
    pub fn rewrite_goal(&self, task: &TaskId, goal: &str) -> bool {
        let mut plans = self.plans.lock().unwrap_or_else(|p| p.into_inner());
        match plans.get_mut(task) {
            Some(plan) => {
                plan.goal = goal.to_string();
                true
            }
            None => false,
        }
    }

    /// Build one join per spec and put it in the table. How many were built is
    /// returned, because the honest answer at `open` is usually none: a join
    /// attaches to a `RUNNING` parent, and a freshly built scheduler has every
    /// node `Pending`. A parent that is not running yet is skipped, not
    /// defaulted — a join is not a declaration, it is a machine with a roster.
    pub fn seed_joins(&self, specs: &BTreeMap<TaskId, JoinSpec>, now_ms: u64) -> usize {
        // Built inside the scheduler borrow, published after it: see the lock
        // order note on `join_of`.
        let built: Vec<(TaskId, ParentJoin)> = self.with_scheduler(|scheduler| {
            specs
                .iter()
                .filter_map(|(parent, spec)| {
                    ParentJoin::new(scheduler, spec.clone(), now_ms)
                        .ok()
                        .map(|join| (parent.clone(), join))
                })
                .collect()
        });
        let mut joins = self.joins.lock().unwrap_or_else(|p| p.into_inner());
        let seeded = built.len();
        for (parent, join) in built {
            joins.insert(parent, join);
        }
        seeded
    }

    /// Fence a task's assignment, durably and in memory, without asking it to
    /// stop politely.
    ///
    /// The takeover path, and the same one
    /// [`DelegationRuntime::fence_task`](super::runtime::DelegationRuntime::fence_task)
    /// exposes: the worker is told nothing, its terminal record is refused, and
    /// the row is stored anyway with `fenced = 1` so a zombie stays visible. It
    /// is NOT the cancel path - a cancel leaves the lease alone precisely so the
    /// worker's own final record is accepted.
    pub fn fence(&self, task: &TaskId, now_ms: u64) -> bool {
        let Some(assignment_id) = self
            .issued_ids
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(task)
            .cloned()
        else {
            return false;
        };
        let writer = DelegationWriter;
        let durable = self
            .storage
            .commit(move |tx| {
                writer.release(
                    tx,
                    &assignment_id,
                    LeaseState::Active,
                    LeaseState::Fenced,
                    Timestamp::now_utc(),
                )
            })
            .unwrap_or(false);
        let _ = self.with_scheduler(|scheduler| scheduler.cancel_tree(task, now_ms));
        durable
    }

    /// One driver tick: reap, drain the durable inbox, self-fence, dispatch.
    pub fn tick(&self, now_ms: u64) -> Result<TickReport, DriverError> {
        self.scheduler
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .tick(now_ms)
    }

    /// Epoch this incarnation stamps on every lease it issues.
    pub fn scheduler_epoch(&self) -> u64 {
        self.with_scheduler(|scheduler| scheduler.scheduler_epoch())
    }

    pub fn budget(&self) -> MutexGuard<'_, SqliteBudgetLedger> {
        self.budget
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The observed clock, in milliseconds. Wall clock, and the same origin the
    /// lease table is fed from; a second origin here is how a healthy worker
    /// fences itself.
    pub fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_millis() as u64)
            .unwrap_or(0)
    }

    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_millis(self.config.scheduler.effective_heartbeat_interval_ms())
    }

    pub fn degrade(&self, reason: impl Into<String>) {
        self.runtime.mark_degraded(reason);
    }

    pub fn worker_finished(&self) {
        let (lock, cvar) = &self.live;
        let mut live = lock.lock().unwrap_or_else(|p| p.into_inner());
        *live = live.saturating_sub(1);
        cvar.notify_all();
    }

    /// Store the one terminal record, advance the task, and release the lease -
    /// in one transaction.
    ///
    /// The closure waits for nothing: no model, no tool, no approval, no
    /// network, no user (`wind-platform/src/database/transaction.rs:122-126`). A
    /// worker that released its lease and left the row ACTIVE would be invisible
    /// to the reaper; one that released it and never wrote the record would lose
    /// the answer. Both belong in the same unit of work.
    ///
    /// `chain` is the states the task advances through, in order, starting from
    /// `request.from`. It is a chain rather than one hop because a retry has to
    /// go `RUNNING -> RETRY_PENDING -> QUEUED`: the durable table is a state
    /// machine too, and skipping the intermediate state is how a row ends up
    /// somewhere nothing can read it from.
    pub fn commit_terminal_record(
        &self,
        request: WorkerResultRequest,
        assignment_id: AssignmentId,
        chain: Vec<TaskState>,
    ) -> Result<Fence, StorageError> {
        let writer = DelegationWriter;
        let now = request.now;
        let from = request.from;
        let generation = request.result.generation;
        self.storage.commit(move |tx| {
            let record = writer.record_result(tx, &request)?;
            if !record.is_applied() {
                // A refused result is STILL recorded, with `fenced = 1`. A
                // zombie is evidence, and dropping it is how a fencing bug stays
                // invisible.
                return Ok(record);
            }
            let mut cursor = from;
            for next in chain {
                let advanced =
                    writer.advance_state(tx, &assignment_id, generation, cursor, next, now)?;
                if !advanced.is_applied() {
                    tracing::warn!(
                        component = "wind-delegation",
                        event = "delegation.terminal_advance_refused",
                        assignment_id = %assignment_id.as_str(),
                        from = %cursor.as_str(),
                        to = %next.as_str(),
                        loss = advanced.loss().map(|loss| loss.as_str()).unwrap_or("applied"),
                        "the result was stored but the task did not advance"
                    );
                    break;
                }
                cursor = next;
            }
            let released = writer.release(
                tx,
                &assignment_id,
                LeaseState::Active,
                LeaseState::Released,
                now,
            )?;
            if !released {
                tracing::warn!(
                    component = "wind-delegation",
                    event = "delegation.lease_release_noop",
                    assignment_id = %assignment_id.as_str(),
                    "the terminal record landed but the lease was not ACTIVE to release"
                );
            }
            Ok(record)
        })
    }

    /// One read of the durable parent links, and the one write this module owns
    /// outside the delegation writer.
    ///
    /// The read is here because two questions need it and neither has a
    /// repository: "how many children does this parent have, across every
    /// restart" (the lifetime backstop) and "what is under this task" (the cancel
    /// fixpoint). Both are three lines of SQL next to the rows they read, which
    /// is cheaper than inventing persistence in a crate that owns none. There is
    /// deliberately no matching `UPDATE` here — a durable write belongs to
    /// `DelegationWriter`, and see [`DelegationCore::rewrite_goal`] for the one
    /// that is still missing.
    pub(super) fn read_task_tree(&self) -> Result<BTreeMap<TaskId, Option<TaskId>>, StorageError> {
        self.storage.read(|conn| {
            let mut statement = conn
                .raw()
                .prepare("SELECT task_id, parent_task_id FROM task_specs")
                .map_err(StorageError::from)?;
            let rows = statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .map_err(StorageError::from)?;
            let mut out = BTreeMap::new();
            for row in rows {
                let (task_id, parent) = row.map_err(StorageError::from)?;
                out.insert(
                    TaskId::new(task_id)
                        .map_err(|error| StorageError::Invariant(error.to_string()))?,
                    parent.and_then(|value| TaskId::new(value).ok()),
                );
            }
            Ok(out)
        })
    }

    pub(super) fn read_task_state(&self, task: &TaskId) -> Result<Option<TaskState>, StorageError> {
        let task = task.clone();
        self.storage
            .read(move |conn| Ok(TaskRepository.get(conn, &task)?.map(|row| row.state)))
    }
}
