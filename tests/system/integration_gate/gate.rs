//! WA05-T01 / WA05-T02: the single gate denies ungranted work and the host
//! survives a crashing, timing-out or version-mismatched plugin.

use std::cell::Cell;
use std::rc::Rc;

use serde_json::json;

use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, PluginError, PluginManifest, PluginState,
    ResourceLimits,
};
use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterOutcome, EffectClass, IdempotencySpec, IntegrationAdapter,
    IntegrationHandshake, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
    VerificationKind, VerificationResult, VerificationSpec, PROTOCOL_VERSION,
};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

fn manifest() -> PluginManifest {
    PluginManifest {
        plugin_id: "script".to_string(),
        version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: vec!["script".to_string()],
        max_frame_bytes: 4096,
        max_queue_depth: 8,
        deadline_ms: 5_000,
        resource_limits: ResourceLimits::default(),
        identity: "ins_script".to_string(),
    }
}

fn grant(resource: &str, scope: GrantScope) -> GrantSet {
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

fn script_tool(name: &str) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        version: 1,
        description: "run a generated connector script".to_string(),
        input_schema: json!({"type": "object", "properties": {}}),
        output_schema: json!({"type": "object", "properties": {}}),
        effect_class: EffectClass::ReadOnly,
        resources: vec![ResourceRequirement::new(
            "file",
            "script-target",
            ResourceScope::Shared,
        )],
        timeout_ms: 2_000,
        cancelable: true,
        idempotency: IdempotencySpec::none(),
        verification: VerificationSpec::new(VerificationKind::Postcondition, "script"),
        compensation: None,
        permissions: PermissionSpec::new(&["script.run"]),
    }
}

enum Behavior {
    Normal,
    CrashOnce,
    Timeout,
}

struct ScriptAdapter {
    handshake: IntegrationHandshake,
    behavior: Behavior,
    effects: Rc<Cell<usize>>,
    crashed: bool,
    extra_tool: bool,
}

impl ScriptAdapter {
    fn new(behavior: Behavior, effects: Rc<Cell<usize>>, extra_tool: bool) -> Self {
        Self {
            handshake: wind_integration_sdk::fixtures::healthy_handshake("script", &["script.run"]),
            behavior,
            effects,
            crashed: false,
            extra_tool,
        }
    }
}

impl IntegrationAdapter for ScriptAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "script"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        let mut tools = vec![script_tool("script.run")];
        if self.extra_tool {
            tools.push(script_tool("script.hidden"));
        }
        tools
    }

    fn invoke(&mut self, _call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        match self.behavior {
            Behavior::Normal => {
                self.effects.set(self.effects.get() + 1);
                Ok(AdapterOutcome::NoEffect {
                    observed_at: wind_integration_sdk::fixtures::fixed_time(),
                })
            }
            Behavior::CrashOnce => {
                if !self.crashed {
                    self.crashed = true;
                    Err(AdapterError::Crashed("plugin aborted".to_string()))
                } else {
                    self.effects.set(self.effects.get() + 1);
                    Ok(AdapterOutcome::NoEffect {
                        observed_at: wind_integration_sdk::fixtures::fixed_time(),
                    })
                }
            }
            Behavior::Timeout => Err(AdapterError::Timeout { ms: 5 }),
        }
    }

    fn verify(&self, _spec: &VerificationSpec, _outcome: &AdapterOutcome) -> VerificationResult {
        VerificationResult::Satisfied
    }
}

#[test]
fn wa05_t01_a_script_without_a_grant_is_denied_without_a_side_effect() {
    let effects = Rc::new(Cell::new(0));
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest(),
        Box::new(ScriptAdapter::new(Behavior::Normal, effects.clone(), false)),
    )
    .unwrap();

    let context = GateContext::new("w1", GrantSet::default(), 1_000);
    let error = host
        .dispatch("script.run", 1, json!({}), &context, "op_t01", "att_t01")
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::PermissionDenied { .. })
    ));
    assert_eq!(effects.get(), 0, "denied work must not reach the plugin");
}

#[test]
fn wa05_t02_a_crashing_plugin_is_recoverable_and_the_host_survives() {
    let effects = Rc::new(Cell::new(0));
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest(),
        Box::new(ScriptAdapter::new(
            Behavior::CrashOnce,
            effects.clone(),
            false,
        )),
    )
    .unwrap();
    let context = GateContext::new("w1", grant("file:script-target", GrantScope::Shared), 1_000);

    let error = host
        .dispatch(
            "script.run",
            1,
            json!({}),
            &context,
            "op_crash",
            "att_crash",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::AdapterCrashed(_))
    ));
    assert_eq!(
        host.registry().state_of("script"),
        Some(PluginState::Crashed)
    );

    // The host is still usable and lazily restarts the plugin.
    let outcome = host
        .dispatch(
            "script.run",
            1,
            json!({}),
            &context,
            "op_after",
            "att_after",
        )
        .unwrap();
    assert_eq!(
        outcome.receipt.status,
        wind_integration_sdk::ReceiptStatus::Succeeded
    );
    assert_eq!(effects.get(), 1);
}

#[test]
fn wa05_t02_a_timeout_is_a_typed_failure() {
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest(),
        Box::new(ScriptAdapter::new(
            Behavior::Timeout,
            Rc::new(Cell::new(0)),
            false,
        )),
    )
    .unwrap();
    let context = GateContext::new("w1", grant("file:script-target", GrantScope::Shared), 1_000);
    let error = host
        .dispatch(
            "script.run",
            1,
            json!({}),
            &context,
            "op_timeout",
            "att_timeout",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::AdapterTimeout(5))
    ));
    // The failure receipt is durable even though the gate returned an error.
    assert!(host
        .receipts()
        .unwrap()
        .iter()
        .any(|receipt| receipt.operation_id == "op_timeout"));
}

#[test]
fn wa05_t02_a_version_mismatch_is_rejected_at_registration() {
    let mut host = IntegrationHost::new();
    let mut broken = manifest();
    broken.protocol_version = PROTOCOL_VERSION + 1;
    let error = host
        .register_adapter(
            broken,
            Box::new(ScriptAdapter::new(
                Behavior::Normal,
                Rc::new(Cell::new(0)),
                false,
            )),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Plugin(PluginError::ManifestRejected(_))
    ));
}

#[test]
fn wa05_t02_an_unsupported_operation_fails_before_dispatch() {
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest(),
        Box::new(ScriptAdapter::new(
            Behavior::Normal,
            Rc::new(Cell::new(0)),
            true,
        )),
    )
    .unwrap();
    let context = GateContext::new("w1", grant("file:script-target", GrantScope::Shared), 1_000);
    let error = host
        .dispatch(
            "script.hidden",
            1,
            json!({}),
            &context,
            "op_hidden",
            "att_hidden",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Integration(wind_integration_sdk::IntegrationError::UnsupportedOperation { .. })
    ));
}
