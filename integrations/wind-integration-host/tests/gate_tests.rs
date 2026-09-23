//! Gate pipeline unit tests: ordering, denial before dispatch and idempotent
//! replay. These exercise the public `ExecutionGate` surface only.

use serde_json::json;
use wind_integration_host::{ExecutionGate, GateContext, GateError, GatePhase, GateRequest};
use wind_integration_sdk::fixtures;
use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterOutcome, IntegrationAdapter, IntegrationHandshake,
    ReceiptStatus, ToolDefinition, VerificationResult, VerificationSpec,
};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

struct EchoAdapter {
    handshake: IntegrationHandshake,
    invocations: usize,
}

impl IntegrationAdapter for EchoAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }
    fn tools(&self) -> Vec<ToolDefinition> {
        vec![fixtures::read_only_tool()]
    }
    fn capability(&self) -> &str {
        "test"
    }
    fn invoke(&mut self, _call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        self.invocations += 1;
        Ok(AdapterOutcome::NoEffect {
            observed_at: fixtures::fixed_time(),
        })
    }
    fn verify(&self, _spec: &VerificationSpec, _outcome: &AdapterOutcome) -> VerificationResult {
        VerificationResult::Satisfied
    }
}

fn adapter() -> EchoAdapter {
    EchoAdapter {
        handshake: fixtures::healthy_handshake("test", &["browser.observe"]),
        invocations: 0,
    }
}

fn request() -> GateRequest {
    GateRequest {
        operation_id: "op_1".to_string(),
        attempt_id: "att_1".to_string(),
        integration_id: "test".to_string(),
        tool: fixtures::read_only_tool(),
        arguments: json!({}),
    }
}

fn grants_with_scope(resource: &str, scope: GrantScope) -> GrantSet {
    GrantSet {
        grants: vec![ResourceGrant {
            grant_id: "g1".to_string(),
            resource: resource.to_string(),
            scope,
            lease_id: None,
            fencing_token: None,
            expires_at_ms: None,
        }],
    }
}

fn grants_with(resource: &str) -> GrantSet {
    grants_with_scope(resource, GrantScope::Shared)
}

fn outcome_has_receipt(gate: &ExecutionGate, operation_id: &str, status: ReceiptStatus) -> bool {
    gate.store()
        .receipt(operation_id)
        .is_some_and(|receipt| receipt.status == status)
}

#[test]
fn a_full_pipeline_runs_in_order() {
    let mut gate = ExecutionGate::new();
    let mut adapter = adapter();
    let context = GateContext::new("w1", grants_with("browser_tab:fixture"), 1_000);
    let outcome = gate.execute(&request(), &context, &mut adapter).unwrap();
    assert!(outcome.phases.contains(&GatePhase::Dispatching));
    assert!(outcome.phases.contains(&GatePhase::Verified));
    assert!(outcome.phases.contains(&GatePhase::Invalidated));
    assert_eq!(outcome.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(adapter.invocations, 1);
}

#[test]
fn a_missing_grant_denies_before_dispatch() {
    let mut gate = ExecutionGate::new();
    let mut adapter = adapter();
    let context = GateContext::new("w1", GrantSet::default(), 1_000);
    let error = gate
        .execute(&request(), &context, &mut adapter)
        .unwrap_err();
    assert!(matches!(error, GateError::PermissionDenied { .. }));
    assert_eq!(
        adapter.invocations, 0,
        "denied work never reaches the adapter"
    );
    assert!(outcome_has_receipt(&gate, "op_1", ReceiptStatus::Denied));
}

#[test]
fn a_settled_operation_is_not_re_invoked() {
    let mut gate = ExecutionGate::new();
    let mut adapter = adapter();
    let context = GateContext::new("w1", grants_with("browser_tab:fixture"), 1_000);
    gate.execute(&request(), &context, &mut adapter).unwrap();
    let replay = gate.execute(&request(), &context, &mut adapter).unwrap();
    assert!(replay.deduplicated);
    assert_eq!(adapter.invocations, 1);
}

#[test]
fn a_resource_template_is_resolved_from_the_arguments() {
    let mut gate = ExecutionGate::new();
    let mut adapter = adapter();
    let mut tool = fixtures::read_only_tool();
    tool.input_schema = json!({
        "type": "object",
        "required": ["blend_path"],
        "properties": {"blend_path": {"type": "string"}}
    });
    tool.resources = vec![wind_integration_sdk::ResourceRequirement::new(
        "blend_file",
        "{{blend_path}}",
        wind_integration_sdk::ResourceScope::Exclusive,
    )];
    let request = GateRequest {
        operation_id: "op_template".to_string(),
        attempt_id: "att_1".to_string(),
        integration_id: "test".to_string(),
        tool,
        arguments: json!({"blend_path": "C:/assets/cube.blend"}),
    };
    let context = GateContext::new(
        "w1",
        grants_with_scope("binary_asset:c:/assets/cube.blend", GrantScope::Exclusive),
        1_000,
    );
    let outcome = gate.execute(&request, &context, &mut adapter).unwrap();
    assert_eq!(
        outcome.receipt.status,
        ReceiptStatus::Succeeded,
        "the grant matched the resolved resource identity"
    );
}
