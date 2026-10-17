//! Durable scheduler over a validated DAG (WA04.P2).
//!
//! The scheduler only dispatches a task when its dependencies are satisfied and
//! a worker slot is free. Success moves a task to `VERIFYING`; only the
//! integration step can complete it. Cancellation propagates to consumers and
//! keeps every attempt receipt.

use super::lease::{LeaseError, LeaseTable};
use super::lifecycle::{decide, decide_worker_death, LifecycleDecision};
use super::ready_queue::{QueueError, ReadyQueue};
use crate::domain::state::TaskState;
use crate::tasks::contract::{
    transition, Assignment, OutputContract, RecoveryAction, RecoveryPolicy, WorkerResult,
};
use crate::tasks::dag::ValidatedDag;
use crate::workers::{WorkerError, WorkerId, WorkerRegistry};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use wind_kernel::{TaskAttemptId, TaskId};

/// Scheduler bounds. Defaults are intentionally small: two workers is the
/// proposed default and is a config value, not a hardcoded maximum.
///
/// Timing defaults follow Kubernetes `leaderelection`: a lease of 15 s, a renew
/// deadline of 10 s (2/3 of the lease) and a retry period of 2 s, i.e. a leader
/// tolerates five consecutive failed renewals before it self-fences. Kafka share
/// groups use the same shape at a different scale (heartbeat 5 s, lock 30 s,
/// session 45 s).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub max_workers: usize,
    pub queue_capacity: usize,
    pub lease_ttl_ms: u64,
    pub max_depth: u32,
    /// Window in which the worker must have been observed alive. `None`
    /// derives `lease_ttl_ms * 2 / 3`.
    pub renew_deadline_ms: Option<u64>,
    /// How often a worker should report in. `None` derives
    /// `renew_deadline_ms / HEARTBEATS_PER_RENEW_DEADLINE`.
    pub heartbeat_interval_ms: Option<u64>,
}

/// Shortest lease this scheduler accepts. Below 5 s one scheduling hiccup — a
/// GC pause, a slow disk, a loaded CI box — fences a healthy worker, and the
/// retry storm that follows is worse than the stall it was meant to avoid.
pub const MIN_LEASE_TTL_MS: u64 = 5_000;
/// Longest lease this scheduler accepts. Past an hour a lost worker holds its
/// slot for an hour, which is a wedge wearing a delay's clothes.
pub const MAX_LEASE_TTL_MS: u64 = 3_600_000;
/// Renewals that must fit inside the renew deadline before a worker is
/// considered at risk. Kubernetes gets five out of `RenewDeadline 10 s /
/// RetryPeriod 2 s`.
pub const HEARTBEATS_PER_RENEW_DEADLINE: u64 = 5;
/// Lease TTLs a dead-but-unconfirmed slot is held before the quarantine
/// backstop force-frees it. Kubernetes `leaderelection` tolerates a comparable
/// `maxTolerableExpiredLease` for exactly the reason quoted in its own
/// comments: "we should have died but conditions like deadlock can prevent
/// this".
pub const QUARANTINE_TTL_MULTIPLIER: u64 = 2;

/// A config that cannot produce a scheduler which makes progress.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    NoWorkers,
    NoQueueCapacity,
    LeaseTtlOutOfRange {
        lease_ttl_ms: u64,
    },
    RenewDeadlineNotBeforeExpiry {
        renew_deadline_ms: u64,
        lease_ttl_ms: u64,
    },
    HeartbeatTooSlow {
        heartbeat_interval_ms: u64,
        renew_deadline_ms: u64,
        heartbeats: u64,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::NoWorkers => write!(f, "max_workers must be at least 1"),
            ConfigError::NoQueueCapacity => write!(f, "queue_capacity must be at least 1"),
            ConfigError::LeaseTtlOutOfRange { lease_ttl_ms } => write!(
                f,
                "lease_ttl_ms {lease_ttl_ms} is outside {MIN_LEASE_TTL_MS}..={MAX_LEASE_TTL_MS}"
            ),
            ConfigError::RenewDeadlineNotBeforeExpiry {
                renew_deadline_ms,
                lease_ttl_ms,
            } => write!(
                f,
                "renew_deadline_ms {renew_deadline_ms} must be < lease_ttl_ms {lease_ttl_ms}"
            ),
            ConfigError::HeartbeatTooSlow {
                heartbeat_interval_ms,
                renew_deadline_ms,
                heartbeats,
            } => write!(
                f,
                "heartbeat_interval_ms {heartbeat_interval_ms} leaves {heartbeats} \
                 heartbeats per renew_deadline_ms {renew_deadline_ms}; at least \
                 {HEARTBEATS_PER_RENEW_DEADLINE} are required"
            ),
        }
    }
}

