//! SDK contract surface: the Meshy tool definition and handshake.
//!
//! Publishing the operation through the integration SDK pins its schema, effect
//! class and permissions. The tool is an `IdempotentWrite` keyed by the brief
//! key, which is exactly the AC19 guarantee: the same brief can never fan out
//! into a second paid task.

use wind_integration_sdk::{
    check_definition, ConformanceIssue, EffectClass, Health, IdempotencySpec, IntegrationError,
    IntegrationHandshake, PermissionSpec, ToolDefinition, VerificationKind, VerificationSpec,
    PROTOCOL_VERSION,
};
use serde_json::json;

/// Qualified operation name.
pub const MESHY_TOOL_NAME: &str = "meshy.text_to_3d";

/// Tool definition schema version.
pub const MESHY_TOOL_VERSION: u32 = 1;

/// Permission exercised by the tool.
pub const MESHY_GENERATE_PERMISSION: &str = "meshy:generate";

/// The Meshy text-to-3d tool contract.
pub fn text_to_3d_definition() -> ToolDefinition {
    ToolDefinition {
        name: MESHY_TOOL_NAME.to_string(),
        version: MESHY_TOOL_VERSION,
        description: "Generate a 3D asset from a text brief via Meshy v2.".to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["asset_key", "prompt", "art_style", "topology"],
            "properties": {
                "asset_key": {"type": "string"},
                "prompt": {"type": "string"},
                "art_style": {"type": "string"},
                "topology": {"type": "string"},
                "mode": {"type": "string", "enum": ["preview", "refine"]}
            }
        }),
        output_schema: json!({
            "type": "object",
            "required": ["asset_id", "external_task_id"],
            "properties": {
                "asset_id": {"type": "string"},
                "external_task_id": {"type": "string"},
                "manifest_path": {"type": "string"}
            }
        }),
        effect_class: EffectClass::IdempotentWrite,
        resources: vec![],
        timeout_ms: 120_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("asset_key"),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "asset_manifest"),
        compensation: None,
        permissions: PermissionSpec::new(&[MESHY_GENERATE_PERMISSION]),
    }
}

/// Validate the definition against the SDK contract.
pub fn validate_definition() -> Result<(), IntegrationError> {
    let definition = text_to_3d_definition();
    definition.validate()?;
    let issues: Vec<ConformanceIssue> = check_definition(&definition);
    if issues.is_empty() {
        Ok(())
    } else {
        Err(IntegrationError::invalid_manifest(
            MESHY_TOOL_NAME,
            format!("conformance issues: {issues:?}"),
        ))
    }
}

/// The integration handshake advertised to the runtime host gate.
pub fn handshake(instance_id: impl Into<String>) -> IntegrationHandshake {
    IntegrationHandshake {
        integration_id: "wind-integration-meshy".to_string(),
        integration_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
        application_version: Some(crate::request::MESHY_API_VERSION.to_string()),
        instance_id: instance_id.into(),
        supported_operations: vec![MESHY_TOOL_NAME.to_string()],
        permissions: vec![MESHY_GENERATE_PERMISSION.to_string()],
        resource_model: vec!["secret:MESHY_API_KEY".to_string()],
        health: Health::Healthy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_definition_is_idempotent_and_conformant() {
        validate_definition().unwrap();
        let definition = text_to_3d_definition();
        assert_eq!(definition.effect_class, EffectClass::IdempotentWrite);
        assert_eq!(
            definition.idempotency.key_field.as_deref(),
            Some("asset_key")
        );
    }
}
