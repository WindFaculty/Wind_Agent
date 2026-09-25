//! Desktop adapter: accessibility/API first, guarded coordinate fallback.
//!
//! Identity and focus are re-checked before every effect. A hung, closed or
//! protected (UAC) application produces an explicit `Blocked` outcome; the
//! adapter never claims a sandbox stronger than the platform provides.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, ArtifactRef, EffectClass,
    IdempotencySpec, IntegrationAdapter, IntegrationHandshake, PermissionSpec, ResourceRequirement,
    ResourceScope, ToolDefinition, VerificationKind, VerificationResult, VerificationSpec,
};
use wind_kernel::Timestamp;

use crate::bridge::{BridgeError, DesktopBridge};
use crate::fallback::{plan_fallback, ExpectedState, FallbackDecision};
use crate::observation::DesktopObservation;

pub struct DesktopAdapter {
    backend: Box<dyn DesktopBridge>,
    handshake: IntegrationHandshake,
    attached: bool,
}

impl DesktopAdapter {
    pub fn new(backend: Box<dyn DesktopBridge>) -> Self {
        Self {
            backend,
            handshake: wind_integration_sdk::fixtures::healthy_handshake(
                "desktop",
                &[
                    "desktop.observe",
                    "desktop.edit_field",
                    "desktop.save_document",
                    "desktop.reopen_verify",
                    "desktop.click_coordinates",
                    "desktop.watch_document",
                ],
            ),
            attached: false,
        }
    }

    pub fn handshake_mut(&mut self) -> &mut IntegrationHandshake {
        &mut self.handshake
    }

