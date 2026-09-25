//! Browser adapter: implements the SDK `IntegrationAdapter` over a backend.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, CompensationSpec, EffectClass,
    IdempotencySpec, IntegrationAdapter, IntegrationHandshake, PermissionSpec, ResourceRequirement,
    ResourceScope, ToolDefinition, VerificationKind, VerificationResult, VerificationSpec,
};
use wind_kernel::Timestamp;

use crate::backend::{BrowserBackend, BrowserError, InteractAction, OracleState, Selector};
use crate::download::{DownloadPolicy, DownloadReceipt};
use crate::observation::Observation;

/// The browser integration adapter.
pub struct BrowserAdapter {
    backend: Box<dyn BrowserBackend>,
    handshake: IntegrationHandshake,
    download_policy: DownloadPolicy,
}

impl BrowserAdapter {
    pub fn new(backend: Box<dyn BrowserBackend>) -> Self {
        Self {
            backend,
            handshake: wind_integration_sdk::fixtures::healthy_handshake(
                "browser",
                &[
                    "browser.navigate",
                    "browser.observe",
                    "browser.interact",
                    "browser.download",
                    "browser.submit",
                ],
            ),
            download_policy: DownloadPolicy::default(),
        }
    }

    /// Scope downloads to a root directory (and optional extensions).
    pub fn with_download_policy(mut self, policy: DownloadPolicy) -> Self {
        self.download_policy = policy;
        self
    }

    pub fn handshake_mut(&mut self) -> &mut IntegrationHandshake {
        &mut self.handshake
    }

    fn selector(arguments: &Value) -> Option<Selector> {
        let css = arguments.get("selector")?.as_str()?;
        let frame_id = arguments.get("frame_id")?.as_str()?;
        let document_revision = arguments.get("document_revision")?.as_u64()?;
        Some(Selector::new(css, frame_id, document_revision))
    }

