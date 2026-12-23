//! One inbox for every approval, from chat turns and from background runs.

use windagent_api_macros::dto;

use crate::value::{
    ApprovalId, Cursor, Empty, OrchestrationRunId, RunId, SafeU64, SessionId, ToolCallId, TurnId,
    Watermark, WorkerId, WorkspaceId,
};

crate::methods! {
    group A;
    /// Lists approvals, newest first.
    query "approval.list" ApprovalList(ApprovalListParams) -> ApprovalListResult, v3 ["approvals/list"];
    /// Answers one approval. Fails with `approval_expired` when it no longer waits.
    command "approval.decide" ApprovalDecide(ApprovalDecideParams) -> Empty,
        v3 ["permission/respond", "approvals/decide"];
}

crate::topics! {
    /// Approval requests and answers from every source.
    single "approval" ApprovalTopic => ApprovalEvent;
}

#[dto]
pub enum ApprovalState {
    Pending,
    Allowed,
    Denied,
    Expired,
    Cancelled,
}

#[dto]
pub enum ApprovalCategory {
    Command,
    Delete,
    InstallOrDownload,
    OutsideWorkspace,
    GitRemoteOrReset,
    SecretFile,
    ExternalAgent,
    PrivateNetwork,
    BrowserSubmit,
    BrowserCredential,
    BrowserDownload,
    Budget,
    DesktopControl,
    /// Result of a background run waiting to be merged.
    Merge,
    Other,
}

/// Where the request comes from. At least one of the ids is set.
#[dto]
#[derive(Default)]
pub struct ApprovalSource {
    pub workspace_id: Option<WorkspaceId>,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub tool_call_id: Option<ToolCallId>,
    pub run_id: Option<RunId>,
    pub orchestration_run_id: Option<OrchestrationRunId>,
    pub worker_id: Option<WorkerId>,
    /// Name to show, such as the title of the worker's task.
    pub label: Option<String>,
}

#[dto]
pub struct Approval {
    pub approval_id: ApprovalId,
    pub state: ApprovalState,
    pub category: ApprovalCategory,
    pub source: ApprovalSource,
    /// What will happen if it is allowed, in Vietnamese.
    pub summary: String,
    pub paths: Vec<String>,
    pub command: Option<String>,
    /// `true` when `remember` may be sent with the answer.
    pub can_remember: bool,
    pub created_ms: SafeU64,
    pub expires_ms: Option<SafeU64>,
    pub decided_ms: Option<SafeU64>,
}

#[dto]
pub struct ApprovalListParams {
    pub state: Option<ApprovalState>,
    pub session_id: Option<SessionId>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct ApprovalListResult {
    pub items: Vec<Approval>,
    pub next_cursor: Option<Cursor>,
    pub watermark: Watermark,
}

#[dto]
pub enum ApprovalDecision {
    Allow,
    Deny,
}

#[dto]
pub struct ApprovalDecideParams {
    pub approval_id: ApprovalId,
    pub decision: ApprovalDecision,
    /// Allow the same tool call without asking next time.
    pub remember: Option<bool>,
    /// Passed on to the agent or the run.
    pub comment: Option<String>,
}

#[dto(tag = "type", content = "data")]
pub enum ApprovalEvent {
    #[serde(rename = "approval.requested")]
    Requested(Approval),
    /// Answered, expired or cancelled; see `state`.
    #[serde(rename = "approval.resolved")]
    Resolved(Approval),
}
