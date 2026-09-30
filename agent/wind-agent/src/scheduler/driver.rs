//! The scheduler driver loop (WA04 M4).
//!
//! [`Scheduler`] is a state machine with no clock of its own. This is the piece
//! that turns it into something that runs: one tick, four phases, one injected
//! timestamp. It decides *what* to dispatch, *when*, *how much*, *what to reap*
//! and *when to stop busy-waiting*. It does not spawn workers, does not call a
//! model and does not sleep: the caller owns the executor, the clock and the
//! sleep, so every decision below is reachable from a test without a wall clock.
//!
//! ```text
//! loop {
//!     reap(now)                    // always, even when there is nothing to do
//!     apply_pending_inbox(now)     // always, even when there is nothing to do
//!     fence_unrenewed(now)         // always: tell silent holders to stop
//!     drain_bounded(now, max)      // one readiness walk, up to `max` dispatches
//!     if nothing_happened { sleep(idle) }
//! }
//! ```
//!
//! # Why the phases are ordered this way
//!
//! Reaping runs **before** dispatching and **independently** of it, because the
//! two answer different questions. Dispatch asks "what can start now?". Reaping
//! asks "what has stopped being true?". Wiring the second to the first -- which
//! is where `expire_due` used to be reachable from -- means a scheduler that is
//! idle, or wedged, or has no free worker slot never discovers a dead one. That
//! is why a scheduler with no work at all still has to sweep: an Airflow
//! scheduler runs its zombie sweep from `timers.call_regular_interval(...)`,
//! completely off the main loop, and the reason it survives an empty queue is
//! exactly that the sweep does not need the queue.
//!
//! The inbox phase sits between them for the same reason: a result that arrived
//! for a task the scheduler has not advanced yet must be applied even if
//! nothing is dispatchable, otherwise a dropped wakeup is indistinguishable from
//! a healthy idle system. It also runs before the fence sweep, so a heartbeat
//! that is already queued counts as proof of life in this very tick rather than
//! one tick late -- a stop notice is an instruction to kill a process, and it
//! must not be issued on the strength of the driver's own backlog.
//!
//! # Hot loop vs. idle sleep
//!
//! Identical to Airflow's `scheduler_idle_sleep_time`: spin while there is work,
//! sleep only when the tick proved it did nothing. The tick returns that decision
//! as [`TickReport::idle`] and the caller turns it into a delay with
//! [`Driver::sleep_for`], so the loop body never reads a clock and never blocks.

use super::dispatch::{Scheduler, SchedulerError};
use crate::tasks::contract::{LeaseState, WorkerResult};
use crate::workers::WorkerId;
use std::collections::BTreeSet;
use std::fmt;
use wind_kernel::TaskId;

// ---------------------------------------------------------------------------
// Config
// ---------------------------------------------------------------------------

/// Tasks one tick may dispatch, following Airflow's `max_tis_per_query`.
///
/// The trade-off is throughput against fairness between branches of the graph,
/// and the two pull in opposite directions:
///
/// * a **larger** bound drains more per tick, so fewer ticks pay for a
///   whole-graph readiness walk. It also lets one wide fan-out fill every
///   worker before a branch that became ready a moment later is ever looked at,
///   so a late branch waits a whole batch to be noticed;
/// * a **smaller** bound looks at the graph more often, so a late branch is
///   picked up sooner, but each tick pays another readiness walk and the pool
///   can idle between ticks even with a full queue.
///
/// 16 is Airflow's number for this exact shape -- a scheduler query that returns
/// at most 16 task instances, then loops -- and it is deliberately *not* tied to
/// the worker pool: the default pool is two workers, so 16 is eight full rounds
/// of refill per tick at the default size, which is deep enough that a single
/// tick can fill a pool several times over and wide enough that no branch is
/// more than 16 dispatches from being noticed.
pub const MAX_DISPATCH_PER_TICK: usize = 16;

/// Idle delay, following Airflow's `scheduler_idle_sleep_time` (1 s).
pub const IDLE_SLEEP_MS: u64 = 1_000;