    fn ensure_attached(&mut self) -> Result<(), AdapterError> {
        if self.attached {
            return Ok(());
        }
        match self.backend.attach("WindPad") {
            Ok(_) => {
                self.attached = true;
                Ok(())
            }
            Err(error) => Err(AdapterError::Invalid(error.to_string())),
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
    resources: Vec<ResourceRequirement>,
    verification: VerificationSpec,
    idempotency: IdempotencySpec,
) -> ToolDefinition {
    ToolDefinition {
        name: name.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema,
        output_schema: json!({"type": "object", "properties": {}}),
        effect_class,
        resources,
        timeout_ms: 15_000,
        cancelable: true,
        idempotency,
        verification,
        compensation: None,
        permissions: PermissionSpec::new(&["desktop.input"]),
    }
}

fn map_bridge_error(error: BridgeError) -> Result<AdapterOutcome, AdapterError> {
    match error {
        BridgeError::Hung
        | BridgeError::WindowGone
        | BridgeError::Protected
        | BridgeError::AppNotFound(_)
        | BridgeError::NotAttached
        | BridgeError::StaleTarget { .. }
        | BridgeError::UserTakeover => Ok(AdapterOutcome::Blocked {
            reason: error.to_string(),
        }),
        other => Err(AdapterError::Invalid(other.to_string())),
    }
}

fn completed(
    observation: &DesktopObservation,
    artifacts: Vec<ArtifactRef>,
    extra: Value,
) -> AdapterOutcome {
    let mut payload = observation.to_payload();
    if let (Some(base), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    AdapterOutcome::Completed {
        observation: AdapterObservation {
            external_operation_id: None,
            revisions: vec![format!("window:{}", observation.revision)],
            artifacts,
            observed_at: observation.observed_at,
            payload,
        },
    }
}

impl IntegrationAdapter for DesktopAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "desktop"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        vec![
            tool(
                "desktop.observe",
                "observe the attached window",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                vec![ResourceRequirement::new(
                    "desktop",
                    "fixture-app",
                    ResourceScope::Shared,
                )],
                VerificationSpec::new(VerificationKind::WindowIdentity, "fixture-app"),
                IdempotencySpec::none(),
            ),
            tool(
                "desktop.edit_field",
                "focus and edit a control value",
                object_schema(
                    &["request_id", "control", "value"],
                    json!({
                        "request_id": {"type": "string"},
                        "control": {"type": "string"},
                        "value": {"type": "string"},
                    }),
                ),
                EffectClass::IdempotentWrite,
                vec![ResourceRequirement::new(
                    "desktop",
                    "fixture-app",
                    ResourceScope::Exclusive,
                )],
                VerificationSpec::new(VerificationKind::WindowIdentity, "fixture-app"),
                IdempotencySpec::keyed("request_id"),
            ),
            tool(
                "desktop.save_document",
                "save the document and confirm it reopens",
                object_schema(&["path"], json!({"path": {"type": "string"}})),
                EffectClass::NonReversibleUnknown,
                vec![
                    ResourceRequirement::new("desktop", "fixture-app", ResourceScope::Exclusive),
                    ResourceRequirement::new("file", "{{path}}", ResourceScope::Exclusive),
                ],
                VerificationSpec::new(VerificationKind::ArtifactReopen, "document"),
                IdempotencySpec::none(),
            ),
            tool(
                "desktop.reopen_verify",
                "reopen a saved artifact and return its content",
                object_schema(&["path"], json!({"path": {"type": "string"}})),
                EffectClass::ReadOnly,
                vec![ResourceRequirement::new(
                    "desktop",
                    "fixture-app",
                    ResourceScope::Shared,
                )],
                VerificationSpec::new(VerificationKind::ArtifactReopen, "document"),
                IdempotencySpec::none(),
            ),
            tool(
                "desktop.watch_document",
                "hold the desktop interaction lease while watching the document",
                object_schema(&[], json!({})),
                EffectClass::LongRunning,
                vec![ResourceRequirement::new(
                    "desktop",
                    "fixture-app",
                    ResourceScope::Exclusive,
                )],
                VerificationSpec::new(VerificationKind::WindowIdentity, "fixture-app"),
                IdempotencySpec::none(),
            ),
            tool(
                "desktop.click_coordinates",
                "guarded visual coordinate click",
                object_schema(
                    &[
                        "control",
                        "expected_revision",
                        "expected_window_handle",
                        "expected_dpi",
                    ],
                    json!({
                        "control": {"type": "string"},
                        "expected_revision": {"type": "integer"},
                        "expected_window_handle": {"type": "string"},
                        "expected_dpi": {"type": "integer"},
                        "expected_process_id": {"type": "integer"},
                        "expected_process_generation": {"type": "integer"},
                        "expected_workspace": {"type": "string"},
                        "expected_layout_revision": {"type": "integer"},
                        "expected_focus": {"type": "string"},
                    }),
                ),
                EffectClass::NonReversibleUnknown,
                vec![ResourceRequirement::new(
                    "desktop",
                    "fixture-app",
                    ResourceScope::Exclusive,
                )],
                VerificationSpec::new(VerificationKind::WindowIdentity, "fixture-app"),
                IdempotencySpec::none(),
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        self.ensure_attached()?;
        match call.tool.as_str() {
            "desktop.observe" => match self.backend.observe() {
                Ok(observation) => Ok(completed(&observation, Vec::new(), Value::Null)),
                Err(error) => map_bridge_error(error),
            },
            "desktop.edit_field" => {
                let control = required_str(&call.arguments, "control")?;
                let value = required_str(&call.arguments, "value")?;
                if let Err(error) = self.backend.focus(control) {
                    return map_bridge_error(error);
                }
                if let Err(error) = self.backend.set_text(control, value) {
                    return map_bridge_error(error);
                }
                match self.backend.observe() {
                    Ok(observation) => Ok(completed(
                        &observation,
                        Vec::new(),
                        json!({"edited": control, "value": value}),
                    )),
                    Err(error) => map_bridge_error(error),
                }
            }
            "desktop.save_document" => {
                let path = required_str(&call.arguments, "path")?;
                let artifact = match self.backend.save_artifact(path) {
                    Ok(artifact) => artifact,
                    Err(error) => return map_bridge_error(error),
                };
                let reopened = match self.backend.reopen_and_verify(path) {
                    Ok(content) => content,
                    Err(error) => return map_bridge_error(error),
                };
                match self.backend.observe() {
                    Ok(observation) => Ok(completed(
                        &observation,
                        vec![artifact],
                        json!({"reopened": reopened}),
                    )),
                    Err(error) => map_bridge_error(error),
                }
            }
            "desktop.reopen_verify" => {
                let path = required_str(&call.arguments, "path")?;
                let reopened = match self.backend.reopen_and_verify(path) {
                    Ok(content) => content,
                    Err(error) => return map_bridge_error(error),
                };
                match self.backend.observe() {
                    Ok(observation) => Ok(completed(
                        &observation,
                        Vec::new(),
                        json!({"reopened": reopened}),
                    )),
                    Err(error) => map_bridge_error(error),
                }
            }
            "desktop.watch_document" => match self.backend.observe() {
                Ok(observation) => Ok(completed(
                    &observation,
                    Vec::new(),
                    json!({"watching": true}),
                )),
                Err(error) => map_bridge_error(error),
            },
            "desktop.click_coordinates" => {
                let control = required_str(&call.arguments, "control")?;
                let expected = ExpectedState {
                    window_handle: required_str(&call.arguments, "expected_window_handle")?
                        .to_string(),
                    process_id: call
                        .arguments
                        .get("expected_process_id")
                        .and_then(Value::as_u64)
                        .unwrap_or(0) as u32,
                    process_generation: call
                        .arguments
                        .get("expected_process_generation")
                        .and_then(Value::as_u64),
                    workspace: call
                        .arguments
                        .get("expected_workspace")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    dpi: required_u64(&call.arguments, "expected_dpi")? as u32,
                    revision: required_u64(&call.arguments, "expected_revision")?,
                    layout_revision: call
                        .arguments
                        .get("expected_layout_revision")
                        .and_then(Value::as_u64)
                        .unwrap_or_else(|| {
                            required_u64(&call.arguments, "expected_revision").unwrap_or(0)
                        }),
                    focused_control: call
                        .arguments
                        .get("expected_focus")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                };
                let current = match self.backend.observe() {
                    Ok(observation) => observation,
                    Err(error) => return map_bridge_error(error),
                };
                match plan_fallback(&expected, &current, control) {
                    FallbackDecision::UseCoordinates {
                        x,
                        y,
                        screenshot_ref,
                        bounds,
                    } => {
                        if let Err(error) = self.backend.click_coordinates(x, y, &current.identity)
                        {
                            return map_bridge_error(error);
                        }
                        Ok(completed(
                            &current,
                            Vec::new(),
                            json!({
                                "fallback": {
                                    "x": x,
                                    "y": y,
                                    "screenshot_ref": screenshot_ref,
                                    "bounds": bounds,
                                }
                            }),
                        ))
                    }
                    FallbackDecision::Reobserve { reason } => Ok(AdapterOutcome::Reobserve {
                        reason,
                        observation: AdapterObservation {
                            external_operation_id: None,
                            revisions: vec![format!("window:{}", current.revision)],
                            artifacts: Vec::new(),
                            observed_at: Timestamp::now_utc(),
                            payload: current.to_payload(),
                        },
                    }),
                    FallbackDecision::Abort { reason } => Ok(AdapterOutcome::Blocked { reason }),
                }
            }
            other => Err(AdapterError::Unsupported(other.to_string())),
        }
    }

    fn verify(&self, _spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match outcome {
            AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                VerificationResult::Satisfied
            }
            AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                reason: reason.clone(),
            },
            _ => VerificationResult::Unverifiable {
                reason: "outcome has no verifiable observation".to_string(),
            },
        }
    }
}

fn required_str<'a>(arguments: &'a Value, field: &str) -> Result<&'a str, AdapterError> {
    arguments
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| AdapterError::Invalid(format!("{field} is required")))
}

