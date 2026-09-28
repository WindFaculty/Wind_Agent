//! SDK contract surface: the Blender tool definitions and handshake.
//!
//! Publishing the operations through the integration SDK pins their schemas,
//! effect classes, resource scopes and verification kinds. Normalization is an
//! `IdempotentWrite` keyed by the asset revision, and every data operation
//! verifies by reopening the artifact — the AC20 "save then reopen
//! independently" guarantee in contract form.

use serde_json::json;
use wind_integration_sdk::{
    check_definition, CompensationSpec, ConformanceIssue, EffectClass, Health, IdempotencySpec,
    IntegrationError, IntegrationHandshake, PermissionSpec, ResourceRequirement, ResourceScope,
    ToolDefinition, VerificationKind, VerificationSpec, PROTOCOL_VERSION,
};

/// Qualified operation names.
pub const BLENDER_INSPECT_TOOL_NAME: &str = "blender.inspect_scene";
pub const BLENDER_NORMALIZE_TOOL_NAME: &str = "blender.normalize_asset";
pub const BLENDER_EXPORT_TOOL_NAME: &str = "blender.export_interchange";
pub const BLENDER_TOOL_VERSION: u32 = 1;

/// Permissions exercised by the operations.
pub const BLENDER_READ_PERMISSION: &str = "blender:read";
pub const BLENDER_WRITE_PERMISSION: &str = "blender:write";

/// The `.blend` resource that must be held exclusively while writing.
pub const BLEND_RESOURCE_KIND: &str = "blend_file";
pub const ASSET_RESOURCE_KIND: &str = "asset_file";
pub const TARGET_RESOURCE_KIND: &str = "binary_asset";

fn inspect_definition() -> ToolDefinition {
    ToolDefinition {
        name: BLENDER_INSPECT_TOOL_NAME.to_string(),
        version: BLENDER_TOOL_VERSION,
        description:
            "Reopen a .blend headlessly and report objects, meshes, materials and textures."
                .to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["blend_path"],
            "properties": {"blend_path": {"type": "string"}}
        }),
        output_schema: json!({
            "type": "object",
            "required": ["blender_version", "objects"],
            "properties": {
                "blender_version": {"type": "string"},
                "objects": {"type": "array"},
                "materials": {"type": "array"},
                "textures": {"type": "array"}
            }
        }),
        effect_class: EffectClass::ReadOnly,
        resources: vec![ResourceRequirement::new(
            BLEND_RESOURCE_KIND,
            "{{blend_path}}",
            ResourceScope::Shared,
        )],
        timeout_ms: 120_000,
        cancelable: true,
        idempotency: IdempotencySpec::none(),
        verification: VerificationSpec::new(
            VerificationKind::ArtifactReopen,
            "scene_inspection_json",
        ),
        compensation: None,
        permissions: PermissionSpec::new(&[BLENDER_READ_PERMISSION]),
    }
}

fn normalize_definition() -> ToolDefinition {
    ToolDefinition {
        name: BLENDER_NORMALIZE_TOOL_NAME.to_string(),
        version: BLENDER_TOOL_VERSION,
        description: "Import an asset, normalize to meters/Z-up/bottom-center origin and save a .blend revision.".to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["asset_revision", "source_path", "blend_path"],
            "properties": {
                "asset_revision": {"type": "string"},
                "source_path": {"type": "string"},
                "blend_path": {"type": "string"},
                "origin": {"type": "string", "enum": ["geometry", "bottom_center"]}
            }
        }),
        output_schema: json!({
            "type": "object",
            "required": ["blend_path", "complete"],
            "properties": {
                "blend_path": {"type": "string"},
                "complete": {"type": "boolean"},
                "defects": {"type": "array"}
            }
        }),
        effect_class: EffectClass::ReversibleWrite,
        resources: vec![
            ResourceRequirement::new(
                BLEND_RESOURCE_KIND,
                "{{blend_path}}",
                ResourceScope::Exclusive,
            ),
            ResourceRequirement::new(
                ASSET_RESOURCE_KIND,
                "{{source_path}}",
                ResourceScope::Shared,
            ),
        ],
        timeout_ms: 600_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("asset_revision"),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "blend_revision"),
        compensation: Some(CompensationSpec {
            operation: "blender.restore_checkpoint".to_string(),
            checkpoint_required: true,
        }),
        permissions: PermissionSpec::new(&[BLENDER_READ_PERMISSION, BLENDER_WRITE_PERMISSION]),
    }
}

