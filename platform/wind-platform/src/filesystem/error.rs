//! Filesystem operation errors.
//!
//! The variants mirror the capability-facing path error vocabulary one-to-one
//! so adapters can map them without losing the original failure kind or
//! message. This crate never depends on a capability error type.

use thiserror::Error;

/// Failure of a handle-relative or atomic filesystem operation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FileOperationError {
    #[error("path must not be empty")]
    Empty,
    #[error("absolute/rooted paths are not allowed: {0:?}")]
    AbsoluteOrRooted(String),
    #[error("device paths are not allowed: {0:?}")]
    DevicePath(String),
    #[error("parent traversal is not allowed: {0:?}")]
    ParentTraversal(String),
    #[error("path escapes the workspace scope: {0}")]
    OutsideScope(String),
    #[error("path does not exist: {0}")]
    NotFound(String),
    #[error("path is not a regular file: {0}")]
    NotAFile(String),
    #[error("{0}")]
    Io(String),
}
