use thiserror::Error;
use wind_storage::StorageError;

#[derive(Debug, Error)]
pub enum EventRuntimeError {
    #[error("invalid event: {0}")]
    InvalidEvent(String),
    #[error("session {0} has no events")]
    EmptySession(String),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}
