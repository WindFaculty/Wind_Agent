//! The queue of background runs: who may start, who holds a run, and what
//! happens when an attempt ends or vanishes.
//!
//! Queued runs are claimed atomically under a per-attempt `claim_token`.
//! Leases are measured on the monotonic clock; the wall clock only stamps
//! rows. A running row is reclaimed only when its executor is absent from the
//! live-executor map *and* its lease deadline has passed, so a stalled
//! (sleeping) executor is never double-run. Execution itself is behind
//! [`RunExecutor`].

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use windagent_clock::Clock;
use windagent_db::DbResult;
use windagent_db::rusqlite::Connection;
use windagent_events::Events;
use windagent_run_api::{PendingApproval, RunDetail, RunIsolation, RunsChangedNotification};
use windagent_setting_api::{BACKGROUND_HEARTBEAT_SECONDS, BACKGROUND_LEASE_SECONDS};
use windagent_types::{RunId, RunState, ScheduleId, SessionId, WorkspaceId};

use crate::RunError;
use crate::ledger::{DecideOutcome, RunRow, SettleFields};
use crate::slots::{ParallelSlots, SlotGuard};
use crate::store::RunLedger;

/// The domain that owns schedules, as the queue sees it.
pub trait ScheduleGate: Send + Sync {
    /// The schedule exists and is switched on. Runs while the ledger is locked.
    fn is_open(&self, conn: &Connection, schedule: &ScheduleId) -> DbResult<bool>;
    /// A run of the schedule ended.
    fn run_ended(&self, schedule: &ScheduleId, state: RunState, at_ms: i64);
}

/// One claimed attempt handed to the executor.
#[derive(Debug, Clone)]
pub struct ClaimedRun {
    pub run: RunRow,
    pub claim_token: String,
}

/// Executes one claimed attempt. The returned future resolves with the
/// attempt outcome; the queue settle-guards it by claim token, so a
/// late result from a superseded attempt is discarded as `claim_lost`.
pub trait RunExecutor: Send + Sync + 'static {
    /// Returns fields for settlement by the queue, or None if the attempt was
    /// already settled by the executor or its claim was revoked.
    fn execute(
        &self,
        claimed: ClaimedRun,
    ) -> Pin<Box<dyn Future<Output = Option<SettleFields>> + Send + 'static>>;

    /// Cancels the previous attempt's session and removes its worktree
    /// before a replacement attempt starts (reclaim path, DES-G5-304).
    /// Phase H2's real executor implements this against sessions and the
    /// worktree registry; H1 only forwards the old attempt's ids.
    fn abandon(
        &self,
        _run_id: &RunId,
        _claim_token: &str,
        _session_id: Option<&SessionId>,
        _worktree_id: Option<&str>,
    ) {
    }
}

fn lease_ms() -> i64 {
    i64::try_from(BACKGROUND_LEASE_SECONDS.get() * 1_000).unwrap_or(i64::MAX)
}

fn heartbeat_secs() -> u64 {
    BACKGROUND_HEARTBEAT_SECONDS.get()
}

pub struct RunQueue {
    ledger: Arc<RunLedger>,
    schedules: Arc<dyn ScheduleGate>,
    clock: Arc<dyn Clock>,
    /// run_id -> claim_token for attempts executing in this process.
    live: Mutex<HashMap<RunId, String>>,
    /// run_id -> (claim_token, monotonic lease deadline). Kept after the
    /// live entry drops so reclaim can still judge expiry monotonically.
    deadlines: Mutex<HashMap<RunId, (String, i64)>>,
    executor: RwLock<Option<Arc<dyn RunExecutor>>>,
    events: Events,
    slots: Arc<ParallelSlots>,
}

/// Removes the live entry when an executor task ends without settling
/// (panic/abort), which is what makes the attempt reclaimable.
struct LiveGuard {
    queue: std::sync::Weak<RunQueue>,
    run_id: RunId,
    token: String,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        if let Some(queue) = self.queue.upgrade() {
            queue.remove_live(&self.run_id, &self.token);
        }
    }
}

