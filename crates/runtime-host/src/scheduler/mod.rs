//! Background scheduler service (DES-G5-302..305, ADR-G5-010 D1).
//!
//! The tick materializes due schedules into durable `queued` run rows
//! (snapshot of the schedule at that moment), then claims eligible runs
//! atomically under a per-attempt `claim_token`. Leases are measured on
//! the injected monotonic clock; the wall clock only decides due times.
//! A running row is reclaimed only when its executor is absent from the
//! live-executor map *and* its monotonic lease deadline has passed, so a
//! stalled (sleeping) executor is never double-run. Execution itself is
//! behind [`RunExecutor`]; the real executor lands in phase H2.

pub mod catalog;
pub mod company;
pub mod company_orch;
pub mod eval;
pub mod executor;
mod parallel;
pub mod trigger;

use std::{
    collections::HashMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, RwLock},
    time::{Duration, Instant},
};

use windagent_protocol::v3::{
    BACKGROUND_HEARTBEAT_SECONDS, BACKGROUND_LEASE_SECONDS, HostSettings, OrchDispatch,
    OrchDispatchId, PendingApproval, RunDetail, RunId, RunIsolation, RunState,
    RunsChangedNotification, Schedule, ScheduleId, ScheduleTrigger, SchedulesChangedNotification,
    SessionId, WorkspaceId,
};

use crate::work::WorkStore;
use crate::work::runs::{DecideOutcome, InsertRunOutcome, RunRow, SettleFields};
use crate::work::schedules::{MaterializeOutcome, ScheduleRow};
use crate::work::worktrees::WorktreeRow;

/// Injectable clock: wall time decides due rows, monotonic time decides
/// leases. Tests drive a fake clock and never sleep.
pub trait SchedulerClock: Send + Sync + 'static {
    fn wall_ms(&self) -> i64;
    fn mono_ms(&self) -> i64;
}

/// Production clock: system wall time plus a process-local monotonic base.
pub struct SystemClock {
    started: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            started: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl SchedulerClock for SystemClock {
    fn wall_ms(&self) -> i64 {
        windagent_store::now_ms()
    }

    fn mono_ms(&self) -> i64 {
        i64::try_from(self.started.elapsed().as_millis()).unwrap_or(i64::MAX)
    }
}

/// One claimed attempt handed to the executor.
#[derive(Debug, Clone)]
pub struct ClaimedRun {
    pub run: RunRow,
    pub claim_token: String,
}

/// Executes one claimed attempt. The returned future resolves with the
/// attempt outcome; the scheduler settle-guards it by claim token, so a
/// late result from a superseded attempt is discarded as `claim_lost`.
pub trait RunExecutor: Send + Sync + 'static {
    /// Returns fields for scheduler settlement, or None if the attempt was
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedulerError {
    NotFound,
    InvalidParams(String),
    Conflict {
        run_id: String,
        state: RunState,
    },
    /// Internal settle guard rejection; never a wire code (DES-G5-301).
    ClaimLost {
        run_id: String,
    },
    Internal(String),
}

impl From<crate::work::StoreError> for SchedulerError {
    fn from(error: crate::work::StoreError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl std::fmt::Display for SchedulerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("not found"),
            Self::InvalidParams(message) => write!(formatter, "invalid params: {message}"),
            Self::Conflict { run_id, state } => {
                write!(formatter, "conflict for run {run_id} in state {state:?}")
            }
            Self::ClaimLost { run_id } => write!(formatter, "claim lost for run {run_id}"),
            Self::Internal(message) => write!(formatter, "internal: {message}"),
        }
    }
}

impl std::error::Error for SchedulerError {}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct TickReport {
    pub materialized: Vec<RunId>,
    pub skipped: Vec<ScheduleId>,
    pub reclaimed: Vec<RunId>,
    pub claimed: Vec<RunId>,
}

fn lease_ms() -> i64 {
    i64::try_from(BACKGROUND_LEASE_SECONDS.get() * 1_000).unwrap_or(i64::MAX)
}

fn heartbeat_secs() -> u64 {
    BACKGROUND_HEARTBEAT_SECONDS.get()
}

fn new_id(prefix: &str) -> String {
    format!("{prefix}-{}", uuid::Uuid::new_v4())
}

pub fn validate_schedule_input(schedule: &Schedule) -> Result<(), SchedulerError> {
    match &schedule.trigger {
        ScheduleTrigger::Every { every_seconds } if every_seconds.get() < 60 => {
            return Err(SchedulerError::InvalidParams(
                "every interval must be at least 60 seconds".to_string(),
            ));
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            crate::cron::CronExpr::parse(expr).map_err(|e| SchedulerError::InvalidParams(e.0))?;
            crate::cron::time_zone(timezone.as_deref())
                .map_err(|e| SchedulerError::InvalidParams(e.0))?;
        }
        _ => {}
    }
    for ceiling in [
        schedule.per_run_max_turns,
        schedule.per_run_max_tokens,
        schedule.per_run_timeout_secs,
    ]
    .into_iter()
    .flatten()
    {
        if ceiling.get() == 0 {
            return Err(SchedulerError::InvalidParams(
                "per-run ceilings must be positive".to_string(),
            ));
        }
    }
    Ok(())
}

fn initial_next(trigger: &ScheduleTrigger, now_ms: i64) -> Result<Option<i64>, SchedulerError> {
    match trigger {
        ScheduleTrigger::At { at_ms } => Ok(Some(i64::try_from(at_ms.get()).unwrap_or(i64::MAX))),
        ScheduleTrigger::Every { every_seconds } => {
            Ok(now_ms.checked_add(i64::try_from(every_seconds.get() * 1_000).unwrap_or(i64::MAX)))
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            let cron = crate::cron::CronExpr::parse(expr)
                .map_err(|e| SchedulerError::InvalidParams(e.0))?;
            let tz = crate::cron::time_zone(timezone.as_deref())
                .map_err(|e| SchedulerError::InvalidParams(e.0))?;
            match crate::cron::next_after(&cron, &tz, now_ms) {
                Some(next) => Ok(Some(next)),
                None => Err(SchedulerError::InvalidParams(
                    "cron expression never fires".to_string(),
                )),
            }
        }
    }
}

/// Next due slot after a slot that just fired at `fired_ms`, evaluated at
/// `now_ms`: missed slots collapse into the first slot after now.
fn advance_next(
    trigger: &ScheduleTrigger,
    fired_ms: i64,
    now_ms: i64,
) -> Result<Option<i64>, SchedulerError> {
    match trigger {
        ScheduleTrigger::At { .. } => Ok(None),
        ScheduleTrigger::Every { every_seconds } => {
            let step = i64::try_from(every_seconds.get() * 1_000).unwrap_or(i64::MAX);
            if step <= 0 {
                return Ok(None);
            }
            let skip = if now_ms < fired_ms {
                0
            } else {
                (now_ms - fired_ms) / step
            };
            Ok(fired_ms.checked_add((skip + 1).saturating_mul(step)))
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            let cron = crate::cron::CronExpr::parse(expr)
                .map_err(|e| SchedulerError::InvalidParams(e.0))?;
            let tz = crate::cron::time_zone(timezone.as_deref())
                .map_err(|e| SchedulerError::InvalidParams(e.0))?;
            Ok(crate::cron::next_after(&cron, &tz, now_ms))
        }
    }
}

/// A fired slot is a catch-up when the following slot is already due too,
/// i.e. at least one whole occurrence was missed (sleep/quit/off period).
fn is_catch_up(trigger: &ScheduleTrigger, fired_ms: i64, now_ms: i64) -> bool {
    match trigger {
        ScheduleTrigger::At { .. } => false,
        ScheduleTrigger::Every { every_seconds } => {
            let step = i64::try_from(every_seconds.get() * 1_000).unwrap_or(i64::MAX);
            step > 0 && fired_ms + step <= now_ms
        }
        ScheduleTrigger::Cron { expr, timezone } => {
            let (Ok(cron), Ok(tz)) = (
                crate::cron::CronExpr::parse(expr),
                crate::cron::time_zone(timezone.as_deref()),
            ) else {
                return false;
            };
            crate::cron::next_after(&cron, &tz, fired_ms).is_some_and(|next| next <= now_ms)
        }
    }
}

/// Which queue owns a parallel slot (observability + tests).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SlotKey {
    Run(RunId),
    Worker(OrchDispatchId),
}

#[derive(Default)]
struct SlotState {
    cap: usize,
    next_id: u64,
    holders: HashMap<u64, Option<SlotKey>>,
}

