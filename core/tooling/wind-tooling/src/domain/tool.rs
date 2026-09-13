//! Tool descriptors and runtime operations (G04-01).
//!
//! These types are the canonical, Rust-owned representation of an operation.
//! The model may propose a tool name plus arguments; every identity, hash,
//! state and decision below is created and owned by the runtime.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use thiserror::Error;
use wind_kernel::{
    OperationId, PrincipalId, SessionId, TaskId, Timestamp, ToolCallId, TurnId, WorkspaceId,
};

use crate::lifecycle::ToolOperationState;

/// Semantics of what a tool does. Dangerousness is never inferred from a
/// command string (G04 §5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SideEffectClass {
    ReadOnly,
    WorkspaceMutation,
    Process,
    Network,
    ExternalSideEffect,
}

impl SideEffectClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            SideEffectClass::ReadOnly => "READ_ONLY",
            SideEffectClass::WorkspaceMutation => "WORKSPACE_MUTATION",
            SideEffectClass::Process => "PROCESS",
            SideEffectClass::Network => "NETWORK",
            SideEffectClass::ExternalSideEffect => "EXTERNAL_SIDE_EFFECT",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "READ_ONLY" => Some(Self::ReadOnly),
            "WORKSPACE_MUTATION" => Some(Self::WorkspaceMutation),
            "PROCESS" => Some(Self::Process),
            "NETWORK" => Some(Self::Network),
            "EXTERNAL_SIDE_EFFECT" => Some(Self::ExternalSideEffect),
            _ => None,
        }
    }

    /// Whether executing the tool can change state outside the process image.
    pub const fn mutates(self) -> bool {
        !matches!(self, SideEffectClass::ReadOnly)
    }
}

/// Default policy class suggested by a tool descriptor. The policy engine may
/// tighten it per rule; it may never silently loosen it (G04 §8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum PolicyClass {
    Allow,
    Ask,
    Deny,
}

impl PolicyClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            PolicyClass::Allow => "ALLOW",
            PolicyClass::Ask => "ASK",
            PolicyClass::Deny => "DENY",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "ALLOW" => Some(Self::Allow),
            "ASK" => Some(Self::Ask),
            "DENY" => Some(Self::Deny),
            _ => None,
        }
    }
}

/// Timeout policy of a tool (bounded by the task budget).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolTimeoutPolicy {
    pub default_ms: u64,
    pub max_ms: u64,
}

impl ToolTimeoutPolicy {
    pub const fn new(default_ms: u64, max_ms: u64) -> Self {
        Self { default_ms, max_ms }
    }

    pub fn clamp(&self, requested_ms: Option<u64>) -> u64 {
        requested_ms
            .unwrap_or(self.default_ms)
            .clamp(1, self.max_ms.max(1))
    }
}

/// Output policy: what stays inline and what must spill to an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOutputPolicy {
    pub max_inline_bytes: u64,
    pub max_total_bytes: u64,
}

impl ToolOutputPolicy {
    pub const fn new(max_inline_bytes: u64, max_total_bytes: u64) -> Self {
        Self {
            max_inline_bytes,
            max_total_bytes,
        }
    }
}

/// Runtime descriptor of one tool. Only descriptors whose capabilities are
/// satisfied in the current profile are advertised to the model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolDefinition {
    pub tool_id: String,
    pub version: u32,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    pub side_effect_class: SideEffectClass,
    /// Whether executing the tool starts an OS process. Process isolation is
    /// enforced from this flag even when the tool itself is READ_ONLY (for
    /// example `git status`), so a process can never bypass the sandbox by
    /// being classified as a read.
    #[serde(default)]
    pub spawns_process: bool,
    #[serde(default)]
    pub required_capabilities: Vec<String>,
    pub default_policy_class: PolicyClass,
    pub timeout: ToolTimeoutPolicy,
    pub output_limit: ToolOutputPolicy,
}

impl ToolDefinition {
    /// Stable `tool_id@version` binding used by approvals and ledger rows.
    pub fn qualified_id(&self) -> String {
        format!("{}@{}", self.tool_id, self.version)
    }
}

/// A logical tool request (model proposal or trusted command). Identity is
/// assigned by Rust; the caller-supplied ids are only correlation metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCallRequest {
    pub tool_id: String,
    #[serde(default)]
    pub arguments: Value,
}

/// Fully normalized and hashed operation. Immutable once created.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolOperation {
    pub operation_id: OperationId,
    pub tool_call_id: ToolCallId,
    pub session_id: SessionId,
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    pub tool_id: String,
    pub tool_version: u32,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    /// Canonical arguments (keys sorted, no whitespace).
    pub arguments: Value,
    /// SHA-256 of the canonical arguments.
    pub arguments_hash: String,
    pub side_effect_class: SideEffectClass,
    pub state: ToolOperationState,
    pub created_at: Timestamp,
}

/// Argument canonicalization/hash failures. Adapters map these into their own
/// error taxonomy (the pre-P06 `ContractError` bridge lives in
/// `wind-contracts`).
#[derive(Debug, Error)]
pub enum ToolArgumentError {
    #[error("invalid field arguments: tool arguments must be a JSON object")]
    NotAnObject,
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
}

/// Canonical JSON for operation arguments: must be an object; object keys are
/// serialized in sorted order by `serde_json`'s default map.
pub fn canonical_arguments(arguments: &Value) -> Result<String, ToolArgumentError> {
    if !arguments.is_object() {
        return Err(ToolArgumentError::NotAnObject);
    }
    serde_json::to_string(arguments).map_err(ToolArgumentError::from)
}

/// Stable SHA-256 of canonical arguments. Equal normalized arguments always
/// produce the same hash.
pub fn arguments_hash(arguments: &Value) -> Result<String, ToolArgumentError> {
    let canonical = canonical_arguments(arguments)?;
    let digest = Sha256::digest(canonical.as_bytes());
    Ok(hex(&digest))
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Build an empty JSON object (arguments default).
pub fn empty_arguments() -> Value {
    Value::Object(Map::new())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_arguments_hash_is_order_insensitive() {
        let a = json!({"path": "src/main.rs", "start": 1, "options": {"b": 2, "a": 1}});
        let b = json!({"options": {"a": 1, "b": 2}, "start": 1, "path": "src/main.rs"});
        assert_eq!(arguments_hash(&a).unwrap(), arguments_hash(&b).unwrap());
        assert_eq!(
            canonical_arguments(&a).unwrap(),
            r#"{"options":{"a":1,"b":2},"path":"src/main.rs","start":1}"#
        );
    }

    #[test]
    fn arguments_must_be_an_object() {
        assert!(matches!(
            arguments_hash(&json!([1, 2])),
            Err(ToolArgumentError::NotAnObject)
        ));
        assert!(matches!(
            arguments_hash(&json!("plain")),
            Err(ToolArgumentError::NotAnObject)
        ));
    }

    #[test]
    fn changed_value_changes_hash() {
        let a = json!({"path": "a.rs"});
        let b = json!({"path": "b.rs"});
        assert_ne!(arguments_hash(&a).unwrap(), arguments_hash(&b).unwrap());
    }
}
