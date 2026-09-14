use thiserror::Error;
use wind_kernel::DomainError;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum SessionError {
    #[error("domain rejection: {0}")]
    Domain(#[from] DomainError),
    #[error("event failure: {0}")]
    Event(String),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}

impl SessionError {
    /// Map a session failure into a storage-layer rollback marker so a writer
    /// transaction can abort and surface the original error.
    pub fn into_storage_error(self) -> StorageError {
        match self {
            SessionError::Storage(storage) => storage,
            SessionError::Domain(domain) => {
                StorageError::CommandRejected(domain.to_runtime("corr_recovery"))
            }
            SessionError::Event(event) => StorageError::Invariant(event),
        }
    }
}