fn export_definition() -> ToolDefinition {
    ToolDefinition {
        name: BLENDER_EXPORT_TOOL_NAME.to_string(),
        version: BLENDER_TOOL_VERSION,
        description: "Export a .blend revision to GLB/FBX for Unreal and report effect support."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "required": ["asset_revision", "blend_path", "target_path", "format"],
            "properties": {
                "asset_revision": {"type": "string"},
                "blend_path": {"type": "string"},
                "target_path": {"type": "string"},
                "format": {"type": "string", "enum": ["glb", "fbx"]}
            }
        }),
        output_schema: json!({
            "type": "object",
            "required": ["target_path", "sha256", "format"],
            "properties": {
                "target_path": {"type": "string"},
                "sha256": {"type": "string"},
                "format": {"type": "string"}
            }
        }),
        effect_class: EffectClass::IdempotentWrite,
        resources: vec![
            ResourceRequirement::new(
                BLEND_RESOURCE_KIND,
                "{{blend_path}}",
                ResourceScope::Shared,
            ),
            ResourceRequirement::new(
                TARGET_RESOURCE_KIND,
                "{{target_path}}",
                ResourceScope::Exclusive,
            ),
        ],
        timeout_ms: 600_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("asset_revision"),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "export_artifact"),
        compensation: None,
        permissions: PermissionSpec::new(&[BLENDER_READ_PERMISSION, BLENDER_WRITE_PERMISSION]),
    }
}

/// Every tool this integration publishes.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        inspect_definition(),
        normalize_definition(),
        export_definition(),
    ]
}

/// Validate every definition against the SDK contract.
pub fn validate_definitions() -> Result<(), IntegrationError> {
    for definition in tool_definitions() {
        definition.validate()?;
        let issues: Vec<ConformanceIssue> = check_definition(&definition);
        if !issues.is_empty() {
            return Err(IntegrationError::invalid_manifest(
                &definition.name,
                format!("conformance issues: {issues:?}"),
            ));
        }
    }
    Ok(())
}

/// The integration handshake advertised to the runtime host gate.
pub fn handshake(instance_id: impl Into<String>) -> IntegrationHandshake {
    IntegrationHandshake {
        integration_id: "wind-integration-blender".to_string(),
        integration_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
        application_version: Some(crate::discovery::LOCKED_VERSION_LABEL.to_string()),
        instance_id: instance_id.into(),
        supported_operations: tool_definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect(),
        permissions: vec![
            BLENDER_READ_PERMISSION.to_string(),
            BLENDER_WRITE_PERMISSION.to_string(),
        ],
        resource_model: vec![
            format!("{BLEND_RESOURCE_KIND}:{{blend_path}}"),
            format!("{ASSET_RESOURCE_KIND}:{{source_path}}"),
            format!("{TARGET_RESOURCE_KIND}:{{target_path}}"),
        ],
        health: Health::Healthy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_definition_is_conformant() {
        validate_definitions().unwrap();
        assert_eq!(tool_definitions().len(), 3);
    }

    #[test]
    fn writes_are_guarded_by_effect_class() {
        let definitions = tool_definitions();
        let normalize = definitions
            .iter()
            .find(|definition| definition.name == BLENDER_NORMALIZE_TOOL_NAME)
            .unwrap();
        assert_eq!(normalize.effect_class, EffectClass::ReversibleWrite);
        assert!(normalize.compensation.is_some());
        assert_eq!(normalize.resources[0].scope, ResourceScope::Exclusive);

        let export = definitions
            .iter()
            .find(|definition| definition.name == BLENDER_EXPORT_TOOL_NAME)
            .unwrap();
        assert_eq!(export.effect_class, EffectClass::IdempotentWrite);
        assert_eq!(
            export.idempotency.key_field.as_deref(),
            Some("asset_revision")
        );
    }
}
