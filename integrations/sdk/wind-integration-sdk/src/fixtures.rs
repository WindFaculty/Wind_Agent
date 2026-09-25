//! Deterministic positive and negative fixtures shared by the SDK tests, the
//! conformance harness and the host/browser/desktop/MCP adapters.

use serde_json::json;

use wind_kernel::Timestamp;

use crate::contract::{
    CompensationSpec, IdempotencySpec, PermissionSpec, ResourceRequirement, ResourceScope,
    ToolDefinition, VerificationKind, VerificationSpec,
};
use crate::handshake::{Health, IntegrationHandshake, PROTOCOL_VERSION};
use crate::receipt::{ArtifactRef, EffectStatus, Receipt, ReceiptStatus, SafeDiagnostics};

/// Deterministic observation instant for fixtures.
pub fn fixed_time() -> Timestamp {
    Timestamp::parse("2026-09-18T00:00:00Z").expect("fixed timestamp")
}

fn object_schema(required: &[&str], properties: serde_json::Value) -> serde_json::Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

/// A valid read-only browser observation tool.
pub fn read_only_tool() -> ToolDefinition {
    ToolDefinition {
        name: "browser.observe".to_string(),
        version: 1,
        description: "observe the current page".to_string(),
        input_schema: object_schema(&[], json!({})),
        output_schema: object_schema(&[], json!({})),
        effect_class: crate::effect::EffectClass::ReadOnly,
        resources: vec![ResourceRequirement::new(
            "browser_tab",
            "fixture",
            ResourceScope::Shared,
        )],
        timeout_ms: 2_000,
        cancelable: true,
        idempotency: IdempotencySpec::none(),
        verification: VerificationSpec::new(VerificationKind::DomState, "document"),
        compensation: None,
        permissions: PermissionSpec::new(&["browser.read"]),
    }
}

/// A valid idempotent desktop/document write tool.
pub fn idempotent_tool() -> ToolDefinition {
    ToolDefinition {
        name: "desktop.edit_field".to_string(),
        version: 1,
        description: "edit a field in the fixture application".to_string(),
        input_schema: object_schema(
            &["request_id", "control", "value"],
            json!({
                "request_id": {"type": "string"},
                "control": {"type": "string"},
                "value": {"type": "string"},
            }),
        ),
        output_schema: object_schema(&[], json!({})),
        effect_class: crate::effect::EffectClass::IdempotentWrite,
        resources: vec![ResourceRequirement::new(
            "desktop",
            "fixture-app",
            ResourceScope::Exclusive,
        )],
        timeout_ms: 5_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("request_id"),
        verification: VerificationSpec::new(VerificationKind::WindowIdentity, "fixture-app"),
        compensation: None,
        permissions: PermissionSpec::new(&["desktop.input"]),
    }
}

/// A valid reversible write tool carrying a checkpoint/compensation contract.
pub fn reversible_tool() -> ToolDefinition {
    ToolDefinition {
        name: "desktop.save_document".to_string(),
        version: 1,
        description: "save the fixture document".to_string(),
        input_schema: object_schema(&["path"], json!({"path": {"type": "string"}})),
        output_schema: object_schema(&[], json!({})),
        effect_class: crate::effect::EffectClass::ReversibleWrite,
        resources: vec![ResourceRequirement::new(
            "desktop",
            "fixture-app",
            ResourceScope::Exclusive,
        )],
        timeout_ms: 5_000,
        cancelable: true,
        idempotency: IdempotencySpec::none(),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "document"),
        compensation: Some(CompensationSpec {
            operation: "desktop.restore_document".to_string(),
            checkpoint_required: true,
        }),
        permissions: PermissionSpec::new(&["desktop.input"]),
    }
}

/// A negative fixture: an invalid manifest (no version, broken schema).
pub fn invalid_tool() -> ToolDefinition {
    let mut tool = read_only_tool();
    tool.version = 0;
    tool.input_schema = json!("not-a-schema");
    tool
}

/// A negative fixture: an idempotent write without a declared key.
pub fn invalid_idempotent_tool() -> ToolDefinition {
    let mut tool = idempotent_tool();
    tool.idempotency = IdempotencySpec::none();
    tool
}

/// A healthy handshake advertising `operations`.
pub fn healthy_handshake(integration_id: &str, operations: &[&str]) -> IntegrationHandshake {
    IntegrationHandshake {
        integration_id: integration_id.to_string(),
        integration_version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        application_version: Some("fixture-1".to_string()),
        instance_id: format!("ins_{integration_id}"),
        supported_operations: operations.iter().map(|op| op.to_string()).collect(),
        permissions: vec!["browser.read".to_string(), "desktop.input".to_string()],
        resource_model: vec![
            "browser_context".to_string(),
            "browser_tab".to_string(),
            "desktop".to_string(),
        ],
        health: Health::Healthy,
    }
}

/// A negative fixture: a protocol mismatch.
pub fn version_mismatch_handshake() -> IntegrationHandshake {
    let mut handshake = healthy_handshake("browser", &["browser.observe"]);
    handshake.protocol_version = PROTOCOL_VERSION + 1;
    handshake
}

/// A successful committed receipt.
pub fn succeeded_receipt(operation_id: &str) -> Receipt {
    Receipt {
        operation_id: operation_id.to_string(),
        attempt_id: format!("{operation_id}_a1"),
        adapter_version: "1.0.0".to_string(),
        external_operation_id: Some("ext_1".to_string()),
        revisions: vec!["rev_1".to_string()],
        effect_status: EffectStatus::Committed,
        artifacts: vec![ArtifactRef::new("art_1", "file")],
        observed_at: fixed_time(),
        status: ReceiptStatus::Succeeded,
        diagnostics: SafeDiagnostics::new("fixture receipt"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixtures_are_valid_or_invalid_as_declared() {
        assert!(read_only_tool().validate().is_ok());
        assert!(idempotent_tool().validate().is_ok());
        assert!(reversible_tool().validate().is_ok());
        assert!(invalid_tool().validate().is_err());
        assert!(invalid_idempotent_tool().validate().is_err());
        assert!(healthy_handshake("browser", &["browser.observe"])
            .negotiate(&crate::handshake::HandshakeRequirements::new(
                PROTOCOL_VERSION
            ))
            .is_ok());
        assert!(version_mismatch_handshake()
            .negotiate(&crate::handshake::HandshakeRequirements::new(
                PROTOCOL_VERSION
            ))
            .is_err());
    }
}
