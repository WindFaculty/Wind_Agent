//! Typed failures for the global asset library.

use thiserror::Error;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum AssetError {
    #[error("asset {0} was not found")]
    NotFound(String),
    #[error("invalid asset request: {0}")]
    Invalid(String),
    #[error("asset storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("io error at {path}: {reason}")]
    Io { path: String, reason: String },
}

impl AssetError {
    pub fn io(path: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        AssetError::Io {
            path: path.to_string(),
            reason: error.to_string(),
        }
    }
}
