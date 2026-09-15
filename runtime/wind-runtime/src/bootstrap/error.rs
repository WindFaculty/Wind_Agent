//! Application errors.

use crate::bootstrap::lifecycle::AppState;
use thiserror::Error;
use wind_adapters::filesystem::ArtifactError;
use wind_kernel::RuntimeError;
use wind_platform::configuration::ConfigError;
use wind_platform::database::StorageError;
use wind_platform::observability::LoggingError;
use wind_session::SessionError;
use wind_workspace::WorkspaceError;

#[derive(Debug, Error)]
pub enum AppError {
    #[error("configuration rejected before startup: {0}")]
    Config(#[from] ConfigError),
    #[error("observability initialization failed: {0}")]
    Logging(#[from] LoggingError),
    #[error("invalid lifecycle transition {from} -> {to}")]
    InvalidLifecycle { from: AppState, to: AppState },
    #[error("dependency validation failed: {0}")]
    Dependency(String),
    #[error("storage failure: {0}")]
    Storage(#[from] StorageError),
    #[error("workspace failure: {0}")]
    Workspace(#[from] WorkspaceError),
    #[error("session failure: {0}")]
    Session(#[from] SessionError),
    #[error("artifact failure: {0}")]
    Artifact(#[from] ArtifactError),
    #[error("agent runtime failure: {0}")]
    Agent(#[from] wind_agent::AgentError),
    #[error("model runtime configuration failure: {0}")]
    Model(String),
    #[error("credential store failure: {0}")]
    Secrets(String),
    #[error("runtime rejected the request: {0}")]
    Rejected(RuntimeError),
    #[error("internal application error: {0}")]
    Internal(String),
}

impl From<RuntimeError> for AppError {
    fn from(error: RuntimeError) -> Self {
        AppError::Rejected(error)
    }
}
