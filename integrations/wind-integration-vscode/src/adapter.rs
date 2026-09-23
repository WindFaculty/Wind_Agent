//! VS Code adapter: the extension command allowlist over a `VscodeBridge`.
//!
//! Edits and saves carry the buffer revision they were planned against. A
//! mismatch (the user changed the buffer) becomes a `Blocked` outcome with a
//! `buffer_conflict:` reason — the agent never writes over a dirty editor.

use serde_json::{json, Value};

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, CompensationSpec, EffectClass,
    IdempotencySpec, IntegrationAdapter, IntegrationHandshake, PermissionSpec, ResourceRequirement,
    ResourceScope, ToolDefinition, VerificationKind, VerificationResult, VerificationSpec,
};
use wind_kernel::Timestamp;

use crate::bridge::{
    BufferState, DocumentVersion, Edit, Position, Range, VscodeBridge, VscodeError,
};

pub struct VscodeAdapter {
    backend: Box<dyn VscodeBridge>,
    handshake: IntegrationHandshake,
}

impl VscodeAdapter {
    pub fn new(backend: Box<dyn VscodeBridge>) -> Self {
        Self {
            backend,
            handshake: wind_integration_sdk::fixtures::healthy_handshake(
                "vscode",
                &[
                    "vscode.open_file",
                    "vscode.reveal_range",
                    "vscode.select_text",
                    "vscode.apply_edits",
                    "vscode.save_document",
                    "vscode.run_terminal_command",
                    "vscode.get_diagnostics",
                ],
            ),
        }
    }

    pub fn handshake_mut(&mut self) -> &mut IntegrationHandshake {
        &mut self.handshake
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
    scope: ResourceScope,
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
        resources: vec![ResourceRequirement::new("vscode", "workspace", scope)],
        timeout_ms: 10_000,
        cancelable: true,
        idempotency,
        verification,
        compensation: match effect_class {
            EffectClass::ReversibleWrite => Some(CompensationSpec {
                operation: "vscode.reopen_verify".to_string(),
                checkpoint_required: true,
            }),
            _ => None,
        },
        permissions: PermissionSpec::new(&["vscode.edit"]),
    }
}

fn completed(state: &BufferState, extra: Value) -> AdapterOutcome {
    let mut payload = serde_json::to_value(state).unwrap_or(Value::Null);
    if let (Some(base), Some(extra)) = (payload.as_object_mut(), extra.as_object()) {
        for (key, value) in extra {
            base.insert(key.clone(), value.clone());
        }
    }
    AdapterOutcome::Completed {
        observation: AdapterObservation {
            external_operation_id: None,
            revisions: vec![
                format!("document_version:{}", state.document_version),
                format!("content_hash:{}", state.content_hash),
            ],
            artifacts: Vec::new(),
            observed_at: Timestamp::now_utc(),
            payload,
        },
    }
}

