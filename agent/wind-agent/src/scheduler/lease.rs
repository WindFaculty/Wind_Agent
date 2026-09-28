//! Assignment leases with generation + CAS fencing (WA04.P2.T2).
//!
//! Every dispatch creates a new, strictly increasing generation. A completion
//! must present the current generation; a late result from an expired or
//! superseded lease is fenced and can never overwrite the winner or its
//! artifact references.
//!
//! Two independent tokens, following the split in Kafka KIP-932:
//!
//! | token | scope | answers |
//! |---|---|---|
//! | `generation` | one attempt of one task | is this the newest attempt? |
//! | `scheduler_epoch` | one scheduler incarnation | is this result from *this* process lifetime? |
//!
//! A generation alone is not enough: `next_generation` starts at 0 in every
//! fresh `LeaseTable`, so a restarted scheduler re-issues 1, 2, 3… for tasks a
//! previous incarnation already used and a slow zombie from before the restart
//! would present an accepted generation. The epoch is what says no, and it is
//! monotonic across incarnations.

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
    /// Incarnation token of the scheduler that issued this lease. Kept apart
    /// from `generation` on purpose: the generation orders attempts inside one
    /// incarnation, the epoch orders incarnations.
    pub scheduler_epoch: u64,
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
    /// The result was issued under an earlier scheduler incarnation, so its
    /// generation can be re-issued by a restarted table and proves nothing.
    StaleSchedulerEpoch {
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
            LeaseError::StaleSchedulerEpoch {
                task,
                presented,
                current,
            } => write!(
                f,
                "task {task} result carries scheduler epoch {presented} from a \
                 previous incarnation (current {current})"
            ),
            LeaseError::NoActiveLease(task) => write!(f, "task {task} has no active lease"),
        }
    }
}

impl std::error::Error for LeaseError {}

/// Per-task lease table. Generations are global and monotonic, so a generation
/// value alone can never be reused across tasks. `scheduler_epoch` is supplied
/// by the caller: a durable store reads the last epoch back and passes
/// `last + 1` for a new incarnation, so generations can restart at 1 without
/// letting a pre-restart result back in.
#[derive(Debug, Default, Clone)]
pub struct LeaseTable {
    leases: BTreeMap<TaskId, AssignmentLease>,
    next_generation: u64,
    scheduler_epoch: u64,
}

impl LeaseTable {
    pub fn new() -> Self {
        Self::default()
    }

    /// A table for a new scheduler incarnation.
    pub fn with_scheduler_epoch(scheduler_epoch: u64) -> Self {
        Self {
            scheduler_epoch,
            ..Self::default()
        }
    }

