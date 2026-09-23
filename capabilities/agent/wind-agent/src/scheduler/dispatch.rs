//! Durable scheduler over a validated DAG (WA04.P2).
//!
//! The scheduler only dispatches a task when its dependencies are satisfied and
//! a worker slot is free. Success moves a task to `VERIFYING`; only the
//! integration step can complete it. Cancellation propagates to consumers and
//! keeps every attempt receipt.

use super::lease::{LeaseError, LeaseTable};
use super::lifecycle::{decide, LifecycleDecision};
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

    pub fn assignment_of(&self, task: &TaskId) -> Option<&Assignment> {
        self.assignments.get(task)
    }

    /// Ready queue snapshot (depending on nothing but scheduler state).
    pub fn ready_queue(&self) -> Vec<TaskId> {
        self.queue.snapshot()
    }

    /// Queue tasks whose dependencies are satisfied. Terminal, cancelled,
    /// actively leased and already queued tasks are skipped.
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
            if self.transition_to(&task, TaskState::Queued).is_err() {
                continue;
            }
            if let Err(error) = self.queue.push(task.clone()) {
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
            if let Some(state) = self.states.get(&task).copied() {
                if !state.is_terminal() && transition(state, TaskState::Cancelled).is_ok() {
                    self.states.insert(task.clone(), TaskState::Cancelled);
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
        for task in expired {
            if let Some(lease) = self.leases.current(&task).cloned() {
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
            if let Some(state) = self.states.get(&task).copied() {
                if !state.is_terminal() && transition(state, TaskState::RetryPending).is_ok() {
                    self.states.insert(task.clone(), TaskState::RetryPending);
                }
            }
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
mod tests {
    use super::*;
    use crate::tasks::contract::{OutputContract, TaskEdge, WorkerOutput, WorkerStatus};
    use crate::tasks::dag::{validate, DagLimits, TaskNode};

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    fn contract(name: &str) -> OutputContract {
        OutputContract {
            name: name.to_string(),
            kind: "patch".to_string(),
            required: true,
        }
    }

    fn edge(from: &str, to: &str) -> TaskEdge {
        TaskEdge {
            from: task(from),
            to: task(to),
            optional: false,
            output: contract("out"),
            input: contract("in"),
        }
    }

    fn dag(nodes: &[&str], edges: &[(&str, &str)]) -> ValidatedDag {
        let nodes: Vec<TaskNode> = nodes.iter().map(|id| TaskNode::new(task(id))).collect();
        let edges: Vec<TaskEdge> = edges.iter().map(|(a, b)| edge(a, b)).collect();
        validate(&nodes, &edges, DagLimits::default()).unwrap()
    }

    fn result(assignment: &Assignment, status: WorkerStatus) -> WorkerResult {
        WorkerResult {
            assignment_id: assignment.assignment_id.clone(),
            task_id: assignment.task_id.clone(),
            attempt_id: assignment.attempt_id.clone(),
            generation: assignment.generation,
            status,
            artifacts: vec![WorkerOutput {
                name: "out".to_string(),
                artifact_id: wind_kernel::ArtifactId::new("art_1").unwrap(),
                kind: "patch".to_string(),
                content_hash: "deadbeef".to_string(),
                bytes: 12,
            }],
            evidence: Vec::new(),
        }
    }

    #[test]
    fn worker_count_is_bounded_by_config() {
        let mut scheduler = Scheduler::new(
            dag(&["tsk_a", "tsk_b", "tsk_c"], &[]),
            SchedulerConfig {
                max_workers: 2,
                ..SchedulerConfig::default()
            },
        );
        assert!(scheduler.dispatch(0).unwrap().is_some());
        assert!(scheduler.dispatch(1).unwrap().is_some());
        assert!(
            scheduler.dispatch(2).unwrap().is_none(),
            "two workers is the configured cap"
        );
        assert_eq!(scheduler.occupancy(), 2);
    }

    #[test]
    fn late_result_is_fenced_and_the_winner_is_not_overwritten() {
        let mut scheduler = Scheduler::new(
            dag(&["tsk_a"], &[]),
            SchedulerConfig {
                lease_ttl_ms: 100,
                ..SchedulerConfig::default()
            },
        );
        let first = scheduler.dispatch(0).unwrap().unwrap();
        let winner = scheduler.dispatch(150).unwrap().unwrap();
        assert!(winner.generation > first.generation);

        let error = scheduler
            .complete(&result(&first, WorkerStatus::Succeeded), 160)
            .unwrap_err();
        assert_eq!(error.generation, first.generation);
        assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Running));
        assert!(scheduler
            .complete(&result(&winner, WorkerStatus::Succeeded), 160)
            .is_ok());
    }

    #[test]
    fn a_hanging_process_keeps_its_occupancy() {
        let mut scheduler = Scheduler::new(
            dag(&["tsk_a", "tsk_b"], &[]),
            SchedulerConfig {
                max_workers: 1,
                lease_ttl_ms: 100,
                ..SchedulerConfig::default()
            },
        );
        let assignment = scheduler.dispatch(0).unwrap().unwrap();
        let worker = scheduler
            .leases()
            .current(&assignment.task_id)
            .unwrap()
            .holder
            .clone();
        assert!(scheduler.dispatch(100).unwrap().is_none());
        assert_eq!(scheduler.occupancy(), 1, "hanging process keeps the slot");

        let error = scheduler
            .complete(&result(&assignment, WorkerStatus::Succeeded), 101)
            .unwrap_err();
        assert_eq!(error.generation, assignment.generation);
        assert_eq!(scheduler.occupancy(), 1);

        scheduler.confirm_worker_stopped(&worker).unwrap();
        assert_eq!(scheduler.occupancy(), 0);
        assert!(scheduler.dispatch(200).unwrap().is_some());
    }

    #[test]
    fn a_child_waits_for_its_dependency_to_complete() {
        let mut scheduler = Scheduler::new(
            dag(&["tsk_parent", "tsk_child"], &[("tsk_parent", "tsk_child")]),
            SchedulerConfig::default(),
        );
        let parent = scheduler.dispatch(0).unwrap().unwrap();
        assert_eq!(parent.task_id, task("tsk_parent"));
        assert!(scheduler.dispatch(1).unwrap().is_none());

        scheduler
            .complete(&result(&parent, WorkerStatus::Succeeded), 2)
            .unwrap();
        assert_eq!(
            scheduler.state_of(&task("tsk_parent")),
            Some(TaskState::Verifying)
        );
        assert!(scheduler.dispatch(3).unwrap().is_none());

        scheduler.verify(&task("tsk_parent"), true, 4).unwrap();
        assert_eq!(
            scheduler.state_of(&task("tsk_parent")),
            Some(TaskState::Completed)
        );
        let child = scheduler.dispatch(5).unwrap().unwrap();
        assert_eq!(child.task_id, task("tsk_child"));
    }

    #[test]
    fn cancellation_propagates_and_terminates() {
        let mut scheduler = Scheduler::new(
            dag(
                &["tsk_a", "tsk_b", "tsk_c"],
                &[("tsk_a", "tsk_b"), ("tsk_b", "tsk_c")],
            ),
            SchedulerConfig::default(),
        );
        let cancelled = scheduler.cancel_tree(&task("tsk_a"), 0).unwrap();
        assert_eq!(cancelled.len(), 3);
        for id in ["tsk_a", "tsk_b", "tsk_c"] {
            assert_eq!(scheduler.state_of(&task(id)), Some(TaskState::Cancelled));
        }
    }

    #[test]
    fn budget_and_attempt_receipts_are_recorded_on_failure() {
        let mut scheduler = Scheduler::new(dag(&["tsk_a"], &[]), SchedulerConfig::default());
        let assignment = scheduler.dispatch(0).unwrap().unwrap();
        scheduler
            .complete(&result(&assignment, WorkerStatus::Failed), 1)
            .unwrap();
        assert_eq!(scheduler.state_of(&task("tsk_a")), Some(TaskState::Queued));
        assert!(scheduler
            .receipts()
            .iter()
            .any(|receipt| receipt.status == "FAILED"));
        assert!(scheduler.dispatch(2).unwrap().is_some());
    }
}