impl RunQueue {
    /// Rows left `running` by a previous host become `interrupted`; `queued`
    /// rows stay queued.
    pub fn open(
        ledger: Arc<RunLedger>,
        schedules: Arc<dyn ScheduleGate>,
        clock: Arc<dyn Clock>,
        events: Events,
    ) -> Result<Arc<Self>, RunError> {
        let interrupted = ledger.interrupt_running(clock.wall_ms())?;
        if interrupted > 0 {
            eprintln!(
                "windagent-runtime-host: scheduler recovery interrupted {interrupted} run(s)"
            );
        }
        Ok(Arc::new(Self {
            ledger,
            schedules,
            clock,
            live: Mutex::new(HashMap::new()),
            deadlines: Mutex::new(HashMap::new()),
            executor: RwLock::new(None),
            events,
            slots: ParallelSlots::new(),
        }))
    }

    /// The table of runs, for reads and for what one attempt records.
    #[must_use]
    pub fn ledger(&self) -> &Arc<RunLedger> {
        &self.ledger
    }

    /// Shared parallel-slot counter (background runs + orchestration workers).
    #[must_use]
    pub fn slots(&self) -> Arc<ParallelSlots> {
        Arc::clone(&self.slots)
    }

    pub fn set_executor(&self, executor: Option<Arc<dyn RunExecutor>>) {
        if let Ok(mut slot) = self.executor.write() {
            *slot = executor;
        }
    }

    #[must_use]
    pub fn has_executor(&self) -> bool {
        self.executor_slot().is_some()
    }

