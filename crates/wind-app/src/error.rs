//! Application errors.

use crate::lifecycle::AppState;
use thiserror::Error;
use wind_config::ConfigError;
use wind_observability::LoggingError;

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
    #[error("internal application error: {0}")]
    Internal(String),
}