/// Inbox rows read per tick. Mirrors the default queue capacity: a tick should
/// see as many early results as it can have work to apply them to.
pub const INBOX_BATCH: u32 = 64;

/// Driver-level bounds. Separate from [`SchedulerConfig`] because these are loop
/// policy (how much per tick, how long to idle) and not scheduler invariants (how
/// many workers, how long a lease) -- and because a batch bound on
/// `SchedulerConfig` would be a knob nothing but [`Driver`] reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriverConfig {
    /// Ceiling on [`Scheduler::dispatch_batch`] per tick. Must be at least 1.
    pub max_dispatch_per_tick: usize,
    /// Delay the caller should apply when [`Driver::tick`] reports idle.
    pub idle_sleep_ms: u64,
}

impl Default for DriverConfig {
    fn default() -> Self {
        Self {
            max_dispatch_per_tick: MAX_DISPATCH_PER_TICK,
            idle_sleep_ms: IDLE_SLEEP_MS,
        }
    }
}

/// A driver config that cannot make progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DriverError {
    /// A tick that dispatches nothing ever is a scheduler that looks alive and
    /// is not. Refused in the constructor, the way Kubernetes
    /// `NewLeaderElector` refuses a bad deadline ordering.
    NoDispatchBudget { max_dispatch_per_tick: usize },
    /// The scheduler rejected a state transition.
    Scheduler(SchedulerError),
    /// The durable inbox could not be read or written.
    Inbox(InboxError),
}

impl fmt::Display for DriverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DriverError::NoDispatchBudget {
                max_dispatch_per_tick,
            } => write!(
                f,
                "max_dispatch_per_tick {max_dispatch_per_tick} must be at least 1; \
                 a driver that dispatches nothing is a stall with a heartbeat"
            ),
            DriverError::Scheduler(error) => write!(f, "{error}"),
            DriverError::Inbox(error) => write!(f, "task event inbox: {error}"),
        }
    }
}

impl std::error::Error for DriverError {}

impl From<SchedulerError> for DriverError {
    fn from(error: SchedulerError) -> Self {
        DriverError::Scheduler(error)
    }
}

impl From<InboxError> for DriverError {
    fn from(error: InboxError) -> Self {
        DriverError::Inbox(error)
    }
}

// ---------------------------------------------------------------------------
// Inbox port (Defect 4)
// ---------------------------------------------------------------------------

/// An inbox store failure.
///
/// # ponytail: opaque message, no `source`
/// The driver only needs to know "the inbox did not answer", and a
/// `Box<dyn Error>` would drag an allocation and an object-safety bound into a
/// trait the SQLite adapter has to implement for one error type. When the real
/// `StorageError` lands here, carry it: the composition root wants the SQL
/// state, and a log line is the only place it will ever be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxError {
    pub reason: String,
}

impl InboxError {
    pub fn new(reason: impl Into<String>) -> Self {
        Self {
            reason: reason.into(),
        }
    }
}

impl fmt::Display for InboxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for InboxError {}

/// One unconsumed inbox row, already decoded.
///
/// The shape is [`InboxEventRow`] from the SQLite adapter
/// (`persistence/agent/delegation.rs`) with `kind` + `payload` decoded, so the
/// adapter is a projection and nothing else: `worker_result` becomes
/// [`InboxEvent::WorkerResult`], `worker_heartbeat` becomes
/// [`InboxEvent::Heartbeat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InboxEvent {
    /// A worker result that arrived before the scheduler could advance the
    /// task. This is the dropped-wakeup case: the worker finished, the parent
    /// has not moved on, and throwing the result away loses the work.
    WorkerResult {
        /// Store sequence number; the key [`TaskEventInbox::consume`] stamps.
        seq: i64,
        /// Epoch of the scheduler incarnation that issued the assignment this
        /// result answers.
        ///
        /// Not optional and not defaulted: `LeaseTable` restarts generations at
        /// 1 in every fresh table, so after a restart a pre-restart result can
        /// present a generation the current lease also has. Only the epoch
        /// refuses it, and only the writer of the row knows it.
        epoch: u64,
        result: WorkerResult,
        received_at_ms: u64,
    },
    /// A heartbeat observed out of band, for a lease this scheduler issued.
    Heartbeat {
        seq: i64,
        epoch: u64,
        task_id: TaskId,
        generation: u64,
        received_at_ms: u64,
    },
}