    fn completed(
        observation: Observation,
        external_operation_id: Option<String>,
    ) -> AdapterOutcome {
        AdapterOutcome::Completed {
            observation: AdapterObservation {
                external_operation_id,
                revisions: vec![
                    format!("document:{}", observation.document_revision),
                    format!("layout:{}", observation.layout_revision),
                ],
                artifacts: Vec::new(),
                observed_at: observation.observed_at,
                payload: observation.to_payload(),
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
        timeout_ms: 10_000,
        cancelable: true,
        idempotency,
        verification,
        compensation: match effect_class {
            EffectClass::ReversibleWrite => Some(CompensationSpec {
                operation: "browser.reobserve".to_string(),
                checkpoint_required: true,
            }),
            _ => None,
        },
        permissions: PermissionSpec {
            permissions: vec!["browser.read".to_string(), "browser.interact".to_string()],
            untrusted_input: true,
        },
    }
}

impl IntegrationAdapter for BrowserAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "browser"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        vec![
            tool(
                "browser.navigate",
                "navigate the attached tab",
                object_schema(&["url"], json!({"url": {"type": "string"}})),
                EffectClass::ReadOnly,
                vec![ResourceRequirement::new(
                    "browser_context",
                    "profile-1",
                    ResourceScope::Shared,
                )],
                VerificationSpec::new(VerificationKind::DomState, "document"),
                IdempotencySpec::none(),
            ),
            tool(
                "browser.observe",
                "observe the current tab",
                object_schema(&[], json!({})),
                EffectClass::ReadOnly,
                vec![ResourceRequirement::new(
                    "browser_tab",
                    "tab-1",
                    ResourceScope::Shared,
                )],
                VerificationSpec::new(VerificationKind::DomState, "document"),
                IdempotencySpec::none(),
            ),
            tool(
                "browser.interact",
                "interact with an element in a scoped frame",
                object_schema(
                    &[
                        "request_id",
                        "selector",
                        "frame_id",
                        "document_revision",
                        "action",
                    ],
                    json!({
                        "request_id": {"type": "string"},
                        "selector": {"type": "string"},
                        "frame_id": {"type": "string"},
                        "document_revision": {"type": "integer"},
                        "action": {"type": "string", "enum": ["click", "focus", "type"]},
                        "text": {"type": "string"},
                    }),
                ),
                EffectClass::IdempotentWrite,
                vec![ResourceRequirement::new(
                    "browser_tab",
                    "tab-1",
                    ResourceScope::Exclusive,
                )],
                VerificationSpec::new(VerificationKind::DomState, "document"),
                IdempotencySpec::keyed("request_id"),
            ),
            tool(
                "browser.download",
                "download a resource to a destination",
                object_schema(
                    &["url", "dest"],
                    json!({"url": {"type": "string"}, "dest": {"type": "string"}}),
                ),
                EffectClass::NonReversibleUnknown,
                vec![
                    ResourceRequirement::new("browser_context", "profile-1", ResourceScope::Shared),
                    ResourceRequirement::new("file", "{{dest}}", ResourceScope::Exclusive),
                ],
                VerificationSpec::new(VerificationKind::Postcondition, "artifact"),
                IdempotencySpec::none(),
            ),
            tool(
                "browser.submit",
                "submit a form and reconcile the result",
                object_schema(
                    &[
                        "request_id",
                        "selector",
                        "frame_id",
                        "document_revision",
                        "fields",
                    ],
                    json!({
                        "request_id": {"type": "string"},
                        "selector": {"type": "string"},
                        "frame_id": {"type": "string"},
                        "document_revision": {"type": "integer"},
                        "fields": {"type": "object"},
                    }),
                ),
                EffectClass::NonReversibleUnknown,
                vec![ResourceRequirement::new(
                    "browser_tab",
                    "tab-1",
                    ResourceScope::Exclusive,
                )],
                VerificationSpec::new(VerificationKind::ServerOracle, "form"),
                IdempotencySpec::keyed("request_id"),
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        match call.tool.as_str() {
            "browser.navigate" => {
                let url = call
                    .arguments
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AdapterError::Invalid("url is required".to_string()))?;
                let observation = self.backend.navigate(url).map_err(map_browser_error)?;
                Ok(Self::completed(observation, None))
            }
            "browser.observe" => {
                let observation = self.backend.observe().map_err(map_browser_error)?;
                Ok(Self::completed(observation, None))
            }
            "browser.interact" => {
                let selector = Self::selector(&call.arguments).ok_or_else(|| {
                    AdapterError::Invalid("selector scope is required".to_string())
                })?;
                let action = match call.arguments.get("action").and_then(Value::as_str) {
                    Some("click") => InteractAction::Click,
                    Some("focus") => InteractAction::Focus,
                    Some("type") => {
                        let text = call
                            .arguments
                            .get("text")
                            .and_then(Value::as_str)
                            .ok_or_else(|| {
                                AdapterError::Invalid(
                                    "text is required for a type action".to_string(),
                                )
                            })?;
                        InteractAction::Type(text.to_string())
                    }
                    other => {
                        return Err(AdapterError::Invalid(format!(
                            "unsupported action {other:?}"
                        )))
                    }
                };
                match self.backend.interact(&selector, &action) {
                    Ok(observation) => Ok(Self::completed(observation, None)),
                    Err(BrowserError::StaleSelector { .. }) => {
                        let observation = self.backend.observe().map_err(map_browser_error)?;
                        Ok(AdapterOutcome::Reobserve {
                            reason: "selector scope no longer matches the document".to_string(),
                            observation: AdapterObservation {
                                observed_at: observation.observed_at,
                                payload: observation.to_payload(),
                                ..AdapterObservation::new(observation.observed_at)
                            },
                        })
                    }
                    Err(error) => Err(map_browser_error(error)),
                }
            }
            "browser.download" => {
                let url = call
                    .arguments
                    .get("url")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AdapterError::Invalid("url is required".to_string()))?;
                let dest = call
                    .arguments
                    .get("dest")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AdapterError::Invalid("dest is required".to_string()))?;
                // The path is validated against the policy before any write.
                let resolved = self
                    .download_policy
                    .validate(dest)
                    .map_err(|error| AdapterError::Invalid(error.to_string()))?;
                let resolved = resolved.to_string_lossy().to_string();
                let download = self
                    .backend
                    .download(url, &resolved)
                    .map_err(map_browser_error)?;
                let observation = self.backend.observe().map_err(map_browser_error)?;
                let receipt =
                    DownloadReceipt::from_download(url, &download, observation.observed_at);
                let mut outcome = Self::completed(observation, None);
                if let AdapterOutcome::Completed { observation } = &mut outcome {
                    observation.artifacts.push(download.artifact);
                    if let Some(object) = observation.payload.as_object_mut() {
                        object.insert(
                            "download_receipt".to_string(),
                            serde_json::to_value(&receipt).unwrap_or(Value::Null),
                        );
                    }
                }
                Ok(outcome)
            }
            "browser.submit" => {
                let selector = Self::selector(&call.arguments).ok_or_else(|| {
                    AdapterError::Invalid("selector scope is required".to_string())
                })?;
                let request_id = call
                    .arguments
                    .get("request_id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| AdapterError::Invalid("request_id is required".to_string()))?;
                let fields = call.arguments.get("fields").cloned().unwrap_or(Value::Null);
                match self.backend.submit(&selector, &fields, request_id) {
                    Ok(()) => {
                        let observation = self.backend.observe().map_err(map_browser_error)?;
                        Ok(Self::completed(observation, Some(request_id.to_string())))
                    }
                    Err(BrowserError::Protocol(reason)) => Ok(AdapterOutcome::Reconcile {
                        external_operation_id: request_id.to_string(),
                        reason,
                    }),
                    Err(error) => Err(map_browser_error(error)),
                }
            }
            other => Err(AdapterError::Unsupported(other.to_string())),
        }
    }

