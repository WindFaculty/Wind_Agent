//! P21.2 anti-hallucination gate port.
//!
//! A coding mutation is not dispatched until the planner has, for the target
//! it touches:
//!
//! ```text
//! target identified
//! current hash/freshness known
//! relevant L1 evidence
//! risk classification
//!
//! high-risk mutation      + L2 impact analysis
//! cross-system mutation   + L3 architecture context
//! ```
//!
//! The gate is a port because only the composition root owns the code index
//! and the planner. The agent owns the loop policy: it extracts the mutation
//! target from the validated call, hands the observed working-set state to the
//! port and turns a `Block` verdict into a structured tool error the model can
//! repair. A blocked mutation never reaches the tool runtime, so it can never
//! change state, and it is never silently suppressed.

use crate::ports::context_port::ContextAgentState;
use wind_kernel::RuntimeError;

/// One planned mutation the gate must adjudicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutationGateRequest {
    /// Task text the turn was opened with.
    pub task: String,
    /// Tool that would perform the mutation (`write_file`, `edit_file`, ...).
    pub tool_name: String,
    /// Workspace-relative path the mutation targets (normalized `/`).
    pub path: String,
    /// Symbol the mutation names, when the call carries one.
    pub symbol: Option<String>,
    /// Agent phase driving the level mix of the plan.
    pub phase: ContextAgentState,
    /// The previous attempt failed: the plan expands relations (P18.7).
    pub failure: bool,
    /// True when the working set already observed this path in the task.
    pub observed: bool,
    /// Content hash captured by the last successful read of the path.
    pub observed_hash: Option<String>,
}

/// One requirement the gate checks. Reported with the verdict so a block is
/// explainable and measurable (P21.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GateRequirement {
    /// Planner resolved the target (read, plan target or new path).
    TargetIdentified,
    /// Current content hash/freshness of the target is known.
    FreshHash,
    /// Authoritative L1 evidence exists for the target.
    L1Evidence,
    /// Risk classification exists for the task.
    RiskClassified,
    /// High-risk mutation: L2 impact analysis was produced.
    L2Impact,
    /// Cross-system mutation: L3 architecture context was derived.
    L3Architecture,
}

impl GateRequirement {
    pub const ALL: [Self; 6] = [
        Self::TargetIdentified,
        Self::FreshHash,
        Self::L1Evidence,
        Self::RiskClassified,
        Self::L2Impact,
        Self::L3Architecture,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetIdentified => "target_identified",
            Self::FreshHash => "fresh_hash",
            Self::L1Evidence => "l1_evidence",
            Self::RiskClassified => "risk_classified",
            Self::L2Impact => "l2_impact",
            Self::L3Architecture => "l3_architecture",
        }
    }
}

/// The gate verdict for one mutation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationVerdict {
    /// The mutation may dispatch. `impact` carries the L2 impact analysis
    /// lines the planner produced (empty when nothing connects to the target).
    Allow { impact: Vec<String> },
    /// The mutation must not dispatch. `missing` names the requirements the
    /// planner could not satisfy; `reason` is model-facing.
    Block {
        reason: String,
        missing: Vec<GateRequirement>,
    },
}

impl MutationVerdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Self::Allow { .. })
    }

    /// L2 impact lines reported by an allowing verdict.
    pub fn impact(&self) -> &[String] {
        match self {
            Self::Allow { impact } => impact,
            Self::Block { .. } => &[],
        }
    }

    /// The unsatisfied requirements of a blocking verdict.
    pub fn missing(&self) -> &[GateRequirement] {
        match self {
            Self::Allow { .. } => &[],
            Self::Block { missing, .. } => missing,
        }
    }
}

/// Port implemented by the composition root over the code intelligence index.
pub trait MutationGatePort: Send + Sync {
    fn gate(&self, request: &MutationGateRequest) -> Result<MutationVerdict, RuntimeError>;
}
