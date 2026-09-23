//! Unity integration adapter: maps the SDK tool contract onto the C# bridge.
//!
//! The adapter is mechanics only. The gate authorizes and leases before
//! `invoke`; the adapter never widens a grant. A probed capability gap becomes
//! a `Blocked` outcome (never a fake success) and a domain reload becomes a
//! `Reconcile` outcome keyed by the external operation id.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, CompensationSpec, EffectClass,
    IdempotencySpec, IntegrationAdapter, IntegrationHandshake, PermissionSpec, ResourceRequirement,
    ResourceScope, ToolDefinition, VerificationKind, VerificationResult, VerificationSpec,
    PROTOCOL_VERSION,
};
use wind_kernel::Timestamp;

use crate::bridge::{BridgeCommand, OperationQuery, UnityBridge};
use crate::error::UnityError;
use crate::version::{OperationSupport, UNITY_OPERATIONS};

/// The adapter: one bridge, many SDK tools.
pub struct UnityAdapter {
    bridge: Box<dyn UnityBridge>,
    handshake: IntegrationHandshake,
}

impl UnityAdapter {
    pub fn new(bridge: Box<dyn UnityBridge>) -> Self {
        let application_version = Some(bridge.engine_version().version.clone());
        let instance_id = bridge.generation().instance;
        Self {
            bridge,
            handshake: IntegrationHandshake {
                integration_id: "unity".to_string(),
                integration_version: "1.0.0".to_string(),
                protocol_version: PROTOCOL_VERSION,
                application_version,
                instance_id,
                supported_operations: UNITY_OPERATIONS.iter().map(|op| op.to_string()).collect(),
                permissions: vec!["unity.read".to_string(), "unity.edit".to_string()],
                resource_model: vec![
                    "editor".to_string(),
                    "project".to_string(),
                    "binary_asset".to_string(),
                ],
                health: wind_integration_sdk::Health::Healthy,
            },
        }
    }

    pub fn bridge(&self) -> &dyn UnityBridge {
        self.bridge.as_ref()
    }

    pub fn bridge_mut(&mut self) -> &mut dyn UnityBridge {
        self.bridge.as_mut()
    }

    /// The capability gap for an operation at this engine version, if any.
    pub fn capability_gap(&self, operation: &str) -> Option<OperationSupport> {
        self.bridge.support().gap(operation).cloned()
    }

