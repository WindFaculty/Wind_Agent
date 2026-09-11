use thiserror::Error;
use wind_domain::DomainError;
use wind_event_runtime::EventRuntimeError;
use wind_storage::StorageError;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("domain rejection: {0}")]
    Domain(#[from] DomainError),
    #[error("event failure: {0}")]
    Event(#[from] EventRuntimeError),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}
