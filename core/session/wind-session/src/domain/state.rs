//! Session lifecycle vocabulary owned by the session capability (P13).
//!
//! Moved from `wind-domain`: session states, modes, commands and the
//! transition function. Transition rules are authority of this capability;
//! persistence only stores the outcome.

wind_kernel::string_enum!(
    /// Session lifecycle state (lifecycle-contracts §2).
    SessionState {
        Created => "CREATED",
        Active => "ACTIVE",
        Paused => "PAUSED",
        Completed => "COMPLETED",
        Cancelled => "CANCELLED",
        Failed => "FAILED",
    }
);

impl SessionState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            SessionState::Completed | SessionState::Cancelled | SessionState::Failed
        )
    }
}

wind_kernel::string_enum!(
    /// Whether a session starts fresh or attaches to existing workspace state.
    SessionMode {
        New => "new",
        Existing => "existing",
    }
);

/// Lifecycle command applied to a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionCommand {
    Start,
    Pause,
    Resume,
    Complete,
    Cancel,
    Fork,
    Archive,
}

impl SessionCommand {
    pub const fn as_str(self) -> &'static str {
        match self {
            SessionCommand::Start => "session.start",
            SessionCommand::Pause => "session.pause",
            SessionCommand::Resume => "session.resume",
            SessionCommand::Complete => "session.complete",
            SessionCommand::Cancel => "session.cancel",
            SessionCommand::Fork => "session.fork",
            SessionCommand::Archive => "session.archive",
        }
    }

    /// Event kind emitted by this command.
    pub const fn event_kind(self) -> &'static str {
        match self {
            SessionCommand::Start => "session.started",
            SessionCommand::Pause => "session.paused",
            SessionCommand::Resume => "session.resumed",
            SessionCommand::Complete => "session.completed",
            SessionCommand::Cancel => "session.cancelled",
            SessionCommand::Fork => "session.forked",
            SessionCommand::Archive => "session.archived",
        }
    }
}

/// Result of a legal transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionTransition {
    /// State after the command (unchanged for archive).
    pub state: SessionState,
    /// Whether the command only stamps `archived_at`.
    pub archived: bool,
}

fn invalid_transition(from: SessionState, command: SessionCommand) -> wind_kernel::DomainError {
    let reason = if from.is_terminal() {
        format!(
            "SESSION_TERMINAL: {} is terminal and cannot process {}",
            from,
            command.as_str()
        )
    } else {
        format!("invalid transition {from} + {}", command.as_str())
    };
    wind_kernel::DomainError::Conflict { reason }
}

/// Evaluate a session lifecycle command against the authoritative state.
///
/// `Fork` is special: it creates a *new* session in `CREATED` and never mutates
/// the source, so it is legal from any existing source state at G02.
pub fn session_transition(
    from: SessionState,
    command: SessionCommand,
) -> Result<SessionTransition, wind_kernel::DomainError> {
    use SessionCommand as Cmd;
    use SessionState as St;
    let (state, archived) = match command {
        Cmd::Start if from == St::Created => (St::Active, false),
        Cmd::Pause if from == St::Active => (St::Paused, false),
        Cmd::Resume if from == St::Paused => (St::Active, false),
        Cmd::Complete if from == St::Active => (St::Completed, false),
        Cmd::Cancel if matches!(from, St::Active | St::Paused) => (St::Cancelled, false),
        Cmd::Fork => (St::Created, false),
        Cmd::Archive if from.is_terminal() || from == St::Paused => (from, true),
        _ => return Err(invalid_transition(from, command)),
    };
    Ok(SessionTransition { state, archived })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn valid_session_transitions() {
        assert_eq!(
            session_transition(SessionState::Created, SessionCommand::Start)
                .unwrap()
                .state,
            SessionState::Active
        );
        assert_eq!(
            session_transition(SessionState::Active, SessionCommand::Pause)
                .unwrap()
                .state,
            SessionState::Paused
        );
        assert_eq!(
            session_transition(SessionState::Paused, SessionCommand::Resume)
                .unwrap()
                .state,
            SessionState::Active
        );
        assert_eq!(
            session_transition(SessionState::Active, SessionCommand::Complete)
                .unwrap()
                .state,
            SessionState::Completed
        );
        assert_eq!(
            session_transition(SessionState::Active, SessionCommand::Cancel)
                .unwrap()
                .state,
            SessionState::Cancelled
        );
        let archived =
            session_transition(SessionState::Completed, SessionCommand::Archive).unwrap();
        assert!(archived.archived);
        assert_eq!(archived.state, SessionState::Completed);
        assert_eq!(
            session_transition(SessionState::Paused, SessionCommand::Archive)
                .unwrap()
                .state,
            SessionState::Paused
        );
        assert_eq!(
            session_transition(SessionState::Active, SessionCommand::Fork)
                .unwrap()
                .state,
            SessionState::Created
        );
    }

    #[test]
    fn invalid_session_transitions_are_rejected() {
        for (from, command) in [
            (SessionState::Active, SessionCommand::Start),
            (SessionState::Created, SessionCommand::Pause),
            (SessionState::Created, SessionCommand::Cancel),
            (SessionState::Completed, SessionCommand::Resume),
            (SessionState::Completed, SessionCommand::Start),
            (SessionState::Cancelled, SessionCommand::Complete),
            (SessionState::Active, SessionCommand::Archive),
            (SessionState::Created, SessionCommand::Archive),
        ] {
            let error = session_transition(from, command).unwrap_err();
            assert!(
                matches!(error, wind_kernel::DomainError::Conflict { .. }),
                "{from} {command:?}"
            );
        }
    }

    #[test]
    fn state_strings_roundtrip() {
        for state in SessionState::ALL {
            assert_eq!(SessionState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(SessionState::parse("nonsense"), None);
    }
}
