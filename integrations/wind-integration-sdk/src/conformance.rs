//! Shared conformance harness (WA05.P5.T2).
//!
//! Adapters and the system tests use the same checks for receipt shape, schema
//! round-tripping, fault vocabulary, permission handling, timeout/cancel and
//! version negotiation. A new adapter can be validated by calling these
//! functions; no orchestrator change is needed.

use serde_json::Value;

use crate::contract::ToolDefinition;
use crate::handshake::{HandshakeRequirements, IntegrationHandshake, PROTOCOL_VERSION};
use crate::receipt::Receipt;

/// One failed conformance check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceIssue {
    pub check: String,
    pub detail: String,
}

impl ConformanceIssue {
    fn new(check: &str, detail: impl Into<String>) -> Self {
        Self {
            check: check.to_string(),
            detail: detail.into(),
        }
    }
}

fn issue(check: &str, detail: impl Into<String>) -> Option<ConformanceIssue> {
    Some(ConformanceIssue::new(check, detail))
}

/// Validate a tool definition manifest.
pub fn check_definition(definition: &ToolDefinition) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    if let Err(error) = definition.validate() {
        issues.push(issue("definition.validate", error.to_string()).unwrap());
    }
    if !definition.cancelable && definition.effect_class.mutates() {
        issues.push(
            issue(
                "definition.cancelable",
                "a mutating tool must declare whether it can be cancelled",
            )
            .unwrap(),
        );
    }
    issues
}

/// Validate a handshake against the current protocol.
pub fn check_handshake(handshake: &IntegrationHandshake) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    let requirements = HandshakeRequirements::new(PROTOCOL_VERSION);
    if let Err(error) = handshake.negotiate(&requirements) {
        issues.push(issue("handshake.negotiate", error.to_string()).unwrap());
    }
    if handshake.supported_operations.is_empty() {
        issues.push(
            issue(
                "handshake.operations",
                "an integration must advertise at least one operation",
            )
            .unwrap(),
        );
    }
    issues
}

/// Validate a receipt shape and its reconcile contract.
pub fn check_receipt(receipt: &Receipt) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    if receipt.operation_id.trim().is_empty() {
        issues.push(issue("receipt.operation_id", "operation id must not be empty").unwrap());
    }
    if receipt.attempt_id.trim().is_empty() {
        issues.push(issue("receipt.attempt_id", "attempt id must not be empty").unwrap());
    }
    if receipt.adapter_version.trim().is_empty() {
        issues.push(
            issue(
                "receipt.adapter_version",
                "adapter version must not be empty",
            )
            .unwrap(),
        );
    }
    if receipt.diagnostics.summary.len() > 4_096 {
        issues.push(
            issue(
                "receipt.diagnostics",
                "diagnostics must be bounded and redacted",
            )
            .unwrap(),
        );
    }
    if receipt.needs_reconcile() && receipt.external_operation_id.is_none() {
        issues.push(
            issue(
                "receipt.reconcile",
                "an unknown effect must carry the external operation id for reconcile",
            )
            .unwrap(),
        );
    }
    issues
}

/// Prove a tool schema accepts the positive sample and rejects the negative one.
pub fn check_schema_roundtrip(
    definition: &ToolDefinition,
    positive: &Value,
    negative: &Value,
) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    if let Err(error) = definition.validate_arguments(positive) {
        issues.push(issue("schema.positive", error.to_string()).unwrap());
    }
    if definition.validate_arguments(negative).is_ok() {
        issues.push(
            issue(
                "schema.negative",
                "the negative fixture was accepted by the schema",
            )
            .unwrap(),
        );
    }
    issues
}

/// Fault vocabulary: a recoverable adapter fault must be recognized as such.
pub fn check_fault_vocabulary(
    recoverable: bool,
    fault: &crate::adapter::AdapterError,
) -> Vec<ConformanceIssue> {
    let mut issues = Vec::new();
    if recoverable != fault.is_recoverable() {
        issues.push(
            issue(
                "fault.vocabulary",
                format!("expected recoverable={recoverable} for {fault:?}"),
            )
            .unwrap(),
        );
    }
    issues
}
