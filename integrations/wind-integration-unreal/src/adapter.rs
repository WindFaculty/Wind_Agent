//! Unreal integration adapter: maps the SDK tool contract onto the editor
//! bridge chosen by the spike.
//!
//! A probed capability gap is a `Blocked` outcome (never a fake success); a
//! crash is a `Reconcile` outcome keyed by the external operation id, so the
//! gate or the recovery path can query the committed state instead of
//! replaying the import.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, CompensationSpec, EffectClass,
    IdempotencySpec, IntegrationAdapter, IntegrationHandshake, PermissionSpec, ResourceRequirement,
    ResourceScope, ToolDefinition, VerificationKind, VerificationResult, VerificationSpec,
    PROTOCOL_VERSION,
};
use wind_kernel::Timestamp;

use crate::bridge::{OperationQuery, UnrealBridge, WorldCommand};
use crate::error::UnrealError;
use crate::version::UNREAL_OPERATIONS;

pub struct UnrealAdapter {
    bridge: Box<dyn UnrealBridge>,
    handshake: IntegrationHandshake,
}

impl UnrealAdapter {
    pub fn new(bridge: Box<dyn UnrealBridge>) -> Self {
        let application_version = Some(bridge.engine_version().version.clone());
        let instance_id = bridge.generation().instance;
        Self {
            bridge,
            handshake: IntegrationHandshake {
                integration_id: "unreal".to_string(),
                integration_version: "1.0.0".to_string(),
                protocol_version: PROTOCOL_VERSION,
                application_version,
                instance_id,
                supported_operations: UNREAL_OPERATIONS.iter().map(|op| op.to_string()).collect(),
                permissions: vec!["unreal.read".to_string(), "unreal.edit".to_string()],
                resource_model: vec![
                    "editor".to_string(),
                    "project".to_string(),
                    "binary_asset".to_string(),
                ],
                health: wind_integration_sdk::Health::Healthy,
            },
        }
    }

    pub fn bridge(&self) -> &dyn UnrealBridge {
        self.bridge.as_ref()
    }

    /// The capability gap for an operation at this engine version.
    pub fn capability_gap(&self, operation: &str) -> Option<String> {
        self.bridge.spike().gap(operation)
    }

    fn execute(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let spike = self.bridge.spike();
        if let Some(gap) = spike.gap(&call.tool) {
            return Ok(AdapterOutcome::Blocked {
                reason: format!("capability gap for {}: {gap}", call.tool),
            });
        }
        let command = WorldCommand::new(
            call.operation_id.clone(),
            call.tool.clone(),
            call.arguments.clone(),
            self.bridge.generation(),
        );
        match self.bridge.execute(&command) {
            Ok(observation) => Ok(completed(observation)),
            Err(UnrealError::Crash(_)) => Ok(AdapterOutcome::Reconcile {
                external_operation_id: call.operation_id.clone(),
                reason: "editor crashed after the effect may have committed".to_string(),
            }),
            Err(error) => Err(map_unreal_error(&error)),
        }
    }
}

fn object_schema(required: &[&str], properties: Value) -> Value {
    json!({
        "type": "object",
        "additionalProperties": false,
        "required": required,
        "properties": properties,
    })
}

fn tool(
    name: &str,
    description: &str,
    input_schema: Value,
    effect_class: EffectClass,
    resource: ResourceRequirement,
    verification: VerificationSpec,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema,
        output_schema: object_schema(&[], json!({})),
        effect_class,
        resources: vec![resource],
        timeout_ms: 120_000,
        cancelable: true,
        idempotency: IdempotencySpec::none(),
        verification,
        compensation: match effect_class {
            EffectClass::ReversibleWrite => Some(CompensationSpec {
                operation: "unreal.restore_asset".to_string(),
                checkpoint_required: true,
            }),
            _ => None,
        },
        permissions: PermissionSpec::new(&["unreal.read", "unreal.edit"]),
    }
}

fn completed(observation: crate::bridge::WorldObservation) -> AdapterOutcome {
    let revisions = vec![
        format!("world:{}", observation.world_revision),
        format!("asset:{}", observation.asset_revision),
    ];
    AdapterOutcome::Completed {
        observation: AdapterObservation {
            external_operation_id: Some(observation.external_operation_id),
            revisions,
            artifacts: Vec::new(),
            observed_at: Timestamp::now_utc(),
            payload: observation.payload,
        },
    }
}

fn map_unreal_error(error: &UnrealError) -> AdapterError {
    match error {
        UnrealError::CapabilityGap { .. } | UnrealError::Unsupported(_) => {
            AdapterError::Unsupported(error.to_string())
        }
        UnrealError::Crash(_) | UnrealError::Protocol(_) => {
            AdapterError::Protocol(error.to_string())
        }
        _ => AdapterError::Invalid(error.to_string()),
    }
}

