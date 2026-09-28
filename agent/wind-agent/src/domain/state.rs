//! Durable state vocabulary of the turn path (P13).
//!
//! Moved from `wind-domain`: turn lifecycle state, execution phase and the
//! deterministic-verification state. The transition *rules* stay in
//! [`super::turn_state`]; this module only owns the persisted representation
//! (uppercase strings, total parsing, serde).
//!
//! The other half of the lifecycle vocabulary — `TaskState`, `AgentStrategy`
//! and `AgentState`, which describe delegated work — is in
//! [`super::delegation_state`]. Both are re-exported here, so
//! `domain::state::TaskState` still resolves.

pub use super::delegation_state::{AgentState, AgentStrategy, TaskState};

wind_kernel::string_enum!(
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

wind_kernel::string_enum!(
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

wind_kernel::string_enum!(
    /// Deterministic verification lifecycle (G04 §15).
    VerificationState {
        NotStarted => "NOT_STARTED",
        Running => "RUNNING",
        Passed => "PASSED",
        Failed => "FAILED",
        Inconclusive => "INCONCLUSIVE",
    }
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turn_state_terminal_classification() {
        assert!(TurnState::Completed.is_terminal());
        assert!(TurnState::Cancelled.is_terminal());
        assert!(TurnState::Failed.is_terminal());
        assert!(TurnState::Created.is_nonterminal());
        assert!(TurnState::Running.is_nonterminal());
    }

    #[test]
    fn turn_states_roundtrip() {
        for state in TurnState::ALL {
            assert_eq!(TurnState::parse(state.as_str()), Some(*state));
        }
        for phase in TurnPhase::ALL {
            assert_eq!(TurnPhase::parse(phase.as_str()), Some(*phase));
        }
        for state in VerificationState::ALL {
            assert_eq!(VerificationState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(TurnState::parse("RUNNING"), Some(TurnState::Running));
        assert_eq!(TurnState::parse("nonsense"), None);
    }
}
