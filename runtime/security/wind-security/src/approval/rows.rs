//! Approval persistence rows owned by the security capability (P13).
//!
//! Moved from `wind-adapters::persistence`: the approval runtime and the
//! façade return these records directly, so the capability owns their shape.
//! The adapter keeps the SQL mapping under
//! [`crate::ports::ApprovalStore`].

use crate::approval::state::ApprovalState;
use wind_kernel::{OperationId, PrincipalId, Timestamp, WorkspaceId};

#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalRequestRow {
    pub approval_id: String,
    pub operation_id: OperationId,
    pub tool_id: String,
    pub tool_version: u32,
    pub arguments_hash: String,
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    pub scope: String,
    pub state: ApprovalState,
    pub created_at: Timestamp,
    pub expires_at: Timestamp,
    pub resolved_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ApprovalDecisionRow {
    pub decision_id: String,
    pub approval_id: String,
    pub approved: bool,
    pub principal_id: PrincipalId,
    pub reason: Option<String>,
    pub decided_at: Timestamp,
    pub consumed_at: Option<Timestamp>,
}