    /// The incarnation token stamped on every lease this table issues.
    pub fn scheduler_epoch(&self) -> u64 {
        self.scheduler_epoch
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
            scheduler_epoch: self.scheduler_epoch,
            holder,
            state: LeaseState::Active,
            acquired_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms),
        };
        self.leases.insert(task.clone(), lease.clone());
        Ok(lease)
    }

    /// Extend a lease from the scheduler's own clock.
    ///
    /// `observed_at_ms` is the moment the *scheduler* observed the worker's
    /// heartbeat, never a timestamp the worker reported about itself. The
    /// Kubernetes contract is explicit about this: `isLeaseValid` measures
    /// validity from the local clock at observation time and `setObservedRecord`
    /// never does arithmetic on the record's own `renewTime`, because a fast
    /// worker clock would fence a healthy worker and a slow one would hold a
    /// lease that already expired everywhere else.
    ///
    /// The generation CAS stays: that is a real ordering check and is
    /// independent of any clock. The new deadline is monotonic — a renewal can
    /// never move `expires_at_ms` backwards, so a slow or rewound clock cannot
    /// shorten a lease the scheduler already granted.
    pub fn renew(
        &mut self,
        task: &TaskId,
        generation: u64,
        observed_at_ms: u64,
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
        lease.expires_at_ms = observed_at_ms
            .saturating_add(ttl_ms)
            .max(lease.expires_at_ms);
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

    /// Compare-and-swap completion for a result that was issued under
    /// `scheduler_epoch`.
    ///
    /// The epoch is checked before the generation because a result from a
    /// previous incarnation proves nothing about the current one: the
    /// generation counter restarts, so `1` is a perfectly good generation
    /// there. Rejecting it must not consume the current lease, so the error
    /// returns before any state changes.
    ///
    /// Only a *lower* presented epoch is refused. A higher one cannot be
    /// produced by this table — every lease it issues is stamped from
    /// [`LeaseTable::scheduler_epoch`] — so it is a caller that invented the
    /// number, and the generation CAS below still has to pass.
    pub fn complete_from(
        &mut self,
        task: &TaskId,
        generation: u64,
        scheduler_epoch: u64,
        now_ms: u64,
    ) -> Result<AssignmentLease, LeaseError> {
        let lease = self
            .leases
            .get_mut(task)
            .ok_or_else(|| LeaseError::UnknownTask(task.clone()))?;
        if scheduler_epoch < lease.scheduler_epoch {
            return Err(LeaseError::StaleSchedulerEpoch {
                task: task.clone(),
                presented: scheduler_epoch,
                current: lease.scheduler_epoch,
            });
        }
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

    /// Completion for a result that came back through this process, i.e. one
    /// carrying [`LeaseTable::scheduler_epoch`]. A caller that received a
    /// [`AssignmentLease`] must use [`LeaseTable::complete_from`] with the
    /// epoch the lease carries.
    pub fn complete(
        &mut self,
        task: &TaskId,
        generation: u64,
        now_ms: u64,
    ) -> Result<AssignmentLease, LeaseError> {
        self.complete_from(task, generation, self.scheduler_epoch, now_ms)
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

    #[test]
    fn a_renewal_never_moves_the_expiry_backwards() {
        let mut table = LeaseTable::new();
        let tsk = task("tsk_1");
        let lease = table
            .acquire(&tsk, attempt("tatt_1"), WorkerId::new("w1"), 1_000, 100)
            .unwrap();
        assert_eq!(lease.expires_at_ms, 1_100);

        // An observation from a rewound clock must not shorten a lease the
        // scheduler already granted, or the worker fences itself.
        table.renew(&tsk, lease.generation, 0, 100).unwrap();
        assert_eq!(table.current(&tsk).unwrap().expires_at_ms, 1_100);

        table.renew(&tsk, lease.generation, 1_050, 100).unwrap();
        assert_eq!(table.current(&tsk).unwrap().expires_at_ms, 1_150);

        // The generation CAS is a real ordering check and stays.
        let error = table
            .renew(&tsk, lease.generation - 1, 1_200, 100)
            .unwrap_err();
        assert!(matches!(error, LeaseError::StaleGeneration { .. }));
    }

    #[test]
    fn a_result_from_a_previous_incarnation_is_rejected() {
        let mut table = LeaseTable::with_scheduler_epoch(7);
        let tsk = task("tsk_1");
        let lease = table
            .acquire(&tsk, attempt("tatt_1"), WorkerId::new("w1"), 0, 100)
            .unwrap();
        assert_eq!(lease.scheduler_epoch, 7);

        // A restarted table restarts generations, so the epoch is the only
        // thing that can refuse a pre-restart result.
        let error = table
            .complete_from(&tsk, lease.generation, 6, 10)
            .unwrap_err();
        assert!(matches!(
            error,
            LeaseError::StaleSchedulerEpoch {
                presented: 6,
                current: 7,
                ..
            }
        ));
        assert_eq!(
            table.current(&tsk).unwrap().state,
            LeaseState::Active,
            "refusing an old incarnation must not consume the current lease"
        );

        assert!(table.complete_from(&tsk, lease.generation, 7, 10).is_ok());
    }

    #[test]
    fn every_lease_error_renders_a_reason() {
        let errors = [
            LeaseError::Occupied {
                task: task("tsk_1"),
                holder: WorkerId::new("w1"),
            },
            LeaseError::UnknownTask(task("tsk_1")),
            LeaseError::StaleGeneration {
                task: task("tsk_1"),
                presented: 1,
                current: 2,
            },
            LeaseError::StaleSchedulerEpoch {
                task: task("tsk_1"),
                presented: 1,
                current: 2,
            },
            LeaseError::NoActiveLease(task("tsk_1")),
        ];
        assert_eq!(
            errors.len(),
            5,
            "a new variant must be listed here before it can be reviewed"
        );
        for error in errors {
            let rendered = error.to_string();
            assert!(!rendered.is_empty(), "{error:?} renders nothing");
            assert!(
                rendered.contains("tsk_1"),
                "{error:?} loses the task it is about: {rendered}"
            );
        }
    }
}
