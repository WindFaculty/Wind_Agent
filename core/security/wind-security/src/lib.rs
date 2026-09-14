//! Security capability (Core V2, P09).
//!
//! This crate owns the authority vocabulary of the tool pipeline — what may
//! happen, under which conditions and with which proof — and nothing that
//! *does* anything:
//!
//! * `policy`: deterministic ALLOW / ASK / DENY evaluation with audited rule
//!   precedence. A DENY decision has no edge to an executor.
//! * `approval`: an approval grants exactly one operation (identity + canonical
//!   arguments hash); it persists and validates, never executes.
//! * `sandbox`: the enforceable profile model and fail-closed preflight. OS
//!   probes and AppContainer mechanics live in `wind-platform`.
//!
//! P09 merged `wind-policy`, `wind-approval` and the semantics of
//! `wind-sandbox`; those crates remain as compatibility re-export bridges
//! until P13. P11 moved the policy/approval contracts from `wind-contracts`
//! into this crate.

pub mod approval;
pub mod policy;
pub mod sandbox;

pub use approval::{
    ApprovalDecision, ApprovalDecisionRow, ApprovalError, ApprovalRequest, ApprovalRequestRow,
    ApprovalService,
};
pub use policy::{
    decision_binds, tool_pattern_matches, MatchedRule, PolicyConfig, PolicyDecision, PolicyEngine,
    PolicyError, PolicyInput, PolicyOutcome, PolicyRule, PolicyRuleSummary, POLICY_VERSION,
};
pub use sandbox::{
    EnforcementMechanism, SandboxCapabilities, SandboxConfig, SandboxError, SandboxPlan,
    SandboxPreflight, SandboxProfile, SandboxService,
};