    fn executor_slot(&self) -> Option<Arc<dyn RunExecutor>> {
        self.executor
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().map(Arc::clone))
    }

    /// Tells the client that a run is in a new state.
    pub fn changed(&self, run_id: &RunId, schedule_id: &ScheduleId, state: RunState) {
        self.events.send(RunsChangedNotification {
            run_id: run_id.clone(),
            schedule_id: schedule_id.clone(),
            state,
        });
    }

    fn remove_live(&self, run_id: &RunId, token: &str) {
        if let Ok(mut live) = self.live.lock()
            && live.get(run_id).is_some_and(|current| current == token)
        {
            live.remove(run_id);
        }
    }

    fn remove_live_and_deadline(&self, run_id: &RunId, token: &str) {
        self.remove_live(run_id, token);
        self.remove_deadline(run_id, token);
    }

    fn remove_deadline(&self, run_id: &RunId, token: &str) {
        if let Ok(mut deadlines) = self.deadlines.lock()
            && deadlines
                .get(run_id)
                .is_some_and(|(current, _)| current == token)
        {
            deadlines.remove(run_id);
        }
    }

    /// Unconditional removal, used only after the run's terminal DB
    /// transition succeeded, so whichever attempt was live is gone.
    fn remove_live_and_deadline_entry(&self, run_id: &RunId) {
        if let Ok(mut live) = self.live.lock() {
            live.remove(run_id);
        }
        if let Ok(mut deadlines) = self.deadlines.lock() {
            deadlines.remove(run_id);
        }
    }

    // -- run queries -----------------------------------------------------

    pub fn run_row(&self, id: &RunId) -> Result<RunRow, RunError> {
        self.ledger.get_run(id)?.ok_or(RunError::NotFound)
    }

    pub fn run_detail(&self, id: &RunId) -> Result<RunDetail, RunError> {
        Ok(self.run_row(id)?.to_detail())
    }

    pub fn list_runs(
        &self,
        schedule_id: Option<&ScheduleId>,
        workspace_id: Option<&WorkspaceId>,
        state: Option<RunState>,
        limit: usize,
    ) -> Result<Vec<RunRow>, RunError> {
        Ok(self
            .ledger
            .list_runs(schedule_id, workspace_id, state, limit)?)
    }

    // -- run lifecycle ---------------------------------------------------

    /// Cancels a queued/running/needs_approval/interrupted run.
    pub fn cancel_run(&self, id: &RunId) -> Result<RunState, RunError> {
        let run = self.run_row(id)?;
        match run.state {
            RunState::Queued
            | RunState::Running
            | RunState::NeedsApproval
            | RunState::Interrupted => {}
            state => {
                return Err(RunError::Conflict {
                    run_id: id.clone(),
                    state,
                });
            }
        }
        let wall = self.clock.wall_ms();
        self.cancel_run_row(&run, wall)
    }

    /// Cancels every run of a schedule that has not ended.
    pub fn cancel_schedule(&self, id: &ScheduleId) -> Result<(), RunError> {
        let wall = self.clock.wall_ms();
        for state in [RunState::Queued, RunState::Running, RunState::NeedsApproval] {
            for run in self.ledger.runs_in_state(state)? {
                if &run.schedule_id == id {
                    // A run that settled between snapshot and cancel is
                    // already terminal.
                    match self.cancel_run_row(&run, wall) {
                        Ok(_) | Err(RunError::Conflict { .. }) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        Ok(())
    }

    fn cancel_run_row(&self, run: &RunRow, wall: i64) -> Result<RunState, RunError> {
        // Fresh read: the snapshot may predate a reclaim, and abandon
        // must target the token that is actually live.
        let fresh = self.run_row(&run.id)?;
        let live_token = self
            .live
            .lock()
            .ok()
            .and_then(|live| live.get(&run.id).cloned());
        if !self.ledger.cancel_run(&run.id, wall)? {
            // Settled/done since the snapshot: report the real state.
            let current = self.run_row(&run.id)?;
            return Err(RunError::Conflict {
                run_id: run.id.clone(),
                state: current.state,
            });
        }
        // Only after the guarded UPDATE succeeded (mirror settle): the
        // token actually cancelled is abandoned and untracked.
        if fresh.state == RunState::Running
            && let Some(token) = live_token.or(fresh.claim_token.clone())
        {
            self.abandon_attempt(&fresh, &token);
        }
        self.remove_live_and_deadline_entry(&run.id);
        self.schedules
            .run_ended(&run.schedule_id, RunState::Cancelled, wall);
        self.changed(&run.id, &run.schedule_id, RunState::Cancelled);
        Ok(RunState::Cancelled)
    }

    /// failed/interrupted -> queued as a fresh attempt (DES-G5-303).
    pub fn retry_run(&self, id: &RunId) -> Result<RunState, RunError> {
        let run = self.run_row(id)?;
        match run.state {
            RunState::Failed | RunState::Interrupted => {}
            state => {
                return Err(RunError::Conflict {
                    run_id: id.clone(),
                    state,
                });
            }
        }
        let wall = self.clock.wall_ms();
        let queued = self
            .ledger
            .requeue_run(id, run.state, run.attempt + 1, wall, false)?;
        if !queued {
            return Err(RunError::Conflict {
                run_id: id.clone(),
                state: run.state,
            });
        }
        self.changed(id, &run.schedule_id, RunState::Queued);
        Ok(RunState::Queued)
    }

    fn abandon_attempt(&self, run: &RunRow, token: &str) {
        if let Some(executor) = self.executor_slot() {
            let run_id = run.id.clone();
            let token = token.to_string();
            let session_id = run.session_id.clone();
            let worktree_id = run.worktree_id.clone();
            // A panicking abandon must never unwind into the tick loop
            // or strand the reclaim/cancel that called it.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                executor.abandon(&run_id, &token, session_id.as_ref(), worktree_id.as_deref());
            }))
            .is_err();
            if panicked {
                eprintln!("windagent-runtime-host: executor abandon panicked run={run_id}");
            }
        }
    }

    /// Settles a running attempt, guarded by `(run_id, claim_token)`.
    /// A stale token yields [`RunError::ClaimLost`] and leaves the
    /// row untouched.
    pub fn settle(
        &self,
        run_id: &RunId,
        claim_token: &str,
        outcome: SettleFields,
    ) -> Result<RunRow, RunError> {
        let existing = self.run_row(run_id)?;
        let mut fields = outcome;
        fields.state = match fields.state {
            RunState::Done | RunState::Failed | RunState::Cancelled => fields.state,
            _ => RunState::Failed,
        };
        let wall = self.clock.wall_ms();
        if !self.ledger.settle_run(run_id, claim_token, &fields, wall)? {
            eprintln!(
                "windagent-runtime-host: claim_lost run={} attempt={}",
                run_id, existing.attempt
            );
            return Err(RunError::ClaimLost {
                run_id: run_id.clone(),
            });
        }
        self.remove_live_and_deadline(run_id, claim_token);
        self.schedules
            .run_ended(&existing.schedule_id, fields.state, wall);
        self.changed(run_id, &existing.schedule_id, fields.state);
        self.run_row(run_id)
    }

    /// running -> needs_approval for the current attempt (phase H2's
    /// executor calls this when a background Ask must stop the attempt).
    pub fn request_approval(
        &self,
        run_id: &RunId,
        claim_token: &str,
        pending: &PendingApproval,
        fields: &SettleFields,
    ) -> Result<RunRow, RunError> {
        let existing = self.run_row(run_id)?;
        if !self
            .ledger
            .request_approval(run_id, claim_token, pending, fields)?
        {
            eprintln!(
                "windagent-runtime-host: claim_lost run={} attempt={}",
                run_id, existing.attempt
            );
            return Err(RunError::ClaimLost {
                run_id: run_id.clone(),
            });
        }
        self.remove_live_and_deadline(run_id, claim_token);
        self.changed(run_id, &existing.schedule_id, RunState::NeedsApproval);
        self.run_row(run_id)
    }

    /// Renews the monotonic lease deadline for a live attempt.
    pub fn heartbeat(&self, run_id: &RunId, claim_token: &str) -> bool {
        let live_matches = self
            .live
            .lock()
            .map(|live| live.get(run_id).is_some_and(|token| token == claim_token))
            .unwrap_or(false);
        if !live_matches {
            return false;
        }
        let mono = self.clock.mono_ms();
        if let Ok(mut deadlines) = self.deadlines.lock() {
            deadlines.insert(run_id.clone(), (claim_token.to_string(), mono + lease_ms()));
        }
        let wall = self.clock.wall_ms();
        self.ledger
            .heartbeat_run(run_id, claim_token, wall, wall + lease_ms())
            .unwrap_or(false)
    }

    /// Records the session/worktree opened for an attempt (phase H2).
    pub fn record_attempt_session(
        &self,
        run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
    ) -> bool {
        self.ledger
            .record_attempt_session(run_id, claim_token, session_id, worktree_id)
            .unwrap_or(false)
    }

    /// Records session/worktree/checkpoint for an attempt (phase H2), so a
    /// `needs_approval` row carries its rollback checkpoint until decide.
    pub fn record_attempt_details(
        &self,
        run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
        checkpoint_id: Option<&str>,
    ) -> bool {
        self.ledger
            .record_attempt_details(run_id, claim_token, session_id, worktree_id, checkpoint_id)
            .unwrap_or(false)
    }

    /// Approvals/decide allow: validates `action_key`, appends it to the
    /// run's pre-approved keys, and requeues as a fresh attempt (phase H2).
    pub fn decide_approval(
        &self,
        run_id: &RunId,
        action_key: &str,
    ) -> Result<DecideOutcome, RunError> {
        let run = self.run_row(run_id)?;
        let wall = self.clock.wall_ms();
        let outcome = self
            .ledger
            .decide_pending(run_id, action_key, run.attempt + 1, wall)?;
        if outcome == DecideOutcome::Approved {
            self.changed(run_id, &run.schedule_id, RunState::Queued);
        }
        Ok(outcome)
    }

    pub fn count_runs_by_state(&self) -> Result<BTreeMap<RunState, u64>, RunError> {
        Ok(self.ledger.count_runs_by_state()?)
    }

    /// Enqueue timestamp (`queue_order_at_ms`) of the eligible-oldest queued
    /// run that `claim_next` would claim, or `None` when none is eligible.
    pub fn next_eligible_enqueue_ms(
        &self,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<Option<i64>, RunError> {
        for candidate in self
            .ledger
            .eligible_queued(|conn, id| self.schedules.is_open(conn, id))?
        {
            if candidate.isolation == RunIsolation::Shared
                && workspace_busy(&candidate.workspace_id)
            {
                continue;
            }
            return Ok(Some(candidate.queue_order_at_ms));
        }
        Ok(None)
    }

    /// Requeues runs whose executor is gone and whose lease has passed.
    pub fn reclaim_expired(&self) -> Result<Vec<RunId>, RunError> {
        let wall = self.clock.wall_ms();
        let mono = self.clock.mono_ms();
        let mut reclaimed = Vec::new();
        for run in self.ledger.runs_in_state(RunState::Running)? {
            let live_present = self
                .live
                .lock()
                .map(|live| live.contains_key(&run.id))
                .unwrap_or(false);
            if live_present {
                // Executor still in the live map (e.g. machine asleep):
                // never reclaim, even past the lease deadline.
                continue;
            }
            let deadline = self
                .deadlines
                .lock()
                .ok()
                .and_then(|map| map.get(&run.id).map(|(_, deadline)| *deadline));
            if let Some(deadline) = deadline
                && deadline > mono
            {
                continue;
            }
            let token = run.claim_token.clone().unwrap_or_default();
            self.abandon_attempt(&run, &token);
            if self
                .ledger
                .requeue_run(&run.id, RunState::Running, run.attempt + 1, wall, false)?
            {
                if let Ok(mut deadlines) = self.deadlines.lock() {
                    deadlines.remove(&run.id);
                }
                self.changed(&run.id, &run.schedule_id, RunState::Queued);
                reclaimed.push(run.id.clone());
            }
        }
        Ok(reclaimed)
    }

    /// Claims the eligible-oldest queued run, if any. The guarded UPDATE
    /// makes exactly one concurrent caller win a given run.
    pub fn claim_next(
        &self,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<Option<ClaimedRun>, RunError> {
        let wall = self.clock.wall_ms();
        let mono = self.clock.mono_ms();
        for candidate in self
            .ledger
            .eligible_queued(|conn, id| self.schedules.is_open(conn, id))?
        {
            if candidate.isolation == RunIsolation::Shared
                && workspace_busy(&candidate.workspace_id)
            {
                continue;
            }
            let token = uuid::Uuid::new_v4().to_string();
            if !self
                .ledger
                .claim_run(&candidate.id, &token, wall, wall + lease_ms())?
            {
                continue;
            }
            if let Ok(mut live) = self.live.lock() {
                live.insert(candidate.id.clone(), token.clone());
            }
            if let Ok(mut deadlines) = self.deadlines.lock() {
                deadlines.insert(candidate.id.clone(), (token.clone(), mono + lease_ms()));
            }
            let mut claimed_run = candidate;
            claimed_run.state = RunState::Running;
            claimed_run.claim_token = Some(token.clone());
            claimed_run.started_at_ms = Some(wall);
            claimed_run.lease_expires_at_ms = Some(wall + lease_ms());
            claimed_run.heartbeat_at_ms = Some(wall);
            self.changed(&claimed_run.id, &claimed_run.schedule_id, RunState::Running);
            return Ok(Some(ClaimedRun {
                run: claimed_run,
                claim_token: token,
            }));
        }
        Ok(None)
    }

    pub fn spawn_executor(self: &Arc<Self>, claimed: ClaimedRun, slot_guard: Option<SlotGuard>) {
        let token = claimed.claim_token.clone();
        let run_id = claimed.run.id.clone();
        let schedule_id = claimed.run.schedule_id.clone();
        let attempt = claimed.run.attempt;
        let queue = Arc::clone(self);
        tokio::spawn(async move {
            // Held until the attempt task ends (all settle paths, including
            // needs_approval and panics); dropping a bound guard frees the slot
            // and wakes the host parallel pump.
            let _slot_guard = slot_guard;
            // Guard first (claim_next already inserted the live entry):
            // any panic or early return below drops it, so the attempt
            // becomes reclaimable instead of stranding claimed-but-
            // untracked. The executor future is created only now,
            // inside the task, after the guard exists.
            let _guard = LiveGuard {
                queue: Arc::downgrade(&queue),
                run_id: run_id.clone(),
                token: token.clone(),
            };
            let Some(executor) = queue.executor_slot() else {
                // Executor vanished after the claim: roll the claim
                // back to queued (same attempt) instead of leaving a
                // running row with no task.
                let wall = queue.clock.wall_ms();
                if queue
                    .ledger
                    .requeue_run(&run_id, RunState::Running, attempt, wall, false)
                    .unwrap_or(false)
                {
                    queue.remove_deadline(&run_id, &token);
                    queue.changed(&run_id, &schedule_id, RunState::Queued);
                }
                return;
            };
            let heartbeat = {
                let queue = Arc::clone(&queue);
                let run_id = run_id.clone();
                let token = token.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(heartbeat_secs())).await;
                        if !queue.heartbeat(&run_id, &token) {
                            break;
                        }
                    }
                })
            };
            let outcome = {
                use futures_util::FutureExt;
                let created = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    executor.execute(claimed)
                }));
                match created {
                    Ok(fut) => std::panic::AssertUnwindSafe(fut).catch_unwind().await.ok(),
                    Err(_) => None,
                }
            };
            heartbeat.abort();
            // A panicking execute() (creation or body) settles the
            // attempt as failed, guarded by the claim token.
            if let Some(fields) = outcome.unwrap_or_else(|| {
                Some(SettleFields {
                    state: RunState::Failed,
                    error: Some("executor panicked".to_string()),
                    ..Default::default()
                })
            }) {
                let _ = queue.settle(&run_id, &token, fields);
            }
        });
    }
}