impl InboxEvent {
    pub fn seq(&self) -> i64 {
        match self {
            InboxEvent::WorkerResult { seq, .. } | InboxEvent::Heartbeat { seq, .. } => *seq,
        }
    }

    pub fn epoch(&self) -> u64 {
        match self {
            InboxEvent::WorkerResult { epoch, .. } | InboxEvent::Heartbeat { epoch, .. } => *epoch,
        }
    }

    pub fn task_id(&self) -> &TaskId {
        match self {
            InboxEvent::WorkerResult { result, .. } => &result.task_id,
            InboxEvent::Heartbeat { task_id, .. } => task_id,
        }
    }

    /// The store `kind` this event came from, for receipts and logs.
    pub fn kind(&self) -> &'static str {
        match self {
            InboxEvent::WorkerResult { .. } => "worker_result",
            InboxEvent::Heartbeat { .. } => "worker_heartbeat",
        }
    }
}

/// What the driver did with one inbox row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InboxOutcome {
    /// Applied to the scheduler, then consumed.
    Applied,
    /// Refused by CAS (stale generation, no live lease, wrong epoch). The
    /// scheduler left its own fenced receipt; the row is consumed anyway,
    /// because a row that can never succeed must not be redelivered forever.
    Fenced,
    /// Issued under an earlier scheduler incarnation. The driver refuses it
    /// before it reaches the lease table and records why.
    StaleEpoch,
}

impl InboxOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            InboxOutcome::Applied => "APPLIED",
            InboxOutcome::Fenced => "FENCED",
            InboxOutcome::StaleEpoch => "STALE_EPOCH",
        }
    }
}

/// One row the driver touched this tick: the evidence channel for inbox work the
/// scheduler itself did not record a receipt for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppliedEvent {
    pub seq: i64,
    pub task_id: TaskId,
    pub kind: &'static str,
    pub outcome: InboxOutcome,
    pub reason: String,
}

/// The durable side of the lost-wakeup guard.
///
/// Mirrors `TaskEventInboxRepository` in the SQLite adapter. Two methods on
/// purpose: `unconsumed` is a read, `consume` is the stamp.
///
/// The inbox carries **liveness, not the answer**, and that decides how far the
/// durability has to go. `apply_event` calls `Scheduler::complete_from`, which
/// is pure in-memory — receipts, `LeaseTable`, `dag`, `workers`, zero SQL. So
/// the **row** is at-least-once and the **decision** is at-most-once and never
/// durable. That is not a defect to be wired away: the answer is already stored
/// in `worker_results` with `fenced = 1` before any buffering happens, so a
/// crash between apply and consume costs **duplicated work, never a lost
/// answer**.
///
/// Do **not** route the apply through a transactional advance-and-consume to
/// "fix" it. That would write an in-memory scheduler decision into
/// `tasks.state` — a third source of truth beside the durable state machine and
/// the `LeaseTable` — to protect a property nothing depends on.
pub trait TaskEventInbox {
    /// Pending rows, oldest sequence first, at most `batch`.
    fn unconsumed(&mut self, batch: u32) -> Result<Vec<InboxEvent>, InboxError>;

    /// Stamp `seq` consumed. `false` when it was already consumed (a replayed
    /// batch), which the caller treats as "someone else got there first" rather
    /// than as an error.
    fn consume(&mut self, seq: i64, now_ms: u64) -> Result<bool, InboxError>;
}

/// In-memory [`TaskEventInbox`], for tests and for a non-durable run.
///
/// It reproduces two properties the SQLite version gets from the schema and
/// only those: rows come back in `seq` order with a `batch` limit, and the first
/// write of a `(task_id, generation, kind)` wins. Everything else -- restart
/// durability, transactional advance-and-consume -- has to be proven against the
/// real store.
///
/// Rows are keyed by the `seq` the caller put on the event, because that is the
/// value the store hands back in `InboxEventRow.seq` and therefore the value
/// [`TaskEventInbox::consume`] has to be given. Distinct events need distinct
/// sequence numbers, the way the store's autoincrement guarantees.
#[derive(Debug, Default)]
pub struct InMemoryInbox {
    rows: Vec<(i64, InboxEvent, Option<u64>)>,
}

