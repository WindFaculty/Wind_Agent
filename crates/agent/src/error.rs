//! Session operation errors shared by the session state and its tool contract.

use windagent_protocol::v3::{ErrorCode, TurnId};
use windagent_store::StoreError;
use windagent_workspace::WorkspaceError;

use crate::wire::WireCode as _;

/// Errors raised by session operations.
#[derive(Debug)]
pub enum SessionError {
    Code(ErrorCode),
    Busy(TurnId),
    Store(StoreError),
    Workspace(WorkspaceError),
    Io(std::io::Error),
    Json(serde_json::Error),
    NoTurn,
    TurnNotFound(TurnId),
    Closed,
    Internal(String),
}

impl SessionError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::Code(code) => code.clone(),
            Self::Busy(turn_id) => ErrorCode::WorkspaceBusy {
                turn_id: turn_id.clone(),
            },
            Self::Store(_) | Self::Io(_) | Self::Json(_) | Self::Closed | Self::Internal(_) => {
                ErrorCode::Internal
            }
            Self::Workspace(error) => error.error_code(),
            Self::NoTurn | Self::TurnNotFound(_) => ErrorCode::NotFound,
        }
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(formatter, "{}", code.as_str()),
            Self::Busy(turn_id) => write!(formatter, "session busy with turn {turn_id}"),
            Self::Store(error) => write!(formatter, "store error: {error}"),
            Self::Workspace(error) => write!(formatter, "workspace error: {error}"),
            Self::Io(error) => write!(formatter, "i/o error: {error}"),
            Self::Json(error) => write!(formatter, "json error: {error}"),
            Self::NoTurn => write!(formatter, "no active turn"),
            Self::TurnNotFound(turn_id) => write!(formatter, "unknown turn {turn_id}"),
            Self::Closed => write!(formatter, "session is closed"),
            Self::Internal(reason) => write!(formatter, "session error: {reason}"),
        }
    }
}

impl std::error::Error for SessionError {}
impl From<StoreError> for SessionError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}
impl From<WorkspaceError> for SessionError {
    fn from(error: WorkspaceError) -> Self {
        Self::Workspace(error)
    }
}
impl From<std::io::Error> for SessionError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}
impl From<serde_json::Error> for SessionError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}