/// Shared parallel-slot counter for background runs and orchestration workers
/// (DES-ORCH-012): both queues draw from one cap (1..=6). A guard releases its
/// slot on drop and notifies the host hook so the next queued item is pumped.
pub struct ParallelSlots {
    inner: Mutex<SlotState>,
    on_release: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

impl ParallelSlots {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SlotState {
                cap: 6,
                next_id: 1,
                holders: HashMap::new(),
            }),
            on_release: Mutex::new(None),
        })
    }

    /// Sets the effective cap, clamped to 1..=6. Lowering the cap never kills
    /// running holders; it only stops granting new slots until usage drops.
    pub fn set_cap(&self, cap: usize) {
        let cap = cap.clamp(1, 6);
        if let Ok(mut inner) = self.inner.lock() {
            inner.cap = cap;
        }
    }

    #[must_use]
    pub fn cap(&self) -> usize {
        self.inner.lock().map(|inner| inner.cap).unwrap_or(1)
    }

    #[must_use]
    pub fn used(&self) -> usize {
        self.inner
            .lock()
            .map(|inner| inner.holders.len())
            .unwrap_or(0)
    }

    #[must_use]
    pub fn available(&self) -> usize {
        self.inner
            .lock()
            .map(|inner| inner.cap.saturating_sub(inner.holders.len()))
            .unwrap_or(0)
    }

    /// Grants one slot when usage is below the cap.
    #[must_use]
    pub fn try_acquire(self: &Arc<Self>) -> Option<SlotGuard> {
        let mut inner = self.inner.lock().ok()?;
        if inner.holders.len() >= inner.cap {
            return None;
        }
        let slot_id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1).max(1);
        inner.holders.insert(slot_id, None);
        Some(SlotGuard {
            slots: Arc::clone(self),
            slot_id,
            key: None,
        })
    }

    /// Binds a key to an acquired guard (idempotent; the latest key wins).
    pub fn bind(guard: &mut SlotGuard, key: SlotKey) {
        guard.key = Some(key.clone());
        if let Ok(mut inner) = guard.slots.inner.lock()
            && let Some(slot) = inner.holders.get_mut(&guard.slot_id)
        {
            *slot = Some(key);
        }
    }

    #[must_use]
    pub fn contains(&self, key: &SlotKey) -> bool {
        self.inner.lock().is_ok_and(|inner| {
            inner
                .holders
                .values()
                .any(|holder| holder.as_ref() == Some(key))
        })
    }

    /// Workers that hold a slot now.
    #[must_use]
    pub fn workers(&self) -> Vec<OrchDispatchId> {
        self.inner
            .lock()
            .map(|inner| {
                let keys = inner.holders.values().flatten();
                keys.filter_map(|key| match key {
                    SlotKey::Worker(id) => Some(id.clone()),
                    SlotKey::Run(_) => None,
                })
                .collect()
            })
            .unwrap_or_default()
    }

    /// Installs the host hook invoked (outside the slot lock) whenever a bound
    /// guard is dropped, i.e. when a slot is freed.
    pub fn set_on_release(&self, hook: Arc<dyn Fn() + Send + Sync>) {
        if let Ok(mut slot) = self.on_release.lock() {
            *slot = Some(hook);
        }
    }
}

/// RAII slot guard: dropping it frees the slot (including panic/cancel paths).
pub struct SlotGuard {
    slots: Arc<ParallelSlots>,
    slot_id: u64,
    key: Option<SlotKey>,
}

impl SlotGuard {
    #[must_use]
    pub fn key(&self) -> Option<&SlotKey> {
        self.key.as_ref()
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.slots.inner.lock() {
            inner.holders.remove(&self.slot_id);
        }
        // Unbound guards (e.g. a claim that lost a race) free nothing, so they
        // do not wake the pump.
        if self.key.is_some()
            && let Ok(hook) = self.slots.on_release.lock()
            && let Some(hook) = hook.as_ref()
        {
            hook();
        }
    }
}

/// Effective shared parallel cap (DES-ORCH-012): the orchestration cap only
/// applies while `orchestration.enabled`; otherwise the background cap rules.
#[must_use]
pub fn effective_parallel_cap(settings: &HostSettings) -> usize {
    let background = settings
        .background
        .as_ref()
        .map_or(6, |background| background.max_parallel_runs.get());
    let company_core = settings
        .company
        .as_ref()
        .is_some_and(|company| company.enabled && company.orchestration_core);
    let cap = if settings.effective_orchestration_enabled() || company_core {
        background.min(settings.effective_orchestration_max_parallel_workers())
    } else {
        background
    };
    usize::try_from(cap.clamp(1, 6)).unwrap_or(6)
}

/// Global FIFO ordering key across the two parallel queues: lower
/// `enqueue_ms` first; equal timestamps put workers (rank 0) before background
/// runs (rank 1); `seq` (dispatch/run id) makes the order total.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ParallelKey {
    pub enqueue_ms: i64,
    pub kind_rank: u8,
    pub seq: String,
}

#[must_use]
pub fn worker_fifo_key(dispatch: &OrchDispatch) -> ParallelKey {
    ParallelKey {
        enqueue_ms: i64::try_from(dispatch.created_ms.get()).unwrap_or(i64::MAX),
        kind_rank: 0,
        seq: dispatch.id.as_str().to_string(),
    }
}

#[must_use]
pub fn run_fifo_key(run: &RunRow) -> ParallelKey {
    ParallelKey {
        enqueue_ms: run.queue_order_at_ms,
        kind_rank: 1,
        seq: run.id.as_str().to_string(),
    }
}

/// True when a pending worker enqueued at `worker_ms` goes before a queued
/// background run enqueued at `run_ms` (tie: worker first).
#[must_use]
pub fn fifo_worker_wins(worker_ms: i64, run_ms: i64) -> bool {
    worker_ms <= run_ms
}

pub struct Scheduler {
    store: Arc<WorkStore>,
    clock: Arc<dyn SchedulerClock>,
    /// run_id -> claim_token for attempts executing in this process.
    live: Mutex<HashMap<RunId, String>>,
    /// run_id -> (claim_token, monotonic lease deadline). Kept after the
    /// live entry drops so reclaim can still judge expiry monotonically.
    deadlines: Mutex<HashMap<RunId, (String, i64)>>,
    executor: RwLock<Option<Arc<dyn RunExecutor>>>,
    notifier: RwLock<Option<crate::base::notify::Notifier>>,
    slots: Arc<ParallelSlots>,
}

/// Removes the live entry when an executor task ends without settling
/// (panic/abort), which is what makes the attempt reclaimable.
struct LiveGuard {
    scheduler: std::sync::Weak<Scheduler>,
    run_id: RunId,
    token: String,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        if let Some(scheduler) = self.scheduler.upgrade() {
            scheduler.remove_live(&self.run_id, &self.token);
        }
    }
}

impl Scheduler {
    /// Opens the store and runs crash recovery: rows left `running` by a
    /// previous host become `interrupted`; `queued` rows stay queued.
    pub fn open(
        store: Arc<WorkStore>,
        clock: Arc<dyn SchedulerClock>,
    ) -> Result<Arc<Self>, SchedulerError> {
        let scheduler = Arc::new(Self {
            store,
            clock,
            live: Mutex::new(HashMap::new()),
            deadlines: Mutex::new(HashMap::new()),
            executor: RwLock::new(None),
            notifier: RwLock::new(None),
            slots: ParallelSlots::new(),
        });
        let wall = scheduler.clock.wall_ms();
        let interrupted = scheduler.store.interrupt_running(wall)?;
        if interrupted > 0 {
            eprintln!(
                "windagent-runtime-host: scheduler recovery interrupted {interrupted} run(s)"
            );
        }
        // Company tasks whose checkout run died with the previous host
        // return to ready (attempt + 1) instead of stranding claimed.
        let reconciled = scheduler.store.reconcile_tasks()?;
        if reconciled > 0 {
            eprintln!(
                "windagent-runtime-host: scheduler recovery reconciled {reconciled} company task(s)"
            );
        }
        // Eval runs left `running` by a previous host fail with a clear note.
        let eval_reconciled = scheduler.store.reconcile_eval_runs("host stopped")?;
        if eval_reconciled > 0 {
            eprintln!(
                "windagent-runtime-host: scheduler recovery failed {eval_reconciled} eval run(s)"
            );
        }
        Ok(scheduler)
    }

    /// The work database this scheduler runs on.
    pub fn store(&self) -> &Arc<WorkStore> {
        &self.store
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

    fn executor_slot(&self) -> Option<Arc<dyn RunExecutor>> {
        self.executor
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().map(Arc::clone))
    }

    pub fn attach_notifier(&self, notifier: crate::base::notify::Notifier) {
        if let Ok(mut slot) = self.notifier.write() {
            *slot = Some(notifier);
        }
    }

    fn emit_schedule_changed(&self, schedule_id: &ScheduleId) {
        let Some(notifier) = self.notifier.read().ok().and_then(|slot| slot.clone()) else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let schedule_id = schedule_id.clone();
        tokio::spawn(async move {
            notifier
                .notify_schedules_changed(SchedulesChangedNotification { schedule_id })
                .await;
        });
    }

