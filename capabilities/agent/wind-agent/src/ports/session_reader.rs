//! Read-only session access. The agent never owns session lifecycle — it only
//! checks the state that gates turn execution.

use wind_kernel::{RuntimeError, SessionId};

/// Agent-facing session gate (P13).
///
/// The agent capability owns this mirror instead of importing the session
/// crate: the adapter maps the durable session state onto it, so the agent
/// stays independent of session lifecycle ownership.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionRunState {
    Created,
    Active,
    Paused,
    Completed,
    Cancelled,
    Failed,
}

impl SessionRunState {
    pub const fn is_active(self) -> bool {
        matches!(self, SessionRunState::Active)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            SessionRunState::Created => "CREATED",
            SessionRunState::Active => "ACTIVE",
            SessionRunState::Paused => "PAUSED",
            SessionRunState::Completed => "COMPLETED",
            SessionRunState::Cancelled => "CANCELLED",
            SessionRunState::Failed => "FAILED",
        }
    }
}

impl std::fmt::Display for SessionRunState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// The agent-facing view of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub session_id: SessionId,
    pub state: SessionRunState,
}

/// Port implemented by the session capability/composition root.
pub trait SessionReader: Send + Sync {
    fn session(&self, session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError>;
}
