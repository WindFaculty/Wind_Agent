//! Background work as one service: the schedules, the run queue they fill, and
//! the company tier next to them (DES-G5-302..305, ADR-G5-010 D1).

pub mod company_orch;
pub mod eval;
pub mod executor;
mod layer;
pub mod ops;
mod parallel;
#[cfg(test)]
mod tests;
pub mod trigger;

pub use layer::Schedules;

use std::ops::Deref;
use std::sync::Arc;

use windagent_clock::Clock;
use windagent_company::Company;
use windagent_events::Events;
use windagent_run::{RunError, RunQueue};
use windagent_schedule::{Due, ScheduleError, Timetable};
use windagent_types::{ErrorCode, Failure, RunId, RunState};

use crate::ports;
use windagent_host_base::work::WorkStore;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SchedulerError {
    NotFound,
    InvalidParams(String),
    Conflict {
        run_id: String,
        state: RunState,
    },
    /// Internal settle guard rejection; never a wire code (DES-G5-301).
    ClaimLost {
        run_id: String,
    },
    Internal(String),
}

impl From<windagent_host_base::work::StoreError> for SchedulerError {
    fn from(error: windagent_host_base::work::StoreError) -> Self {
        Self::Internal(error.to_string())
    }
}

/// The reason of an internal error stays in the log.
impl From<SchedulerError> for Failure {
    fn from(error: SchedulerError) -> Self {
        match error {
            SchedulerError::NotFound => ErrorCode::NotFound,
            SchedulerError::InvalidParams(_) => ErrorCode::InvalidParams,
            SchedulerError::Conflict { run_id, state } => {
                ErrorCode::RunStateConflict { run_id, state }
            }
            SchedulerError::ClaimLost { .. } | SchedulerError::Internal(_) => ErrorCode::Internal,
        }
        .into()
    }
}

impl From<Failure> for SchedulerError {
    fn from(error: Failure) -> Self {
        Self::Internal(error.to_string())
    }
}

impl From<RunError> for SchedulerError {
    fn from(error: RunError) -> Self {
        match error {
            RunError::NotFound => Self::NotFound,
            RunError::Conflict { run_id, state } => Self::Conflict {
                run_id: run_id.as_str().to_string(),
                state,
            },
            RunError::ClaimLost { run_id } => Self::ClaimLost {
                run_id: run_id.as_str().to_string(),
            },
            RunError::Internal(message) => Self::Internal(message),
        }
    }
}

impl From<ScheduleError> for SchedulerError {
    fn from(error: ScheduleError) -> Self {
        match error {
            ScheduleError::NotFound => Self::NotFound,
            ScheduleError::InvalidParams(message) => Self::InvalidParams(message),
            ScheduleError::Busy { run_id, state } => Self::Conflict {
                run_id: run_id.as_str().to_string(),
                state,
            },
            ScheduleError::Internal(message) => Self::Internal(message),
        }
    }
}

impl std::fmt::Display for SchedulerError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("not found"),
            Self::InvalidParams(message) => write!(formatter, "invalid params: {message}"),
            Self::Conflict { run_id, state } => {
                write!(formatter, "conflict for run {run_id} in state {state:?}")
            }
            Self::ClaimLost { run_id } => write!(formatter, "claim lost for run {run_id}"),
            Self::Internal(message) => write!(formatter, "internal: {message}"),
        }
    }
}

impl std::error::Error for SchedulerError {}

/// What one pass over the queue and the schedules did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Upkeep {
    pub reclaimed: Vec<RunId>,
    pub due: Due,
}

/// Reaches the run queue through `Deref`.
pub struct Scheduler {
    store: Arc<WorkStore>,
    runs: Arc<RunQueue>,
    pub schedules: Arc<Timetable>,
    pub company: Arc<Company>,
}

impl Deref for Scheduler {
    type Target = Arc<RunQueue>;

    fn deref(&self) -> &Arc<RunQueue> {
        &self.runs
    }
}

impl Scheduler {
    /// Opens the queue and settles what a previous host left half done.
    pub fn open(
        store: Arc<WorkStore>,
        clock: Arc<dyn Clock>,
        events: Events,
    ) -> Result<Arc<Self>, SchedulerError> {
        let runs = RunQueue::open(
            Arc::clone(store.runs()),
            Arc::new(ports::run::Gate(Arc::clone(store.schedules()))),
            Arc::clone(&clock),
            events.clone(),
        )?;
        let schedules = Arc::new(Timetable::new(
            Arc::clone(store.schedules()),
            Arc::new(ports::schedule::Queue(Arc::clone(&runs))),
            Arc::clone(&clock),
            events,
        ));
        let company = Company::open(
            Arc::clone(store.company()),
            Arc::new(ports::company::EmployeeRoutines {
                work: Arc::clone(&store),
                timetable: Arc::clone(&schedules),
                runs: Arc::clone(&runs),
                clock: Arc::clone(&clock),
            }),
            clock,
        )?;
        Ok(Arc::new(Self {
            store,
            runs,
            schedules,
            company: Arc::new(company),
        }))
    }

    /// The work database this scheduler runs on.
    pub fn store(&self) -> &Arc<WorkStore> {
        &self.store
    }

    /// Reclaims expired attempts and queues what is due, without claiming
    /// runs. The host's parallel pump arbitrates slots globally between
    /// background runs and orchestration workers (PH10).
    pub fn maintain(&self) -> Result<Upkeep, SchedulerError> {
        Ok(Upkeep {
            reclaimed: self.runs.reclaim_expired()?,
            due: self.schedules.queue_due()?,
        })
    }
}
