//! Read-only session access. The agent never owns session lifecycle — it only
//! checks the state that gates turn execution.

use wind_domain::{RuntimeError, SessionId, SessionState};

/// The agent-facing view of a session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSnapshot {
    pub session_id: SessionId,
    pub state: SessionState,
}

/// Port implemented by the session capability/composition root.
pub trait SessionReader: Send + Sync {
    fn session(&self, session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError>;
}
