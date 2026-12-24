//! Typed errors raised by the workspace engine.

use std::fmt;
use std::path::PathBuf;

use crate::VersionToken;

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
    /// An operating-system call failed.
    Platform(String),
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

/// A path as it is shown outside: forward slashes on every system.
#[must_use]
pub fn slash_path(path: &std::path::Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Error raised while resolving a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// The resolved path is outside the workspace root.
    OutsideWorkspace {
        path: String,
    },
    /// The input is malformed: alternate data stream, device name, ...
    Invalid {
        path: String,
        reason: String,
    },
    NotFound {
        path: String,
    },
    Io {
        path: String,
        message: String,
    },
}

impl fmt::Display for PathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutsideWorkspace { path } => {
                write!(formatter, "path is outside the workspace: {path}")
            }
            Self::Invalid { path, reason } => write!(formatter, "invalid path {path}: {reason}"),
            Self::NotFound { path } => write!(formatter, "not found: {path}"),
            Self::Io { path, message } => write!(formatter, "{path}: {message}"),
        }
    }
}

impl std::error::Error for PathError {}

impl From<PathError> for WorkspaceError {
    fn from(error: PathError) -> Self {
        match error {
            PathError::OutsideWorkspace { path } => Self::OutsideWorkspace { path },
            PathError::Invalid { path, reason } => {
                Self::InvalidParams(format!("invalid path {path}: {reason}"))
            }
            PathError::NotFound { path } => Self::NotFound(path),
            PathError::Io { path, message } => Self::Internal(format!("{path}: {message}")),
        }
    }
}
