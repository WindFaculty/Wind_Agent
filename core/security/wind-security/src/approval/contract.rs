//! Approval contracts (G04-09), moved from `wind-contracts` at P11.
//!
//! One approval request binds to exactly one operation; there is no
//! "approve forever" scope in the MVP. Persistence lives in `runtime.rs`.

use crate::approval::state::ApprovalState;
use serde::{Deserialize, Serialize};
use wind_kernel::{OperationId, PrincipalId, Timestamp, WorkspaceId};

/// One approval request bound to exactly one operation.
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