impl std::error::Error for ConfigError {}

impl SchedulerConfig {
    /// Full validation gate, applied by [`Scheduler::try_new`].
    ///
    /// Ordering is validated here, in the constructor, the way Kubernetes
    /// `NewLeaderElector` does it: a lease the worker cannot renew inside its
    /// own lifetime is not a slow scheduler, it is a scheduler that fences
    /// every healthy worker.
    pub fn validate(&self) -> Result<(), ConfigError> {
        self.validate_structure()?;
        if !(MIN_LEASE_TTL_MS..=MAX_LEASE_TTL_MS).contains(&self.lease_ttl_ms) {
            return Err(ConfigError::LeaseTtlOutOfRange {
                lease_ttl_ms: self.lease_ttl_ms,
            });
        }
        let renew_deadline_ms = self.effective_renew_deadline_ms();
        if renew_deadline_ms >= self.lease_ttl_ms {
            return Err(ConfigError::RenewDeadlineNotBeforeExpiry {
                renew_deadline_ms,
                lease_ttl_ms: self.lease_ttl_ms,
            });
        }
        let heartbeat_interval_ms = self.effective_heartbeat_interval_ms();
        // A zero interval is its own case: it would divide to "unlimited",
        // which is exactly the misconfiguration this check exists to catch.
        let heartbeats = renew_deadline_ms
            .checked_div(heartbeat_interval_ms)
            .unwrap_or(0);
        if heartbeats < HEARTBEATS_PER_RENEW_DEADLINE {
            return Err(ConfigError::HeartbeatTooSlow {
                heartbeat_interval_ms,
                renew_deadline_ms,
                heartbeats,
            });
        }
        Ok(())
    }

    /// The subset that makes the scheduler structurally unable to dispatch
    /// anything, whatever the clock says. Split out of [`Self::validate`]
    /// because [`Scheduler::new`] — the constructor the existing system tests
    /// call without a `Result` — can still enforce this much.
    fn validate_structure(&self) -> Result<(), ConfigError> {
        if self.max_workers < 1 {
            return Err(ConfigError::NoWorkers);
        }
        if self.queue_capacity < 1 {
            return Err(ConfigError::NoQueueCapacity);
        }
        Ok(())
    }

    /// Renew deadline, derived from the lease when unset: 2/3 of the lease, the
    /// Kubernetes 15 s / 10 s ratio.
    pub fn effective_renew_deadline_ms(&self) -> u64 {
        self.renew_deadline_ms
            .unwrap_or_else(|| self.lease_ttl_ms.saturating_mul(2) / 3)
    }

    /// Heartbeat period, derived from the renew deadline when unset.
    pub fn effective_heartbeat_interval_ms(&self) -> u64 {
        self.heartbeat_interval_ms
            .unwrap_or_else(|| self.effective_renew_deadline_ms() / HEARTBEATS_PER_RENEW_DEADLINE)
    }
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_workers: 2,
            queue_capacity: 64,
            lease_ttl_ms: 30_000,
            max_depth: crate::tasks::contract::MAX_TASK_DEPTH,
            renew_deadline_ms: None,
            heartbeat_interval_ms: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttemptReceipt {
    pub task_id: TaskId,
    pub attempt: u32,
    pub generation: u64,
    pub status: String,
    pub reason: String,
    pub fenced: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Completion {
    pub task_id: TaskId,
    pub state: TaskState,
    pub action: RecoveryAction,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FenceError {
    pub task_id: TaskId,
    pub generation: u64,
    /// Incarnation token the fenced result was issued under.
    pub scheduler_epoch: u64,
    pub reason: String,
}

impl fmt::Display for FenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "fenced result for {} generation {} from scheduler epoch {}: {}",
            self.task_id, self.generation, self.scheduler_epoch, self.reason
        )
    }
}

impl std::error::Error for FenceError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedulerError {
    Queue(QueueError),
    Lease(LeaseError),
    Worker(WorkerError),
    UnknownTask(TaskId),
    DepthExceeded { task: TaskId, depth: u32, max: u32 },
    IllegalTransition { from: TaskState, to: TaskState },
    NotVerifying(TaskId),
    Id(String),
}

