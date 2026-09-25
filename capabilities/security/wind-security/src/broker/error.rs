//! Broker failure taxonomy. A denied or approval-gated capability never
//! performs an effect; the error carries the deciding rule so the caller can
//! surface it and the audit log can bind it.

use thiserror::Error;

use crate::broker::decision::{CapabilityDecision, CapabilityOutcome};

#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum BrokerError {
    /// The path was rejected before any policy or filesystem access:
    /// traversal, device/UNC prefix, alternate data stream or a broken parent.
    #[error("path rejected: {0}")]
    Path(String),
    #[error("capability denied by {rule_id}: {reason}")]
    Denied { rule_id: String, reason: String },
    #[error("capability requires approval by {rule_id}: {reason}")]
    ApprovalRequired { rule_id: String, reason: String },
    #[error("effect failed: {0}")]
    Effect(String),
}

impl BrokerError {
    /// Map a non-ALLOW decision into the error that must abort the effect.
    pub fn from_decision(decision: &CapabilityDecision) -> Option<Self> {
        match decision.decision {
            CapabilityOutcome::Allow => None,
            CapabilityOutcome::Deny => Some(BrokerError::Denied {
                rule_id: decision.rule_id.clone(),
                reason: decision.reason.clone(),
            }),
            CapabilityOutcome::RequireApproval => Some(BrokerError::ApprovalRequired {
                rule_id: decision.rule_id.clone(),
                reason: decision.reason.clone(),
            }),
        }
    }
}
