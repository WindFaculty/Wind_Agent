//! Durable state vocabulary owned by the agent capability (P13).
//!
//! Moved from `wind-domain`: turn/task/agent lifecycle states, execution
//! phases, strategy and verification states. The transition *rules* stay in
//! [`super::turn_state`] and the verification domain; this module only owns the
//! persisted representation (uppercase strings, total parsing, serde).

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
        Paused => "PAUSED",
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

wind_kernel::string_enum!(
    /// Agent execution strategy. G03 ships `DIRECT` only; later phases add
    /// PLAN_EXECUTE/REACT/DELEGATE/ADAPTIVE without changing this vocabulary.
    AgentStrategy {
        Direct => "DIRECT",
    }
);

wind_kernel::string_enum!(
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
    fn state_strings_roundtrip() {
        for state in TurnState::ALL {
            assert_eq!(TurnState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(TurnState::parse("RUNNING"), Some(TurnState::Running));
        assert_eq!(TaskState::parse("VERIFYING"), Some(TaskState::Verifying));
        assert_eq!(
            AgentState::parse("RECOVERING"),
            Some(AgentState::Recovering)
        );
        assert_eq!(TurnState::parse("nonsense"), None);
    }
}
