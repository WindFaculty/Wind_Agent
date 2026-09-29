use std::fmt;

use wind_agent::{DagError, WorkerRole};
use wind_kernel::TaskId;
use wind_platform::database::StorageError;

/// Every way this milestone refuses to do something.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegationError {
    /// The per-call node cap. A hard error naming the count, by design.
    NodeBudgetExceeded { requested: usize, max: usize },
    /// The per-parent lifetime cap, counted from durable `task_specs` rows.
    ChildrenBudgetExceeded {
        parent: TaskId,
        spawned: u32,
        max: u32,
    },
    /// A child that asked for a zero reservation.
    ZeroReservation { task: TaskId },
    /// The role cannot spawn, or the parent never granted it the capability.
    SpawnDenied {
        task: TaskId,
        role: WorkerRole,
        reason: String,
    },
    DepthExceeded { task: TaskId, depth: u32, max: u32 },
    /// Startup recovery was asked for while this runtime still has live workers.
    /// Recovery releases every lease and requeues every task, so it would fence
    /// healthy workers; the correct behaviour is to say so.
    WorkersLive { tasks: Vec<TaskId> },
    /// The parent-side join refused the state it was handed. Carried as text
    /// because `JoinError` already renders it and each of its variants has
    /// exactly one reason to exist; wrapping it would only re-export the type.
    Join(String),
    /// The budget ledger refused. Never swallowed: a reservation that could not
    /// be taken and a child that was created anyway is a spend nobody accounts
    /// for.
    Budget(String),
    /// The plan is not a graph. Every error the validator found, not the first.
    Dag(Vec<DagError>),
    Config(wind_agent::scheduler::ConfigError),
    Storage(String),
}

impl fmt::Display for DelegationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DelegationError::NodeBudgetExceeded { requested, max } => write!(
                f,
                "a delegation call may hold at most {max} task nodes; {requested} were \
                 submitted and none were run"
            ),
            DelegationError::ChildrenBudgetExceeded {
                parent,
                spawned,
                max,
            } => write!(
                f,
                "parent {parent} already has {spawned} durable children, at the cap of \
                 {max}; the child was not created"
            ),
            DelegationError::ZeroReservation { task } => write!(
                f,
                "sub-agent {task} asked to run on a zero reservation; a parent that \
                 reserves nothing cannot bound a spawn loop"
            ),
            DelegationError::SpawnDenied { task, role, reason } => {
                write!(f, "{role} may not spawn from {task}: {reason}")
            }
            DelegationError::DepthExceeded { task, depth, max } => {
                write!(f, "sub-agent {task} would sit at depth {depth}, past the cap {max}")
            }
            DelegationError::WorkersLive { tasks } => write!(
                f,
                "startup recovery requeues every leased task, so it is refused while {} \
                 worker(s) of this runtime are live: {}",
                tasks.len(),
                tasks
                    .iter()
                    .map(TaskId::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            DelegationError::Join(reason) => write!(f, "the parent join refused: {reason}"),
            DelegationError::Budget(reason) => {
                write!(f, "the budget ledger refused the reservation: {reason}")
            }
            DelegationError::Dag(errors) => {
                write!(f, "the delegation plan is not a valid graph: {errors:?}")
            }
            DelegationError::Config(error) => {
                write!(f, "scheduler configuration refused: {error}")
            }
            DelegationError::Storage(reason) => write!(f, "durable delegation state: {reason}"),
        }
    }
}

impl std::error::Error for DelegationError {}

impl From<StorageError> for DelegationError {
    fn from(error: StorageError) -> Self {
        DelegationError::Storage(error.to_string())
    }
}

impl From<wind_agent::SchedulerError> for DelegationError {
    fn from(error: wind_agent::SchedulerError) -> Self {
        DelegationError::Storage(error.to_string())
    }
}