impl fmt::Display for SchedulerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SchedulerError::Queue(error) => write!(f, "{error}"),
            SchedulerError::Lease(error) => write!(f, "{error}"),
            SchedulerError::Worker(error) => write!(f, "{error}"),
            SchedulerError::UnknownTask(task) => write!(f, "unknown task {task}"),
            SchedulerError::DepthExceeded { task, depth, max } => {
                write!(f, "task {task} depth {depth} exceeds cap {max}")
            }
            SchedulerError::IllegalTransition { from, to } => {
                write!(f, "illegal task transition {from} -> {to}")
            }
            SchedulerError::NotVerifying(task) => write!(f, "task {task} is not verifying"),
            SchedulerError::Id(reason) => write!(f, "invalid identifier: {reason}"),
        }
    }
}

impl std::error::Error for SchedulerError {}

/// Durable scheduler state machine over one graph.
#[derive(Debug)]
pub struct Scheduler {
    dag: ValidatedDag,
    config: SchedulerConfig,
    states: BTreeMap<TaskId, TaskState>,
    attempts: BTreeMap<TaskId, u32>,
    assignments: BTreeMap<TaskId, Assignment>,
    policies: BTreeMap<TaskId, RecoveryPolicy>,
    leases: LeaseTable,
    workers: WorkerRegistry,
    queue: ReadyQueue,
    cancelled: BTreeSet<TaskId>,
    receipts: Vec<AttemptReceipt>,
    /// Count of [`Scheduler::refresh_ready`] passes. `refresh_ready` is a
    /// topological walk over the whole graph, so a caller that dispatches N
    /// tasks in a row pays for N of them; the counter makes that cost observable.
    refresh_passes: u64,
}

impl Scheduler {
    /// Build a scheduler for a new incarnation, refusing a config that cannot
    /// produce one.
    ///
    /// `scheduler_epoch` is the incarnation token stamped on every
    /// [`super::lease::AssignmentLease`]. A durable store reads the last epoch
    /// back and passes `last + 1`; until such a store exists every incarnation
    /// would pass the same value and the epoch proves nothing, which is why
    /// this is a caller-supplied parameter rather than an internal counter.
    pub fn try_new(
        dag: ValidatedDag,
        config: SchedulerConfig,
        scheduler_epoch: u64,
    ) -> Result<Self, ConfigError> {
        config.validate()?;
        Ok(Self::build(dag, config, scheduler_epoch))
    }

    /// Infallible constructor, kept because the existing system tests
    /// (`tests/system/delegation/task_dag.rs`, `worker_fencing.rs`) call it as
    /// a plain expression and cannot be edited.
    ///
    /// It therefore enforces only the structural subset of
    /// [`SchedulerConfig::validate`] — a pool with no worker or no queue can
    /// never dispatch — and panics on that, naming the offending field, rather
    /// than the timing bounds: those tests drive a 100 ms `lease_ttl_ms` to make
    /// a worker death observable in a single test step, and refusing that would
    /// break them. A deployment reads its config through
    /// [`Scheduler::try_new`], which enforces everything; this is the
    /// compatibility path, not the gate.
    pub fn new(dag: ValidatedDag, config: SchedulerConfig) -> Self {
        if let Err(error) = config.validate_structure() {
            panic!("wind-agent SchedulerConfig is unusable: {error}");
        }
        Self::build(dag, config, 0)
    }

    fn build(dag: ValidatedDag, config: SchedulerConfig, scheduler_epoch: u64) -> Self {
        let states = dag
            .nodes()
            .map(|node| (node.task_id.clone(), TaskState::Pending))
            .collect();
        let policies = dag
            .nodes()
            .map(|node| (node.task_id.clone(), RecoveryPolicy::default()))
            .collect();
        let worker_ids: Vec<WorkerId> = (0..config.max_workers)
            .map(|index| WorkerId::new(format!("w{index}")))
            .collect();
        let workers = WorkerRegistry::with_workers(worker_ids, config.max_workers);
        let mut scheduler = Self {
            queue: ReadyQueue::new(config.queue_capacity),
            dag,
            config,
            states,
            attempts: BTreeMap::new(),
            assignments: BTreeMap::new(),
            policies,
            leases: LeaseTable::with_scheduler_epoch(scheduler_epoch),
            workers,
            cancelled: BTreeSet::new(),
            receipts: Vec::new(),
            refresh_passes: 0,
        };
        scheduler.refresh_ready();
        scheduler
    }

    pub fn config(&self) -> SchedulerConfig {
        self.config
    }

    /// The incarnation token this scheduler stamps on its leases and expects
    /// every accepted result to carry.
    pub fn scheduler_epoch(&self) -> u64 {
        self.leases.scheduler_epoch()
    }

