//! Resource admission: bounded worker slots and a fair FIFO wait queue (AC06).
//!
//! A task that hits a 429 / quota wall releases its worker slot and moves to
//! `WaitingQuota` with an explicit retry time. The slot is immediately offered
//! to the next queued task, so one waiting task never deadlocks the queue.

use std::collections::{BTreeMap, VecDeque};

use super::error::ScheduleError;

/// Global admission envelope (§5.1): 2-3 active tasks, 3-5 worker slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdmissionLimits {
    pub max_active_tasks: usize,
    pub max_worker_slots: usize,
}

impl AdmissionLimits {
    pub fn new(max_active_tasks: usize, max_worker_slots: usize) -> Self {
        Self {
            max_active_tasks: max_active_tasks.max(1),
            max_worker_slots: max_worker_slots.max(1),
        }
    }

    /// Product default: 3 active tasks / 5 workers machine-wide.
    pub fn standard() -> Self {
        Self::new(3, 5)
    }

    fn capacity(&self) -> usize {
        self.max_active_tasks.min(self.max_worker_slots)
    }
}

/// Admission lifecycle of a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AdmissionState {
    Queued,
    Active,
    WaitingQuota,
    WaitingInteractiveSession,
    Parked,
    Completed,
    Failed,
}

/// A granted worker slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdmissionTicket {
    pub task_id: String,
    pub slot: u32,
}

/// Outcome of an admission transition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AdmissionDecision {
    /// A worker slot was granted.
    Granted(AdmissionTicket),
    /// The task is waiting in the fair queue at `position`.
    Queued { task_id: String, position: usize },
    /// The task is parked with a reason.
    Parked {
        task_id: String,
        state: AdmissionState,
        reason: String,
    },
}

/// Bounded, fair worker-slot admission controller.
pub struct WorkerAdmission {
    limits: AdmissionLimits,
    next_slot: u32,
    active: BTreeMap<String, u32>,
    queue: VecDeque<String>,
    states: BTreeMap<String, AdmissionState>,
    reasons: BTreeMap<String, String>,
    quota_retry: BTreeMap<String, i64>,
}

impl WorkerAdmission {
    pub fn new(limits: AdmissionLimits) -> Self {
        Self {
            limits,
            next_slot: 0,
            active: BTreeMap::new(),
            queue: VecDeque::new(),
            states: BTreeMap::new(),
            reasons: BTreeMap::new(),
            quota_retry: BTreeMap::new(),
        }
    }

    pub fn limits(&self) -> AdmissionLimits {
        self.limits
    }

    pub fn active_count(&self) -> usize {
        self.active.len()
    }

    pub fn queued_len(&self) -> usize {
        self.queue.len()
    }

    pub fn state(&self, task_id: &str) -> Option<AdmissionState> {
        self.states.get(task_id).copied()
    }

    pub fn slot_of(&self, task_id: &str) -> Option<u32> {
        self.active.get(task_id).copied()
    }

    pub fn quota_retry_at(&self, task_id: &str) -> Option<i64> {
        self.quota_retry.get(task_id).copied()
    }

    /// Enqueue a task; grant immediately when capacity remains.
    pub fn submit(&mut self, task_id: impl Into<String>) -> AdmissionDecision {
        let task_id = task_id.into();
        if self.active.len() < self.limits.capacity() {
            return AdmissionDecision::Granted(self.grant(task_id));
        }
        self.queue.push_back(task_id.clone());
        self.states.insert(task_id.clone(), AdmissionState::Queued);
        AdmissionDecision::Queued {
            position: self.queue.len() - 1,
            task_id,
        }
    }

    /// Park a running task because it hit a quota / rate-limit wall.
    pub fn quota_wait(&mut self, task_id: &str, retry_at_ms: i64) -> Vec<AdmissionDecision> {
        self.quota_retry.insert(task_id.to_string(), retry_at_ms);
        self.release(
            task_id,
            AdmissionState::WaitingQuota,
            Some("provider returned 429 / quota exhausted"),
        )
    }

    /// Park a task until an interactive session is available.
    pub fn park_interactive(&mut self, task_id: &str) -> Vec<AdmissionDecision> {
        self.release(
            task_id,
            AdmissionState::WaitingInteractiveSession,
            Some("desktop session is locked"),
        )
    }

    /// Release a slot after successful completion.
    pub fn complete(&mut self, task_id: &str) -> Vec<AdmissionDecision> {
        self.release(task_id, AdmissionState::Completed, None)
    }

    /// Release a slot after a failure.
    pub fn fail(&mut self, task_id: &str) -> Vec<AdmissionDecision> {
        self.release(task_id, AdmissionState::Failed, None)
    }

    fn grant(&mut self, task_id: String) -> AdmissionTicket {
        let slot = self.next_slot;
        self.next_slot += 1;
        self.active.insert(task_id.clone(), slot);
        self.states.insert(task_id.clone(), AdmissionState::Active);
        self.reasons.remove(&task_id);
        AdmissionTicket { task_id, slot }
    }

    fn release(
        &mut self,
        task_id: &str,
        final_state: AdmissionState,
        reason: Option<&str>,
    ) -> Vec<AdmissionDecision> {
        self.active.remove(task_id);
        self.queue.retain(|queued| queued != task_id);
        self.states.insert(task_id.to_string(), final_state);
        match reason {
            Some(reason) => {
                self.reasons.insert(task_id.to_string(), reason.to_string());
            }
            None => {
                self.reasons.remove(task_id);
            }
        }
        self.promote()
    }

    fn promote(&mut self) -> Vec<AdmissionDecision> {
        let mut granted = Vec::new();
        while self.active.len() < self.limits.capacity() {
            let Some(task_id) = self.queue.pop_front() else {
                break;
            };
            granted.push(AdmissionDecision::Granted(self.grant(task_id)));
        }
        granted
    }

    /// Current park reason for a task, if any.
    pub fn reason(&self, task_id: &str) -> Option<&str> {
        self.reasons.get(task_id).map(String::as_str)
    }

    /// Fail closed on an impossible request instead of silently over-admitting.
    pub fn assert_within_limits(&self) -> Result<(), ScheduleError> {
        if self.active.len() > self.limits.max_worker_slots {
            return Err(ScheduleError::Admission(format!(
                "{} active tasks exceed {} worker slots",
                self.active.len(),
                self.limits.max_worker_slots
            )));
        }
        Ok(())
    }
}