impl IntegrationAdapter for UnrealAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "unreal"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        vec![
            tool(
                "unreal.inspect_world",
                "inspect the world outliner and properties",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("project", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "world"),
            ),
            tool(
                "unreal.list_assets",
                "enumerate assets with revisions",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("project", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "assets"),
            ),
            tool(
                "unreal.set_property",
                "change a world/actor property from a checkpoint",
                object_schema(
                    &["target", "property", "value"],
                    json!({
                        "target": {"type": "string"},
                        "property": {"type": "string"},
                        "value": {},
                    }),
                ),
                EffectClass::ReversibleWrite,
                ResourceRequirement::new("editor", "demo-project", ResourceScope::Exclusive),
                VerificationSpec::new(VerificationKind::ArtifactReopen, "world"),
            ),
            tool(
                "unreal.import_asset",
                "import a binary asset with a checkpoint",
                object_schema(
                    &["path"],
                    json!({
                        "path": {"type": "string"},
                        "kind": {"type": "string"},
                    }),
                ),
                EffectClass::ReversibleWrite,
                ResourceRequirement::new("binary_asset", "demo-asset", ResourceScope::Exclusive),
                VerificationSpec::new(VerificationKind::ArtifactReopen, "asset"),
            ),
            tool(
                "unreal.validate",
                "run deep asset validation",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("project", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "validation"),
            ),
            tool(
                "unreal.capture_viewport",
                "capture the editor viewport",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("editor", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "artifact"),
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        match call.tool.as_str() {
            "unreal.inspect_world"
            | "unreal.list_assets"
            | "unreal.set_property"
            | "unreal.import_asset"
            | "unreal.validate"
            | "unreal.capture_viewport" => self.execute(call),
            other => Err(AdapterError::Unsupported(other.to_string())),
        }
    }

    fn verify(&self, _spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match outcome {
            AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                reason: reason.clone(),
            },
            AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                VerificationResult::Satisfied
            }
            _ => VerificationResult::Unverifiable {
                reason: "outcome requires reconciliation".to_string(),
            },
        }
    }

    fn reconcile(&mut self, external_operation_id: &str) -> Result<AdapterOutcome, AdapterError> {
        match self.bridge.query_operation(external_operation_id) {
            OperationQuery::Applied { summary } => Ok(AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: Some(external_operation_id.to_string()),
                    revisions: Vec::new(),
                    artifacts: Vec::new(),
                    observed_at: Timestamp::now_utc(),
                    payload: json!({"reconciled": true, "summary": summary}),
                },
            }),
            OperationQuery::Absent => Err(AdapterError::Unsupported(format!(
                "operation {external_operation_id} was never committed"
            ))),
            OperationQuery::Unknown => Err(AdapterError::Protocol(format!(
                "operation {external_operation_id} cannot be reconciled yet"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureUnrealBridge;

    fn call(tool: &str, arguments: Value) -> AdapterCall {
        AdapterCall {
            operation_id: format!("op_{tool}"),
            attempt_id: format!("att_{tool}"),
            tool: tool.to_string(),
            tool_version: 1,
            arguments,
        }
    }

    #[test]
    fn published_tools_are_valid() {
        let adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        assert_eq!(adapter.tools().len(), 6);
        for tool in adapter.tools() {
            tool.validate().expect("unreal tool manifest is valid");
        }
    }

    #[test]
    fn a_crash_becomes_a_reconcile() {
        let fixture = FixtureUnrealBridge::seed().with_crash_after_effect(true);
        let mut adapter = UnrealAdapter::new(Box::new(fixture));
        let outcome = adapter
            .invoke(&call(
                "unreal.import_asset",
                json!({"path": "Content/Rock.uasset"}),
            ))
            .unwrap();
        assert!(matches!(outcome, AdapterOutcome::Reconcile { .. }));
        assert!(matches!(
            adapter.reconcile("op_unreal.import_asset"),
            Ok(AdapterOutcome::Completed { .. })
        ));
    }

    #[test]
    fn an_unprobed_bridge_is_a_capability_gap() {
        let fixture = FixtureUnrealBridge::new(crate::version::EngineVersion::new("4.27.2", "b1"));
        let mut adapter = UnrealAdapter::new(Box::new(fixture));
        let outcome = adapter.invoke(&call("unreal.validate", json!({}))).unwrap();
        assert!(matches!(outcome, AdapterOutcome::Blocked { .. }));
        assert!(adapter.capability_gap("unreal.validate").is_some());
    }
}
