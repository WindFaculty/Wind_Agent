//! G04 tool runtime contracts: descriptors, operations, attempts, receipts,
//! approvals and verification (G04-01).
//!
//! These types are the canonical, Rust-owned representation of an operation.
//! The model may propose a tool name plus arguments; every identity, hash,
//! state and decision below is created and owned by the runtime.

use crate::error::ContractError;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use wind_domain::{
    ApprovalState, ArtifactId, OperationId, PrincipalId, SessionId, TaskId, Timestamp, ToolCallId,
    ToolOperationState, TurnId, VerificationState, WorkspaceId,
};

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

    /// Model-facing schema (`ToolSchema` in the G03 model contract).
    pub fn model_schema(&self) -> crate::dto::ToolSchema {
        crate::dto::ToolSchema {
            name: self.tool_id.clone(),
            description: self.description.clone(),
            parameters: self.input_schema.clone(),
        }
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

/// Terminal (or UNKNOWN) outcome of one attempt; independent of whether a side
/// effect was actually applied (`EffectStatus` in `dto`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolExecutionReceipt {
    pub operation_id: OperationId,
    pub attempt_id: String,
    pub execution_outcome: crate::dto::ExecutionOutcome,
    pub effect_status: crate::dto::EffectStatus,
    pub output: crate::dto::ToolOutput,
    #[serde(default)]
    pub evidence: Vec<crate::dto::ToolEvidence>,
    #[serde(default)]
    pub error: Option<wind_domain::RuntimeError>,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub duration_ms: u64,
}

/// One approval request bound to exactly one operation. There is no
/// "approve forever" scope in the MVP (G04 §9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalRequest {
    pub approval_id: String,
    pub operation_id: OperationId,
    pub tool_id: String,
    pub tool_version: u32,
    pub arguments_hash: String,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    /// Human-readable scope statement shown to the user.
    pub scope: String,
    pub state: ApprovalState,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
}

/// Decision recorded by a trusted approval channel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApprovalDecision {
    pub decision_id: String,
    pub approval_id: String,
    pub approved: bool,
    pub principal_id: PrincipalId,
    #[serde(default)]
    pub reason: Option<String>,
    pub decided_at: Timestamp,
}

/// Everything an executor is allowed to see. The client/model never builds one
/// of these directly (G04 §4).
#[derive(Debug, Clone)]
pub struct ToolExecutionContext {
    pub operation_id: OperationId,
    pub attempt_id: String,
    pub session_id: SessionId,
    pub turn_id: Option<TurnId>,
    pub task_id: Option<TaskId>,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub workspace_root: std::path::PathBuf,
    pub sandbox_profile: String,
}

/// Verification criteria shape. `kind` is a closed vocabulary owned by the
/// verification engine; unknown kinds are rejected before execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationCriterion {
    pub criterion_id: String,
    pub kind: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub params: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationRequest {
    pub verification_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    #[serde(default)]
    pub task_id: Option<TaskId>,
    pub plan_version: u32,
    pub criteria: Vec<VerificationCriterion>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationCheckResult {
    pub criterion_id: String,
    pub required: bool,
    pub passed: bool,
    /// True when the check ran at all; a skipped mandatory check never passes.
    pub executed: bool,
    pub detail: String,
    #[serde(default)]
    pub evidence: Vec<crate::dto::ToolEvidence>,
    #[serde(default)]
    pub artifact_refs: Vec<ArtifactId>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationResult {
    pub verification_id: String,
    pub state: VerificationState,
    pub results: Vec<VerificationCheckResult>,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
}

impl VerificationResult {
    /// Deterministic completion rule: every required check executed and passed.
    pub fn is_pass(&self) -> bool {
        self.state == VerificationState::Passed
            && self
                .results
                .iter()
                .filter(|result| result.required)
                .all(|result| result.executed && result.passed)
    }
}

/// Canonical JSON for operation arguments: must be an object; object keys are
/// serialized in sorted order by `serde_json`'s default map.
pub fn canonical_arguments(arguments: &Value) -> Result<String, ContractError> {
    if !arguments.is_object() {
        return Err(ContractError::field(
            "arguments",
            "tool arguments must be a JSON object",
        ));
    }
    serde_json::to_string(arguments).map_err(ContractError::from)
}

/// Stable SHA-256 of canonical arguments. Equal normalized arguments always
/// produce the same hash.
pub fn arguments_hash(arguments: &Value) -> Result<String, ContractError> {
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
        assert!(arguments_hash(&json!([1, 2])).is_err());
        assert!(arguments_hash(&json!("plain")).is_err());
    }

    #[test]
    fn changed_value_changes_hash() {
        let a = json!({"path": "a.rs"});
        let b = json!({"path": "b.rs"});
        assert_ne!(arguments_hash(&a).unwrap(), arguments_hash(&b).unwrap());
    }

    #[test]
    fn verification_pass_requires_required_checks_executed() {
        let mut result = VerificationResult {
            verification_id: "ver_1".to_string(),
            state: VerificationState::Passed,
            results: vec![VerificationCheckResult {
                criterion_id: "tests".to_string(),
                required: true,
                passed: true,
                executed: false,
                detail: "skipped".to_string(),
                evidence: vec![],
                artifact_refs: vec![],
            }],
            started_at: Timestamp::from_unix_seconds(0).unwrap(),
            finished_at: Timestamp::from_unix_seconds(1).unwrap(),
        };
        assert!(!result.is_pass());
        result.results[0].executed = true;
        assert!(result.is_pass());
    }
}