impl InMemoryInbox {
    pub fn new() -> Self {
        Self::default()
    }

    /// Append a row. `false` when the sequence number is taken, or when the same
    /// `(task_id, generation, kind)` already has a row -- first write wins, which
    /// is the store's fencing rule.
    pub fn append(&mut self, event: InboxEvent) -> bool {
        let duplicate = self.rows.iter().any(|(seq, existing, _)| {
            *seq == event.seq()
                || (existing.task_id() == event.task_id()
                    && existing.kind() == event.kind()
                    && match (existing, &event) {
                        (
                            InboxEvent::WorkerResult { result: left, .. },
                            InboxEvent::WorkerResult { result: right, .. },
                        ) => left.generation == right.generation,
                        (
                            InboxEvent::Heartbeat {
                                generation: left, ..
                            },
                            InboxEvent::Heartbeat {
                                generation: right, ..
                            },
                        ) => left == right,
                        _ => false,
                    })
        });
        if duplicate {
            return false;
        }
        self.rows.push((event.seq(), event, None));
        true
    }

    /// Rows still waiting, in `seq` order.
    pub fn pending(&self) -> Vec<InboxEvent> {
        let mut rows: Vec<&(i64, InboxEvent, Option<u64>)> = self
            .rows
            .iter()
            .filter(|(_, _, consumed)| consumed.is_none())
            .collect();
        rows.sort_by_key(|(seq, _, _)| *seq);
        rows.into_iter()
            .map(|(_, event, _)| event.clone())
            .collect()
    }
}

impl TaskEventInbox for InMemoryInbox {
    fn unconsumed(&mut self, batch: u32) -> Result<Vec<InboxEvent>, InboxError> {
        let mut rows: Vec<&(i64, InboxEvent, Option<u64>)> = self
            .rows
            .iter()
            .filter(|(_, _, consumed)| consumed.is_none())
            .collect();
        rows.sort_by_key(|(seq, _, _)| *seq);
        Ok(rows
            .into_iter()
            .take(batch as usize)
            .map(|(_, event, _)| event.clone())
            .collect())
    }

    fn consume(&mut self, seq: i64, now_ms: u64) -> Result<bool, InboxError> {
        match self
            .rows
            .iter_mut()
            .find(|(row_seq, _, consumed)| *row_seq == seq && consumed.is_none())
        {
            Some((_, _, consumed)) => {
                *consumed = Some(now_ms);
                Ok(true)
            }
            None => Ok(false),
        }
    }
}

// ---------------------------------------------------------------------------
// Tick output
// ---------------------------------------------------------------------------

/// "You can no longer prove you hold this lease; stop."
///
/// This is the supervisor-side half of Kubernetes `leaderelection`'s
/// `OnStoppedLeading`. See [`Driver::tick`] for exactly what it does and does not
/// do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FenceNotice {
    pub task_id: TaskId,
    pub generation: u64,
    pub holder: WorkerId,
    /// How long since the holder could last have been observed alive.
    pub unrenewed_for_ms: u64,
    pub reason: String,
}

/// Everything one tick decided. The executor acts on this; the driver does not.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TickReport {
    /// The timestamp this tick was given. Nothing else in the loop reads a
    /// clock, so this is the only place time enters.
    pub now_ms: u64,
    /// Assignments the executor must start, in dispatch order.
    pub dispatched: Vec<crate::tasks::contract::Assignment>,
    /// Holders that must stop, one per lease, emitted once per generation.
    pub fence_notices: Vec<FenceNotice>,
    /// Inbox rows applied, refused or recorded.
    pub applied: Vec<AppliedEvent>,
    /// Receipts the scheduler recorded during this tick. This is how an expiry
    /// is reported: a silently dying worker produces a receipt, and a tick that
    /// produced none did nothing.
    pub new_receipts: usize,
    /// True when nothing at all happened and the caller may sleep.
    pub idle: bool,
}

