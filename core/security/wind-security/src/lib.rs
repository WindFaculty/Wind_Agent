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
//!   Probes and AppContainer mechanics live in `wind-platform`.
//!
//! P09 merges `wind-policy`, `wind-approval` and the semantics of
//! `wind-sandbox`; those crates remain as compatibility re-export bridges
//! until P13. Policy/approval contracts are still declared in
//! `wind-contracts`; P11 classifies their final owner.

pub mod approval;
pub mod policy;
pub mod sandbox;

pub use approval::{ApprovalDecisionRow, ApprovalError, ApprovalRequestRow, ApprovalService};
pub use policy::{tool_pattern_matches, PolicyConfig, PolicyEngine, PolicyError, PolicyRule};
pub use sandbox::{
    EnforcementMechanism, SandboxCapabilities, SandboxConfig, SandboxError, SandboxPlan,
    SandboxPreflight, SandboxProfile, SandboxService,
};

pub use wind_contracts::policy::{
    MatchedRule, PolicyDecision, PolicyInput, PolicyOutcome, POLICY_VERSION,
};