    pub fn state_of(&self, task: &TaskId) -> Option<TaskState> {
        self.states.get(task).copied()
    }

    /// Every task in the graph, in topological order.
    ///
    /// The driver sweeps this to find live leases, because
    /// [`super::lease::LeaseTable`] has no iterator: this costs one chase per
    /// task, walking the leases would cost one per *dispatched* task.
    pub fn tasks(&self) -> &[TaskId] {
        self.dag.order()
    }

    pub fn is_terminal(&self, task: &TaskId) -> bool {
        self.states
            .get(task)
            .is_some_and(|state| state.is_terminal())
    }

    pub fn receipts(&self) -> &[AttemptReceipt] {
        &self.receipts
    }

    /// Readiness passes run so far, so a batch caller can prove it paid for one
    /// walk instead of one per task. Not a metric.
    pub fn refresh_passes(&self) -> u64 {
        self.refresh_passes
    }

    pub fn leases(&self) -> &LeaseTable {
        &self.leases
    }

    /// Extend the lease of a task whose worker is still alive.
    ///
    /// Nothing renews a lease automatically: a task that runs longer than
    /// [`SchedulerConfig::lease_ttl_ms`] *must* call this or it will be fenced
    /// on the next [`Scheduler::dispatch`]. A heartbeat from a superseded
    /// attempt is refused, so a fenced worker cannot resurrect its lease.
    ///
    /// `observed_at_ms` is when *the scheduler* saw the heartbeat, never a
    /// clock reading the worker reports about itself — see
    /// [`LeaseTable::renew`].
    pub fn heartbeat(
        &mut self,
        task: &TaskId,
        generation: u64,
        observed_at_ms: u64,
    ) -> Result<(), SchedulerError> {
        self.leases
            .renew(task, generation, observed_at_ms, self.config.lease_ttl_ms)
            .map_err(SchedulerError::Lease)
    }

    pub fn assignment_of(&self, task: &TaskId) -> Option<&Assignment> {
        self.assignments.get(task)
    }

    /// Ready queue snapshot (depending on nothing but scheduler state).
    pub fn ready_queue(&self) -> Vec<TaskId> {
        self.queue.snapshot()
    }

    /// Queue tasks whose dependencies are satisfied. Terminal, cancelled,
    /// actively leased and already queued tasks are skipped.
    ///
    /// A task whose *required* producer has reached a terminal state other
    /// than `Completed` can never run, so it is failed here with a receipt
    /// instead of being left to wait forever. The graph is walked in
    /// topological order, so one pass cascades the whole subtree.
    pub fn refresh_ready(&mut self) {
        self.refresh_passes += 1;
        for task in self.dag.order().to_vec() {
            if self.cancelled.contains(&task) {
                continue;
            }
            let Some(state) = self.states.get(&task).copied() else {
                continue;
            };
            if state.is_terminal() {
                continue;
            }
            if let Some(producer) = self.dead_dependency(&task) {
                self.fail_on_dependency(&task, &producer.0, producer.1);
                continue;
            }
            if self.queue.contains(&task) {
                continue;
            }
            if self
                .leases
                .current(&task)
                .is_some_and(|lease| lease.state == crate::tasks::contract::LeaseState::Active)
            {
                continue;
            }
            if !self.dependencies_satisfied(&task) {
                continue;
            }
            let newly_queued = state != TaskState::Queued;
            if self.transition_to(&task, TaskState::Queued).is_err() {
                continue;
            }
            if let Err(error) = self.queue.push(task.clone()) {
                if newly_queued {
                    // One receipt per queue episode. Re-recording on every
                    // refresh would grow this Vec without bound while the
                    // queue stays full.
                    let attempt = *self.attempts.get(&task).unwrap_or(&0);
                    self.receipts.push(AttemptReceipt {
                        task_id: task,
                        attempt,
                        generation: 0,
                        status: "QUEUE_REJECTED".to_string(),
                        reason: error.to_string(),
                        fenced: false,
                    });
                }
            }
        }
    }

    /// The first required producer that can never deliver: terminal and not
    /// `Completed`. A producer missing from scheduler state counts as dead —
    /// we do not guess that it is merely slow.
    fn dead_dependency(&self, task: &TaskId) -> Option<(TaskId, TaskState)> {
        self.dag
            .dependencies_of(task)
            .iter()
            .filter(|edge| !edge.optional)
            .find_map(|edge| {
                let state = self.states.get(&edge.from).copied();
                let dead = match state {
                    Some(state) => state.is_terminal() && state != TaskState::Completed,
                    None => true,
                };
                dead.then(|| (edge.from.clone(), state.unwrap_or(TaskState::Pending)))
            })
    }

