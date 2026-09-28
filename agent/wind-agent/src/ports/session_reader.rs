//! Read-only session access. The agent never owns session lifecycle — it only
//! checks the state that gates turn execution.

use wind_kernel::{RuntimeError, SessionId};

wind_kernel::string_enum!(
    /// Agent-facing session gate (P13).
    ///
    /// The agent capability owns this mirror instead of importing the session
    /// crate: the adapter maps the durable session state onto it, so the agent
    /// stays independent of session lifecycle ownership. The dependency runs
    /// one way only — `wind-session` depends on this crate, never the reverse —
    /// so the two variant lists cannot be cross-checked from here; they are
    /// kept identical *by hand* in the adapter
    /// (`wind-adapters/src/agent/mod.rs::session_run_state`).
    ///
    /// Adding a state to `wind_session::SessionState` without adding it here is
    /// a **compile error in the adapter**, because that mapping is an
    /// exhaustive `match`. It is loud, not silent — but it lands in a crate
    /// other than the one that owns the vocabulary. Declaring the variants with
    /// `string_enum!` gives both sides the same `as_str` / `parse` / `ALL` /
    /// serde surface, so a future adapter can map by string instead of
    /// restating the list a third time.
    SessionRunState {
        Created => "CREATED",
        Active => "ACTIVE",
        Paused => "PAUSED",
        Completed => "COMPLETED",
        Cancelled => "CANCELLED",
        Failed => "FAILED",
    }
);

impl SessionRunState {
    /// True only for the one state in which a session may open a turn. Every
    /// other state is a gate, not an error — the caller decides what to do.
    pub const fn is_active(self) -> bool {
        matches!(self, SessionRunState::Active)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// The mirror is maintained by hand in another crate, so the one thing this
    /// crate *can* guarantee is that its own half stays internally consistent
    /// and that an unknown persisted value is rejected rather than guessed.
    #[test]
    fn session_gate_labels_roundtrip() {
        for state in SessionRunState::ALL {
            assert_eq!(SessionRunState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(SessionRunState::parse("SUSPENDED"), None);
        assert_eq!(SessionRunState::parse("active"), None);
    }

    #[test]
    fn only_active_opens_turns() {
        for state in SessionRunState::ALL {
            assert_eq!(
                state.is_active(),
                matches!(state, SessionRunState::Active),
                "{state} disagreed with itself about is_active"
            );
        }
    }
}
