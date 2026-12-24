use std::fmt;

use windagent_db::DbError;
use windagent_types::{RunId, RunState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    NotFound,
    /// The run is in a state that does not allow this.
    Conflict {
        run_id: RunId,
        state: RunState,
    },
    /// Internal settle guard rejection; never a wire code (DES-G5-301).
    ClaimLost {
        run_id: RunId,
    },
    Internal(String),
}

impl From<DbError> for RunError {
    fn from(error: DbError) -> Self {
        Self::Internal(error.to_string())
    }
}

impl fmt::Display for RunError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => formatter.write_str("not found"),
            Self::Conflict { run_id, state } => {
                write!(formatter, "conflict for run {run_id} in state {state:?}")
            }
            Self::ClaimLost { run_id } => write!(formatter, "claim lost for run {run_id}"),
            Self::Internal(message) => write!(formatter, "internal: {message}"),
        }
    }
}

impl std::error::Error for RunError {}
