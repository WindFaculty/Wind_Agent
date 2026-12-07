//! Typed errors raised by the workspace engine, and their protocol mapping.

use std::fmt;
use std::path::PathBuf;

use windagent_protocol::v3::{ErrorCode, VersionToken};

/// Error raised by any workspace engine operation.
///
/// Policy decisions are not made here: [`WorkspaceError::OutsideWorkspace`] and
/// [`WorkspaceError::SecretFile`] are surfaced so that the caller can ask the
/// user and retry with an approval.
#[derive(Debug)]
pub enum WorkspaceError {
    InvalidParams(String),
    NotFound(String),
    Conflict {
        path: PathBuf,
        expected: VersionToken,
        actual: VersionToken,
    },
    /// A target is held open by another process (Win32 error 32).
    FileLocked {
        path: PathBuf,
    },
    OutsideWorkspace {
        path: String,
    },
    SecretFile {
        path: String,
    },
    Io {
        op: &'static str,
        path: Option<PathBuf>,
        source: std::io::Error,
    },
    Store(windagent_store::StoreError),
    Platform(windagent_platform::PlatformError),
    InvalidPatch(String),
    RollbackFailed {
        message: String,
        errors: Vec<String>,
    },
    Internal(String),
}

impl WorkspaceError {
    pub fn io(op: &'static str, path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            op,
            path: Some(path.into()),
            source,
        }
    }

    /// Stable protocol error code for this failure.
    #[must_use]
    pub fn error_code(&self) -> ErrorCode {
        match self {
            Self::InvalidParams(_) | Self::InvalidPatch(_) => ErrorCode::InvalidParams,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Conflict {
                path,
                expected,
                actual,
            } => ErrorCode::Conflict {
                path: path.to_string_lossy().replace('\\', "/"),
                expected: expected.clone(),
                actual: actual.clone(),
            },
            Self::FileLocked { path } => ErrorCode::FileLocked {
                path: path.to_string_lossy().replace('\\', "/"),
            },
            Self::OutsideWorkspace { .. } => ErrorCode::PathOutOfScope,
            Self::SecretFile { .. } => ErrorCode::SecretFile,
            Self::Io { .. } | Self::Store(_) | Self::Platform(_) => ErrorCode::Internal,
            Self::RollbackFailed { .. } | Self::Internal(_) => ErrorCode::Internal,
        }
    }
}

impl fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidParams(reason) => write!(formatter, "invalid params: {reason}"),
            Self::NotFound(path) => write!(formatter, "not found: {path}"),
            Self::Conflict { path, .. } => {
                write!(formatter, "conflict on {}", path.display())
            }
            Self::FileLocked { path } => {
                write!(
                    formatter,
                    "file is locked by another process: {}",
                    path.display()
                )
            }
            Self::OutsideWorkspace { path } => {
                write!(formatter, "path is outside the workspace: {path}")
            }
            Self::SecretFile { path } => write!(formatter, "secret file: {path}"),
            Self::Io { op, path, source } => match path {
                Some(path) => write!(formatter, "{op} {} failed: {source}", path.display()),
                None => write!(formatter, "{op} failed: {source}"),
            },
            Self::Store(error) => write!(formatter, "store error: {error}"),
            Self::Platform(error) => write!(formatter, "platform error: {error}"),
            Self::InvalidPatch(reason) => write!(formatter, "invalid patch: {reason}"),
            Self::RollbackFailed { message, errors } => {
                write!(
                    formatter,
                    "{message}; rollback errors: {}",
                    errors.join("; ")
                )
            }
            Self::Internal(reason) => write!(formatter, "internal error: {reason}"),
        }
    }
}

impl std::error::Error for WorkspaceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Store(error) => Some(error),
            Self::Platform(error) => Some(error),
            _ => None,
        }
    }
}

impl From<std::io::Error> for WorkspaceError {
    fn from(error: std::io::Error) -> Self {
        Self::Io {
            op: "i/o",
            path: None,
            source: error,
        }
    }
}

impl From<windagent_store::StoreError> for WorkspaceError {
    fn from(error: windagent_store::StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<windagent_platform::PlatformError> for WorkspaceError {
    fn from(error: windagent_platform::PlatformError) -> Self {
        Self::Platform(error)
    }
}
