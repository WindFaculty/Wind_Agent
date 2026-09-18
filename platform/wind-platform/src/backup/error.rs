//! Backup errors.

use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum BackupError {
    #[error("backup has no stores: {0}")]
    Empty(String),
    #[error("invalid backup request: {0}")]
    Invalid(String),
    #[error("backup already exists: {0}")]
    AlreadyExists(String),
    #[error("backup source is missing: {0}")]
    MissingSource(String),
    #[error("backup I/O at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

impl BackupError {
    pub fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }
}