fn map_vscode_error(error: VscodeError) -> Result<AdapterOutcome, AdapterError> {
    match error {
        VscodeError::BufferConflict(conflict) => Ok(AdapterOutcome::Blocked {
            reason: format!("buffer_conflict: {conflict}"),
        }),
        VscodeError::NotAttached
        | VscodeError::CommandNotAllowed(_)
        | VscodeError::OutsideWorkspace(_) => Ok(AdapterOutcome::Blocked {
            reason: error.to_string(),
        }),
        VscodeError::DocumentNotFound(_) => Err(AdapterError::Invalid(error.to_string())),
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

fn range_from(arguments: &Value) -> Result<Range, AdapterError> {
    Ok(Range::new(
        Position::new(
            required_u64(arguments, "start_line")? as u32,
            required_u64(arguments, "start_character")? as u32,
        ),
        Position::new(
            required_u64(arguments, "end_line")? as u32,
            required_u64(arguments, "end_character")? as u32,
        ),
    ))
}

fn expected_version(arguments: &Value) -> Result<DocumentVersion, AdapterError> {
    Ok(DocumentVersion::new(
        required_u64(arguments, "expected_version")?,
        required_str(arguments, "expected_hash")?,
    ))
}

fn edits_from(arguments: &Value) -> Result<Vec<Edit>, AdapterError> {
    let edits = arguments
        .get("edits")
        .and_then(Value::as_array)
        .ok_or_else(|| AdapterError::Invalid("edits is required".to_string()))?;
    edits
        .iter()
        .map(|edit| {
            Ok(Edit {
                range: range_from(edit)?,
                new_text: required_str(edit, "new_text")?.to_string(),
            })
        })
        .collect()
}

impl IntegrationAdapter for VscodeAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "vscode"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        let path = || json!({"path": {"type": "string"}});
        vec![
            tool(
                "vscode.open_file",
                "open a workspace file and return its buffer revision",
                object_schema(&["path"], path()),
                EffectClass::ReadOnly,
                ResourceScope::Shared,
                VerificationSpec::new(VerificationKind::Postcondition, "buffer"),
                IdempotencySpec::none(),
            ),
            tool(
                "vscode.reveal_range",
                "reveal and scroll to a range in an open document",
                object_schema(
                    &[
                        "path",
                        "start_line",
                        "start_character",
                        "end_line",
                        "end_character",
                    ],
                    json!({
                        "path": {"type": "string"},
                        "start_line": {"type": "integer"},
                        "start_character": {"type": "integer"},
                        "end_line": {"type": "integer"},
                        "end_character": {"type": "integer"},
                    }),
                ),
                EffectClass::ReadOnly,
                ResourceScope::Shared,
                VerificationSpec::new(VerificationKind::Postcondition, "buffer"),
                IdempotencySpec::none(),
            ),
            tool(
                "vscode.select_text",
                "select a range in an open document",
                object_schema(
                    &[
                        "path",
                        "start_line",
                        "start_character",
                        "end_line",
                        "end_character",
                    ],
                    json!({
                        "path": {"type": "string"},
                        "start_line": {"type": "integer"},
                        "start_character": {"type": "integer"},
                        "end_line": {"type": "integer"},
                        "end_character": {"type": "integer"},
                    }),
                ),
                EffectClass::ReadOnly,
                ResourceScope::Shared,
                VerificationSpec::new(VerificationKind::Postcondition, "buffer"),
                IdempotencySpec::none(),
            ),
            tool(
                "vscode.apply_edits",
                "apply incremental edits if the buffer revision still matches",
                object_schema(
                    &["path", "edits", "expected_version", "expected_hash"],
                    json!({
                        "path": {"type": "string"},
                        "expected_version": {"type": "integer"},
                        "expected_hash": {"type": "string"},
                        "edits": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "required": ["start_line", "start_character", "end_line", "end_character", "new_text"],
                                "properties": {
                                    "start_line": {"type": "integer"},
                                    "start_character": {"type": "integer"},
                                    "end_line": {"type": "integer"},
                                    "end_character": {"type": "integer"},
                                    "new_text": {"type": "string"},
                                },
                            },
                        },
                    }),
                ),
                EffectClass::ReversibleWrite,
                ResourceScope::Exclusive,
                VerificationSpec::new(VerificationKind::Postcondition, "buffer"),
                IdempotencySpec::none(),
            ),
            tool(
                "vscode.save_document",
                "save a document if the buffer revision still matches",
                object_schema(
                    &["path", "expected_version", "expected_hash"],
                    json!({
                        "path": {"type": "string"},
                        "expected_version": {"type": "integer"},
                        "expected_hash": {"type": "string"},
                    }),
                ),
                EffectClass::ReversibleWrite,
                ResourceScope::Exclusive,
                VerificationSpec::new(VerificationKind::Postcondition, "buffer"),
                IdempotencySpec::none(),
            ),
            tool(
                "vscode.run_terminal_command",
                "run an allowlisted terminal command",
                object_schema(&["command"], json!({"command": {"type": "string"}})),
                EffectClass::NonReversibleUnknown,
                ResourceScope::Exclusive,
                VerificationSpec::new(VerificationKind::Postcondition, "terminal"),
                IdempotencySpec::none(),
            ),
            tool(
                "vscode.get_diagnostics",
                "read diagnostics for an open document",
                object_schema(&["path"], path()),
                EffectClass::ReadOnly,
                ResourceScope::Shared,
                VerificationSpec::new(VerificationKind::Postcondition, "diagnostics"),
                IdempotencySpec::none(),
            ),
        ]
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        match call.tool.as_str() {
            "vscode.open_file" => {
                let path = required_str(&call.arguments, "path")?;
                match self.backend.open_file(path) {
                    Ok(state) => Ok(completed(&state, Value::Null)),
                    Err(error) => map_vscode_error(error),
                }
            }
            "vscode.reveal_range" | "vscode.select_text" => {
                let path = required_str(&call.arguments, "path")?;
                let range = range_from(&call.arguments)?;
                let result = if call.tool == "vscode.reveal_range" {
                    self.backend.reveal_range(path, range)
                } else {
                    self.backend.select_text(path, range)
                };
                match result {
                    Ok(state) => Ok(completed(&state, json!({"range": range}))),
                    Err(error) => map_vscode_error(error),
                }
            }
            "vscode.apply_edits" => {
                let path = required_str(&call.arguments, "path")?;
                let edits = edits_from(&call.arguments)?;
                let expected = expected_version(&call.arguments)?;
                match self.backend.apply_edits(path, &edits, &expected) {
                    Ok(state) => Ok(completed(&state, json!({"edits_applied": edits.len()}))),
                    Err(error) => map_vscode_error(error),
                }
            }
            "vscode.save_document" => {
                let path = required_str(&call.arguments, "path")?;
                let expected = expected_version(&call.arguments)?;
                match self.backend.save_document(path, &expected) {
                    Ok(state) => Ok(completed(&state, json!({"saved": true}))),
                    Err(error) => map_vscode_error(error),
                }
            }
            "vscode.run_terminal_command" => {
                let command = required_str(&call.arguments, "command")?;
                match self.backend.run_terminal_command(command) {
                    Ok(result) => {
                        let payload = serde_json::to_value(&result).unwrap_or(Value::Null);
                        Ok(AdapterOutcome::Completed {
                            observation: AdapterObservation {
                                external_operation_id: None,
                                revisions: Vec::new(),
                                artifacts: Vec::new(),
                                observed_at: Timestamp::now_utc(),
                                payload,
                            },
                        })
                    }
                    Err(error) => map_vscode_error(error),
                }
            }
            "vscode.get_diagnostics" => {
                let path = required_str(&call.arguments, "path")?;
                match self.backend.get_diagnostics(path) {
                    Ok(diagnostics) => {
                        let state = self.backend.buffer_state(path);
                        let payload = json!({"diagnostics": diagnostics});
                        match state {
                            Some(state) => Ok(completed(&state, payload)),
                            None => Ok(AdapterOutcome::Completed {
                                observation: AdapterObservation {
                                    external_operation_id: None,
                                    revisions: Vec::new(),
                                    artifacts: Vec::new(),
                                    observed_at: Timestamp::now_utc(),
                                    payload,
                                },
                            }),
                        }
                    }
                    Err(error) => map_vscode_error(error),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureVscodeBridge;

    #[test]
    fn published_tools_are_valid() {
        let adapter = VscodeAdapter::new(Box::new(FixtureVscodeBridge::seed("D:/ws")));
        assert_eq!(adapter.tools().len(), 7);
        for tool in adapter.tools() {
            tool.validate().expect("vscode tool manifest is valid");
        }
    }

    #[test]
    fn a_dirty_buffer_is_blocked_not_overwritten() {
        let mut bridge = FixtureVscodeBridge::seed("D:/ws");
        let observed = bridge.open_file("src/main.rs").unwrap();
        bridge
            .simulate_user_edit("src/main.rs", "// user\n")
            .unwrap();
        let mut adapter = VscodeAdapter::new(Box::new(bridge));
        let outcome = adapter
            .invoke(&AdapterCall {
                operation_id: "op".to_string(),
                attempt_id: "att".to_string(),
                tool: "vscode.apply_edits".to_string(),
                tool_version: 1,
                arguments: json!({
                    "path": "src/main.rs",
                    "expected_version": observed.document_version,
                    "expected_hash": observed.content_hash,
                    "edits": [{
                        "start_line": 0,
                        "start_character": 0,
                        "end_line": 0,
                        "end_character": 0,
                        "new_text": "// header\n"
                    }]
                }),
            })
            .unwrap();
        match outcome {
            AdapterOutcome::Blocked { reason } => {
                assert!(reason.starts_with("buffer_conflict:"), "{reason}");
            }
            other => panic!("expected a blocked outcome, got {other:?}"),
        }
    }
}
