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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerConfig {
    pub max_workers: usize,
    pub queue_capacity: usize,
    pub lease_ttl_ms: u64,
    pub max_depth: u32,
}

impl Default for SchedulerConfig {
    fn default() -> Self {
        Self {
            max_workers: 2,
            queue_capacity: 64,
            lease_ttl_ms: 30_000,
            max_depth: crate::tasks::contract::MAX_TASK_DEPTH,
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
    pub reason: String,
}

impl fmt::Display for FenceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "fenced result for {} generation {}: {}",
            self.task_id, self.generation, self.reason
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
}

impl Scheduler {
    pub fn new(dag: ValidatedDag, config: SchedulerConfig) -> Self {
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
            leases: LeaseTable::new(),
            workers,
            cancelled: BTreeSet::new(),
            receipts: Vec::new(),
        };
        scheduler.refresh_ready();
        scheduler
    }

    pub fn config(&self) -> SchedulerConfig {
        self.config
    }

    pub fn state_of(&self, task: &TaskId) -> Option<TaskState> {
        self.states.get(task).copied()
    }

    pub fn is_terminal(&self, task: &TaskId) -> bool {
        self.states
            .get(task)
            .is_some_and(|state| state.is_terminal())
    }

    pub fn receipts(&self) -> &[AttemptReceipt] {
        &self.receipts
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
    pub fn heartbeat(
        &mut self,
        task: &TaskId,
        generation: u64,
        now_ms: u64,
    ) -> Result<(), SchedulerError> {
        self.leases
            .renew(task, generation, now_ms, self.config.lease_ttl_ms)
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
        self.expire_due(now_ms)?;
        if !self.workers.has_capacity() {
            return Ok(None);
        }
        self.refresh_ready();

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
    pub fn complete(
        &mut self,
        result: &WorkerResult,
        now_ms: u64,
    ) -> Result<Completion, FenceError> {
        let lease = match self
            .leases
            .complete(&result.task_id, result.generation, now_ms)
        {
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
                reason: error.to_string(),
            });
        }
        if decision.next == TaskState::RetryPending {
            if let Err(error) = self.transition_to(&result.task_id, TaskState::Queued) {
                return Err(FenceError {
                    task_id: result.task_id.clone(),
                    generation: result.generation,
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
                let _ = self.workers.mark_unconfirmed_dead(&lease.holder);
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

    fn expire_due(&mut self, now_ms: u64) -> Result<(), SchedulerError> {
        let expired = self.leases.expire_due(now_ms);
        let mut reached_terminal = false;
        for task in expired {
            let lease = self.leases.current(&task).cloned();
            let generation = lease.as_ref().map(|lease| lease.generation).unwrap_or(0);
            if let Some(lease) = lease {
                let _ = self.workers.mark_unconfirmed_dead(&lease.holder);
                self.receipts.push(AttemptReceipt {
                    task_id: task.clone(),
                    attempt: *self.attempts.get(&task).unwrap_or(&0),
                    generation: lease.generation,
                    status: "LEASE_EXPIRED".to_string(),
                    reason: "lease expired; worker occupancy retained until confirmed stopped"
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