    fn emit_run_changed(&self, run_id: &RunId, schedule_id: &ScheduleId, state: RunState) {
        let Some(notifier) = self.notifier.read().ok().and_then(|slot| slot.clone()) else {
            return;
        };
        if tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let run_id = run_id.clone();
        let schedule_id = schedule_id.clone();
        tokio::spawn(async move {
            notifier
                .notify_runs_changed(RunsChangedNotification {
                    run_id,
                    schedule_id,
                    state,
                })
                .await;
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

    #[cfg(test)]
    fn remove_live_entry_for_test(&self, run_id: &RunId) {
        if let Ok(mut live) = self.live.lock() {
            live.remove(run_id);
        }
    }

    // -- schedule CRUD ---------------------------------------------------

    /// Creates (no id) or updates a schedule. Host-owned fields in the
    /// input (next due, counters, timestamps) are recomputed/preserved;
    /// editing a schedule never alters already-materialized runs.
    pub fn upsert_schedule(&self, input: Schedule) -> Result<Schedule, SchedulerError> {
        validate_schedule_input(&input)?;
        let now = self.clock.wall_ms();
        // Editing with an unchanged trigger (cron timezone included in
        // the comparison) preserves the stored next due time: a fired
        // `at` stays fired, an `every` keeps its phase, and an overdue
        // slot stays pending for the catch-up tick.
        let mut preserve_next = false;
        let row = match &input.id {
            Some(id) => {
                let existing = self
                    .store
                    .get_schedule(id)?
                    .ok_or(SchedulerError::NotFound)?;
                preserve_next = existing.trigger == input.trigger;
                let next = if preserve_next {
                    existing.next_run_at_ms
                } else {
                    initial_next(&input.trigger, now)?
                };
                ScheduleRow {
                    id: id.clone(),
                    last_run_at_ms: existing.last_run_at_ms,
                    last_outcome: existing.last_outcome,
                    run_count: existing.run_count,
                    skipped_count: existing.skipped_count,
                    created_at_ms: existing.created_at_ms,
                    runs_today: existing.runs_today,
                    runs_day_key: existing.runs_day_key.clone(),
                    ..row_from_input(&input, id.clone(), next, now)
                }
            }
            None => {
                let next = initial_next(&input.trigger, now)?;
                let id = ScheduleId::new(new_id("sched"));
                row_from_input(&input, id, next, now)
            }
        };
        let id = row.id.clone();
        let saved = if input.id.is_some() {
            if !self.store.update_schedule(&row, preserve_next)? {
                return Err(SchedulerError::NotFound);
            }
            // Re-read so counters/next reflect the stored row, not the
            // snapshot taken before the update.
            self.store.get_schedule(&id)?.unwrap_or(row)
        } else {
            self.store.insert_schedule(&row)?;
            row
        };
        self.emit_schedule_changed(&id);
        Ok(saved.to_dto())
    }

    pub fn list_schedules(
        &self,
        workspace_id: Option<&WorkspaceId>,
    ) -> Result<Vec<Schedule>, SchedulerError> {
        Ok(self
            .store
            .list_schedules(workspace_id)?
            .iter()
            .map(ScheduleRow::to_dto)
            .collect())
    }

    pub fn schedule_row(&self, id: &ScheduleId) -> Result<ScheduleRow, SchedulerError> {
        self.store.get_schedule(id)?.ok_or(SchedulerError::NotFound)
    }

    /// Deletes the schedule and cancels its active runs; run history is
    /// kept (DES-G5-313).
    pub fn remove_schedule(&self, id: &ScheduleId) -> Result<(), SchedulerError> {
        self.schedule_row(id)?;
        let wall = self.clock.wall_ms();
        for state in [RunState::Queued, RunState::Running, RunState::NeedsApproval] {
            for run in self.store.runs_in_state(state)? {
                if &run.schedule_id == id {
                    // A run that settled between snapshot and cancel is
                    // already terminal; deleting the schedule proceeds.
                    match self.cancel_run_row(&run, wall) {
                        Ok(_) | Err(SchedulerError::Conflict { .. }) => {}
                        Err(error) => return Err(error),
                    }
                }
            }
        }
        self.store.delete_schedule(id)?;
        self.emit_schedule_changed(id);
        Ok(())
    }

    pub fn set_paused(&self, id: &ScheduleId, paused: bool) -> Result<(), SchedulerError> {
        if !self
            .store
            .set_schedule_paused(id, paused, self.clock.wall_ms())?
        {
            return Err(SchedulerError::NotFound);
        }
        self.emit_schedule_changed(id);
        Ok(())
    }

    /// Materializes one queued run now, regardless of due time.
    pub fn run_now(&self, id: &ScheduleId) -> Result<RunId, SchedulerError> {
        let schedule = self.schedule_row(id)?;
        let now = self.clock.wall_ms();
        let run = RunRow::from_schedule(&schedule, RunId::new(new_id("run")), now, false, now);
        let run_id = run.id.clone();
        // Existence + active-run check and the insert share one
        // transaction, so a concurrent delete/materialize cannot race.
        match self.store.insert_run_now(&run)? {
            InsertRunOutcome::Inserted => {
                self.emit_run_changed(&run_id, id, RunState::Queued);
                Ok(run_id)
            }
            InsertRunOutcome::ScheduleMissing => Err(SchedulerError::NotFound),
            InsertRunOutcome::Active(active) => Err(SchedulerError::Conflict {
                run_id: active.id.as_str().to_string(),
                state: active.state,
            }),
        }
    }

    // -- run queries -----------------------------------------------------

    pub fn run_row(&self, id: &RunId) -> Result<RunRow, SchedulerError> {
        self.store.get_run(id)?.ok_or(SchedulerError::NotFound)
    }

    pub fn run_detail(&self, id: &RunId) -> Result<RunDetail, SchedulerError> {
        Ok(self.run_row(id)?.to_detail())
    }

    pub fn list_runs(
        &self,
        schedule_id: Option<&ScheduleId>,
        workspace_id: Option<&WorkspaceId>,
        state: Option<RunState>,
        limit: usize,
    ) -> Result<Vec<RunRow>, SchedulerError> {
        Ok(self
            .store
            .list_runs(schedule_id, workspace_id, state, limit)?)
    }

    // -- run lifecycle ---------------------------------------------------

    /// Cancels a queued/running/needs_approval/interrupted run.
    pub fn cancel_run(&self, id: &RunId) -> Result<RunState, SchedulerError> {
        let run = self.run_row(id)?;
        match run.state {
            RunState::Queued
            | RunState::Running
            | RunState::NeedsApproval
            | RunState::Interrupted => {}
            state => {
                return Err(SchedulerError::Conflict {
                    run_id: id.as_str().to_string(),
                    state,
                });
            }
        }
        let wall = self.clock.wall_ms();
        self.cancel_run_row(&run, wall)
    }

    fn cancel_run_row(&self, run: &RunRow, wall: i64) -> Result<RunState, SchedulerError> {
        // Fresh read: the snapshot may predate a reclaim, and abandon
        // must target the token that is actually live.
        let fresh = self.run_row(&run.id)?;
        let live_token = self
            .live
            .lock()
            .ok()
            .and_then(|live| live.get(&run.id).cloned());
        if !self.store.cancel_run(&run.id, wall)? {
            // Settled/done since the snapshot: report the real state.
            let current = self.run_row(&run.id)?;
            return Err(SchedulerError::Conflict {
                run_id: run.id.as_str().to_string(),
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
        let _ = self
            .store
            .mark_schedule_outcome(&run.schedule_id, RunState::Cancelled, wall);
        self.emit_run_changed(&run.id, &run.schedule_id, RunState::Cancelled);
        Ok(RunState::Cancelled)
    }

    /// failed/interrupted -> queued as a fresh attempt (DES-G5-303).
    pub fn retry_run(&self, id: &RunId) -> Result<RunState, SchedulerError> {
        let run = self.run_row(id)?;
        match run.state {
            RunState::Failed | RunState::Interrupted => {}
            state => {
                return Err(SchedulerError::Conflict {
                    run_id: id.as_str().to_string(),
                    state,
                });
            }
        }
        let wall = self.clock.wall_ms();
        let queued = self
            .store
            .requeue_run(id, run.state, run.attempt + 1, wall, false)?;
        if !queued {
            return Err(SchedulerError::Conflict {
                run_id: id.as_str().to_string(),
                state: run.state,
            });
        }
        self.emit_run_changed(id, &run.schedule_id, RunState::Queued);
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
    /// A stale token yields [`SchedulerError::ClaimLost`] and leaves the
    /// row untouched.
    pub fn settle(
        &self,
        run_id: &RunId,
        claim_token: &str,
        outcome: SettleFields,
    ) -> Result<RunRow, SchedulerError> {
        let existing = self.run_row(run_id)?;
        let mut fields = outcome;
        fields.state = match fields.state {
            RunState::Done | RunState::Failed | RunState::Cancelled => fields.state,
            _ => RunState::Failed,
        };
        let wall = self.clock.wall_ms();
        if !self.store.settle_run(run_id, claim_token, &fields, wall)? {
            eprintln!(
                "windagent-runtime-host: claim_lost run={} attempt={}",
                run_id, existing.attempt
            );
            return Err(SchedulerError::ClaimLost {
                run_id: run_id.as_str().to_string(),
            });
        }
        self.remove_live_and_deadline(run_id, claim_token);
        let _ = self
            .store
            .mark_schedule_outcome(&existing.schedule_id, fields.state, wall);
        self.emit_run_changed(run_id, &existing.schedule_id, fields.state);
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
    ) -> Result<RunRow, SchedulerError> {
        let existing = self.run_row(run_id)?;
        if !self
            .store
            .request_approval(run_id, claim_token, pending, fields)?
        {
            eprintln!(
                "windagent-runtime-host: claim_lost run={} attempt={}",
                run_id, existing.attempt
            );
            return Err(SchedulerError::ClaimLost {
                run_id: run_id.as_str().to_string(),
            });
        }
        self.remove_live_and_deadline(run_id, claim_token);
        self.emit_run_changed(run_id, &existing.schedule_id, RunState::NeedsApproval);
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
        self.store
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
        self.store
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
        self.store
            .record_attempt_details(run_id, claim_token, session_id, worktree_id, checkpoint_id)
            .unwrap_or(false)
    }

    /// Approvals/decide allow: validates `action_key`, appends it to the
    /// run's pre-approved keys, and requeues as a fresh attempt (phase H2).
    pub fn decide_approval(
        &self,
        run_id: &RunId,
        action_key: &str,
    ) -> Result<DecideOutcome, SchedulerError> {
        let run = self.run_row(run_id)?;
        let wall = self.clock.wall_ms();
        let outcome = self
            .store
            .decide_pending(run_id, action_key, run.attempt + 1, wall)?;
        if outcome == DecideOutcome::Approved {
            self.emit_run_changed(run_id, &run.schedule_id, RunState::Queued);
        }
        Ok(outcome)
    }

    pub fn count_runs_by_state(
        &self,
    ) -> Result<std::collections::BTreeMap<RunState, u64>, SchedulerError> {
        Ok(self.store.count_runs_by_state()?)
    }

    pub fn next_due_at_ms(&self) -> Result<Option<i64>, SchedulerError> {
        Ok(self.store.next_due_any()?)
    }

    // -- background worktree registry (phase H2, DES-G5-307) ---------------

    pub fn insert_worktree(&self, row: &WorktreeRow) -> Result<(), SchedulerError> {
        Ok(self.store.insert_worktree(row)?)
    }

    pub fn update_worktree_state(
        &self,
        worktree_id: &str,
        state: windagent_protocol::v3::WorktreeState,
        changeset_id: Option<&windagent_protocol::v3::ChangeSetId>,
        finished_at_ms: Option<i64>,
    ) -> Result<bool, SchedulerError> {
        Ok(self
            .store
            .update_worktree_state(worktree_id, state, changeset_id, finished_at_ms)?)
    }

    pub fn set_worktree_base_sha(
        &self,
        worktree_id: &str,
        sha: &str,
    ) -> Result<bool, SchedulerError> {
        Ok(self.store.set_worktree_base_sha(worktree_id, sha)?)
    }

    pub fn get_worktree(&self, worktree_id: &str) -> Result<Option<WorktreeRow>, SchedulerError> {
        Ok(self.store.get_worktree(worktree_id)?)
    }

    pub fn list_worktrees(&self) -> Result<Vec<WorktreeRow>, SchedulerError> {
        Ok(self.store.list_worktrees()?)
    }

    pub fn delete_worktree(&self, worktree_id: &str) -> Result<bool, SchedulerError> {
        Ok(self.store.delete_worktree(worktree_id)?)
    }

    // -- tick ------------------------------------------------------------

    /// One scheduler pass: reclaim dead attempts, materialize due
    /// schedules, then claim eligible runs up to the global cap.
    /// `workspace_busy` reports a shared workspace locked by an
    /// interactive turn; it gates shared-isolation candidates only.
    /// Claiming requires an executor (production gains one in phase H2);
    /// without one, runs stay durably queued.
    pub fn tick(
        self: &Arc<Self>,
        background_enabled: bool,
        max_parallel_runs: u64,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<TickReport, SchedulerError> {
        let mut report = self.maintain(background_enabled, workspace_busy)?;
        if !background_enabled {
            return Ok(report);
        }
        if self.executor_slot().is_some() {
            let cap = max_parallel_runs.clamp(1, 6) as usize;
            while (self.store.count_runs_in_state(RunState::Running)? as usize) < cap {
                let Some(claimed) = self.claim_next(workspace_busy)? else {
                    break;
                };
                report.claimed.push(claimed.run.id.clone());
                self.spawn_executor(claimed, None);
            }
        }
        Ok(report)
    }

    /// Reclaims expired attempts and materializes due schedules without
    /// claiming runs. The host's parallel pump arbitrates slots globally
    /// between background runs and orchestration workers (PH10).
    pub fn maintain(
        &self,
        background_enabled: bool,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<TickReport, SchedulerError> {
        let mut report = TickReport::default();
        if !background_enabled {
            return Ok(report);
        }
        let _ = workspace_busy;
        let wall = self.clock.wall_ms();
        let mono = self.clock.mono_ms();
        report.reclaimed = self.reclaim_expired(wall, mono)?;
        let (materialized, skipped) = self.materialize_due(wall)?;
        report.materialized = materialized;
        report.skipped = skipped;
        Ok(report)
    }

    /// Enqueue timestamp (`queue_order_at_ms`) of the eligible-oldest queued
    /// run that `claim_next` would claim, or `None` when none is eligible.
    pub fn next_eligible_enqueue_ms(
        &self,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<Option<i64>, SchedulerError> {
        for candidate in self.store.eligible_queued()? {
            if candidate.isolation == RunIsolation::Shared
                && workspace_busy(&candidate.workspace_id)
            {
                continue;
            }
            return Ok(Some(candidate.queue_order_at_ms));
        }
        Ok(None)
    }

    fn reclaim_expired(&self, wall: i64, mono: i64) -> Result<Vec<RunId>, SchedulerError> {
        let mut reclaimed = Vec::new();
        for run in self.store.runs_in_state(RunState::Running)? {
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
                .store
                .requeue_run(&run.id, RunState::Running, run.attempt + 1, wall, false)?
            {
                if let Ok(mut deadlines) = self.deadlines.lock() {
                    deadlines.remove(&run.id);
                }
                self.emit_run_changed(&run.id, &run.schedule_id, RunState::Queued);
                reclaimed.push(run.id.clone());
            }
        }
        Ok(reclaimed)
    }

    fn materialize_due(&self, wall: i64) -> Result<(Vec<RunId>, Vec<ScheduleId>), SchedulerError> {
        let mut materialized = Vec::new();
        let mut skipped = Vec::new();
        for snapshot in self.store.due_schedules(wall)? {
            // One schedule at a time, atomically re-read inside the
            // store transaction. A schedule whose stored trigger can
            // no longer be evaluated is recorded and skipped so it
            // cannot block the remaining schedules or the claim phase.
            let outcome = self.store.materialize_one(
                &snapshot.id,
                wall,
                RunId::new(new_id("run")),
                |fresh| {
                    let fired = fresh.next_run_at_ms.unwrap_or(wall);
                    let next =
                        advance_next(&fresh.trigger, fired, wall).map_err(|e| e.to_string())?;
                    Ok((next, is_catch_up(&fresh.trigger, fired, wall)))
                },
            )?;
            match outcome {
                Err(message) => {
                    eprintln!(
                        "windagent-runtime-host: scheduler materialize skipped schedule={} error={message}",
                        snapshot.id
                    );
                }
                Ok(MaterializeOutcome::Materialized(run)) => {
                    self.emit_run_changed(&run.id, &snapshot.id, RunState::Queued);
                    self.emit_schedule_changed(&snapshot.id);
                    materialized.push(run.id);
                }
                Ok(MaterializeOutcome::Skipped) => {
                    self.emit_schedule_changed(&snapshot.id);
                    skipped.push(snapshot.id.clone());
                }
                Ok(MaterializeOutcome::NotDue) => {}
            }
        }
        Ok((materialized, skipped))
    }

    /// Claims the eligible-oldest queued run, if any. The guarded UPDATE
    /// makes exactly one concurrent caller win a given run.
    pub fn claim_next(
        &self,
        workspace_busy: &(dyn Fn(&WorkspaceId) -> bool + Sync),
    ) -> Result<Option<ClaimedRun>, SchedulerError> {
        let wall = self.clock.wall_ms();
        let mono = self.clock.mono_ms();
        for candidate in self.store.eligible_queued()? {
            if candidate.isolation == RunIsolation::Shared
                && workspace_busy(&candidate.workspace_id)
            {
                continue;
            }
            let token = uuid::Uuid::new_v4().to_string();
            if !self
                .store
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
            self.emit_run_changed(&claimed_run.id, &claimed_run.schedule_id, RunState::Running);
            return Ok(Some(ClaimedRun {
                run: claimed_run,
                claim_token: token,
            }));
        }
        Ok(None)
    }

    pub(crate) fn spawn_executor(
        self: &Arc<Self>,
        claimed: ClaimedRun,
        slot_guard: Option<SlotGuard>,
    ) {
        let token = claimed.claim_token.clone();
        let run_id = claimed.run.id.clone();
        let schedule_id = claimed.run.schedule_id.clone();
        let attempt = claimed.run.attempt;
        let scheduler = Arc::clone(self);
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
                scheduler: Arc::downgrade(&scheduler),
                run_id: run_id.clone(),
                token: token.clone(),
            };
            let Some(executor) = scheduler.executor_slot() else {
                // Executor vanished after the claim: roll the claim
                // back to queued (same attempt) instead of leaving a
                // running row with no task.
                let wall = scheduler.clock.wall_ms();
                if scheduler
                    .store
                    .requeue_run(&run_id, RunState::Running, attempt, wall, false)
                    .unwrap_or(false)
                {
                    scheduler.remove_deadline(&run_id, &token);
                    scheduler.emit_run_changed(&run_id, &schedule_id, RunState::Queued);
                }
                return;
            };
            let heartbeat = {
                let scheduler = Arc::clone(&scheduler);
                let run_id = run_id.clone();
                let token = token.clone();
                tokio::spawn(async move {
                    loop {
                        tokio::time::sleep(Duration::from_secs(heartbeat_secs())).await;
                        if !scheduler.heartbeat(&run_id, &token) {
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
                let _ = scheduler.settle(&run_id, &token, fields);
            }
        });
    }
}

fn row_from_input(
    input: &Schedule,
    id: ScheduleId,
    next_run_at_ms: Option<i64>,
    now_ms: i64,
) -> ScheduleRow {
    ScheduleRow {
        id,
        name: input.name.clone(),
        enabled: input.enabled,
        paused: input.paused,
        trigger: input.trigger.clone(),
        workspace_id: input.workspace_id.clone(),
        prompt: input.prompt.clone(),
        model_ref: input.model_ref.clone(),
        mode: input.mode,
        isolation: input.isolation,
        delegate_agents: input.delegate_agents.clone(),
        mcp_servers: input.mcp_servers.clone(),
        per_run_max_turns: input.per_run_max_turns.map(|v| v.get()),
        per_run_max_tokens: input.per_run_max_tokens.map(|v| v.get()),
        per_run_timeout_secs: input.per_run_timeout_secs.map(|v| v.get()),
        next_run_at_ms,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: 0,
        skipped_count: 0,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        employee_id: input.employee_id.clone(),
        task_kinds: input.task_kinds.clone(),
        policy: input.policy.clone(),
        session_reuse: input.session_reuse,
        runs_today: 0,
        runs_day_key: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering as AtomicOrdering};
    use windagent_protocol::v3::{PermissionCategory, SafeU64 as V3SafeU64};

    const T0: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z

    struct FakeClock {
        wall: AtomicI64,
        mono: AtomicI64,
    }

    impl FakeClock {
        fn new(wall: i64) -> Self {
            Self {
                wall: AtomicI64::new(wall),
                mono: AtomicI64::new(0),
            }
        }
        fn advance_wall(&self, ms: i64) {
            self.wall.fetch_add(ms, AtomicOrdering::SeqCst);
        }
        fn advance_mono(&self, ms: i64) {
            self.mono.fetch_add(ms, AtomicOrdering::SeqCst);
        }
    }

    impl SchedulerClock for FakeClock {
        fn wall_ms(&self) -> i64 {
            self.wall.load(AtomicOrdering::SeqCst)
        }
        fn mono_ms(&self) -> i64 {
            self.mono.load(AtomicOrdering::SeqCst)
        }
    }

    #[derive(Clone, Default)]
    struct FakeExecutor {
        events: Arc<Mutex<Vec<String>>>,
        starts: Arc<Mutex<Vec<RunId>>>,
    }

    impl RunExecutor for FakeExecutor {
        fn execute(
            &self,
            claimed: ClaimedRun,
        ) -> Pin<Box<dyn Future<Output = Option<SettleFields>> + Send + 'static>> {
            self.starts.lock().unwrap().push(claimed.run.id.clone());
            self.events
                .lock()
                .unwrap()
                .push(format!("start:{}", claimed.run.id));
            // Stall mode: the attempt stays in flight until the test
            // settles or reclaims it explicitly.
            Box::pin(futures_util::future::pending())
        }

        fn abandon(
            &self,
            run_id: &RunId,
            _claim_token: &str,
            session_id: Option<&SessionId>,
            worktree_id: Option<&str>,
        ) {
            self.events.lock().unwrap().push(format!(
                "abandon:{run_id}:session={}:wt={}",
                session_id.map_or("-", SessionId::as_str),
                worktree_id.unwrap_or("-")
            ));
        }
    }

    fn schedule_input(name: &str, workspace: &str, every_seconds: u64) -> Schedule {
        Schedule {
            id: None,
            name: name.to_string(),
            enabled: true,
            paused: false,
            trigger: ScheduleTrigger::Every {
                every_seconds: V3SafeU64::saturating(every_seconds),
            },
            workspace_id: workspace.into(),
            prompt: "do the work".to_string(),
            model_ref: None,
            mode: Default::default(),
            isolation: RunIsolation::Worktree,
            delegate_agents: Vec::new(),
            mcp_servers: Vec::new(),
            per_run_max_turns: None,
            per_run_max_tokens: None,
            per_run_timeout_secs: None,
            next_run_at_ms: None,
            last_run_at_ms: None,
            last_outcome: None,
            run_count: V3SafeU64::saturating(0),
            skipped_count: V3SafeU64::saturating(0),
            created_at_ms: V3SafeU64::saturating(0),
            updated_at_ms: V3SafeU64::saturating(0),
            warnings: Vec::new(),
            employee_id: None,
            task_kinds: vec![windagent_protocol::v3::TaskKind::Work],
            policy: Default::default(),
            session_reuse: Default::default(),
        }
    }

    fn harness(
        wall: i64,
    ) -> (
        Arc<Scheduler>,
        Arc<FakeClock>,
        tempfile::TempDir,
        std::path::PathBuf,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("schedules.sqlite");
        let clock = Arc::new(FakeClock::new(wall));
        let scheduler = Scheduler::open(
            Arc::new(crate::work::WorkStore::open(&path).unwrap()),
            clock.clone(),
        )
        .unwrap();
        (scheduler, clock, dir, path)
    }

    fn runs_of(scheduler: &Scheduler) -> Vec<RunRow> {
        scheduler.list_runs(None, None, None, 200).unwrap()
    }

    /// Executor futures are created inside the spawned task, so tests
    /// must let that task run before asserting start/abandon events.
    async fn yield_spawned() {
        for _ in 0..10 {
            tokio::task::yield_now().await;
        }
    }

    async fn wait_for_state(scheduler: &Scheduler, run_id: &RunId, want: RunState) -> RunState {
        let mut state = scheduler.run_row(run_id).unwrap().state;
        for _ in 0..200 {
            if state == want {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
            state = scheduler.run_row(run_id).unwrap().state;
        }
        state
    }

    #[tokio::test]
    async fn tick_materializes_due_run_within_sixty_seconds() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake)));
        let created = scheduler
            .upsert_schedule(schedule_input("nightly", "ws-1", 60))
            .unwrap();
        let due = T0 + 60_000;
        assert_eq!(
            created.next_run_at_ms,
            Some(V3SafeU64::saturating(due as u64))
        );
        // A tick 30s after the due slot (tick period <= 30s) creates the run.
        clock.advance_wall(90_000);
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.materialized.len(), 1);
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].due_at_ms, due);
        assert!(runs[0].due_at_ms + 60_000 >= clock.wall_ms());
        assert_eq!(runs[0].state, RunState::Running); // claimed same tick
        let schedule = scheduler.list_schedules(None).unwrap();
        assert_eq!(schedule[0].run_count, V3SafeU64::saturating(1));
        assert_eq!(
            schedule[0].next_run_at_ms,
            Some(V3SafeU64::saturating((due + 60_000) as u64))
        );
    }

    #[test]
    fn materialize_snapshots_schedule_config_at_materialize_time() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut input = schedule_input("snap", "ws-1", 60);
        input.prompt = "version one".to_string();
        let created = scheduler.upsert_schedule(input).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        // Editing the schedule afterwards must not change the queued run.
        let mut edit = schedule_input("snap", "ws-1", 60);
        edit.id = created.id.clone();
        edit.prompt = "version two".to_string();
        scheduler.upsert_schedule(edit).unwrap();
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].prompt, "version one");
        assert_eq!(runs[0].to_detail().prompt, "version one");
        assert_eq!(
            scheduler.list_schedules(None).unwrap()[0].prompt,
            "version two"
        );
    }

    #[test]
    fn claim_next_atomic_single_winner_under_concurrent_claims() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        scheduler
            .upsert_schedule(schedule_input("race", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // materializes queued
        let winners = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let scheduler = Arc::clone(&scheduler);
                    scope.spawn(move || {
                        scheduler
                            .claim_next(&|_| false)
                            .unwrap()
                            .map(|claimed| claimed.claim_token)
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        let won: Vec<_> = winners.into_iter().flatten().collect();
        assert_eq!(won.len(), 1, "exactly one claim may win");
        assert_eq!(runs_of(&scheduler).len(), 1);
        assert_eq!(runs_of(&scheduler)[0].state, RunState::Running);
    }

    #[tokio::test]
    async fn heartbeat_extends_monotonic_lease_deadline() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        scheduler
            .upsert_schedule(schedule_input("hb", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        let token = run.claim_token.clone().unwrap();
        // Lease is 90s; heartbeat at 80s pushes the deadline to 170s.
        clock.advance_mono(80_000);
        assert!(scheduler.heartbeat(&run.id, &token));
        assert!(!scheduler.heartbeat(&run.id, "wrong-token"));
        scheduler.remove_live_entry_for_test(&run.id);
        clock.advance_mono(80_000); // mono 160s < 170s deadline
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(scheduler.run_row(&run.id).unwrap().state, RunState::Running);
        yield_spawned().await;
        assert_eq!(fake.starts.lock().unwrap().len(), 1);
        clock.advance_mono(20_000); // mono 180s > deadline: reclaimable
        scheduler.tick(true, 6, &|_| false).unwrap();
        let after = scheduler.run_row(&run.id).unwrap();
        assert_eq!(after.attempt, 2);
        yield_spawned().await;
        assert_eq!(fake.starts.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn stalled_executor_present_in_live_map_never_reclaimed() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default(); // Stall mode
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        scheduler
            .upsert_schedule(schedule_input("stall", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        // Machine "sleeps": monotonic time leaps far past the lease while
        // the executor task is still present in the live map.
        clock.advance_mono(3_600_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].state, RunState::Running);
        assert_eq!(runs[0].attempt, 1);
        yield_spawned().await;
        assert_eq!(fake.starts.lock().unwrap().len(), 1, "no double-run");
    }

    #[tokio::test]
    async fn settle_with_stale_claim_token_is_claim_lost() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        scheduler
            .upsert_schedule(schedule_input("stale", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        let stale_token = run.claim_token.clone().unwrap();
        // Executor ends without settling: live entry drops, lease expires,
        // the run is reclaimed and claimed by a new attempt.
        scheduler.remove_live_entry_for_test(&run.id);
        clock.advance_mono(91_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let reclaimed = scheduler.run_row(&run.id).unwrap();
        assert_eq!(reclaimed.attempt, 2);
        let live_token = reclaimed.claim_token.clone().unwrap();
        assert_ne!(live_token, stale_token);
        // The old attempt's late settle is rejected and changes nothing.
        let err = scheduler
            .settle(
                &run.id,
                &stale_token,
                SettleFields {
                    state: RunState::Done,
                    stop_reason: Some("late".to_string()),
                    ..Default::default()
                },
            )
            .unwrap_err();
        assert!(matches!(err, SchedulerError::ClaimLost { .. }), "{err:?}");
        assert_eq!(scheduler.run_row(&run.id).unwrap().state, RunState::Running);
        // The current attempt settles normally.
        let settled = scheduler
            .settle(
                &run.id,
                &live_token,
                SettleFields {
                    state: RunState::Done,
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(settled.state, RunState::Done);
    }

    #[tokio::test]
    async fn reclaim_abandons_old_attempt_before_new_start() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        scheduler
            .upsert_schedule(schedule_input("abandon", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        let token = run.claim_token.clone().unwrap();
        assert!(scheduler.record_attempt_session(
            &run.id,
            &token,
            Some(&SessionId::new("sess-old")),
            Some("wt-old"),
        ));
        scheduler.remove_live_entry_for_test(&run.id);
        clock.advance_mono(91_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        yield_spawned().await;
        let events = fake.events.lock().unwrap().clone();
        let abandon_at = events
            .iter()
            .position(|e| e == &format!("abandon:{}:session=sess-old:wt=wt-old", run.id))
            .expect("abandon event with old session/worktree");
        let second_start = events
            .iter()
            .enumerate()
            .filter(|(_, e)| e.starts_with("start:"))
            .nth(1)
            .map(|(index, _)| index)
            .expect("second start");
        assert!(abandon_at < second_start, "events: {events:?}");
    }

    #[test]
    fn overdue_materializes_exactly_one_catch_up_run() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        scheduler
            .upsert_schedule(schedule_input("catchup", "ws-1", 60))
            .unwrap();
        // Ten intervals pass with no tick (sleep/quit): exactly one
        // catch-up run, and the next slot lands after now.
        clock.advance_wall(600_000);
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.materialized.len(), 1);
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].catch_up);
        let schedule = scheduler.list_schedules(None).unwrap();
        assert!(
            schedule[0]
                .next_run_at_ms
                .is_some_and(|next| next.get() as i64 > clock.wall_ms())
        );
        // A second tick creates nothing new.
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(runs_of(&scheduler).len(), 1);
    }

    #[test]
    fn due_while_queued_counts_skipped_without_second_run() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        scheduler
            .upsert_schedule(schedule_input("skipq", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // run 1 queued (no executor)
        clock.advance_wall(60_000); // next slot due while run 1 active
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(runs_of(&scheduler).len(), 1);
        assert_eq!(
            scheduler.list_schedules(None).unwrap()[0].skipped_count,
            V3SafeU64::saturating(1)
        );
        // After cancelling run 1, the following slot materializes again.
        let run_id = runs_of(&scheduler)[0].id.clone();
        scheduler.cancel_run(&run_id).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(runs_of(&scheduler).len(), 2);
    }

    #[tokio::test]
    async fn due_while_needs_approval_counts_skipped() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake)));
        scheduler
            .upsert_schedule(schedule_input("skipna", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        let token = run.claim_token.clone().unwrap();
        scheduler
            .request_approval(
                &run.id,
                &token,
                &PendingApproval {
                    category: PermissionCategory::Delete,
                    reason: "needs a human".to_string(),
                    details: "src/lib.rs".to_string(),
                    action_key: "key-1".to_string(),
                },
                &SettleFields::default(),
            )
            .unwrap();
        clock.advance_wall(60_000);
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.skipped.len(), 1);
        assert_eq!(runs_of(&scheduler).len(), 1);
        assert_eq!(
            scheduler.list_schedules(None).unwrap()[0].skipped_count,
            V3SafeU64::saturating(1)
        );
    }

    #[tokio::test]
    async fn seventh_run_waits_at_global_cap_six_oldest_first() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        for index in 0..7 {
            scheduler
                .upsert_schedule(schedule_input(&format!("cap-{index}"), "ws-1", 60))
                .unwrap();
        }
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 7);
        let running: Vec<_> = runs
            .iter()
            .filter(|run| run.state == RunState::Running)
            .collect();
        let queued: Vec<_> = runs
            .iter()
            .filter(|run| run.state == RunState::Queued)
            .collect();
        assert_eq!(running.len(), 6);
        assert_eq!(queued.len(), 1);
        // All share one queue_order; the tie-break is id, so the queued
        // run is the largest id and every running run sorts before it.
        for run in &running {
            assert!(
                run.id.as_str() < queued[0].id.as_str(),
                "eligible-oldest by (queue_order, id)"
            );
        }
        // When one settles, the seventh starts.
        let token = running[0].claim_token.clone().unwrap();
        let seventh = queued[0].id.clone();
        scheduler
            .settle(
                &running[0].id,
                &token,
                SettleFields {
                    state: RunState::Done,
                    ..Default::default()
                },
            )
            .unwrap();
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(
            scheduler.run_row(&seventh).unwrap().state,
            RunState::Running
        );
        yield_spawned().await;
        assert_eq!(fake.starts.lock().unwrap().len(), 7);
    }

    #[tokio::test]
    async fn blocked_shared_workspace_candidate_does_not_block_later_runs() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut shared_a = schedule_input("shared-a", "ws-1", 60);
        shared_a.isolation = RunIsolation::Shared;
        let mut shared_b = schedule_input("shared-b", "ws-1", 60);
        shared_b.isolation = RunIsolation::Shared;
        let worktree = schedule_input("isolated-c", "ws-1", 60);
        // Materialize in a known queue order: A, then B, then C.
        scheduler.upsert_schedule(shared_a).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        scheduler.upsert_schedule(shared_b).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        scheduler.upsert_schedule(worktree).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        scheduler.tick(true, 6, &|_| false).unwrap();
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 3);
        let by_name = |name: &str| {
            runs.iter()
                .find(|run| scheduler.schedule_row(&run.schedule_id).unwrap().name == name)
                .unwrap()
                .clone()
        };
        assert_eq!(by_name("shared-a").state, RunState::Running);
        // B is blocked by A's shared-workspace run...
        assert_eq!(by_name("shared-b").state, RunState::Queued);
        // ...but C (worktree) is claimed anyway: no head-of-line block.
        assert_eq!(by_name("isolated-c").state, RunState::Running);
    }

    #[tokio::test]
    async fn crash_recovery_interrupts_running_and_keeps_queued() {
        let (scheduler, clock, _dir, path) = harness(T0);
        scheduler
            .upsert_schedule(schedule_input("crash-1", "ws-1", 60))
            .unwrap();
        scheduler
            .upsert_schedule(schedule_input("crash-2", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // two queued
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake)));
        scheduler.tick(true, 1, &|_| false).unwrap(); // one running, one queued
        assert_eq!(
            runs_of(&scheduler)
                .iter()
                .filter(|run| run.state == RunState::Running)
                .count(),
            1
        );
        drop(scheduler);
        let reopened = Scheduler::open(
            Arc::new(crate::work::WorkStore::open(&path).unwrap()),
            clock.clone(),
        )
        .unwrap();
        let runs = reopened.list_runs(None, None, None, 10).unwrap();
        assert_eq!(runs.len(), 2);
        assert!(runs.iter().any(|run| run.state == RunState::Interrupted));
        assert!(runs.iter().any(|run| run.state == RunState::Queued));
    }

    #[tokio::test]
    async fn wall_clock_jump_does_not_expire_monotonic_lease() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake.clone())));
        scheduler
            .upsert_schedule(schedule_input("jump-1", "ws-1", 3600))
            .unwrap();
        scheduler
            .upsert_schedule(schedule_input("jump-2", "ws-2", 3600))
            .unwrap();
        clock.advance_wall(3_600_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // both due, both claimed
        let before = runs_of(&scheduler);
        assert_eq!(before.len(), 2);
        // Wall clock leaps a day; monotonic time does not move.
        let running_before: Vec<_> = before
            .iter()
            .filter(|run| run.state == RunState::Running)
            .map(|run| run.id.clone())
            .collect();
        clock.advance_wall(86_400_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        for run_id in &running_before {
            let run = scheduler.run_row(run_id).unwrap();
            assert_eq!(run.state, RunState::Running);
            assert_eq!(run.attempt, 1);
        }
        yield_spawned().await;
        assert_eq!(fake.starts.lock().unwrap().len(), 2, "no re-run after jump");
        // Due rows are re-evaluated against the new wall time: both
        // schedules fired their next slot during the jump day, but each
        // still has an active run, so both count skipped instead of
        // materializing duplicates.
        let schedules = scheduler.list_schedules(None).unwrap();
        assert!(
            schedules
                .iter()
                .all(|s| s.skipped_count >= V3SafeU64::saturating(1))
        );
    }

    #[test]
    fn upsert_rejects_sub_minute_every_and_invalid_cron() {
        let (scheduler, _clock, _dir, _path) = harness(T0);
        let fast = schedule_input("fast", "ws-1", 30);
        assert!(matches!(
            scheduler.upsert_schedule(fast),
            Err(SchedulerError::InvalidParams(_))
        ));
        let mut bad_cron = schedule_input("badcron", "ws-1", 60);
        bad_cron.trigger = ScheduleTrigger::Cron {
            expr: "61 * * * *".to_string(),
            timezone: None,
        };
        assert!(matches!(
            scheduler.upsert_schedule(bad_cron),
            Err(SchedulerError::InvalidParams(_))
        ));
        let mut bad_tz = schedule_input("badtz", "ws-1", 60);
        bad_tz.trigger = ScheduleTrigger::Cron {
            expr: "0 9 * * *".to_string(),
            timezone: Some("Nope/Zone".to_string()),
        };
        assert!(matches!(
            scheduler.upsert_schedule(bad_tz),
            Err(SchedulerError::InvalidParams(_))
        ));
        let mut zero_ceiling = schedule_input("zero", "ws-1", 60);
        zero_ceiling.per_run_max_turns = Some(V3SafeU64::saturating(0));
        assert!(matches!(
            scheduler.upsert_schedule(zero_ceiling),
            Err(SchedulerError::InvalidParams(_))
        ));
    }

    #[tokio::test]
    async fn retry_failed_run_resets_attempt_and_conflicts_on_queued() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake)));
        scheduler
            .upsert_schedule(schedule_input("retry", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        assert!(matches!(
            scheduler.retry_run(&run.id),
            Err(SchedulerError::Conflict { .. })
        ));
        let token = run.claim_token.clone().unwrap();
        scheduler
            .settle(
                &run.id,
                &token,
                SettleFields {
                    state: RunState::Failed,
                    session_id: Some(SessionId::new("sess-1")),
                    turns_used: Some(3),
                    tokens_used: Some(400),
                    error: Some("boom".to_string()),
                    changeset_id: Some(windagent_protocol::v3::ChangeSetId::new("old-change")),
                    merge_state: Some(windagent_protocol::v3::MergeState::Conflict),
                    worktree_id: Some("old-worktree".to_string()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(scheduler.retry_run(&run.id).unwrap(), RunState::Queued);
        let retried = scheduler.run_row(&run.id).unwrap();
        assert_eq!(retried.attempt, 2);
        assert_eq!(retried.session_id, None);
        assert_eq!(retried.turns_used, 0);
        assert_eq!(retried.tokens_used, 0);
        assert_eq!(retried.error, None);
        assert_eq!(retried.changeset_id, None);
        assert_eq!(
            retried.merge_state,
            windagent_protocol::v3::MergeState::None
        );
        assert_eq!(retried.worktree_id, None);
    }

    #[test]
    fn run_now_conflicts_while_active_run_exists() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let created = scheduler
            .upsert_schedule(schedule_input("now", "ws-1", 3600))
            .unwrap();
        let first = scheduler.run_now(created.id.as_ref().unwrap()).unwrap();
        assert!(matches!(
            scheduler.run_now(created.id.as_ref().unwrap()),
            Err(SchedulerError::Conflict { .. })
        ));
        scheduler.cancel_run(&first).unwrap();
        let second = scheduler.run_now(created.id.as_ref().unwrap()).unwrap();
        assert_ne!(first, second);
        let _ = clock;
    }

    fn edit_of(created: &Schedule, name: &str, trigger: ScheduleTrigger) -> Schedule {
        let mut edit = schedule_input(name, "ws-1", 60);
        edit.id = created.id.clone();
        edit.trigger = trigger;
        edit
    }

    #[test]
    fn edit_with_unchanged_every_trigger_preserves_next_run() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let created = scheduler
            .upsert_schedule(schedule_input("phase", "ws-1", 60))
            .unwrap();
        clock.advance_wall(30_000); // halfway to the due slot
        let mut edit = edit_of(
            &created,
            "phase",
            ScheduleTrigger::Every {
                every_seconds: V3SafeU64::saturating(60),
            },
        );
        edit.prompt = "renamed only".to_string();
        let edited = scheduler.upsert_schedule(edit).unwrap();
        assert_eq!(
            edited.next_run_at_ms,
            Some(V3SafeU64::saturating((T0 + 60_000) as u64)),
            "prompt-only edit must not shift the every phase"
        );
    }

    #[test]
    fn edit_with_unchanged_at_trigger_does_not_resurrect_fired_schedule() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let at_ms = (T0 + 60_000) as u64;
        let mut input = schedule_input("once", "ws-1", 60);
        input.trigger = ScheduleTrigger::At {
            at_ms: V3SafeU64::saturating(at_ms),
        };
        let created = scheduler.upsert_schedule(input).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // fires, next -> null
        assert_eq!(runs_of(&scheduler).len(), 1);
        let mut edit = edit_of(
            &created,
            "once",
            ScheduleTrigger::At {
                at_ms: V3SafeU64::saturating(at_ms),
            },
        );
        edit.prompt = "edited after firing".to_string();
        let edited = scheduler.upsert_schedule(edit).unwrap();
        assert_eq!(edited.next_run_at_ms, None, "fired at must stay fired");
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(runs_of(&scheduler).len(), 1, "no resurrection run");
    }

    #[test]
    fn edit_with_unchanged_at_trigger_keeps_overdue_slot_pending() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let at_ms = (T0 + 60_000) as u64;
        let mut input = schedule_input("overdue", "ws-1", 60);
        input.trigger = ScheduleTrigger::At {
            at_ms: V3SafeU64::saturating(at_ms),
        };
        let created = scheduler.upsert_schedule(input).unwrap();
        clock.advance_wall(90_000); // overdue, but no tick yet
        let mut edit = edit_of(
            &created,
            "overdue",
            ScheduleTrigger::At {
                at_ms: V3SafeU64::saturating(at_ms),
            },
        );
        edit.prompt = "edited while overdue".to_string();
        let edited = scheduler.upsert_schedule(edit).unwrap();
        assert_eq!(
            edited.next_run_at_ms,
            Some(V3SafeU64::saturating(at_ms)),
            "overdue slot stays pending instead of being dropped"
        );
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.materialized.len(), 1);
        assert_eq!(runs_of(&scheduler).len(), 1);
    }

    #[test]
    fn edit_changing_trigger_recomputes_next_run() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let created = scheduler
            .upsert_schedule(schedule_input("retrigger", "ws-1", 60))
            .unwrap();
        clock.advance_wall(30_000);
        let edit = edit_of(
            &created,
            "retrigger",
            ScheduleTrigger::Every {
                every_seconds: V3SafeU64::saturating(120),
            },
        );
        let edited = scheduler.upsert_schedule(edit).unwrap();
        assert_eq!(
            edited.next_run_at_ms,
            Some(V3SafeU64::saturating((T0 + 30_000 + 120_000) as u64))
        );
    }

    #[test]
    fn cron_schedule_materializes_at_iana_slot() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut input = schedule_input("cron-ict", "ws-1", 60);
        input.trigger = ScheduleTrigger::Cron {
            expr: "0 9 * * *".to_string(),
            timezone: Some("Asia/Ho_Chi_Minh".to_string()),
        };
        let created = scheduler.upsert_schedule(input).unwrap();
        // 09:00 ICT (UTC+7) is 02:00Z.
        let slot = T0 + 2 * 3_600_000;
        assert_eq!(
            created.next_run_at_ms,
            Some(V3SafeU64::saturating(slot as u64))
        );
        clock.advance_wall(2 * 3_600_000);
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.materialized.len(), 1);
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].due_at_ms, slot);
        assert!(!runs[0].catch_up);
        let schedule = scheduler.list_schedules(None).unwrap();
        assert_eq!(
            schedule[0].next_run_at_ms,
            Some(V3SafeU64::saturating((slot + 86_400_000) as u64))
        );
    }

    #[test]
    fn cron_missed_slots_collapse_to_one_catch_up_run() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut input = schedule_input("cron-hourly", "ws-1", 60);
        input.trigger = ScheduleTrigger::Cron {
            expr: "0 * * * *".to_string(),
            timezone: Some("Asia/Ho_Chi_Minh".to_string()),
        };
        scheduler.upsert_schedule(input).unwrap();
        // Five hourly slots pass with no tick: exactly one catch-up.
        clock.advance_wall(5 * 3_600_000 + 1_800_000);
        let report = scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(report.materialized.len(), 1);
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert!(runs[0].catch_up);
        let schedule = scheduler.list_schedules(None).unwrap();
        assert!(
            schedule[0]
                .next_run_at_ms
                .is_some_and(|next| next.get() as i64 > clock.wall_ms()),
            "next slot lands after now: {schedule:?}"
        );
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(runs_of(&scheduler).len(), 1);
    }

    #[test]
    fn at_schedule_fires_once_and_next_becomes_null() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut input = schedule_input("at-once", "ws-1", 60);
        input.trigger = ScheduleTrigger::At {
            at_ms: V3SafeU64::saturating((T0 + 60_000) as u64),
        };
        scheduler.upsert_schedule(input).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(runs_of(&scheduler).len(), 1);
        let schedule = scheduler.list_schedules(None).unwrap();
        assert_eq!(schedule[0].next_run_at_ms, None);
        // Later ticks never fire it again.
        clock.advance_wall(600_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(runs_of(&scheduler).len(), 1);
    }

    #[tokio::test]
    async fn interactive_busy_gates_shared_candidate_but_not_worktree() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut shared = schedule_input("busy-shared", "ws-busy", 60);
        shared.isolation = RunIsolation::Shared;
        scheduler.upsert_schedule(shared).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // shared queued first
        scheduler
            .upsert_schedule(schedule_input("busy-wt", "ws-busy", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // worktree queued second

        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake)));
        // Interactive turn holds ws-busy: the older shared candidate is
        // skipped, the later worktree candidate is still claimed.
        scheduler
            .tick(true, 6, &|id| id.as_str() == "ws-busy")
            .unwrap();
        let by_name = |name: &str| {
            runs_of(&scheduler)
                .into_iter()
                .find(|run| scheduler.schedule_row(&run.schedule_id).unwrap().name == name)
                .unwrap()
        };
        assert_eq!(by_name("busy-shared").state, RunState::Queued);
        assert_eq!(by_name("busy-wt").state, RunState::Running);
        // Once the interactive turn clears, the shared run claims.
        scheduler.tick(true, 6, &|_| false).unwrap();
        assert_eq!(by_name("busy-shared").state, RunState::Running);
    }

    #[tokio::test]
    async fn cancel_from_needs_approval_clears_pending_approval() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let fake = FakeExecutor::default();
        scheduler.set_executor(Some(Arc::new(fake)));
        scheduler
            .upsert_schedule(schedule_input("needs-ok", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        let token = run.claim_token.clone().unwrap();
        scheduler
            .request_approval(
                &run.id,
                &token,
                &PendingApproval {
                    category: PermissionCategory::Delete,
                    reason: "needs a human".to_string(),
                    details: "src/lib.rs".to_string(),
                    action_key: "key-1".to_string(),
                },
                &SettleFields::default(),
            )
            .unwrap();
        assert!(
            scheduler
                .run_detail(&run.id)
                .unwrap()
                .pending_approval
                .is_some()
        );
        assert_eq!(scheduler.cancel_run(&run.id).unwrap(), RunState::Cancelled);
        let detail = scheduler.run_detail(&run.id).unwrap();
        assert_eq!(detail.state, RunState::Cancelled);
        assert_eq!(
            detail.pending_approval, None,
            "pending_approval is null outside needs_approval (DES-G5-303)"
        );
    }

    struct PanicExecutor;

    impl RunExecutor for PanicExecutor {
        fn execute(
            &self,
            _claimed: ClaimedRun,
        ) -> Pin<Box<dyn Future<Output = Option<SettleFields>> + Send + 'static>> {
            panic!("executor boom");
        }
    }

    #[tokio::test]
    async fn panicking_executor_settles_failed_instead_of_stranding_claim() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        scheduler.set_executor(Some(Arc::new(PanicExecutor)));
        scheduler
            .upsert_schedule(schedule_input("panic", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let run = runs_of(&scheduler)[0].clone();
        assert_eq!(
            wait_for_state(&scheduler, &run.id, RunState::Failed).await,
            RunState::Failed,
            "panicked execute() must settle failed, not strand running"
        );
        // The tick path survived the panic: a later schedule still runs.
        scheduler.set_executor(Some(Arc::new(FakeExecutor::default())));
        scheduler
            .upsert_schedule(schedule_input("after-panic", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap();
        let after_panic = scheduler
            .list_schedules(None)
            .unwrap()
            .into_iter()
            .find(|s| s.name == "after-panic")
            .unwrap();
        assert!(
            runs_of(&scheduler)
                .iter()
                .any(|run| Some(&run.schedule_id) == after_panic.id.as_ref()),
            "scheduler still materializes after an executor panic"
        );
    }

    #[tokio::test]
    async fn spawn_without_executor_rolls_claim_back_to_queued() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        scheduler
            .upsert_schedule(schedule_input("rollback", "ws-1", 60))
            .unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // queued, no executor
        let claimed = scheduler.claim_next(&|_| false).unwrap().unwrap();
        let run_id = claimed.run.id.clone();
        assert_eq!(claimed.run.attempt, 1);
        // Executor slot is empty at spawn time.
        scheduler.spawn_executor(claimed, None);
        assert_eq!(
            wait_for_state(&scheduler, &run_id, RunState::Queued).await,
            RunState::Queued,
            "claim without executor rolls back instead of stranding running"
        );
        assert_eq!(scheduler.run_row(&run_id).unwrap().attempt, 1);
    }

    #[test]
    fn parallel_slots_cap_bind_release_and_release_hook() {
        use std::sync::atomic::Ordering;
        let slots = ParallelSlots::new();
        let released = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counter = Arc::clone(&released);
        slots.set_on_release(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        slots.set_cap(2);
        assert_eq!(slots.available(), 2);
        let mut first = slots.try_acquire().expect("slot 1");
        ParallelSlots::bind(&mut first, SlotKey::Run(RunId::from("run-1")));
        assert!(slots.contains(&SlotKey::Run(RunId::from("run-1"))));
        let mut second = slots.try_acquire().expect("slot 2");
        ParallelSlots::bind(
            &mut second,
            SlotKey::Worker(windagent_protocol::v3::OrchDispatchId::from("disp_1")),
        );
        assert_eq!(slots.available(), 0);
        assert_eq!(slots.used(), 2);
        assert!(slots.try_acquire().is_none());
        drop(first);
        assert_eq!(slots.available(), 1);
        assert_eq!(released.load(Ordering::SeqCst), 1);
        // Lowering the cap never kills holders; it only stops new grants.
        slots.set_cap(1);
        assert_eq!(slots.used(), 1);
        assert_eq!(slots.available(), 0);
        assert!(slots.try_acquire().is_none());
        drop(second);
        assert_eq!(released.load(Ordering::SeqCst), 2);
        assert_eq!(slots.available(), 1);
        // Unbound guards free the slot without waking the pump hook.
        let unbound = slots.try_acquire().expect("slot");
        drop(unbound);
        assert_eq!(released.load(Ordering::SeqCst), 2);
        // Cap is clamped to 1..=6.
        slots.set_cap(0);
        assert_eq!(slots.cap(), 1);
        slots.set_cap(99);
        assert_eq!(slots.cap(), 6);
    }

    #[test]
    fn effective_parallel_cap_applies_orchestration_cap_only_when_enabled() {
        let mut settings = crate::base::settings::default_settings();
        settings.background = Some(windagent_protocol::v3::BackgroundSettings {
            max_parallel_runs: V3SafeU64::new(4),
            ..Default::default()
        });
        assert_eq!(effective_parallel_cap(&settings), 4);
        settings.orchestration = Some(windagent_protocol::v3::OrchestrationSettings {
            enabled: false,
            max_parallel_workers: V3SafeU64::new(2),
            ..Default::default()
        });
        assert_eq!(
            effective_parallel_cap(&settings),
            4,
            "disabled: background only"
        );
        settings.orchestration = Some(windagent_protocol::v3::OrchestrationSettings {
            enabled: true,
            max_parallel_workers: V3SafeU64::new(2),
            ..Default::default()
        });
        assert_eq!(effective_parallel_cap(&settings), 2, "min of both caps");
        settings.orchestration = Some(windagent_protocol::v3::OrchestrationSettings {
            enabled: true,
            max_parallel_workers: V3SafeU64::new(6),
            ..Default::default()
        });
        settings.background = Some(windagent_protocol::v3::BackgroundSettings {
            max_parallel_runs: V3SafeU64::new(6),
            ..Default::default()
        });
        assert_eq!(effective_parallel_cap(&settings), 6);
        settings.orchestration = Some(windagent_protocol::v3::OrchestrationSettings {
            enabled: true,
            max_parallel_workers: V3SafeU64::new(6),
            ..Default::default()
        });
        settings.background = None;
        assert_eq!(
            effective_parallel_cap(&settings),
            6,
            "default background cap"
        );
    }

    #[test]
    fn global_fifo_orders_by_enqueue_time_and_puts_worker_first_on_tie() {
        assert!(fifo_worker_wins(1_000, 2_000), "earlier worker wins");
        assert!(!fifo_worker_wins(2_000, 1_000), "earlier run wins");
        assert!(fifo_worker_wins(1_500, 1_500), "tie: worker first");
        let run_key = ParallelKey {
            enqueue_ms: 1_500,
            kind_rank: 1,
            seq: "run-1".to_string(),
        };
        let worker_key = ParallelKey {
            enqueue_ms: 1_500,
            kind_rank: 0,
            seq: "disp_1".to_string(),
        };
        assert!(worker_key < run_key);
        let earlier_run = ParallelKey {
            enqueue_ms: 1_499,
            kind_rank: 1,
            seq: "run-9".to_string(),
        };
        assert!(earlier_run < worker_key);
    }

    #[test]
    fn next_eligible_enqueue_ms_matches_claim_next_and_skips_busy_shared() {
        let (scheduler, clock, _dir, _path) = harness(T0);
        let mut shared = schedule_input("shared", "ws-1", 60);
        shared.isolation = RunIsolation::Shared;
        scheduler.upsert_schedule(shared).unwrap();
        clock.advance_wall(60_000);
        scheduler.tick(true, 6, &|_| false).unwrap(); // materialize queued (no executor)
        let runs = runs_of(&scheduler);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].state, RunState::Queued);
        let expected = runs[0].queue_order_at_ms;
        assert_eq!(
            scheduler.next_eligible_enqueue_ms(&|_| false).unwrap(),
            Some(expected)
        );
        assert_eq!(
            scheduler
                .next_eligible_enqueue_ms(&|workspace| workspace.as_str() == "ws-1")
                .unwrap(),
            None,
            "busy shared workspace is skipped"
        );
        assert!(
            scheduler
                .claim_next(&|workspace| workspace.as_str() == "ws-1")
                .unwrap()
                .is_none()
        );
        let claimed = scheduler.claim_next(&|_| false).unwrap().expect("claim");
        assert_eq!(claimed.run.queue_order_at_ms, expected);
    }
}
