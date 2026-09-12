//! Durable state model and lifecycle transitions (G00-03, lifecycle-contracts).
//!
//! Session transitions are fully enforced in G02; turn/task/agent states are
//! the durable vocabulary later phases build on. Invalid transitions always map
//! to `INVALID_TRANSITION` — never to a silently corrected state.

use crate::error::DomainError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum $name {
            $($variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            /// Parse a persisted value; unknown values are never guessed.
            pub fn parse(value: &str) -> Option<Self> {
                match value { $($text => Some($name::$variant),)+ _ => None }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                Self::parse(&raw)
                    .ok_or_else(|| serde::de::Error::custom(format!("unknown state: {raw}")))
            }
        }
    };
}

string_enum!(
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

string_enum!(
    /// Whether a session starts fresh or attaches to existing workspace state.
    SessionMode {
        New => "new",
        Existing => "existing",
    }
);

string_enum!(
    /// Turn lifecycle state (lifecycle-contracts §3).
    TurnState {
        Created => "CREATED",
        Running => "RUNNING",
        Completed => "COMPLETED",
        Cancelled => "CANCELLED",
        Failed => "FAILED",
    }
);

impl TurnState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            TurnState::Completed | TurnState::Cancelled | TurnState::Failed
        )
    }

    pub const fn is_nonterminal(self) -> bool {
        matches!(self, TurnState::Created | TurnState::Running)
    }
}

string_enum!(
    /// Execution phase of a running turn.
    TurnPhase {
        WaitingModel => "WAITING_MODEL",
        WaitingTool => "WAITING_TOOL",
        WaitingApproval => "WAITING_APPROVAL",
        Verifying => "VERIFYING",
        Paused => "PAUSED",
        RecoveryHold => "RECOVERY_HOLD",
    }
);

string_enum!(
    /// Durable model request lifecycle (G03 §48).
    ModelRequestState {
        Requested => "REQUESTED",
        Dispatched => "DISPATCHED",
        Streaming => "STREAMING",
        Completed => "COMPLETED",
        Failed => "FAILED",
        Cancelled => "CANCELLED",
        Interrupted => "INTERRUPTED",
    }
);

impl ModelRequestState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            ModelRequestState::Completed
                | ModelRequestState::Failed
                | ModelRequestState::Cancelled
                | ModelRequestState::Interrupted
        )
    }
}

string_enum!(
    /// Agent execution strategy. G03 ships `DIRECT` only; later phases add
    /// PLAN_EXECUTE/REACT/DELEGATE/ADAPTIVE without changing this vocabulary.
    AgentStrategy {
        Direct => "DIRECT",
    }
);

string_enum!(
    /// Task lifecycle state (lifecycle-contracts §4).
    TaskState {
        Pending => "PENDING",
        Queued => "QUEUED",
        Claimed => "CLAIMED",
        Running => "RUNNING",
        Blocked => "BLOCKED",
        Ready => "READY",
        WaitingApproval => "WAITING_APPROVAL",
        WaitingChildren => "WAITING_CHILDREN",
        Verifying => "VERIFYING",
        RetryPending => "RETRY_PENDING",
        Completed => "COMPLETED",
        Failed => "FAILED",
        Cancelled => "CANCELLED",
    }
);

impl TaskState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            TaskState::Completed | TaskState::Failed | TaskState::Cancelled
        )
    }
}

string_enum!(
    /// Durable tool operation lifecycle (G04 §13). `Dispatching` is persisted
    /// *before* any side effect; a crash after that point can only resolve to
    /// `OutcomeUnknown`, never a blind retry.
    ToolOperationState {
        Created => "CREATED",
        Validated => "VALIDATED",
        Authorized => "AUTHORIZED",
        WaitingApproval => "WAITING_APPROVAL",
        Dispatching => "DISPATCHING",
        Dispatched => "DISPATCHED",
        Succeeded => "SUCCEEDED",
        Failed => "FAILED",
        Denied => "DENIED",
        Cancelled => "CANCELLED",
        OutcomeUnknown => "OUTCOME_UNKNOWN",
    }
);

impl ToolOperationState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            ToolOperationState::Succeeded
                | ToolOperationState::Failed
                | ToolOperationState::Denied
                | ToolOperationState::Cancelled
        )
    }

    pub const fn is_nonterminal(self) -> bool {
        !self.is_terminal()
    }

    /// A state that may (or may not) have produced an external side effect.
    pub const fn may_have_side_effect(self) -> bool {
        matches!(
            self,
            ToolOperationState::Dispatching
                | ToolOperationState::Dispatched
                | ToolOperationState::OutcomeUnknown
        )
    }
}

string_enum!(
    /// One dispatch attempt of a tool operation.
    ToolAttemptState {
        Prepared => "PREPARED",
        Dispatching => "DISPATCHING",
        Running => "RUNNING",
        Exited => "EXITED",
        Killed => "KILLED",
        Failed => "FAILED",
        OutcomeUnknown => "OUTCOME_UNKNOWN",
    }
);

string_enum!(
    /// Approval request lifecycle (G04 §9).
    ApprovalState {
        Pending => "PENDING",
        Approved => "APPROVED",
        Denied => "DENIED",
        Expired => "EXPIRED",
        Revoked => "REVOKED",
    }
);

string_enum!(
    /// Deterministic verification lifecycle (G04 §15).
    VerificationState {
        NotStarted => "NOT_STARTED",
        Running => "RUNNING",
        Passed => "PASSED",
        Failed => "FAILED",
        Inconclusive => "INCONCLUSIVE",
    }
);

string_enum!(
    /// Agent actor state (lifecycle-contracts §5).
    AgentState {
        Created => "CREATED",
        Ready => "READY",
        Running => "RUNNING",
        WaitingModel => "WAITING_MODEL",
        WaitingTool => "WAITING_TOOL",
        WaitingApproval => "WAITING_APPROVAL",
        WaitingChild => "WAITING_CHILD",
        WaitingIntelligence => "WAITING_INTELLIGENCE",
        Paused => "PAUSED",
        Recovering => "RECOVERING",
        Completed => "COMPLETED",
        Cancelled => "CANCELLED",
        Failed => "FAILED",
    }
);

impl AgentState {
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            AgentState::Completed | AgentState::Cancelled | AgentState::Failed
        )
    }
}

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

fn invalid_transition(from: SessionState, command: SessionCommand) -> DomainError {
    let reason = if from.is_terminal() {
        format!(
            "SESSION_TERMINAL: {} is terminal and cannot process {}",
            from,
            command.as_str()
        )
    } else {
        format!("invalid transition {from} + {}", command.as_str())
    };
    DomainError::Conflict { reason }
}

/// Evaluate a session lifecycle command against the authoritative state.
///
/// `Fork` is special: it creates a *new* session in `CREATED` and never mutates
/// the source, so it is legal from any existing source state at G02.
pub fn session_transition(
    from: SessionState,
    command: SessionCommand,
) -> Result<SessionTransition, DomainError> {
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
                matches!(error, DomainError::Conflict { .. }),
                "{from} {command:?}"
            );
        }
    }

    #[test]
    fn state_strings_roundtrip() {
        for state in SessionState::ALL {
            assert_eq!(SessionState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(TurnState::parse("RUNNING"), Some(TurnState::Running));
        assert_eq!(TaskState::parse("VERIFYING"), Some(TaskState::Verifying));
        assert_eq!(
            AgentState::parse("RECOVERING"),
            Some(AgentState::Recovering)
        );
        assert_eq!(SessionState::parse("nonsense"), None);
    }
}
