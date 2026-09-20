//! Typed errors for the durable scheduler and long-task recovery (WP08).
//!
//! Every failure is named so a caller never has to guess whether a schedule was
//! rejected, an occurrence could not be persisted, a checkpoint write failed or
//! a workflow step aborted: those are different recovery decisions.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ScheduleError {
    #[error("invalid schedule id: {0:?}")]
    InvalidId(String),

    #[error("schedule {0:?} does not exist")]
    NotFound(String),

    #[error("invalid trigger specification: {0}")]
    InvalidTrigger(String),

    #[error("schedule ledger error: {0}")]
    Ledger(String),

    #[error("checkpoint error: {0}")]
    Checkpoint(String),

    #[error("admission error: {0}")]
    Admission(String),

    #[error("budget ceiling for {schedule_id:?} would be exceeded: {detail}")]
    BudgetExceeded { schedule_id: String, detail: String },

    #[error("io error at {path}: {reason}")]
    Io { path: String, reason: String },

    #[error("json error: {0}")]
    Json(String),
}

impl ScheduleError {
    pub fn io(path: impl AsRef<std::path::Path>, error: std::io::Error) -> Self {
        Self::Io {
            path: path.as_ref().to_string_lossy().to_string(),
            reason: error.to_string(),
        }
    }
}
