//! SDK contract surface: the Resolve handoff tool and handshake.
//!
//! The tool is an `IdempotentWrite` keyed by `timeline_name`. A second handoff
//! of the same timeline overwrites the same document and reports the same
//! digest, so a retry after a timeout is safe — it cannot fan out into a second
//! render or a second project.

use serde_json::json;
use wind_integration_sdk::{
    check_definition, ConformanceIssue, EffectClass, Health, IdempotencySpec, IntegrationError,
    IntegrationHandshake, PermissionSpec, ToolDefinition, VerificationKind, VerificationSpec,
    PROTOCOL_VERSION,
};

/// Qualified operation name.
pub const RESOLVE_HANDOFF_TOOL_NAME: &str = "resolve.handoff_timeline";

/// Tool definition schema version.
pub const RESOLVE_HANDOFF_TOOL_VERSION: u32 = 1;

/// Permission exercised by the tool.
pub const RESOLVE_HANDOFF_PERMISSION: &str = "resolve:handoff";

/// The Resolve timeline handoff contract.
pub fn handoff_timeline_definition() -> ToolDefinition {
    ToolDefinition {
        name: RESOLVE_HANDOFF_TOOL_NAME.to_string(),
        version: RESOLVE_HANDOFF_TOOL_VERSION,
        description: "Hand a timeline to DaVinci Resolve as an ungated interchange document."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["timeline_name", "target_path"],
            "properties": {
                "timeline_name": {"type": "string"},
                "target_path": {"type": "string"},
                "frame_rate": {"type": "number"},
                "drop_frame": {"type": "boolean"},
                "media_paths": {"type": "array", "items": {"type": "string"}}
            }
        }),
        output_schema: json!({
            "type": "object",
            "required": ["path", "sha256", "duration_frames"],
            "properties": {
                "path": {"type": "string"},
                "sha256": {"type": "string"},
                "duration_frames": {"type": "integer"},
                "clip_count": {"type": "integer"},
                "verified": {"type": "boolean"}
            }
        }),
        effect_class: EffectClass::IdempotentWrite,
        resources: vec![],
        timeout_ms: 30_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("timeline_name"),
        verification: VerificationSpec::new(
            VerificationKind::ArtifactReopen,
            "interchange_document",
        ),
        compensation: None,
        permissions: PermissionSpec::new(&[RESOLVE_HANDOFF_PERMISSION]),
    }
}

/// Validate the definition against the SDK contract.
pub fn validate_definition() -> Result<(), IntegrationError> {
    let definition = handoff_timeline_definition();
    definition.validate()?;
    let issues: Vec<ConformanceIssue> = check_definition(&definition);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(IntegrationError::invalid_manifest(
            RESOLVE_HANDOFF_TOOL_NAME,
            format!("conformance issues: {issues:?}"),
        ))
    }
}

/// The integration handshake advertised to the runtime host gate.
pub fn handshake(instance_id: impl Into<String>) -> IntegrationHandshake {
    IntegrationHandshake {
        integration_id: "wind-integration-resolve".to_string(),
        integration_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
        application_version: Some(crate::discovery::LOCKED_VERSION_LABEL.to_string()),
        instance_id: instance_id.into(),
        supported_operations: vec![RESOLVE_HANDOFF_TOOL_NAME.to_string()],
        permissions: vec![RESOLVE_HANDOFF_PERMISSION.to_string()],
        resource_model: vec![],
        health: Health::Healthy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_definition_is_idempotent_and_conformant() {
        validate_definition().unwrap();
        let definition = handoff_timeline_definition();
        assert_eq!(definition.effect_class, EffectClass::IdempotentWrite);
        assert_eq!(
            definition.idempotency.key_field.as_deref(),
            Some("timeline_name")
        );
    }
}