    fn verify(&self, spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match spec.kind {
            VerificationKind::ServerOracle => {
                let external_id = match outcome {
                    AdapterOutcome::Completed { observation } => {
                        observation.external_operation_id.as_deref()
                    }
                    AdapterOutcome::Reconcile {
                        external_operation_id,
                        ..
                    } => Some(external_operation_id.as_str()),
                    _ => None,
                };
                match external_id {
                    Some(id) => match self.backend.oracle(id) {
                        OracleState::Committed { .. } => VerificationResult::Satisfied,
                        OracleState::Absent => VerificationResult::Failed {
                            reason: "the server has no record of the operation".to_string(),
                        },
                        OracleState::Unknown => VerificationResult::Unverifiable {
                            reason: "the server oracle is unavailable".to_string(),
                        },
                    },
                    None => VerificationResult::Unverifiable {
                        reason: "no external operation id to reconcile".to_string(),
                    },
                }
            }
            _ => match outcome {
                AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                    VerificationResult::Satisfied
                }
                AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                    reason: reason.clone(),
                },
                _ => VerificationResult::Unverifiable {
                    reason: "outcome has no verifiable observation".to_string(),
                },
            },
        }
    }

    fn reconcile(&mut self, external_operation_id: &str) -> Result<AdapterOutcome, AdapterError> {
        match self.backend.oracle(external_operation_id) {
            OracleState::Committed {
                external_operation_id,
                revision,
            } => Ok(AdapterOutcome::Completed {
                observation: AdapterObservation {
                    external_operation_id: Some(external_operation_id),
                    revisions: vec![format!("server_revision:{revision}")],
                    artifacts: Vec::new(),
                    observed_at: Timestamp::now_utc(),
                    payload: json!({"reconciled": true}),
                },
            }),
            OracleState::Absent => Ok(AdapterOutcome::Reconcile {
                external_operation_id: external_operation_id.to_string(),
                reason: "the server has no record of the operation".to_string(),
            }),
            OracleState::Unknown => Err(AdapterError::Unsupported(
                "the server oracle is unavailable".to_string(),
            )),
        }
    }
}

fn map_browser_error(error: BrowserError) -> AdapterError {
    match error {
        BrowserError::NotAttached => AdapterError::Unsupported(error.to_string()),
        BrowserError::StaleSelector { .. } => AdapterError::Invalid(error.to_string()),
        BrowserError::Protocol(reason) => AdapterError::Protocol(reason),
        other => AdapterError::Invalid(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureBrowser;

    #[test]
    fn published_tools_are_valid() {
        let adapter = BrowserAdapter::new(Box::new(FixtureBrowser::seed()));
        assert_eq!(adapter.tools().len(), 5);
        for tool in adapter.tools() {
            tool.validate().expect("browser tool manifest is valid");
        }
    }

    #[test]
    fn download_declares_its_file_write_contract() {
        let tool = BrowserAdapter::new(Box::new(FixtureBrowser::seed()))
            .tools()
            .into_iter()
            .find(|tool| tool.name == "browser.download")
            .unwrap();
        assert_eq!(tool.effect_class, EffectClass::NonReversibleUnknown);
        assert_eq!(tool.idempotency, IdempotencySpec::none());
        let file = tool
            .resources
            .iter()
            .find(|resource| resource.kind == "file")
            .unwrap();
        assert_eq!(file.name, "{{dest}}");
        assert_eq!(file.scope, ResourceScope::Exclusive);
    }

    #[test]
    fn navigate_advances_the_document_revision() {
        let mut adapter = BrowserAdapter::new(Box::new(FixtureBrowser::seed()));
        let outcome = adapter
            .invoke(&AdapterCall {
                operation_id: "op".to_string(),
                attempt_id: "att".to_string(),
                tool: "browser.navigate".to_string(),
                tool_version: 1,
                arguments: json!({"url": "https://fixture.local/next"}),
            })
            .unwrap();
        match outcome {
            AdapterOutcome::Completed { observation } => {
                assert!(observation.revisions[0].starts_with("document:2"));
            }
            other => panic!("unexpected outcome {other:?}"),
        }
    }
}
