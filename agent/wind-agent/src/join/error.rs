//! Why a join call was refused.
//!
//! Every variant here is a refusal to guess. `NotInPhase` is the guard that
//! keeps the verifier from being bypassed, `UnmetContracts` is the guard that
//! keeps a broken claim out of a pass, and `Fenced` is the record that a
//! generation-stale result never reached the aggregation at all.

use super::spec::SpecError;
use super::step::JoinPhase;
use crate::scheduler::SchedulerError;
use std::fmt;
use wind_kernel::TaskId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinError {
    /// The spec cannot describe a join that would ever finish.
    Spec(SpecError),
    /// The scheduler refused the transition. Carries the scheduler's own reason
    /// rather than inventing a second wording for the same fact.
    Scheduler(SchedulerError),
    /// A result arrived for a task that is not one of this parent's children.
    NotAChild(TaskId),
    /// The scheduler fenced the result: stale generation, dead lease, wrong
    /// incarnation. It never reached the aggregation.
    Fenced { task_id: TaskId, reason: String },
    /// The parent is not where this call requires it to be.
    NotInPhase { want: JoinPhase, got: JoinPhase },
    /// The parent may not be verified as a pass while a required output is
    /// missing. Reported, never coerced.
    UnmetContracts(Vec<String>),
    /// The join is over.
    Finished,
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JoinError::Spec(error) => write!(f, "join spec: {error}"),
            JoinError::Scheduler(error) => write!(f, "scheduler: {error}"),
            JoinError::NotAChild(task) => write!(f, "{task} is not a child of this parent"),
            JoinError::Fenced { task_id, reason } => {
                write!(f, "result for {task_id} was fenced: {reason}")
            }
            JoinError::NotInPhase { want, got } => {
                write!(
                    f,
                    "this call needs the parent in {want:?}, it is in {got:?}"
                )
            }
            JoinError::UnmetContracts(names) => {
                write!(f, "required outputs are missing: {}", names.join(", "))
            }
            JoinError::Finished => write!(f, "this join has already finished"),
        }
    }
}

impl std::error::Error for JoinError {}

impl From<SpecError> for JoinError {
    fn from(error: SpecError) -> Self {
        JoinError::Spec(error)
    }
}

impl From<SchedulerError> for JoinError {
    fn from(error: SchedulerError) -> Self {
        JoinError::Scheduler(error)
    }
}
