//! Approval errors.

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ApprovalError {
    #[error("approval not found: {0}")]
    NotFound(String),
    #[error("approval is not in state {expected}: {actual}")]
    WrongState { expected: String, actual: String },
    #[error("approval expired at {expired_at}")]
    Expired { expired_at: String },
    #[error("approval does not match the operation: {0}")]
    Mismatch(String),
    #[error("approval was already consumed")]
    AlreadyConsumed,
    #[error("approval decision was denied")]
    Denied,
    #[error("approval conflict: {0}")]
    Conflict(String),
    #[error(transparent)]
    Storage(#[from] wind_platform::database::StorageError),
}