    /// Fail a task that can never run because a required producer is dead.
    fn fail_on_dependency(&mut self, task: &TaskId, producer: &TaskId, state: TaskState) {
        let attempt = *self.attempts.get(task).unwrap_or(&0);
        let generation = self
            .leases
            .current(task)
            .map(|lease| lease.generation)
            .unwrap_or(0);
        let reason = format!("required dependency {producer} is {state}; this task can never run");
        // A queued copy of this task can never be dispatched now.
        self.queue.remove(task);
        let status = match self.transition_to(task, TaskState::Failed) {
            Ok(()) => "DEPENDENCY_FAILED",
            // Unreachable while a task can only be Claimed/Running after its
            // producers completed, but never silently: record it.
            Err(error) => {
                self.receipts.push(AttemptReceipt {
                    task_id: task.clone(),
                    attempt,
                    generation,
                    status: "RECOVERY_BLOCKED".to_string(),
                    reason: format!("{reason}, but the task could not be failed: {error}"),
                    fenced: false,
                });
                return;
            }
        };
        self.receipts.push(AttemptReceipt {
            task_id: task.clone(),
            attempt,
            generation,
            status: status.to_string(),
            reason,
            fenced: false,
        });
    }

    /// Dispatch one ready task, if a worker slot is free.
    pub fn dispatch(&mut self, now_ms: u64) -> Result<Option<Assignment>, SchedulerError> {
        self.reap_due(now_ms)?;
        if !self.workers.has_capacity() {
            return Ok(None);
        }
        self.refresh_ready();
        self.dispatch_one(now_ms)
    }

    /// Dispatch up to `max` ready tasks behind ONE [`Scheduler::refresh_ready`].
    ///
    /// [`Scheduler::dispatch`] pops one task and re-runs the full readiness walk
    /// every call, so draining M tasks costs `O(M * N)`: M whole-graph
    /// topological walks plus M linear `queue.contains()` scans. This is the
    /// bounded form, and the same shape as Airflow's `max_tis_per_query` (16):
    /// one query per loop iteration, capped at how many task instances it may
    /// return. Whatever is left stays queued for the next call -- a cap that
    /// silently exceeded `max` would not be a cap.
    pub fn dispatch_batch(
        &mut self,
        now_ms: u64,
        max: usize,
    ) -> Result<Vec<Assignment>, SchedulerError> {
        self.reap_due(now_ms)?;
        self.refresh_ready();
        let mut batch = Vec::new();
        while batch.len() < max {
            if !self.workers.has_capacity() {
                break;
            }
            match self.dispatch_one(now_ms)? {
                Some(assignment) => batch.push(assignment),
                None => break,
            }
        }
        Ok(batch)
    }

    /// Pop ready tasks until one is dispatched or none can be. The pop loop is
    /// unchanged from the original single-shot `dispatch`: a queued task that is
    /// already terminal or cancelled is skipped, and one that cannot be given a
    /// worker right now is pushed back untouched.
    fn dispatch_one(&mut self, now_ms: u64) -> Result<Option<Assignment>, SchedulerError> {
        while let Some(task) = self.queue.pop() {
            let Some(state) = self.states.get(&task).copied() else {
                continue;
            };
            if state.is_terminal() || self.cancelled.contains(&task) {
                continue;
            }
            let depth = self.dag.depth_of(&task).unwrap_or(0);
            if depth > self.config.max_depth {
                return Err(SchedulerError::DepthExceeded {
                    task,
                    depth,
                    max: self.config.max_depth,
                });
            }
            let Some(worker) = self.idle_worker() else {
                let _ = self.queue.push(task);
                return Ok(None);
            };
            let attempt_number = self.attempts.get(&task).copied().unwrap_or(0) + 1;
            let attempt_id =
                TaskAttemptId::new(format!("tatt_{}_{}", task.as_str(), attempt_number))
                    .map_err(|error| SchedulerError::Id(error.to_string()))?;

            let lease = match self.leases.acquire(
                &task,
                attempt_id.clone(),
                worker.clone(),
                now_ms,
                self.config.lease_ttl_ms,
            ) {
                Ok(lease) => lease,
                Err(LeaseError::Occupied { .. }) => {
                    let _ = self.queue.push(task);
                    return Ok(None);
                }
                Err(error) => return Err(SchedulerError::Lease(error)),
            };

            self.workers
                .occupy(&worker, task.clone())
                .map_err(SchedulerError::Worker)?;
            self.transition_to(&task, TaskState::Claimed)?;
            self.transition_to(&task, TaskState::Running)?;
            self.attempts.insert(task.clone(), attempt_number);

            let assignment = Assignment {
                assignment_id: lease.assignment_id.clone(),
                task_id: task.clone(),
                attempt_id,
                role: crate::tasks::contract::WorkerRole::Implementer,
                scope: Vec::new(),
                artifacts: Vec::<OutputContract>::new(),
                grants: Vec::new(),
                deadline_ms: Some(now_ms.saturating_add(self.config.lease_ttl_ms)),
                reservation: crate::budget::BudgetAmount::ZERO,
                pins: Vec::new(),
                generation: lease.generation,
            };
            self.assignments.insert(task, assignment.clone());
            return Ok(Some(assignment));
        }
        Ok(None)
    }

