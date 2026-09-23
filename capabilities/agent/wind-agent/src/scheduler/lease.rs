//! Assignment leases with generation + CAS fencing (WA04.P2.T2).
//!
//! Every dispatch creates a new, strictly increasing generation. A completion
//! must present the current generation; a late result from an expired or
//! superseded lease is fenced and can never overwrite the winner or its
//! artifact references.

use crate::tasks::contract::{AssignmentId, LeaseState};
use crate::workers::WorkerId;
use std::collections::BTreeMap;
use std::fmt;
use wind_kernel::{TaskAttemptId, TaskId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignmentLease {
    pub assignment_id: AssignmentId,
    pub task_id: TaskId,
    pub attempt_id: TaskAttemptId,
    pub generation: u64,
    pub holder: WorkerId,
    pub state: LeaseState,
    pub acquired_at_ms: u64,
    pub expires_at_ms: u64,
}

impl AssignmentLease {
    pub fn is_active_at(&self, now_ms: u64) -> bool {
        self.state == LeaseState::Active && now_ms < self.expires_at_ms
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LeaseError {
    Occupied {
        task: TaskId,
        holder: WorkerId,
    },
    UnknownTask(TaskId),
    StaleGeneration {
        task: TaskId,
        presented: u64,
        current: u64,
    },
    NoActiveLease(TaskId),
}

impl fmt::Display for LeaseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LeaseError::Occupied { task, holder } => {
                write!(f, "task {task} already leased to {holder}")
            }
            LeaseError::UnknownTask(task) => write!(f, "task {task} has no lease"),
            LeaseError::StaleGeneration {
                task,
                presented,
                current,
            } => write!(
                f,
                "task {task} lease generation {presented} is stale (current {current})"
            ),
            LeaseError::NoActiveLease(task) => write!(f, "task {task} has no active lease"),
        }
    }
}

impl std::error::Error for LeaseError {}

/// Per-task lease table. Generations are global and monotonic, so a generation
/// value alone can never be reused across tasks.
#[derive(Debug, Default, Clone)]
pub struct LeaseTable {
    leases: BTreeMap<TaskId, AssignmentLease>,
    next_generation: u64,
}

