use thiserror::Error;
use wind_platform::database::StorageError;

#[derive(Debug, Error)]
pub enum ArtifactError {
    #[error("artifact {0} was not found")]
    NotFound(String),
    #[error("artifact integrity error: {0}")]
    Integrity(String),
    #[error("artifact storage error: {0}")]
    Storage(#[from] StorageError),
    #[error("io error at {path}: {reason}")]
    Io { path: String, reason: String },
}

impl ArtifactError {
    pub fn io(path: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        ArtifactError::Io {
            path: path.to_string(),
            reason: error.to_string(),
        }
    }
}
