//! Structured policy decisions for capability invocations
//! (Plan_v1 §PHASE 03.2).
//!
//! Every capability is evaluated *before* the execution broker performs any
//! effect. The decision is `ALLOW`, `DENY` or `REQUIRE_APPROVAL` and always
//! carries the rule that produced it, the capability, the canonical resource,
//! a human reason, a risk level and the approval requirement.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::CapabilityBroker;
use crate::broker::capability::{ApprovalRequirement, Capability, CapabilityRequest, RiskLevel};
use crate::broker::error::BrokerError;

/// Decision vocabulary. `REQUIRE_APPROVAL` is the agent-facing name for what
/// the tool policy engine calls `ASK`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum CapabilityOutcome {
    Allow,
    Deny,
    RequireApproval,
}

impl CapabilityOutcome {
    pub const fn as_str(self) -> &'static str {
        match self {
            CapabilityOutcome::Allow => "ALLOW",
            CapabilityOutcome::Deny => "DENY",
            CapabilityOutcome::RequireApproval => "REQUIRE_APPROVAL",
        }
    }

    pub const fn is_allow(self) -> bool {
        matches!(self, CapabilityOutcome::Allow)
    }
}

/// A fully attributed decision: no effect runs without one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityDecision {
    pub decision: CapabilityOutcome,
    /// Stable id of the rule that decided this invocation.
    pub rule_id: String,
    pub capability: Capability,
    /// Canonical resource (never the raw, un-normalized input).
    pub resource: String,
    pub reason: String,
    pub risk: RiskLevel,
    pub approval_requirement: ApprovalRequirement,
}

impl CapabilityDecision {
    pub fn allow(
        capability: Capability,
        resource: impl Into<String>,
        rule_id: impl Into<String>,
        reason: impl Into<String>,
        risk: RiskLevel,
    ) -> Self {
        Self {
            decision: CapabilityOutcome::Allow,
            rule_id: rule_id.into(),
            capability,
            resource: resource.into(),
            reason: reason.into(),
            risk,
            approval_requirement: ApprovalRequirement::None,
        }
    }

    pub fn deny(
        capability: Capability,
        resource: impl Into<String>,
        rule_id: impl Into<String>,
        reason: impl Into<String>,
        risk: RiskLevel,
    ) -> Self {
        Self {
            decision: CapabilityOutcome::Deny,
            rule_id: rule_id.into(),
            capability,
            resource: resource.into(),
            reason: reason.into(),
            risk,
            approval_requirement: ApprovalRequirement::None,
        }
    }

    pub fn require_approval(
        capability: Capability,
        resource: impl Into<String>,
        rule_id: impl Into<String>,
        reason: impl Into<String>,
        risk: RiskLevel,
        requirement: ApprovalRequirement,
    ) -> Self {
        Self {
            decision: CapabilityOutcome::RequireApproval,
            rule_id: rule_id.into(),
            capability,
            resource: resource.into(),
            reason: reason.into(),
            risk,
            approval_requirement: requirement,
        }
    }

    pub fn is_allow(&self) -> bool {
        self.decision.is_allow()
    }
}

impl CapabilityBroker {
    pub fn authorize_request(
        &self,
        request: &CapabilityRequest,
    ) -> Result<CapabilityDecision, BrokerError> {
        let approval = request
            .arguments
            .get("approval_id")
            .or_else(|| request.arguments.get("approval_token"))
            .and_then(Value::as_str);
        let mut decision = self.evaluate(request);
        if decision.is_allow() {
            if let Some(token) = approval {
                if !self.consume_approval(token, request) {
                    decision = CapabilityDecision::deny(
                        request.capability,
                        request.resource.clone(),
                        "deny.approval.consumed",
                        "approval is expired, revoked, or already consumed",
                        decision.risk,
                    );
                }
            }
        }
        let result = match decision.decision {
            CapabilityOutcome::Allow => "AUTHORIZED",
            CapabilityOutcome::Deny => "DENIED",
            CapabilityOutcome::RequireApproval => "APPROVAL_REQUIRED",
        };
        self.record(request, "capability.authorize", result, &decision, approval)?;
        if decision.is_allow() {
            Ok(decision)
        } else {
            Err(
                BrokerError::from_decision(&decision).unwrap_or(BrokerError::Effect(
                    "capability authorization failed".to_string(),
                )),
            )
        }
    }
}
