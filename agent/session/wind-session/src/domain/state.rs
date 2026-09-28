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

// `SessionState::Failed` is a RESERVED value, not a missing implementation.
// It is read (persisted rows, `session.failed` in `history/projection.rs`) and
// treated as terminal, but no `SessionCommand` produces it: a session only ends
// as `COMPLETED` or `CANCELLED`. It exists so a future `session.fail` command
// has a wire value to target without changing the persisted vocabulary. Do not
// read `FAILED` as "this session failed today" — nothing in the codebase can
// write it yet. `no_command_produces_failed_state` (below) pins that.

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

/// Evaluate an IN-PLACE session lifecycle command against the authoritative
/// state.
///
/// # `Fork` is deliberately not accepted
///
/// Forking mints a *new* `SessionId` and inserts a *new* `CREATED` row; the
/// source row is never written. There is therefore no `(from -> to)` pair to
/// return, and this function has no way to name the new session. Returning
/// `(Created, false)` here would invite a caller to write `CREATED` over the
/// source row — which is exactly what `apply_command` used to do, overwriting an
/// `ACTIVE` session with a bogus `CREATED` and emitting an empty `session.forked`
/// event on the source's stream.
///
/// Forking goes through [`crate::lifecycle::SessionService::fork_session`],
/// which loads the source, checks ownership and inserts the child row.
/// `apply_command` rejects it before reading anything.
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
        Cmd::Fork => return Err(fork_is_not_an_in_place_transition()),
        Cmd::Archive if from.is_terminal() || from == St::Paused => (from, true),
        _ => return Err(invalid_transition(from, command)),
    };
    Ok(SessionTransition { state, archived })
}

/// The rejection every in-place entry point must return for `Fork`.
///
/// Kept in the domain module so `session_transition` and `apply_command` cannot
/// drift into disagreeing about why a fork was refused.
pub fn fork_is_not_an_in_place_transition() -> wind_kernel::DomainError {
    wind_kernel::DomainError::Conflict {
        reason: "SESSION_FORK_NOT_IN_PLACE: fork creates a new session and must go through \
                  SessionService::fork_session, not an in-place lifecycle command"
            .to_string(),
    }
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
    }

    /// `Fork` must never resolve to an in-place state: returning `Created` here
    /// is what let `apply_command` write `CREATED` over a live source session.
    #[test]
    fn fork_is_rejected_as_an_in_place_transition() {
        for from in SessionState::ALL {
            let error = session_transition(*from, SessionCommand::Fork).unwrap_err();
            let wind_kernel::DomainError::Conflict { reason } = error else {
                panic!("{from} + Fork must be a Conflict");
            };
            assert!(
                reason.starts_with("SESSION_FORK_NOT_IN_PLACE"),
                "{from} + Fork: {reason}"
            );
        }
    }

    /// `SessionState::Failed` is reserved: nothing may produce it yet, so a
    /// future `session.fail` command has to be a conscious addition rather than
    /// an accident. If this test starts failing, a Fail command landed — update
    /// the `SessionState::Failed` note at the same time.
    ///
    /// Illegal pairs are skipped (they return `Err`, which is also not
    /// "producing FAILED"), and `Archive` is skipped because it is
    /// state-preserving and legitimately carries `FAILED` through unchanged.
    #[test]
    fn no_command_produces_failed_state() {
        for from in SessionState::ALL {
            for command in [
                SessionCommand::Start,
                SessionCommand::Pause,
                SessionCommand::Resume,
                SessionCommand::Complete,
                SessionCommand::Cancel,
                SessionCommand::Archive,
            ] {
                let Ok(transition) = session_transition(*from, command) else {
                    continue;
                };
                if *from == SessionState::Failed {
                    continue;
                }
                assert_ne!(
                    transition.state,
                    SessionState::Failed,
                    "{from} + {} must not produce FAILED",
                    command.as_str()
                );
            }
        }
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