    /// Accept a worker result through CAS fencing, then apply recovery policy.
    ///
    /// The result is treated as having been issued by this incarnation; a
    /// caller holding a lease from a durable store uses
    /// [`Scheduler::complete_from`] with the epoch that lease carries.
    pub fn complete(
        &mut self,
        result: &WorkerResult,
        now_ms: u64,
    ) -> Result<Completion, FenceError> {
        let scheduler_epoch = self.leases.scheduler_epoch();
        self.complete_from(result, scheduler_epoch, now_ms)
    }

    /// [`Scheduler::complete`] for a result that carries the `scheduler_epoch`
    /// of the assignment it answers.
    pub fn complete_from(
        &mut self,
        result: &WorkerResult,
        scheduler_epoch: u64,
        now_ms: u64,
    ) -> Result<Completion, FenceError> {
        let lease = match self.leases.complete_from(
            &result.task_id,
            result.generation,
            scheduler_epoch,
            now_ms,
        ) {
            Ok(lease) => lease,
            Err(error) => {
                self.receipts.push(AttemptReceipt {
                    task_id: result.task_id.clone(),
                    attempt: *self.attempts.get(&result.task_id).unwrap_or(&0),
                    generation: result.generation,
                    status: result.status.as_str().to_string(),
                    reason: error.to_string(),
                    fenced: true,
                });
                return Err(FenceError {
                    task_id: result.task_id.clone(),
                    generation: result.generation,
                    scheduler_epoch,
                    reason: error.to_string(),
                });
            }
        };

        let _ = self.workers.idle(&lease.holder);
        let policy = self
            .policies
            .get(&result.task_id)
            .cloned()
            .unwrap_or_default();
        let attempt = self.attempts.get(&result.task_id).copied().unwrap_or(1);
        let optional = self
            .dag
            .nodes()
            .find(|node| node.task_id == result.task_id)
            .is_some_and(|node| node.optional);
        let decision: LifecycleDecision = decide(result, &policy, attempt, optional);
        if let Err(error) = self.transition_to(&result.task_id, decision.next) {
            return Err(FenceError {
                task_id: result.task_id.clone(),
                generation: result.generation,
                scheduler_epoch,
                reason: error.to_string(),
            });
        }
        if decision.next == TaskState::RetryPending {
            if let Err(error) = self.transition_to(&result.task_id, TaskState::Queued) {
                return Err(FenceError {
                    task_id: result.task_id.clone(),
                    generation: result.generation,
                    scheduler_epoch,
                    reason: error.to_string(),
                });
            }
        }
        self.receipts.push(AttemptReceipt {
            task_id: result.task_id.clone(),
            attempt,
            generation: result.generation,
            status: result.status.as_str().to_string(),
            reason: decision.reason.clone(),
            fenced: false,
        });
        self.refresh_ready();
        Ok(Completion {
            task_id: result.task_id.clone(),
            state: *self.states.get(&result.task_id).unwrap_or(&decision.next),
            action: decision.action,
            reason: decision.reason,
        })
    }

