//! Restore errors.

use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum RestoreError {
    #[error("backup verification failed: {0}")]
    Verification(String),
    #[error("backup integrity check failed; missing={missing:?} mismatched={mismatched:?}")]
    Integrity {
        missing: Vec<String>,
        mismatched: Vec<String>,
    },
    #[error("restore I/O at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

impl RestoreError {
    pub fn io(path: &Path, source: std::io::Error) -> Self {
        Self::Io {
            path: path.display().to_string(),
            source,
        }
    }
}
