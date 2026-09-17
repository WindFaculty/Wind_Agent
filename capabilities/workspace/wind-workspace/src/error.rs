use thiserror::Error;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("workspace root is invalid: {0}")]
    InvalidRoot(String),
    #[error("workspace identity conflict: {0}")]
    Conflict(String),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}
