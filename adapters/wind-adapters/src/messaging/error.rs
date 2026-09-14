//! Durable event persistence errors (P13).

use thiserror::Error;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum EventRuntimeError {
    #[error("invalid event: {0}")]
    InvalidEvent(String),
    #[error("session {0} has no events")]
    EmptySession(String),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}

/// Command dispatch errors (moved from `wind-command-runtime` at P13).
#[derive(Debug, Error)]
pub enum CommandError {
    #[error("invalid command: {0}")]
    Contract(#[from] wind_protocol::ContractError),
    #[error("command scope could not be resolved: {0}")]
    Scope(String),
    #[error("command rejected: {0}")]
    Rejected(wind_kernel::RuntimeError),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}

impl From<wind_kernel::RuntimeError> for CommandError {
    fn from(error: wind_kernel::RuntimeError) -> Self {
        CommandError::Rejected(error)
    }
}
