//! Policy contracts (G04-08), moved from `wind-contracts` at P11.
//!
//! The engine produces exactly one of ALLOW / ASK / DENY before any executor
//! can see the operation, and records enough provenance to make the decision
//! reproducible. This module owns the vocabulary; the engine lives in
//! `engine.rs`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_kernel::{OperationId, PrincipalId, Timestamp, WorkspaceId};
use wind_protocol::ContractError;
use wind_tooling::domain::{PolicyClass, SideEffectClass};

/// Everything the policy engine is allowed to consider. Policy never reads the
/// executor, process handles or filesystem itself: the pipeline supplies a
/// frozen description of the operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyInput {
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub turn_id: Option<String>,
    pub tool_id: String,
    pub tool_version: u32,
    pub side_effect_class: SideEffectClass,
    pub default_policy_class: PolicyClass,
    /// SHA-256 of canonical arguments; the engine never inspects raw model text.
    pub arguments_hash: String,
    /// Normalized workspace-relative resource paths (already validated).
    #[serde(default)]
    pub resource_paths: Vec<String>,
    /// Whether every resource path is inside the resolved workspace scope.
    pub paths_in_scope: bool,
    pub sandbox_profile: String,
    pub sandbox_available: bool,
}

/// Decision outcome vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PolicyOutcome {
    Allow,
    Ask,
    Deny,
}

impl PolicyOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            PolicyOutcome::Allow => "ALLOW",
            PolicyOutcome::Ask => "ASK",
            PolicyOutcome::Deny => "DENY",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ALLOW" => Some(Self::Allow),
            "ASK" => Some(Self::Ask),
            "DENY" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// One matched rule, in evaluation order, for audit evidence.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchedRule {
    pub rule_id: String,
    pub decision: PolicyOutcome,
    pub reason: String,
}

/// Deterministic decision with full provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyDecision {
    pub outcome: PolicyOutcome,
    /// Rule ids in the precedence order that produced the outcome.
    pub matched_rules: Vec<String>,
    pub reason: String,
    pub arguments_hash: String,
    pub policy_version: u32,
    pub risky: bool,
    #[serde(default)]
    pub matched: Vec<MatchedRule>,
    pub decided_at: Timestamp,
}

impl PolicyDecision {
    pub fn require_approval(&self) -> bool {
        self.outcome == PolicyOutcome::Ask
    }

    /// Validate that a decision is internally consistent before use.
    pub fn validate(&self) -> Result<(), ContractError> {
        if self.arguments_hash.is_empty() {
            return Err(ContractError::field(
                "arguments_hash",
                "policy decision must bind the operation hash",
            ));
        }
        if self.outcome == PolicyOutcome::Deny && self.reason.is_empty() {
            return Err(ContractError::field(
                "reason",
                "a DENY decision must carry a reason",
            ));
        }
        Ok(())
    }
}

/// Optional structured rule source. Concrete TOML parsing lives in
/// `wind-security::policy::config`; this is the audited shape a decision points
/// back to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRuleSummary {
    pub rule_id: String,
    pub decision: PolicyOutcome,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub tool_id: Option<String>,
    #[serde(default)]
    pub arguments_contains: Option<Value>,
}

/// Policy version bump invalidates decisions taken under an older version.
pub const POLICY_VERSION: u32 = 1;

/// Helper used by the pipeline to bind a decision to an operation identity.
pub fn decision_binds(decision: &PolicyDecision, operation: &OperationId, hash: &str) -> bool {
    decision.arguments_hash == hash && !operation.as_str().is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decision_validation() {
        let now = Timestamp::from_unix_seconds(0).unwrap();
        let decision = PolicyDecision {
            outcome: PolicyOutcome::Deny,
            matched_rules: vec!["hard.deny.outside".to_string()],
            reason: "outside workspace".to_string(),
            arguments_hash: "abc".to_string(),
            policy_version: POLICY_VERSION,
            risky: true,
            matched: vec![],
            decided_at: now,
        };
        assert!(decision.validate().is_ok());
        assert!(!decision_binds(
            &decision,
            &OperationId::new("op_1").unwrap(),
            "different"
        ));
        assert!(decision_binds(
            &decision,
            &OperationId::new("op_1").unwrap(),
            "abc"
        ));
    }
}
