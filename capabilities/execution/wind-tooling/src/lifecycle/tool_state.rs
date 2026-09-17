//! Durable tool operation/attempt lifecycle (moved from `wind-domain::state`
//! at P06). `Dispatching` is persisted *before* any side effect; a crash after
//! that point can only resolve to `OutcomeUnknown`, never a blind retry.

/// Durable tool operation lifecycle (G04 §13).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ToolOperationState {
    Created,
    Validated,
    Authorized,
    WaitingApproval,
    Dispatching,
    Dispatched,
    Succeeded,
    Failed,
    Denied,
    Cancelled,
    OutcomeUnknown,
}

impl ToolOperationState {
    pub const ALL: &'static [ToolOperationState] = &[
        ToolOperationState::Created,
        ToolOperationState::Validated,
        ToolOperationState::Authorized,
        ToolOperationState::WaitingApproval,
        ToolOperationState::Dispatching,
        ToolOperationState::Dispatched,
        ToolOperationState::Succeeded,
        ToolOperationState::Failed,
        ToolOperationState::Denied,
        ToolOperationState::Cancelled,
        ToolOperationState::OutcomeUnknown,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ToolOperationState::Created => "CREATED",
            ToolOperationState::Validated => "VALIDATED",
            ToolOperationState::Authorized => "AUTHORIZED",
            ToolOperationState::WaitingApproval => "WAITING_APPROVAL",
            ToolOperationState::Dispatching => "DISPATCHING",
            ToolOperationState::Dispatched => "DISPATCHED",
            ToolOperationState::Succeeded => "SUCCEEDED",
            ToolOperationState::Failed => "FAILED",
            ToolOperationState::Denied => "DENIED",
            ToolOperationState::Cancelled => "CANCELLED",
            ToolOperationState::OutcomeUnknown => "OUTCOME_UNKNOWN",
        }
    }

    /// Parse a persisted value; unknown values are never guessed.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "CREATED" => Some(Self::Created),
            "VALIDATED" => Some(Self::Validated),
            "AUTHORIZED" => Some(Self::Authorized),
            "WAITING_APPROVAL" => Some(Self::WaitingApproval),
            "DISPATCHING" => Some(Self::Dispatching),
            "DISPATCHED" => Some(Self::Dispatched),
            "SUCCEEDED" => Some(Self::Succeeded),
            "FAILED" => Some(Self::Failed),
            "DENIED" => Some(Self::Denied),
            "CANCELLED" => Some(Self::Cancelled),
            "OUTCOME_UNKNOWN" => Some(Self::OutcomeUnknown),
            _ => None,
        }
    }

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

impl std::fmt::Display for ToolOperationState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for ToolOperationState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ToolOperationState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| serde::de::Error::custom(format!("unknown state: {raw}")))
    }
}

/// One dispatch attempt of a tool operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ToolAttemptState {
    Prepared,
    Dispatching,
    Running,
    Exited,
    Killed,
    Failed,
    OutcomeUnknown,
}

impl ToolAttemptState {
    pub const ALL: &'static [ToolAttemptState] = &[
        ToolAttemptState::Prepared,
        ToolAttemptState::Dispatching,
        ToolAttemptState::Running,
        ToolAttemptState::Exited,
        ToolAttemptState::Killed,
        ToolAttemptState::Failed,
        ToolAttemptState::OutcomeUnknown,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ToolAttemptState::Prepared => "PREPARED",
            ToolAttemptState::Dispatching => "DISPATCHING",
            ToolAttemptState::Running => "RUNNING",
            ToolAttemptState::Exited => "EXITED",
            ToolAttemptState::Killed => "KILLED",
            ToolAttemptState::Failed => "FAILED",
            ToolAttemptState::OutcomeUnknown => "OUTCOME_UNKNOWN",
        }
    }

    /// Parse a persisted value; unknown values are never guessed.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "PREPARED" => Some(Self::Prepared),
            "DISPATCHING" => Some(Self::Dispatching),
            "RUNNING" => Some(Self::Running),
            "EXITED" => Some(Self::Exited),
            "KILLED" => Some(Self::Killed),
            "FAILED" => Some(Self::Failed),
            "OUTCOME_UNKNOWN" => Some(Self::OutcomeUnknown),
            _ => None,
        }
    }
}

impl std::fmt::Display for ToolAttemptState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl serde::Serialize for ToolAttemptState {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for ToolAttemptState {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).ok_or_else(|| serde::de::Error::custom(format!("unknown state: {raw}")))
    }
}

/// Attempt terminal state implied by an operation terminal state.
pub const fn attempt_state_for(operation: ToolOperationState) -> ToolAttemptState {
    match operation {
        ToolOperationState::Succeeded => ToolAttemptState::Exited,
        ToolOperationState::Cancelled => ToolAttemptState::Killed,
        ToolOperationState::OutcomeUnknown => ToolAttemptState::OutcomeUnknown,
        _ => ToolAttemptState::Failed,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_strings_roundtrip() {
        for state in ToolOperationState::ALL {
            assert_eq!(ToolOperationState::parse(state.as_str()), Some(*state));
        }
        for state in ToolAttemptState::ALL {
            assert_eq!(ToolAttemptState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(ToolOperationState::parse("nonsense"), None);
    }

    #[test]
    fn terminal_and_side_effect_classification() {
        assert!(ToolOperationState::Succeeded.is_terminal());
        assert!(ToolOperationState::Denied.is_terminal());
        assert!(!ToolOperationState::OutcomeUnknown.is_terminal());
        assert!(ToolOperationState::OutcomeUnknown.may_have_side_effect());
        assert!(!ToolOperationState::Validated.may_have_side_effect());
    }
}
