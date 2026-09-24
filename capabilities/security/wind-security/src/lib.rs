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
//! * `broker`: the capability + policy + execution broker (Plan_v1 §PHASE 03):
//!   typed capabilities, structured ALLOW / DENY / REQUIRE_APPROVAL decisions,
//!   the file/process/network brokers and the append-only hash-chained audit.
//!   Concrete process containment is `wind-platform`'s Job Object runner.
//!
//! P09 merged `wind-policy`, `wind-approval` and the semantics of
//! `wind-sandbox`; P11 moved the policy/approval contracts from
//! `wind-contracts` into this crate; P13 removed all those bridge crates and
//! moved `ApprovalState` + persistence rows/ports here.

pub mod approval;
pub mod broker;
pub mod grants;
pub mod policy;
pub mod ports;
pub mod sandbox;

pub use approval::{
    ApprovalDecision, ApprovalDecisionRow, ApprovalError, ApprovalRequest, ApprovalRequestRow,
    ApprovalService, ApprovalState,
};
pub use policy::{
    decision_binds, tool_pattern_matches, MatchedRule, PolicyConfig, PolicyDecision, PolicyEngine,
    PolicyError, PolicyInput, PolicyOutcome, PolicyRule, PolicyRuleSummary, POLICY_VERSION,
};
pub use sandbox::{
    EnforcementMechanism, SandboxCapabilities, SandboxConfig, SandboxError, SandboxPlan,
    SandboxPreflight, SandboxProfile, SandboxService,
};

// PHASE 03 — capability + policy + execution broker.
pub use broker::{
    default_registry, is_generic_shell, verify_persisted, AppendOnlyAuditLog, ApprovalRequirement,
    AuditEntry, AuditError, AuditRecord, BrokerError, Capability, CapabilityBroker,
    CapabilityDecision, CapabilityOutcome, CapabilityRequest, FileBroker, FilePolicy, FileZone,
    NetworkBroker, NetworkClass, NetworkPolicy, ProcessBroker, RiskLevel, TypedExecutable,
    GENESIS_HASH,
};

// WA04 — resource grants checked before dispatch and revalidated before effect.
pub use grants::{
    check as check_grant, revalidate as revalidate_grant, EffectAuthorization, GrantDecision,
    GrantRequirement, GrantScope, GrantSet, ResourceGrant, Revalidation, RevocationReceipt,
};