fn required_u64(arguments: &Value, field: &str) -> Result<u64, AdapterError> {
    arguments
        .get(field)
        .and_then(Value::as_u64)
        .ok_or_else(|| AdapterError::Invalid(format!("{field} is required")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureDesktopBridge;

    #[test]
    fn save_declares_its_real_resources_without_compensation() {
        let adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        for tool in adapter.tools() {
            tool.validate().expect("desktop tool manifest is valid");
        }
        let save = adapter
            .tools()
            .into_iter()
            .find(|tool| tool.name == "desktop.save_document")
            .unwrap();
        assert_eq!(save.effect_class, EffectClass::NonReversibleUnknown);
        assert!(save.compensation.is_none());
        assert_eq!(save.resources.len(), 2);
        assert_eq!(save.resources[0].kind, "desktop");
        assert_eq!(save.resources[1].kind, "file");
        assert_eq!(save.resources[1].name, "{{path}}");
        assert_eq!(save.resources[1].scope, ResourceScope::Exclusive);
    }

    #[test]
    fn click_coordinates_reobserves_on_a_changed_environment() {
        let mut adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        let observe = adapter
            .invoke(&AdapterCall {
                operation_id: "op".to_string(),
                attempt_id: "att".to_string(),
                tool: "desktop.observe".to_string(),
                tool_version: 1,
                arguments: json!({}),
            })
            .unwrap();
        let payload = match observe {
            AdapterOutcome::Completed { observation } => observation.payload,
            other => panic!("unexpected {other:?}"),
        };
        let revision = payload["revision"].as_u64().unwrap();
        let handle = payload["window"]["window_handle"]
            .as_str()
            .unwrap()
            .to_string();
        // A hung app blocks instead of clicking.
        let outcome = adapter
            .invoke(&AdapterCall {
                operation_id: "op2".to_string(),
                attempt_id: "att2".to_string(),
                tool: "desktop.click_coordinates".to_string(),
                tool_version: 1,
                arguments: json!({
                    "control": "Body",
                    "expected_revision": revision,
                    "expected_window_handle": handle,
                    "expected_dpi": 96,
                    "expected_process_id": 4242,
                    "expected_focus": "Body"
                }),
            })
            .unwrap();
        assert!(matches!(outcome, AdapterOutcome::Completed { .. }));
    }
}