    fn execute(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let support = self.bridge.support();
        if let Some(gap) = support.gap(&call.tool) {
            let reason = gap
                .reason
                .clone()
                .unwrap_or_else(|| "not probed".to_string());
            return Ok(AdapterOutcome::Blocked {
                reason: format!("capability gap for {}: {reason}", gap.operation),
            });
        }
        // The external operation id is recorded on the command before dispatch.
        let command = BridgeCommand::new(
            call.operation_id.clone(),
            call.tool.clone(),
            call.arguments.clone(),
            self.bridge.generation(),
        );
        match self.bridge.execute(&command) {
            Ok(observation) => Ok(completed(observation)),
            Err(UnityError::DomainReload(_)) => Ok(AdapterOutcome::Reconcile {
                external_operation_id: call.operation_id.clone(),
                reason: "domain reload interrupted the command".to_string(),
            }),
            Err(error) => Err(map_unity_error(&error)),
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
    idempotency: IdempotencySpec,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema,
        output_schema: object_schema(&[], json!({})),
        effect_class,
        resources: vec![resource],
        timeout_ms: 60_000,
        cancelable: true,
        idempotency,
        verification,
        compensation: match effect_class {
            EffectClass::ReversibleWrite => Some(CompensationSpec {
                operation: "unity.restore_property".to_string(),
                checkpoint_required: true,
            }),
            _ => None,
        },
        permissions: PermissionSpec::new(&["unity.read", "unity.edit"]),
    }
}

fn completed(observation: crate::bridge::BridgeObservation) -> AdapterOutcome {
    let revisions = vec![
        format!("scene:{}", observation.scene_revision),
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

fn map_unity_error(error: &UnityError) -> AdapterError {
    match error {
        UnityError::CapabilityGap { .. } | UnityError::Unsupported(_) => {
            AdapterError::Unsupported(error.to_string())
        }
        UnityError::Protocol(_) | UnityError::DomainReload(_) => {
            AdapterError::Protocol(error.to_string())
        }
        _ => AdapterError::Invalid(error.to_string()),
    }
}

impl IntegrationAdapter for UnityAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "unity"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        vec![
            tool(
                "unity.inspect_scene",
                "inspect serialized scene properties",
                object_schema(&["scene"], json!({"scene": {"type": "string"}})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("project", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "scene"),
                IdempotencySpec::none(),
            ),
            tool(
                "unity.list_assets",
                "enumerate project assets with revisions",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("project", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "assets"),
                IdempotencySpec::none(),
            ),
            tool(
                "unity.set_property",
                "change a serialized property from a checkpoint",
                object_schema(
                    &["scene", "target", "property", "value"],
                    json!({
                        "scene": {"type": "string"},
                        "target": {"type": "string"},
                        "property": {"type": "string"},
                        "value": {},
                        "expected_revision": {"type": "integer"},
                    }),
                ),
                EffectClass::ReversibleWrite,
                ResourceRequirement::new("editor", "demo-project", ResourceScope::Exclusive),
                VerificationSpec::new(VerificationKind::ArtifactReopen, "scene"),
                IdempotencySpec::none(),
            ),
            tool(
                "unity.run_tests",
                "run the pinned editor test suite",
                object_schema(&[], json!({})),
                EffectClass::LongRunning,
                ResourceRequirement::new("editor", "demo-project", ResourceScope::Exclusive),
                VerificationSpec::new(VerificationKind::Postcondition, "tests"),
                IdempotencySpec::none(),
            ),
            tool(
                "unity.build",
                "run the pinned build pipeline",
                object_schema(&[], json!({})),
                EffectClass::LongRunning,
                ResourceRequirement::new("editor", "demo-project", ResourceScope::Exclusive),
                VerificationSpec::new(VerificationKind::Postcondition, "build"),
                IdempotencySpec::none(),
            ),
            tool(
                "unity.screenshot",
                "capture the current scene viewport",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                ResourceRequirement::new("editor", "demo-project", ResourceScope::Shared),
                VerificationSpec::new(VerificationKind::Postcondition, "artifact"),
                IdempotencySpec::none(),
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        match call.tool.as_str() {
            "unity.inspect_scene"
            | "unity.list_assets"
            | "unity.set_property"
            | "unity.run_tests"
            | "unity.build"
            | "unity.screenshot" => self.execute(call),
            other => Err(AdapterError::Unsupported(other.to_string())),
        }
    }

    fn verify(&self, spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match outcome {
            AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                reason: reason.clone(),
            },
            AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                let _ = spec;
                VerificationResult::Satisfied
            }
            AdapterOutcome::Reconcile { .. } | AdapterOutcome::Reobserve { .. } => {
                VerificationResult::Unverifiable {
                    reason: "outcome requires reconciliation".to_string(),
                }
            }
        }
    }

    /// Reconcile by external id. The bridge is queried; the mutation is never
    /// re-executed here.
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
    use crate::fixture::FixtureUnityBridge;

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
        let adapter = UnityAdapter::new(Box::new(FixtureUnityBridge::seed()));
        assert_eq!(adapter.tools().len(), 6);
        for tool in adapter.tools() {
            tool.validate().expect("unity tool manifest is valid");
        }
    }

    #[test]
    fn a_domain_reload_becomes_a_reconcile_not_a_replay() {
        let fixture = FixtureUnityBridge::seed().with_domain_reload_after_effect(true);
        let mut adapter = UnityAdapter::new(Box::new(fixture));
        let outcome = adapter
            .invoke(&call(
                "unity.set_property",
                json!({"scene": "Main", "target": "Player", "property": "health", "value": 75, "expected_revision": 1}),
            ))
            .unwrap();
        assert!(matches!(outcome, AdapterOutcome::Reconcile { .. }));
        let reconciled = adapter
            .reconcile("op_unity.set_property")
            .expect("the committed effect is found by external id");
        match reconciled {
            AdapterOutcome::Completed { observation } => {
                assert_eq!(observation.payload["reconciled"], true);
            }
            other => panic!("unexpected outcome {other:?}"),
        }
        assert_eq!(
            adapter.bridge().query_operation("missing"),
            OperationQuery::Absent
        );
    }

    #[test]
    fn an_unprobed_operation_is_a_capability_gap_not_a_success() {
        let fixture = FixtureUnityBridge::new(crate::version::EngineVersion::new(
            "2019.4.40f1",
            "b40",
            "net4x",
        ));
        let mut adapter = UnityAdapter::new(Box::new(fixture));
        let outcome = adapter.invoke(&call("unity.run_tests", json!({}))).unwrap();
        assert!(matches!(outcome, AdapterOutcome::Blocked { .. }));
        assert!(adapter.capability_gap("unity.run_tests").is_some());
    }
}
