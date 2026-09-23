//! Worker lifecycle and occupancy (WA04.P2.T3/T4).
//!
//! A worker slot is occupied from dispatch until the worker is *confirmed*
//! stopped. If its lease expires the slot stays occupied (`UnconfirmedDead`):
//! an unconfirmed process must never free a slot for a second writer, which is
//! how a "fake slot" would allow two winners.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use wind_kernel::TaskId;

/// Opaque worker identifier (one process/thread that executes assignments).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct WorkerId(String);

impl WorkerId {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for WorkerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

wind_kernel::string_enum!(
    /// Worker slot state.
    WorkerState {
        Idle => "IDLE",
        Busy => "BUSY",
        UnconfirmedDead => "UNCONFIRMED_DEAD",
    }
);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerRecord {
    pub worker_id: WorkerId,
    pub state: WorkerState,
    pub task_id: Option<TaskId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkerError {
    UnknownWorker(WorkerId),
    AlreadyBusy(WorkerId),
    NotBusy(WorkerId),
    AtCapacity { max: usize },
}

impl fmt::Display for WorkerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WorkerError::UnknownWorker(id) => write!(f, "unknown worker {id}"),
            WorkerError::AlreadyBusy(id) => write!(f, "worker {id} is already occupied"),
            WorkerError::NotBusy(id) => write!(f, "worker {id} holds no task"),
            WorkerError::AtCapacity { max } => write!(f, "worker capacity {max} reached"),
        }
    }
}

impl std::error::Error for WorkerError {}

/// Bounded worker pool. Occupancy counts `Busy` **and** `UnconfirmedDead`
/// slots, so a dead-but-unconfirmed process keeps its slot.
#[derive(Debug, Clone)]
pub struct WorkerRegistry {
    records: BTreeMap<WorkerId, WorkerRecord>,
    max_workers: usize,
}

impl WorkerRegistry {
    pub fn new(max_workers: usize) -> Self {
        Self {
            records: BTreeMap::new(),
            max_workers: max_workers.max(1),
        }
    }

    pub fn with_workers(ids: impl IntoIterator<Item = WorkerId>, max_workers: usize) -> Self {
        let mut registry = Self::new(max_workers);
        for id in ids {
            registry.register(id);
        }
        registry
    }

    pub fn register(&mut self, worker_id: WorkerId) {
        self.records
            .entry(worker_id.clone())
            .or_insert(WorkerRecord {
                worker_id,
                state: WorkerState::Idle,
                task_id: None,
            });
    }

    pub fn max_workers(&self) -> usize {
        self.max_workers
    }

    /// Number of slots unavailable for a new dispatch.
    pub fn occupancy(&self) -> usize {
        self.records
            .values()
            .filter(|record| record.state != WorkerState::Idle)
            .count()
    }

    pub fn has_capacity(&self) -> bool {
        self.occupancy() < self.max_workers
    }

    pub fn state_of(&self, worker_id: &WorkerId) -> Option<WorkerState> {
        self.records.get(worker_id).map(|record| record.state)
    }

    /// Worker IDs that are currently idle, in registration order.
    pub fn idle_workers(&self) -> Vec<WorkerId> {
        self.records
            .values()
            .filter(|record| record.state == WorkerState::Idle)
            .map(|record| record.worker_id.clone())
            .collect()
    }

    /// Occupy an idle slot for a task.
    pub fn occupy(&mut self, worker_id: &WorkerId, task: TaskId) -> Result<(), WorkerError> {
        let record = self
            .records
            .get_mut(worker_id)
            .ok_or_else(|| WorkerError::UnknownWorker(worker_id.clone()))?;
        if record.state != WorkerState::Idle {
            return Err(WorkerError::AlreadyBusy(worker_id.clone()));
        }
        record.state = WorkerState::Busy;
        record.task_id = Some(task);
        Ok(())
    }

    /// Release a slot after a confirmed result.
    pub fn idle(&mut self, worker_id: &WorkerId) -> Result<(), WorkerError> {
        let record = self
            .records
            .get_mut(worker_id)
            .ok_or_else(|| WorkerError::UnknownWorker(worker_id.clone()))?;
        record.state = WorkerState::Idle;
        record.task_id = None;
        Ok(())
    }

    /// Lease expired but the process is not confirmed stopped: keep occupancy.
    pub fn mark_unconfirmed_dead(&mut self, worker_id: &WorkerId) -> Result<(), WorkerError> {
        let record = self
            .records
            .get_mut(worker_id)
            .ok_or_else(|| WorkerError::UnknownWorker(worker_id.clone()))?;
        record.state = WorkerState::UnconfirmedDead;
        Ok(())
    }

    /// External confirmation (process handle exited): the slot is free again.
    pub fn confirm_stopped(&mut self, worker_id: &WorkerId) -> Result<(), WorkerError> {
        self.idle(worker_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn worker(id: &str) -> WorkerId {
        WorkerId::new(id)
    }

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    #[test]
    fn unconfirmed_dead_keeps_the_slot() {
        let mut registry = WorkerRegistry::with_workers([worker("w1"), worker("w2")], 2);
        registry.occupy(&worker("w1"), task("tsk_1")).unwrap();
        registry.occupy(&worker("w2"), task("tsk_2")).unwrap();
        assert!(!registry.has_capacity());

        registry.mark_unconfirmed_dead(&worker("w1")).unwrap();
        assert_eq!(registry.occupancy(), 2);
        assert!(
            !registry.has_capacity(),
            "a hanging process must not open a fake slot"
        );

        registry.occupy(&worker("w1"), task("tsk_3")).unwrap_err();
        registry.confirm_stopped(&worker("w1")).unwrap();
        assert!(registry.has_capacity());
    }
}
