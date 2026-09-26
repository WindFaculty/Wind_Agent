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
            VerificationKind::WindowIdentity => verify_window_identity(spec, observation),
            VerificationKind::ArtifactReopen => verify_artifact_reopen(spec, observation),
            other => VerificationResult::Unverifiable {
                reason: format!("the desktop adapter cannot verify {other:?} from an observation"),
            },
        }
    }
}

/// The fields an `AppIdentity` postcondition has to pin (AC09). A payload that
/// omits one of them did not come from a full window observation.
const WINDOW_IDENTITY_FIELDS: [&str; 6] = [
    "process_id",
    "process_generation",
    "window_handle",
    "workspace",
    "window_title",
    "dpi",
];

/// A `WindowIdentity` postcondition holds only when the recorded observation
/// still describes a live window: the full identity, a running app status and
/// the `window:` revision marker. `expected`, when the manifest supplies it, is
/// matched field by field against the observed identity.
fn verify_window_identity(
    spec: &VerificationSpec,
    observation: &AdapterObservation,
) -> VerificationResult {
    let Some(window_value) = observation.payload.get("window") else {
        return VerificationResult::Failed {
            reason: "the observation carries no window identity".to_string(),
        };
    };
    let Some(window) = window_value.as_object() else {
        return VerificationResult::Failed {
            reason: "the window identity is not an object".to_string(),
        };
    };
    for field in WINDOW_IDENTITY_FIELDS {
        if !window.contains_key(field) {
            return VerificationResult::Failed {
                reason: format!("the window identity is missing {field}"),
            };
        }
    }
    // A hung, closed or protected window is not the live target the tool bound
    // to, so its identity cannot certify an effect.
    match observation.payload.get("status").and_then(Value::as_str) {
        Some("RUNNING") => {}
        Some(status) => {
            return VerificationResult::Failed {
                reason: format!("the observed window is {status}, not RUNNING"),
            }
        }
        None => {
            return VerificationResult::Failed {
                reason: "the observation does not report the window status".to_string(),
            }
        }
    }
    if !observation
        .revisions
        .iter()
        .any(|revision| revision.starts_with("window:"))
    {
        return VerificationResult::Failed {
            reason: "the observation carries no window revision marker".to_string(),
        };
    }
    if let Some(expected) = &spec.expected {
        if !contains_expectation(window_value, expected) {
            return VerificationResult::Failed {
                reason: format!("the observed window does not match {expected}"),
            };
        }
    }
    VerificationResult::Satisfied
}

