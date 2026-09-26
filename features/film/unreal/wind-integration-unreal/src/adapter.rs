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

    /// A `ServerOracle` postcondition asks the editor project itself: an
    /// operation the editor never recorded did not commit, whatever the
    /// connector observed.
    fn verify_server_oracle(&self, observation: &AdapterObservation) -> VerificationResult {
        let Some(external_id) = observation.external_operation_id.as_deref() else {
            return VerificationResult::Unverifiable {
                reason: "the observation records no external operation id".to_string(),
            };
        };
        match self.bridge.query_operation(external_id) {
            OperationQuery::Applied { .. } => VerificationResult::Satisfied,
            OperationQuery::Absent => VerificationResult::Failed {
                reason: format!("the editor has no record of {external_id}"),
            },
            OperationQuery::Unknown => VerificationResult::Unverifiable {
                reason: format!("the editor cannot confirm {external_id} yet"),
            },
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

    fn verify(&self, spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        let observation = match outcome {
            AdapterOutcome::Completed { observation } => observation,
            AdapterOutcome::Blocked { reason } => {
                return VerificationResult::Failed {
                    reason: reason.clone(),
                }
            }
            AdapterOutcome::Reconcile { reason, .. } | AdapterOutcome::Reobserve { reason, .. } => {
                return VerificationResult::Unverifiable {
                    reason: reason.clone(),
                }
            }
            AdapterOutcome::NoEffect { .. } => {
                return VerificationResult::Unverifiable {
                    reason: "the outcome records no observation to compare".to_string(),
                }
            }
        };
        match spec.kind {
            VerificationKind::Postcondition => verify_postcondition(spec, observation),
            VerificationKind::ArtifactReopen => verify_artifact_reopen(spec, observation),
            VerificationKind::ServerOracle => self.verify_server_oracle(observation),
            other => VerificationResult::Unverifiable {
                reason: format!("the unreal bridge cannot verify {other:?} from an observation"),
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

/// The payload keys that carry the evidence for a manifest postcondition
/// subject. The tool table names its subjects ("world", "assets",
/// "validation", "artifact"); the editor answers with its own field names. An
/// unknown subject proves nothing, so it is never satisfied.
fn postcondition_keys(target: &str) -> &'static [&'static str] {
    match target {
        "world" => &["world"],
        "assets" => &["assets"],
        "validation" => &["validation", "valid"],
        "artifact" => &["artifact"],
        _ => &[],
    }
}

/// A `Postcondition` holds only when the recorded observation actually reports
/// the subject the manifest named — and never when the editor itself reports
/// the state as invalid. `expected`, when the manifest supplies it, is matched
/// field by field against the payload.
fn verify_postcondition(
    spec: &VerificationSpec,
    observation: &AdapterObservation,
) -> VerificationResult {
    let keys = postcondition_keys(&spec.target);
    if keys.is_empty() {
        return VerificationResult::Unverifiable {
            reason: format!(
                "the unreal postcondition subject {:?} is unknown",
                spec.target
            ),
        };
    }
    let Some(payload) = observation.payload.as_object() else {
        return VerificationResult::Failed {
            reason: "the observation carries no payload".to_string(),
        };
    };
    if !keys
        .iter()
        .any(|key| payload.get(*key).is_some_and(|value| !value.is_null()))
    {
        return VerificationResult::Failed {
            reason: format!("the observation does not report {}", spec.target),
        };
    }
    if payload.get("valid") == Some(&Value::Bool(false)) {
        return VerificationResult::Failed {
            reason: "the editor reported the state as invalid".to_string(),
        };
    }
    if let Some(expected) = &spec.expected {
        if !contains_expectation(&observation.payload, expected) {
            return VerificationResult::Failed {
                reason: format!("the observation does not match {expected}"),
            };
        }
    }
    VerificationResult::Satisfied
}

/// An `ArtifactReopen` postcondition needs the commit marker the editor stamped
/// on the observation: a `Completed` outcome without the `asset:`/`world:`
/// revision is a broken observation, not merely an unverifiable one. The
/// bridge port has no reopen verb, so a marked import still cannot prove that
/// the asset reads back from disk and is reported as unverifiable.
fn verify_artifact_reopen(
    spec: &VerificationSpec,
    observation: &AdapterObservation,
) -> VerificationResult {
    let marker = match spec.target.as_str() {
        "asset" => "asset:",
        "world" => "world:",
        other => {
            return VerificationResult::Unverifiable {
                reason: format!("the unreal bridge cannot reopen {other:?}"),
            }
        }
    };
    if !observation
        .revisions
        .iter()
        .any(|revision| revision.starts_with(marker))
    {
        return VerificationResult::Failed {
            reason: format!("the observation carries no {} revision", spec.target),
        };
    }
    if let Some(expected) = &spec.expected {
        if !contains_expectation(&observation.payload, expected) {
            return VerificationResult::Failed {
                reason: format!("the observation does not match {expected}"),
            };
        }
    }
    VerificationResult::Unverifiable {
        reason: format!(
            "the unreal bridge cannot reopen {}; only the committed revision is recorded",
            spec.target
        ),
    }
}

/// Recursive subset match: every key of `expected` must be present in
/// `observed` with a matching value. Scalars and arrays compare exactly.
fn contains_expectation(observed: &Value, expected: &Value) -> bool {
    match (observed, expected) {
        (Value::Object(observed), Value::Object(expected)) => {
            expected.iter().all(|(key, value)| {
                observed
                    .get(key)
                    .is_some_and(|found| contains_expectation(found, value))
            })
        }
        _ => observed == expected,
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

    /// The verification contract a published tool actually declares.
    fn spec_for(adapter: &UnrealAdapter, tool_name: &str) -> VerificationSpec {
        adapter
            .tools()
            .into_iter()
            .find(|tool| tool.name == tool_name)
            .expect("the tool is published")
            .verification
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

    #[test]
    fn a_reported_validation_satisfies_the_postcondition() {
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let spec = spec_for(&adapter, "unreal.validate");
        let outcome = adapter.invoke(&call("unreal.validate", json!({}))).unwrap();
        assert_eq!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Satisfied
        );
    }

    #[test]
    fn a_validation_that_reports_errors_fails_the_postcondition() {
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let spec = spec_for(&adapter, "unreal.validate");
        let mut outcome = adapter.invoke(&call("unreal.validate", json!({}))).unwrap();
        let AdapterOutcome::Completed { observation } = &mut outcome else {
            panic!("a validate completes");
        };
        observation.payload = json!({"valid": false, "errors": ["missing material on Rock"]});
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn an_observation_without_its_subject_fails_the_postcondition() {
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let spec = spec_for(&adapter, "unreal.inspect_world");
        let mut outcome = adapter
            .invoke(&call("unreal.inspect_world", json!({})))
            .unwrap();
        let AdapterOutcome::Completed { observation } = &mut outcome else {
            panic!("an inspect completes");
        };
        observation.payload = json!({"revision": 1});
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn an_expectation_the_observation_misses_fails_the_postcondition() {
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let mut spec = spec_for(&adapter, "unreal.inspect_world");
        let outcome = adapter
            .invoke(&call("unreal.inspect_world", json!({})))
            .unwrap();
        spec.expected = Some(json!({"world": "SomeOtherMap"}));
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn the_editor_oracle_confirms_only_a_recorded_operation() {
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let oracle = VerificationSpec::new(VerificationKind::ServerOracle, "operation");
        let committed = adapter
            .invoke(&call(
                "unreal.import_asset",
                json!({"path": "Content/Rock.uasset"}),
            ))
            .unwrap();
        assert_eq!(
            adapter.verify(&oracle, &committed),
            VerificationResult::Satisfied
        );

        // An observation the editor never recorded did not commit.
        let mut phantom = committed.clone();
        let AdapterOutcome::Completed { observation } = &mut phantom else {
            panic!("an import completes");
        };
        observation.external_operation_id = Some("op_never_issued".to_string());
        assert!(matches!(
            adapter.verify(&oracle, &phantom),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn an_import_is_proven_committed_but_never_proven_reopened() {
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let spec = spec_for(&adapter, "unreal.import_asset");
        let outcome = adapter
            .invoke(&call(
                "unreal.import_asset",
                json!({"path": "Content/Rock.uasset"}),
            ))
            .unwrap();
        // The bridge has no reopen verb, so the postcondition is not satisfied.
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Unverifiable { .. }
        ));

        // A Completed outcome with no asset revision is a broken observation.
        let mut unmarked = outcome;
        let AdapterOutcome::Completed { observation } = &mut unmarked else {
            panic!("an import completes");
        };
        observation
            .revisions
            .retain(|revision| !revision.starts_with("asset:"));
        assert!(matches!(
            adapter.verify(&spec, &unmarked),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn a_blocked_capability_gap_fails_and_a_dom_state_is_unverifiable() {
        let fixture = FixtureUnrealBridge::new(crate::version::EngineVersion::new("4.27.2", "b1"));
        let mut adapter = UnrealAdapter::new(Box::new(fixture));
        let spec = spec_for(&adapter, "unreal.validate");
        let outcome = adapter.invoke(&call("unreal.validate", json!({}))).unwrap();
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));

        let dom = VerificationSpec::new(VerificationKind::DomState, "document.body");
        let mut adapter = UnrealAdapter::new(Box::new(FixtureUnrealBridge::seed()));
        let inspect = adapter
            .invoke(&call("unreal.inspect_world", json!({})))
            .unwrap();
        assert!(matches!(
            adapter.verify(&dom, &inspect),
            VerificationResult::Unverifiable { .. }
        ));
    }
}
