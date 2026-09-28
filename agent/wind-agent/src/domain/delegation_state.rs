//! Task and agent-actor lifecycle states — the WA04 delegation branch.
//!
//! **If you were looking for `TaskState` under `src/tasks/`, stop here.** The
//! task DAG, the transition rules and the validation live in
//! [`crate::tasks`]; this file owns only the *persisted representation* of a
//! task's state (uppercase string, total parsing, serde, terminal test). The
//! split is deliberate: the rules and the vocabulary are in different places,
//! and neither one is a place a reader would guess from the name alone.
//!
//! The counterpart for the non-delegated path is [`super::state`], which holds
//! the turn-side vocabulary (`TurnState`, `TurnPhase`, `VerificationState`).
//! `TurnState` is the one lifecycle the agent itself owns end to end; these
//! three describe work handed to *somebody else*.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delegation_states_roundtrip() {
        for state in TaskState::ALL {
            assert_eq!(TaskState::parse(state.as_str()), Some(*state));
        }
        for state in AgentState::ALL {
            assert_eq!(AgentState::parse(state.as_str()), Some(*state));
        }
        assert_eq!(TaskState::parse("VERIFYING"), Some(TaskState::Verifying));
        assert_eq!(
            AgentState::parse("RECOVERING"),
            Some(AgentState::Recovering)
        );
        assert_eq!(TaskState::parse("nonsense"), None);
    }

    #[test]
    fn terminal_classification() {
        assert!(TaskState::Completed.is_terminal());
        assert!(TaskState::Failed.is_terminal());
        assert!(TaskState::Cancelled.is_terminal());
        assert!(!TaskState::Running.is_terminal());
        assert!(AgentState::Completed.is_terminal());
        assert!(AgentState::Cancelled.is_terminal());
        assert!(AgentState::Failed.is_terminal());
        assert!(!AgentState::Ready.is_terminal());
    }
}