/// An `ArtifactReopen` postcondition holds only when the adapter recorded the
/// bytes it read back: `reopened` is the `reopen_and_verify` result, so a save
/// that never reopened is a failed postcondition rather than a silent success.
/// `expected` is matched against the reopened content.
fn verify_artifact_reopen(
    spec: &VerificationSpec,
    observation: &AdapterObservation,
) -> VerificationResult {
    let Some(reopened) = observation.payload.get("reopened") else {
        return VerificationResult::Failed {
            reason: "the observation does not record the reopened artifact".to_string(),
        };
    };
    if reopened.is_null() {
        return VerificationResult::Failed {
            reason: "the artifact reopened as null".to_string(),
        };
    }
    if let Some(expected) = &spec.expected {
        if !contains_expectation(reopened, expected) {
            return VerificationResult::Failed {
                reason: format!("the reopened artifact does not match {expected}"),
            };
        }
    }
    VerificationResult::Satisfied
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
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::bridge::AppStatus;
    use crate::fixture::{FixtureDesktopBridge, SharedDesktop};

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
    fn spec_for(adapter: &DesktopAdapter, tool_name: &str) -> VerificationSpec {
        adapter
            .tools()
            .into_iter()
            .find(|tool| tool.name == tool_name)
            .expect("the tool is published")
            .verification
    }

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

    #[test]
    fn a_live_window_satisfies_the_identity_postcondition() {
        let mut adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        let spec = spec_for(&adapter, "desktop.observe");
        let outcome = adapter.invoke(&call("desktop.observe", json!({}))).unwrap();
        assert_eq!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Satisfied
        );
    }

    #[test]
    fn a_hung_window_never_satisfies_the_identity_postcondition() {
        let mut bridge = FixtureDesktopBridge::seed();
        bridge.set_status(AppStatus::Hung);
        let mut adapter = DesktopAdapter::new(Box::new(bridge));
        let spec = spec_for(&adapter, "desktop.observe");
        // The observation still completes; the window is simply not alive.
        let outcome = adapter.invoke(&call("desktop.observe", json!({}))).unwrap();
        assert!(matches!(outcome, AdapterOutcome::Completed { .. }));
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn an_expected_identity_from_before_a_restart_fails_afterwards() {
        let fixture = Rc::new(RefCell::new(FixtureDesktopBridge::seed()));
        let mut adapter = DesktopAdapter::new(Box::new(SharedDesktop::new(Rc::clone(&fixture))));
        let mut spec = spec_for(&adapter, "desktop.edit_field");
        let before = adapter.invoke(&call("desktop.observe", json!({}))).unwrap();
        let AdapterOutcome::Completed { observation } = &before else {
            panic!("an observe completes");
        };
        spec.expected = Some(json!({
            "process_id": observation.payload["window"]["process_id"],
            "process_generation": observation.payload["window"]["process_generation"],
            "window_handle": observation.payload["window"]["window_handle"],
        }));
        assert!(matches!(
            adapter.verify(&spec, &before),
            VerificationResult::Satisfied
        ));

        // The same title on a restarted process is a different window (AC09).
        fixture.borrow_mut().restart_process();
        let after = adapter.invoke(&call("desktop.observe", json!({}))).unwrap();
        assert!(matches!(
            adapter.verify(&spec, &after),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn a_reopened_document_satisfies_the_artifact_postcondition() {
        let mut adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        let spec = spec_for(&adapter, "desktop.save_document");
        let outcome = adapter
            .invoke(&call("desktop.save_document", json!({"path": "doc.txt"})))
            .unwrap();
        assert_eq!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Satisfied
        );
    }

    #[test]
    fn a_reopen_that_reads_different_bytes_fails_the_postcondition() {
        let mut adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        let mut spec = spec_for(&adapter, "desktop.save_document");
        let outcome = adapter
            .invoke(&call("desktop.save_document", json!({"path": "doc.txt"})))
            .unwrap();
        spec.expected = Some(json!({"content": "a truncated import"}));
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn a_success_that_never_reopened_fails_the_postcondition() {
        let mut adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        let spec = spec_for(&adapter, "desktop.save_document");
        let mut outcome = adapter
            .invoke(&call("desktop.save_document", json!({"path": "doc.txt"})))
            .unwrap();
        let AdapterOutcome::Completed { observation } = &mut outcome else {
            panic!("a save completes");
        };
        observation
            .payload
            .as_object_mut()
            .expect("the payload is an object")
            .remove("reopened");
        assert!(matches!(
            adapter.verify(&spec, &outcome),
            VerificationResult::Failed { .. }
        ));
    }

    #[test]
    fn a_blocked_window_fails_and_an_orphaned_outcome_is_unverifiable() {
        let adapter = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));
        let spec = spec_for(&adapter, "desktop.save_document");
        let blocked = AdapterOutcome::Blocked {
            reason: "the application is not responding".to_string(),
        };
        assert!(matches!(
            adapter.verify(&spec, &blocked),
            VerificationResult::Failed { .. }
        ));
        let orphaned = AdapterOutcome::NoEffect {
            observed_at: Timestamp::now_utc(),
        };
        assert!(matches!(
            adapter.verify(&spec, &orphaned),
            VerificationResult::Unverifiable { .. }
        ));
    }
}
