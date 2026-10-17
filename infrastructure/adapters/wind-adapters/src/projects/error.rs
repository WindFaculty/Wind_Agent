//! Typed failures for the final-output catalog.

use thiserror::Error;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum ProjectError {
    #[error("output {0} was not found")]
    NotFound(String),
    #[error("invalid project request: {0}")]
    Invalid(String),
    /// The row named a path outside the workspace root. Opening or copying it
    /// is refused rather than trusted: a catalog row must never become a way to
    /// touch arbitrary files.
    #[error("output path is outside the workspace: {0}")]
    OutsideWorkspace(String),
    /// A target the product names but this build does not implement yet
    /// (`transcode`). Distinct from `Invalid`: the request is well-formed.
    #[error("unsupported project operation: {0}")]
    Unsupported(String),
    #[error("output storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("io error at {path}: {reason}")]
    Io { path: String, reason: String },
}

impl ProjectError {
    pub fn io(path: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        ProjectError::Io {
            path: path.to_string(),
            reason: error.to_string(),
        }
    }
}
