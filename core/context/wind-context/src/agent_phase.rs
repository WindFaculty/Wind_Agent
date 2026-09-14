//! P16.5 agent phase: where the coding run is in its state machine.

use std::fmt;

/// Phase of the agent run driving the context level mix (P16.5/P18.7):
///
/// ```text
/// UNDERSTAND  L3 + L2
/// PLAN        L3 + L2
/// IMPLEMENT   L2 + L1
/// VERIFY      L1 + L2
/// REPAIR      expand L1 + L2
/// ```
///
/// This is a context-phase vocabulary, not the durable actor lifecycle state
/// (`wind-agent::AgentState`); the agent supplies it on the context request so
/// the planner can choose the mix without ever seeing raw L1/L2/L3.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AgentPhase {
    #[default]
    Understand,
    Plan,
    Implement,
    Verify,
    Repair,
}

impl AgentPhase {
    pub const ALL: [Self; 5] = [
        Self::Understand,
        Self::Plan,
        Self::Implement,
        Self::Verify,
        Self::Repair,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Understand => "UNDERSTAND",
            Self::Plan => "PLAN",
            Self::Implement => "IMPLEMENT",
            Self::Verify => "VERIFY",
            Self::Repair => "REPAIR",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|phase| phase.as_str() == value)
    }

    /// True when the phase must be grounded in source truth: implementation,
    /// verification and repair may not complete on interpretation alone.
    pub const fn needs_source_truth(self) -> bool {
        matches!(self, Self::Implement | Self::Verify | Self::Repair)
    }
}

impl fmt::Display for AgentPhase {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_roundtrip() {
        for phase in AgentPhase::ALL {
            assert_eq!(AgentPhase::parse(phase.as_str()), Some(phase));
        }
        assert_eq!(AgentPhase::parse("understand"), None);
    }

    #[test]
    fn source_truth_phases_are_the_mutating_ones() {
        assert!(AgentPhase::Implement.needs_source_truth());
        assert!(AgentPhase::Verify.needs_source_truth());
        assert!(AgentPhase::Repair.needs_source_truth());
        assert!(!AgentPhase::Understand.needs_source_truth());
        assert!(!AgentPhase::Plan.needs_source_truth());
    }
}
