use thiserror::Error;
use wind_contracts::ContractError;
use wind_domain::RuntimeError;
use wind_storage::StorageError;

#[derive(Debug, Error)]
pub enum CommandError {
    #[error("invalid command: {0}")]
    Contract(#[from] ContractError),
    #[error("command scope could not be resolved: {0}")]
    Scope(String),
    #[error("command rejected: {0}")]
    Rejected(RuntimeError),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
}

impl From<RuntimeError> for CommandError {
    fn from(error: RuntimeError) -> Self {
        CommandError::Rejected(error)
    }
}