    /// Integration verification: the only path from `VERIFYING` to `COMPLETED`.
    pub fn verify(
        &mut self,
        task: &TaskId,
        passed: bool,
        now_ms: u64,
    ) -> Result<TaskState, SchedulerError> {
        let _ = now_ms;
        match self.states.get(task).copied() {
            Some(TaskState::Verifying) => {}
            Some(_) => return Err(SchedulerError::NotVerifying(task.clone())),
            None => return Err(SchedulerError::UnknownTask(task.clone())),
        }
        let attempt = self.attempts.get(task).copied().unwrap_or(1);
        let policy = self.policies.get(task).cloned().unwrap_or_default();
        if passed {
            self.transition_to(task, TaskState::Completed)?;
        } else if attempt < policy.max_attempts {
            self.transition_to(task, TaskState::RetryPending)?;
            self.transition_to(task, TaskState::Queued)?;
        } else {
            self.transition_to(task, TaskState::Failed)?;
        }
        self.refresh_ready();
        Ok(*self.states.get(task).unwrap_or(&TaskState::Failed))
    }

    /// Terminal failure decided by a join, not a retryable attempt. Deliberately
    /// not `verify(task, false)`, which routes through the retry budget and would
    /// re-queue a parent whose required child died.
    pub fn fail_verification(&mut self, task: &TaskId) -> Result<TaskState, SchedulerError> {
        if self.states.get(task).copied() != Some(TaskState::Verifying) {
            return match self.states.get(task) {
                None => Err(SchedulerError::UnknownTask(task.clone())),
                _ => Err(SchedulerError::NotVerifying(task.clone())),
            };
        }
        self.transition_to(task, TaskState::Failed)?;
        self.refresh_ready();
        Ok(TaskState::Failed)
    }

    /// Propagate cancellation to a task and every consumer, keeping receipts.
    pub fn cancel_tree(
        &mut self,
        root: &TaskId,
        now_ms: u64,
    ) -> Result<Vec<TaskId>, SchedulerError> {
        if !self.dag.contains(root) {
            return Err(SchedulerError::UnknownTask(root.clone()));
        }
        let expired = self.leases.expire_due(now_ms);
        for task in expired {
            if let Some(lease) = self.leases.current(&task) {
                let _ = self.workers.mark_unconfirmed_dead_at(&lease.holder, now_ms);
            }
        }
        let mut cancelled = Vec::new();
        let mut visited: BTreeSet<TaskId> = BTreeSet::new();
        let mut queue = VecDeque::from([root.clone()]);
        while let Some(task) = queue.pop_front() {
            if !visited.insert(task.clone()) {
                continue;
            }
            if let Some(lease) = self.leases.current(&task) {
                let _ = self.workers.idle(&lease.holder);
            }
            let _ = self.leases.fence(&task);
            let _ = self.queue.remove(&task);
            self.cancelled.insert(task.clone());
            if !self.is_terminal(&task) {
                // Cancellation always goes through the transition table, so a
                // state the table does not allow surfaces as an error instead
                // of being silently dropped.
                self.transition_to(&task, TaskState::Cancelled)?;
                self.receipts.push(AttemptReceipt {
                    task_id: task.clone(),
                    attempt: *self.attempts.get(&task).unwrap_or(&0),
                    generation: self
                        .leases
                        .current(&task)
                        .map(|lease| lease.generation)
                        .unwrap_or(0),
                    status: "CANCELLED".to_string(),
                    reason: "cancellation propagated to consumer".to_string(),
                    fenced: false,
                });
            }
            cancelled.push(task.clone());
            for edge in self.dag.consumers_of(&task) {
                if !visited.contains(&edge.to) {
                    queue.push_back(edge.to.clone());
                }
            }
        }
        Ok(cancelled)
    }

    /// Number of slots currently occupied (busy + unconfirmed dead).
    pub fn occupancy(&self) -> usize {
        self.workers.occupancy()
    }

    pub fn confirm_worker_stopped(&mut self, worker: &WorkerId) -> Result<(), SchedulerError> {
        self.workers
            .confirm_stopped(worker)
            .map_err(SchedulerError::Worker)
    }