impl TickReport {
    /// Total work this tick produced, the definition of "not idle" the loop
    /// sleeps on: dispatched, expired (a receipt), applied, or told to stop.
    pub fn did_work(&self) -> bool {
        !self.dispatched.is_empty()
            || self.new_receipts > 0
            || !self.applied.is_empty()
            || !self.fence_notices.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Driver
// ---------------------------------------------------------------------------

/// Drives a [`Scheduler`] one deterministic tick at a time.
#[derive(Debug)]
pub struct Driver<I> {
    scheduler: Scheduler,
    inbox: I,
    config: DriverConfig,
    /// Generations already served a [`FenceNotice`], so a lease that stays
    /// silent produces one notice and not one per tick. Keyed by generation, so
    /// a retry of the same task is noticed again.
    fenced_generations: BTreeSet<(TaskId, u64)>,
}

impl<I: TaskEventInbox> Driver<I> {
    /// Build a driver, refusing a config that could not make progress.
    pub fn new(scheduler: Scheduler, inbox: I, config: DriverConfig) -> Result<Self, DriverError> {
        if config.max_dispatch_per_tick < 1 {
            return Err(DriverError::NoDispatchBudget {
                max_dispatch_per_tick: config.max_dispatch_per_tick,
            });
        }
        Ok(Self {
            scheduler,
            inbox,
            config,
            fenced_generations: BTreeSet::new(),
        })
    }

    /// Take the scheduler back out, leaving the driver inert.
    ///
    /// For the one caller that needs to OWN the machine instead of tick it: a
    /// parent-side join drives a `Scheduler` by ownership, and a driver that
    /// keeps polling the same graph would be a second scheduler over it. The
    /// inbox is returned with it — it is this process's durable inbox, not the
    /// driver's — so nothing is lost.
    pub fn into_scheduler(self) -> Scheduler {
        self.scheduler
    }

    /// The durable inbox, taken out alongside the scheduler.
    pub fn into_parts(self) -> (Scheduler, I) {
        (self.scheduler, self.inbox)
    }

    pub fn config(&self) -> DriverConfig {
        self.config
    }

    pub fn scheduler(&self) -> &Scheduler {
        &self.scheduler
    }

    pub fn scheduler_mut(&mut self) -> &mut Scheduler {
        &mut self.scheduler
    }

    pub fn inbox(&self) -> &I {
        &self.inbox
    }

    /// The inbox, for the writer side: the executor pushes a finished result or
    /// a heartbeat here between ticks, and the next tick applies it.
    pub fn inbox_mut(&mut self) -> &mut I {
        &mut self.inbox
    }

    /// The delay the caller should apply after this tick: `None` means stay hot.
    pub fn sleep_for(&self, report: &TickReport) -> Option<u64> {
        report.idle.then_some(self.config.idle_sleep_ms)
    }

    /// One tick. `now_ms` is the only clock reading and it comes from the caller.
    pub fn tick(&mut self, now_ms: u64) -> Result<TickReport, DriverError> {
        let receipts_before = self.scheduler.receipts().len();

        // 1. Reap unconditionally. A dead worker is diagnosed here whether or
        //    not there is work, a free slot, or anything at all to dispatch.
        //
        // ponytail: reap runs twice this tick, because `dispatch_batch` is a
        // public entry point that must be safe on its own and re-runs it. The
        // second call walks a lease table with one entry per task and finds
        // nothing due. Drop the inner call if a `reap_already_done` flag is
        // ever worth more than that.
        self.scheduler.reap_due(now_ms)?;

        // 2. Apply results that arrived early, whether or not anything is
        //    dispatchable. Applied BEFORE the drain so a result that unblocks a
        //    consumer is visible in the same tick's readiness walk, and BEFORE
        //    the self-fence sweep so a heartbeat that is already in the inbox
        //    counts as proof of life in this very tick. Sweeping first would
        //    serve a stop notice to a worker whose renewal was sitting in the
        //    queue, which is how a healthy task gets killed by its own backlog.
        let applied = self.apply_inbox(now_ms)?;

        // 3. Tell holders that stopped proving they are alive to stop. Also
        //    unconditional: the whole point is to notice the quiet ones.
        let fence_notices = self.fence_unrenewed(now_ms);

        // 4. Drain, bounded: one readiness walk, up to `max_dispatch_per_tick`.
        let dispatched = self
            .scheduler
            .dispatch_batch(now_ms, self.config.max_dispatch_per_tick)?;

        let new_receipts = self.scheduler.receipts().len() - receipts_before;
        let mut report = TickReport {
            now_ms,
            dispatched,
            fence_notices,
            applied,
            new_receipts,
            idle: false,
        };
        report.idle = !report.did_work();
        Ok(report)
    }

    /// `ticks` iterations of the loop, at the timestamps given.
    ///
    /// This is the whole loop, minus the two things a test must not own: reading
    /// a clock and sleeping. A caller advances `now` by
    /// [`Driver::sleep_for`] and calls again, so a hot tick costs no time and an
    /// idle tick costs `idle_sleep_ms`, which is the behaviour being modelled.
    pub fn run_ticks(&mut self, now_ms: u64, ticks: usize) -> Result<Vec<TickReport>, DriverError> {
        let mut now = now_ms;
        let mut reports = Vec::with_capacity(ticks);
        for _ in 0..ticks {
            let report = self.tick(now)?;
            now = now.saturating_add(self.sleep_for(&report).unwrap_or(0));
            reports.push(report);
        }
        Ok(reports)
    }

    /// Tell holders that have not been observed alive inside
    /// [`super::dispatch::SchedulerConfig::effective_renew_deadline_ms`] that
    /// they can no longer prove ownership, and must stop.
    ///
    /// # This is NOT the quarantine backstop
    ///
    /// They are two different halves of one problem and must not be confused:
    ///
    /// | | self-fence (here) | quarantine ([`Scheduler::reap_due`]) |
    /// |---|---|---|
    /// | fires at | `renew_deadline` (2/3 of a lease) | `2 x lease_ttl` after the lease expired |
    /// | who acts | the **holder**, told to stop | the **scheduler**, force-freeing a slot |
    /// | mutates | nothing | frees a worker slot, records `WORKER_QUARANTINED` |
    /// | answers | "this worker is probably wedged" | "this slot has been dead too long to keep" |
    ///
    /// The self-fence deliberately does **not** touch the lease. Fencing it there
    /// would stop [`Scheduler::reap_due`] from ever seeing an `Active` lease
    /// expire, so the quarantine clock would never start and the slot would be
    /// held forever -- the exact wedge the backstop exists to prevent. So this
    /// is a *liveness* signal: it tells the executor to stop a process that has
    /// gone quiet, and it is what turns a two-lease-times-late discovery into a
    /// two-thirds-lease one. Safety is unchanged and still comes from the
    /// generation CAS in [`super::lease::LeaseTable::complete_from`], which
    /// refuses a superseded result whether or not anyone noticed the silence.
    ///
    /// A result that lands between the notice and the expiry is still accepted
    /// if its generation is current, because the lease has not actually been
    /// given up -- Kubernetes draws the same line, where the leader steps down on
    /// the renew deadline but the record it holds stays valid until
    /// `LeaseDuration`.
    fn fence_unrenewed(&mut self, now_ms: u64) -> Vec<FenceNotice> {
        let scheduler_config = self.scheduler.config();
        let renew_deadline_ms = scheduler_config.effective_renew_deadline_ms();
        let lease_ttl_ms = scheduler_config.lease_ttl_ms;
        let epoch = self.scheduler.scheduler_epoch();
        let mut notices = Vec::new();
        for task in self.scheduler.tasks().to_vec() {
            let Some(lease) = self.scheduler.leases().current(&task) else {
                continue;
            };
            if lease.state != LeaseState::Active || lease.scheduler_epoch != epoch {
                continue;
            }
            // `renew` sets `expires_at = max(observed + ttl, expires_at)` and
            // `acquire` sets `expires_at = now + ttl`, so `expires_at - ttl` is
            // the EARLIEST the holder can have been seen alive. The max() clamp
            // can push it later (a rewound clock), never earlier, and that is
            // the safe direction: a stale "alive" delays a notice, a false
            // "dead" would fence a healthy worker.
            let last_observed_ms = lease.expires_at_ms.saturating_sub(lease_ttl_ms);
            let unrenewed_for_ms = now_ms.saturating_sub(last_observed_ms);
            if unrenewed_for_ms < renew_deadline_ms {
                continue;
            }
            if !self
                .fenced_generations
                .insert((task.clone(), lease.generation))
            {
                continue;
            }
            notices.push(FenceNotice {
                task_id: task.clone(),
                generation: lease.generation,
                holder: lease.holder.clone(),
                unrenewed_for_ms,
                reason: format!(
                    "no heartbeat observed for {unrenewed_for_ms} ms, at or past the \
                     renew deadline {renew_deadline_ms} ms; the holder can no longer \
                     prove it owns this lease and must stop"
                ),
            });
        }
        notices
    }

    /// Drain the inbox into the scheduler.
    ///
    /// Every row read is consumed, applied or not. The alternative is worse in
    /// both directions: leaving a row unconsumed after the scheduler refused it
    /// replays that refusal every tick forever, and leaving it unconsumed after
    /// the scheduler *accepted* it redelivers a result whose lease is released,
    /// so the second attempt is fenced and the real outcome is overwritten by a
    /// spurious "no active lease".
    ///
    /// # What this trait does NOT give you
    ///
    /// The advance and the consume are two calls here, so a crash between them
    /// leaves the row pending. That is safe -- replaying it hits the generation
    /// CAS and is fenced -- and the cost is **duplicated work, never a lost
    /// answer**, because the result itself is already durable in
    /// `worker_results`. This is deliberately NOT closed by a transactional
    /// advance-and-consume: see the `TaskEventInbox` doc. It is a liveness
    /// guard, and making its decision durable would add a source of truth that
    /// can disagree with the scheduler.
    fn apply_inbox(&mut self, now_ms: u64) -> Result<Vec<AppliedEvent>, DriverError> {
        let events = self.inbox.unconsumed(INBOX_BATCH)?;
        let mut applied = Vec::with_capacity(events.len());
        for event in events {
            let seq = event.seq();
            let task_id = event.task_id().clone();
            let kind = event.kind();
            let (outcome, reason) = self.apply_event(&event, now_ms)?;
            // `false` means another writer consumed it first. Not an error: the
            // row is gone, which is all this call was for.
            let _ = self.inbox.consume(seq, now_ms)?;
            applied.push(AppliedEvent {
                seq,
                task_id,
                kind,
                outcome,
                reason,
            });
        }
        Ok(applied)
    }

    fn apply_event(
        &mut self,
        event: &InboxEvent,
        now_ms: u64,
    ) -> Result<(InboxOutcome, String), DriverError> {
        match event {
            InboxEvent::WorkerResult { epoch, result, .. } => {
                if *epoch < self.scheduler.scheduler_epoch() {
                    return Ok((
                        InboxOutcome::StaleEpoch,
                        format!(
                            "result for {} carries scheduler epoch {epoch}, below this \
                             incarnation's {}; generations restart per incarnation, so \
                             only the epoch can refuse it",
                            result.task_id,
                            self.scheduler.scheduler_epoch()
                        ),
                    ));
                }
                match self.scheduler.complete_from(result, *epoch, now_ms) {
                    Ok(completion) => Ok((
                        InboxOutcome::Applied,
                        format!("advanced {} to {}", result.task_id, completion.state),
                    )),
                    // `complete_from` already pushed a fenced receipt with the
                    // reason; this is the driver's copy of the same fact.
                    Err(error) => Ok((InboxOutcome::Fenced, error.reason)),
                }
            }
            InboxEvent::Heartbeat {
                task_id,
                generation,
                received_at_ms,
                ..
            } => match self
                .scheduler
                .heartbeat(task_id, *generation, *received_at_ms)
            {
                Ok(()) => Ok((
                    InboxOutcome::Applied,
                    format!("renewed the lease of {task_id} on generation {generation}"),
                )),
                Err(error) => Ok((InboxOutcome::Fenced, error.to_string())),
            },
        }
    }
}
