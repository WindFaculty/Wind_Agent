//! SDK contract surface: the Unreal render tool definition and handshake.
//!
//! desktop/11-film-unreal serves exactly one production operation through the
//! plugin process: `unreal.render_shot`. It is a `LongRunning` write of a frame
//! directory (resource kind `file`, resolved from `{{output_dir}}`), verified by
//! reopening the sequence on disk — the plugin proves the frames exist rather
//! than trusting the commandlet's exit code.
//!
//! The WA07 bridge operations (`unreal.inspect_world`, `unreal.import_asset`,
//! ...) stay in the in-process [`crate::adapter::UnrealAdapter`] and its fixture
//! bridge. There is no production connector to a live editor yet, so this
//! plugin never advertises them: a tool the plugin cannot honestly execute must
//! not be dispatchable.

use serde_json::json;
use wind_integration_sdk::{
    check_definition, ConformanceIssue, EffectClass, Health, IdempotencySpec, IntegrationError,
    IntegrationHandshake, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
    VerificationKind, VerificationSpec, PROTOCOL_VERSION,
};

/// Qualified operation name.
pub const UNREAL_RENDER_TOOL_NAME: &str = "unreal.render_shot";
pub const UNREAL_TOOL_VERSION: u32 = 1;

/// Permissions exercised by the operation.
pub const UNREAL_READ_PERMISSION: &str = "unreal:read";
pub const UNREAL_WRITE_PERMISSION: &str = "unreal:write";

/// The frame-directory resource that must be held exclusively while rendering.
/// `file` is the kind the runtime maps to a filesystem grant
/// (`wind-runtime/src/composition/integrations.rs` `grants_for`).
pub const RENDER_RESOURCE_KIND: &str = "file";

fn render_definition() -> ToolDefinition {
    ToolDefinition {
        name: UNREAL_RENDER_TOOL_NAME.to_string(),
        version: UNREAL_TOOL_VERSION,
        description: "Render one shot's frame range through Movie Render Queue headlessly and \
                      report the frame directory the engine actually wrote."
            .to_string(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": [
                "shot_id", "project_path", "output_dir", "frame_start", "frame_end",
                "width", "height", "fps", "format", "revision"
            ],
            "properties": {
                "film_id": {"type": "string"},
                "shot_id": {"type": "string"},
                "project_path": {"type": "string"},
                "output_dir": {"type": "string"},
                "frame_start": {"type": "integer", "minimum": 1},
                "frame_end": {"type": "integer", "minimum": 1},
                "width": {"type": "integer", "minimum": 1},
                "height": {"type": "integer", "minimum": 1},
                "fps": {"type": "integer", "minimum": 1},
                "format": {"type": "string", "enum": ["png", "exr"]},
                "revision": {"type": "integer", "minimum": 1}
            }
        }),
        output_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["shot_id", "output_dir", "frames"],
            "properties": {
                "shot_id": {"type": "string"},
                "output_dir": {"type": "string"},
                "frames": {"type": "integer"},
                "bytes": {"type": "integer"}
            }
        }),
        effect_class: EffectClass::LongRunning,
        resources: vec![ResourceRequirement::new(
            RENDER_RESOURCE_KIND,
            "{{output_dir}}",
            ResourceScope::Exclusive,
        )],
        timeout_ms: 1_800_000,
        cancelable: true,
        idempotency: IdempotencySpec::keyed("shot_id"),
        verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "render_sequence"),
        // A render cannot be undone; frames may be deleted, but that is not a
        // compensation the engine offers.
        compensation: None,
        permissions: PermissionSpec::new(&[UNREAL_READ_PERMISSION, UNREAL_WRITE_PERMISSION]),
    }
}

/// Every tool this integration publishes through the plugin process.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![render_definition()]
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

/// The integration handshake advertised to the runtime host gate. The caller
/// overrides `health`/`application_version` with the real discovery state.
pub fn handshake(instance_id: impl Into<String>) -> IntegrationHandshake {
    IntegrationHandshake {
        integration_id: "wind-integration-unreal".to_string(),
        integration_version: env!("CARGO_PKG_VERSION").to_string(),
        protocol_version: PROTOCOL_VERSION,
        application_version: None,
        instance_id: instance_id.into(),
        supported_operations: tool_definitions()
            .into_iter()
            .map(|definition| definition.name)
            .collect(),
        permissions: vec![
            UNREAL_READ_PERMISSION.to_string(),
            UNREAL_WRITE_PERMISSION.to_string(),
        ],
        resource_model: vec![format!("{RENDER_RESOURCE_KIND}:{{output_dir}}")],
        health: Health::Healthy,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_definition_is_conformant() {
        validate_definitions().unwrap();
        assert_eq!(tool_definitions().len(), 1);
    }

    #[test]
    fn the_render_tool_is_a_guarded_long_running_write() {
        let definitions = tool_definitions();
        let render = &definitions[0];
        assert_eq!(render.name, UNREAL_RENDER_TOOL_NAME);
        assert_eq!(render.effect_class, EffectClass::LongRunning);
        assert!(render.cancelable);
        assert_eq!(render.resources.len(), 1);
        assert_eq!(render.resources[0].kind, RENDER_RESOURCE_KIND);
        assert_eq!(render.resources[0].name, "{{output_dir}}");
        assert_eq!(render.resources[0].scope, ResourceScope::Exclusive);
    }

    #[test]
    fn the_handshake_advertises_exactly_the_render_operation() {
        let handshake = handshake("ins_unreal");
        assert_eq!(handshake.integration_id, "wind-integration-unreal");
        assert_eq!(
            handshake.supported_operations,
            vec![UNREAL_RENDER_TOOL_NAME]
        );
        assert_eq!(handshake.protocol_version, PROTOCOL_VERSION);
    }
}