    /// Expire due leases, then force-free the slots whose holder was never
    /// confirmed stopped.
    ///
    /// This is the only liveness escape for a dead-but-unconfirmed worker, and
    /// it runs on every [`Scheduler::dispatch`].
    ///
    /// Two rules the sweep must not break:
    ///
    /// * a slot is freed here, never in `has_capacity()`. Quarantine is
    ///   explicit, it leaves a `WORKER_QUARANTINED` receipt, and until it
    ///   fires an unconfirmed process keeps its slot;
    /// * a quarantined slot frees a *slot*, not a lease. The task keeps the
    ///   state lease expiry already gave it, its generation stays consumed and
    ///   the lease stays expired, so a zombie from the quarantined attempt is
    ///   still fenced by the generation CAS and by
    ///   [`super::lease::AssignmentLease::scheduler_epoch`].
    pub fn reap_due(&mut self, now_ms: u64) -> Result<(), SchedulerError> {
        self.expire_due(now_ms)?;
        let deadline_ms = self
            .config
            .lease_ttl_ms
            .saturating_mul(QUARANTINE_TTL_MULTIPLIER);
        for freed in self.workers.quarantine_due(now_ms, deadline_ms) {
            let generation = self
                .leases
                .current(&freed.task_id)
                .map(|lease| lease.generation)
                .unwrap_or(0);
            self.receipts.push(AttemptReceipt {
                task_id: freed.task_id.clone(),
                attempt: *self.attempts.get(&freed.task_id).unwrap_or(&0),
                generation,
                status: "WORKER_QUARANTINED".to_string(),
                reason: format!(
                    "worker {} was never confirmed stopped {} ms after its lease \
                     expired; the slot is force-freed after {} lease TTLs and the \
                     generation stays consumed",
                    freed.worker_id, freed.unconfirmed_for_ms, QUARANTINE_TTL_MULTIPLIER
                ),
                fenced: true,
            });
        }
        Ok(())
    }

    fn expire_due(&mut self, now_ms: u64) -> Result<(), SchedulerError> {
        let expired = self.leases.expire_due(now_ms);
        let mut reached_terminal = false;
        for task in expired {
            let lease = self.leases.current(&task).cloned();
            let generation = lease.as_ref().map(|lease| lease.generation).unwrap_or(0);
            if let Some(lease) = lease {
                let _ = self.workers.mark_unconfirmed_dead_at(&lease.holder, now_ms);
                self.receipts.push(AttemptReceipt {
                    task_id: task.clone(),
                    attempt: *self.attempts.get(&task).unwrap_or(&0),
                    generation: lease.generation,
                    status: "LEASE_EXPIRED".to_string(),
                    reason: "lease expired; worker occupancy retained until confirmed \
                     stopped or quarantined"
                        .to_string(),
                    fenced: true,
                });
            }
            if self.is_terminal(&task) {
                continue;
            }
            // A worker that stops answering is the `Unknown` outcome and costs
            // an attempt like any other. Routing through the same decision
            // table as a reported result is what keeps `max_attempts` a real
            // bound instead of an aspiration.
            let policy = self.policies.get(&task).cloned().unwrap_or_default();
            let attempt = self.attempts.get(&task).copied().unwrap_or(1);
            let optional = self
                .dag
                .nodes()
                .find(|node| node.task_id == task)
                .is_some_and(|node| node.optional);
            let decision = decide_worker_death(&task, &policy, attempt, optional);
            if let Err(error) = self.transition_to(&task, decision.next) {
                self.receipts.push(AttemptReceipt {
                    task_id: task.clone(),
                    attempt,
                    generation,
                    status: "RECOVERY_BLOCKED".to_string(),
                    reason: format!(
                        "lease expired but {error}; the task needs an operator \
                         decision and will not be retried"
                    ),
                    fenced: true,
                });
                continue;
            }
            if decision.next.is_terminal() {
                reached_terminal = true;
                self.receipts.push(AttemptReceipt {
                    task_id: task.clone(),
                    attempt,
                    generation,
                    status: "RETRY_EXHAUSTED".to_string(),
                    reason: decision.reason,
                    fenced: false,
                });
            }
        }
        if reached_terminal {
            // A task that just became terminal can strand its consumers, so
            // resolve the cascade here rather than waiting for a dispatch that
            // a full worker pool may never reach.
            self.refresh_ready();
        }
        Ok(())
    }

    fn idle_worker(&self) -> Option<WorkerId> {
        self.workers.idle_workers().into_iter().next()
    }

    fn dependencies_satisfied(&self, task: &TaskId) -> bool {
        self.dag
            .dependencies_of(task)
            .iter()
            .filter(|edge| !edge.optional)
            .all(|edge| {
                self.states
                    .get(&edge.from)
                    .is_some_and(|state| *state == TaskState::Completed)
            })
    }

    fn transition_to(&mut self, task: &TaskId, to: TaskState) -> Result<(), SchedulerError> {
        let from = self
            .states
            .get(task)
            .copied()
            .ok_or_else(|| SchedulerError::UnknownTask(task.clone()))?;
        if from == to {
            return Ok(());
        }
        transition(from, to).map_err(|_| SchedulerError::IllegalTransition { from, to })?;
        self.states.insert(task.clone(), to);
        Ok(())
    }
}

#[cfg(test)]
#[path = "dispatch_tests.rs"]
mod tests;
