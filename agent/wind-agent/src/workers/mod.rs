//! Worker lifecycle and occupancy (WA04.P2.T3/T4).
//!
//! A worker slot is occupied from dispatch until the worker is *confirmed*
//! stopped. If its lease expires the slot stays occupied (`UnconfirmedDead`):
//! an unconfirmed process must never free a slot for a second writer, which is
//! how a "fake slot" would allow two winners.
//!
//! That safety rule alone is a liveness bug: if nothing ever confirms a
//! process stopped, `N` expiries wedge the pool forever with no error and no
//! receipt. So there are exactly two ways a dead slot is freed:
//!
//! 1. the primary path — the holder confirms through
//!    [`WorkerRegistry::confirm_stopped`] (process handle observed to exit);
//! 2. the backstop — [`WorkerRegistry::quarantine_due`] force-frees a slot that
//!    has been `UnconfirmedDead` past a deadline the scheduler observed, the
//!    bounded second deadline of Kubernetes `leaderelection` (its
//!    `maxTolerableExpiredLease`, justified by *"we should have died but
//!    conditions like deadlock can prevent this"*).
//!
//! Quarantine is explicit and never implicit in [`WorkerRegistry::occupancy`]:
//! the scheduler sweeps it, records a receipt and keeps the generation
//! consumed, so a zombie from a quarantined attempt is still fenced.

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
    /// When the slot entered `UnconfirmedDead`, from the scheduler's own clock
    /// (see [`WorkerRegistry::mark_unconfirmed_dead_at`]).
    ///
    /// `None` means the age was never observed, and an unobserved age is never
    /// force-freed: the quarantine backstop only applies to a slot the
    /// scheduler actually saw die.
    pub unconfirmed_since_ms: Option<u64>,
}

/// A slot the quarantine backstop force-freed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedWorker {
    pub worker_id: WorkerId,
    /// The task the slot was holding when it was quarantined.
    pub task_id: TaskId,
    /// How long the slot stayed `UnconfirmedDead`.
    pub unconfirmed_for_ms: u64,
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
                unconfirmed_since_ms: None,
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
        record.unconfirmed_since_ms = None;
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
        record.unconfirmed_since_ms = None;
        Ok(())
    }

    /// Lease expired but the process is not confirmed stopped: keep occupancy.
    ///
    /// No clock is supplied, so the slot's age stays unknown and the
    /// quarantine backstop never applies to it. Callers that run on a clock
    /// must use [`WorkerRegistry::mark_unconfirmed_dead_at`].
    pub fn mark_unconfirmed_dead(&mut self, worker_id: &WorkerId) -> Result<(), WorkerError> {
        let record = self
            .records
            .get_mut(worker_id)
            .ok_or_else(|| WorkerError::UnknownWorker(worker_id.clone()))?;
        record.state = WorkerState::UnconfirmedDead;
        Ok(())
    }

    /// [`WorkerRegistry::mark_unconfirmed_dead`] with the scheduler's observed
    /// time, which starts the quarantine clock. The first observation wins: a
    /// re-mark never restarts the countdown, or a slot that keeps being
    /// re-observed would never be quarantined.
    pub fn mark_unconfirmed_dead_at(
        &mut self,
        worker_id: &WorkerId,
        observed_at_ms: u64,
    ) -> Result<(), WorkerError> {
        self.mark_unconfirmed_dead(worker_id)?;
        let record = self
            .records
            .get_mut(worker_id)
            .ok_or_else(|| WorkerError::UnknownWorker(worker_id.clone()))?;
        record.unconfirmed_since_ms.get_or_insert(observed_at_ms);
        Ok(())
    }

    /// Force a slot idle once it has been `UnconfirmedDead` for at least
    /// `deadline_ms`, and report what was freed.
    ///
    /// A slot with no task is never quarantined: a record only reaches
    /// `UnconfirmedDead` while holding one (`occupy` sets it, `idle` clears it
    /// and leaves the slot `Idle`), so such a slot is already free and there is
    /// no task to attribute a receipt to.
    pub fn quarantine_due(&mut self, now_ms: u64, deadline_ms: u64) -> Vec<QuarantinedWorker> {
        let due: Vec<(WorkerId, TaskId, u64)> = self
            .records
            .iter()
            .filter_map(|(id, record)| {
                let since = record.unconfirmed_since_ms?;
                let task = record.task_id.clone()?;
                let age = now_ms.saturating_sub(since);
                (record.state == WorkerState::UnconfirmedDead && age >= deadline_ms)
                    .then(|| (id.clone(), task, age))
            })
            .collect();
        let mut freed = Vec::with_capacity(due.len());
        for (id, task_id, unconfirmed_for_ms) in due {
            if let Some(record) = self.records.get_mut(&id) {
                record.state = WorkerState::Idle;
                record.task_id = None;
                record.unconfirmed_since_ms = None;
            }
            freed.push(QuarantinedWorker {
                worker_id: id,
                task_id,
                unconfirmed_for_ms,
            });
        }
        freed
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

    #[test]
    fn quarantine_frees_a_slot_only_after_the_deadline() {
        let mut registry = WorkerRegistry::with_workers([worker("w1")], 1);
        registry.occupy(&worker("w1"), task("tsk_1")).unwrap();
        registry
            .mark_unconfirmed_dead_at(&worker("w1"), 100)
            .unwrap();

        assert!(
            registry.quarantine_due(299, 200).is_empty(),
            "inside the window the slot is still held"
        );
        assert!(!registry.has_capacity());
        assert_eq!(registry.occupancy(), 1);

        let freed = registry.quarantine_due(300, 200);
        assert_eq!(freed.len(), 1);
        assert_eq!(freed[0].worker_id, worker("w1"));
        assert_eq!(freed[0].task_id, task("tsk_1"));
        assert_eq!(freed[0].unconfirmed_for_ms, 200);
        assert!(registry.has_capacity());
        assert_eq!(registry.occupancy(), 0);
        assert!(
            registry.quarantine_due(1_000, 200).is_empty(),
            "a slot is quarantined once, so the caller records one receipt"
        );
    }

    #[test]
    fn a_death_the_scheduler_never_observed_is_never_quarantined() {
        // Fail-closed: no observation means no age, and an unknown age is not
        // licence to guess that a process is gone.
        let mut registry = WorkerRegistry::with_workers([worker("w1")], 1);
        registry.occupy(&worker("w1"), task("tsk_1")).unwrap();
        registry.mark_unconfirmed_dead(&worker("w1")).unwrap();
        assert!(registry.quarantine_due(u64::MAX, 0).is_empty());
        assert!(!registry.has_capacity());
    }

    #[test]
    fn confirm_stopped_on_an_unknown_worker_is_an_error() {
        let mut registry = WorkerRegistry::with_workers([worker("w1")], 1);
        assert!(matches!(
            registry.confirm_stopped(&worker("nope")),
            Err(WorkerError::UnknownWorker(_))
        ));
        assert!(matches!(
            registry.mark_unconfirmed_dead_at(&worker("nope"), 0),
            Err(WorkerError::UnknownWorker(_))
        ));
    }
}
