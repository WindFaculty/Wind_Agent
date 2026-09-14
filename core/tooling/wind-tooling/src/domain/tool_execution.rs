//! Execution-facing tool contracts (moved from `wind-contracts` at P11).
//!
//! These shapes describe what an executor receives and what the pipeline
//! records afterwards. They carry no authority: policy, approval and sandbox
//! decisions happen before a `ToolExecutionContext` exists.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use wind_kernel::{
    OperationId, PrincipalId, RuntimeError, SessionId, TaskId, Timestamp, TurnId, WorkspaceId,
};

use crate::domain::{EffectStatus, ExecutionOutcome, ToolEvidence, ToolOutput};

/// Terminal (or UNKNOWN) outcome of one attempt; independent of whether a side
/// effect was actually applied (`EffectStatus`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolExecutionReceipt {
    pub operation_id: OperationId,
    pub attempt_id: String,
    pub execution_outcome: ExecutionOutcome,
    pub effect_status: EffectStatus,
    pub output: ToolOutput,
    #[serde(default)]
    pub evidence: Vec<ToolEvidence>,
    #[serde(default)]
    pub error: Option<RuntimeError>,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub duration_ms: u64,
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
    pub workspace_root: PathBuf,
    pub sandbox_profile: String,
}
