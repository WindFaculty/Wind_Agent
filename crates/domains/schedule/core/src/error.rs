use std::fmt;

use windagent_db::DbError;
use windagent_types::{RunId, RunState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    NotFound,
    InvalidParams(String),
    /// The schedule still has a run that has not ended.
    Busy {
        run_id: RunId,
        state: RunState,
    },
    Internal(String),
}

impl From<DbError> for ScheduleError {
    fn from(error: DbError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("not found"),
            Self::InvalidParams(message) => write!(formatter, "invalid params: {message}"),
            Self::Busy { run_id, state } => {
                write!(formatter, "run {run_id} is still in state {state:?}")
            }
            Self::Internal(message) => write!(formatter, "internal: {message}"),
        }
    }
}

impl std::error::Error for ScheduleError {}
