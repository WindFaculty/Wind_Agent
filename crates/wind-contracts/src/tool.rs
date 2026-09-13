//! G04 tool runtime contracts.
//!
//! P06 moved the tool domain (descriptor, operation, canonical arguments and
//! hash) to `wind-tooling` (`core/tooling/wind-tooling/src/domain/`); the
//! items below are re-exported explicitly for compatibility, no owner logic
//! lives here. Receipts, approval and verification contracts remain until their
//! owning capability phases (P09/P11).

use crate::error::ContractError;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_domain::{
    ApprovalState, ArtifactId, OperationId, PrincipalId, SessionId, TaskId, Timestamp, TurnId,
    VerificationState, WorkspaceId,
};
use wind_tooling::domain::ToolArgumentError;

pub use wind_tooling::domain::{
    empty_arguments, PolicyClass, SideEffectClass, ToolCallRequest, ToolDefinition, ToolOperation,
    ToolOutputPolicy, ToolTimeoutPolicy,
};

/// Canonical JSON for operation arguments (ownership: `wind-tooling`). The
/// compatibility error type stays `ContractError` for existing callers.
pub fn canonical_arguments(arguments: &Value) -> Result<String, ContractError> {
    wind_tooling::domain::canonical_arguments(arguments).map_err(map_argument_error)
}

/// Stable SHA-256 of canonical arguments (ownership: `wind-tooling`).
pub fn arguments_hash(arguments: &Value) -> Result<String, ContractError> {
    wind_tooling::domain::arguments_hash(arguments).map_err(map_argument_error)
}

fn map_argument_error(error: ToolArgumentError) -> ContractError {
    match error {
        ToolArgumentError::NotAnObject => {
            ContractError::field("arguments", "tool arguments must be a JSON object")
        }
        ToolArgumentError::Json(error) => ContractError::Json(error),
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn compatibility_argument_hashes_still_work() {
        let a = json!({"path": "src/main.rs", "start": 1});
        let b = json!({"start": 1, "path": "src/main.rs"});
        assert_eq!(arguments_hash(&a).unwrap(), arguments_hash(&b).unwrap());
        assert!(arguments_hash(&json!([1, 2])).is_err());
    }
}
