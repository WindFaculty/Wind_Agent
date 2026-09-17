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
    /// WA01 B07: the volume cannot accept the write (admission floor or a
    /// filesystem `disk full` failure). The reason is finite and safe.
    #[error("insufficient disk space at {path}: {reason}")]
    InsufficientSpace { path: String, reason: String },
}

impl ArtifactError {
    pub fn io(path: impl std::fmt::Display, error: impl std::fmt::Display) -> Self {
        ArtifactError::Io {
            path: path.to_string(),
            reason: error.to_string(),
        }
    }

    /// Whether this error is the typed out-of-space failure (WA01 B07).
    pub fn is_insufficient_space(&self) -> bool {
        matches!(self, ArtifactError::InsufficientSpace { .. })
    }
}

impl From<wind_platform::filesystem::SpaceError> for ArtifactError {
    fn from(error: wind_platform::filesystem::SpaceError) -> Self {
        let wind_platform::filesystem::SpaceError::Insufficient {
            path,
            required,
            available,
            reserve,
        } = error;
        ArtifactError::InsufficientSpace {
            path,
            reason: format!("need {required} bytes plus {reserve} reserve, {available} available"),
        }
    }
}