impl LeaseTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current(&self, task: &TaskId) -> Option<&AssignmentLease> {
        self.leases.get(task)
    }

    /// Acquire (or re-acquire after expiry) a lease. A live lease is never
    /// stolen: the caller must wait for expiry, completion or explicit fencing.
    pub fn acquire(
        &mut self,
        task: &TaskId,
        attempt_id: TaskAttemptId,
        holder: WorkerId,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<AssignmentLease, LeaseError> {
        if let Some(existing) = self.leases.get(task) {
            if existing.is_active_at(now_ms) {
                return Err(LeaseError::Occupied {
                    task: task.clone(),
                    holder: existing.holder.clone(),
                });
            }
        }
        self.next_generation += 1;
        let lease = AssignmentLease {
            assignment_id: AssignmentId::new(format!("asn_{}", self.next_generation)),
            task_id: task.clone(),
            attempt_id,
            generation: self.next_generation,
            holder,
            state: LeaseState::Active,
            acquired_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        };
        self.leases.insert(task.clone(), lease.clone());
        Ok(lease)
    }

    pub fn renew(
        &mut self,
        task: &TaskId,
        generation: u64,
        now_ms: u64,
        ttl_ms: u64,
    ) -> Result<(), LeaseError> {
        let lease = self
            .leases
            .get_mut(task)
            .ok_or_else(|| LeaseError::UnknownTask(task.clone()))?;
        if lease.generation != generation || lease.state != LeaseState::Active {
            return Err(LeaseError::StaleGeneration {
                task: task.clone(),
                presented: generation,
                current: lease.generation,
            });
        }
        lease.expires_at_ms = now_ms.saturating_add(ttl_ms);
        Ok(())
    }

    /// Expire every lease whose TTL passed; returns the affected tasks.
    pub fn expire_due(&mut self, now_ms: u64) -> Vec<TaskId> {
        let mut expired = Vec::new();
        for lease in self.leases.values_mut() {
            if lease.state == LeaseState::Active && now_ms >= lease.expires_at_ms {
                lease.state = LeaseState::Expired;
                expired.push(lease.task_id.clone());
            }
        }
        expired
    }

    /// Compare-and-swap completion. Only the current, unexpired generation
    /// succeeds; anything else is fenced without touching the winner.
    pub fn complete(
        &mut self,
        task: &TaskId,
        generation: u64,
        now_ms: u64,
    ) -> Result<AssignmentLease, LeaseError> {
        let lease = self
            .leases
            .get_mut(task)
            .ok_or_else(|| LeaseError::UnknownTask(task.clone()))?;
        if lease.generation != generation {
            return Err(LeaseError::StaleGeneration {
                task: task.clone(),
                presented: generation,
                current: lease.generation,
            });
        }
        if lease.state != LeaseState::Active || now_ms >= lease.expires_at_ms {
            lease.state = LeaseState::Fenced;
            return Err(LeaseError::NoActiveLease(task.clone()));
        }
        lease.state = LeaseState::Released;
        Ok(lease.clone())
    }

    /// Explicitly fence a live lease (e.g. operator replacement); the next
    /// acquisition gets a new generation.
    pub fn fence(&mut self, task: &TaskId) -> Result<AssignmentLease, LeaseError> {
        let lease = self
            .leases
            .get_mut(task)
            .ok_or_else(|| LeaseError::UnknownTask(task.clone()))?;
        lease.state = LeaseState::Fenced;
        Ok(lease.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str) -> TaskId {
        TaskId::new(id).unwrap()
    }

    fn attempt(id: &str) -> TaskAttemptId {
        TaskAttemptId::new(id).unwrap()
    }

    #[test]
    fn late_result_after_expiry_is_fenced_and_winner_survives() {
        let mut table = LeaseTable::new();
        let tsk = task("tsk_1");
        let first = table
            .acquire(&tsk, attempt("tatt_1"), WorkerId::new("w1"), 0, 100)
            .unwrap();
        // The lease expires and a replacement worker wins with a new generation.
        assert_eq!(table.expire_due(150), vec![tsk.clone()]);
        let winner = table
            .acquire(&tsk, attempt("tatt_2"), WorkerId::new("w2"), 150, 100)
            .unwrap();
        assert!(winner.generation > first.generation);

        let error = table.complete(&tsk, first.generation, 160).unwrap_err();
        assert!(matches!(error, LeaseError::StaleGeneration { .. }));
        assert_eq!(table.current(&tsk).unwrap().holder, WorkerId::new("w2"));
        assert!(table.complete(&tsk, winner.generation, 160).is_ok());
    }

    #[test]
    fn completion_after_expiry_without_replacement_is_refused() {
        let mut table = LeaseTable::new();
        let tsk = task("tsk_1");
        let lease = table
            .acquire(&tsk, attempt("tatt_1"), WorkerId::new("w1"), 0, 100)
            .unwrap();
        let error = table.complete(&tsk, lease.generation, 200).unwrap_err();
        assert!(matches!(error, LeaseError::NoActiveLease(_)));
        assert_eq!(table.current(&tsk).unwrap().state, LeaseState::Fenced);
    }

    #[test]
    fn a_live_lease_cannot_be_stolen() {
        let mut table = LeaseTable::new();
        let tsk = task("tsk_1");
        table
            .acquire(&tsk, attempt("tatt_1"), WorkerId::new("w1"), 0, 100)
            .unwrap();
        let error = table
            .acquire(&tsk, attempt("tatt_2"), WorkerId::new("w2"), 50, 100)
            .unwrap_err();
        assert!(matches!(error, LeaseError::Occupied { .. }));
    }
}
