use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_policy_api::PermissionCategory;
use windagent_scm_api::WorktreeRegistryEntry;
use windagent_session_api::{SessionMode, TokenUsage};
use windagent_types::{
    ChangeSetId, CompanyTaskId, EmployeeId, Event, ItemId, ModelRef, OrchDispatchId, RunId,
    SafeU64, ScheduleId, SessionId, WorkspaceId, optional,
};

pub use windagent_types::RunState;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MergeState {
    #[default]
    None,
    PendingReview,
    Merged,
    Conflict,
    Cleaned,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunIsolation {
    Shared,
    #[default]
    Worktree,
}

/// Action a background run stopped on, awaiting a human (DES-G5-303/314).
/// `action_key` is the hash of category + normalised details; no approval
/// token ever travels on the wire for background approvals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PendingApproval {
    pub category: PermissionCategory,
    pub reason: String,
    pub details: String,
    pub action_key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunSummary {
    pub id: RunId,
    pub schedule_id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub state: RunState,
    pub due_at_ms: SafeU64,
    pub catch_up: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_id: Option<SessionId>,
    pub attempt: SafeU64,
    pub turns_used: SafeU64,
    pub tokens_used: SafeU64,
    /// Decimal string, USD.
    pub spent_usd: String,
    pub merge_state: MergeState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub stop_reason: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub started_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub finished_at_ms: Option<SafeU64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ActivityPhase {
    Thinking,
    Tool,
    Blocked,
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpDiffEntry {
    pub path: String,
    pub added_lines: SafeU64,
    pub removed_lines: SafeU64,
}

/// Live ACP session projection for the manager (DES-G5-312); derived only,
/// never the source of truth (the session timeline is).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpActivity {
    pub phase: ActivityPhase,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub current_tool: Option<String>,
    pub diff_by_path: Vec<AcpDiffEntry>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub usage: Option<TokenUsage>,
}

/// Full run row plus the config snapshot taken at materialize time and the
/// derived fields the manager detail view needs (DES-G5-303/313). Internal
/// claim/lease columns are deliberately not on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunDetail {
    pub id: RunId,
    pub schedule_id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub state: RunState,
    pub due_at_ms: SafeU64,
    pub catch_up: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_id: Option<SessionId>,
    pub attempt: SafeU64,
    pub turns_used: SafeU64,
    pub tokens_used: SafeU64,
    /// Decimal string, USD.
    pub spent_usd: String,
    pub merge_state: MergeState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub stop_reason: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub started_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub finished_at_ms: Option<SafeU64>,
    pub prompt: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    #[serde(default)]
    pub delegate_agents: Vec<String>,
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub pending_approval: Option<PendingApproval>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub checkpoint_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub summary_item_id: Option<ItemId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub worktree_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub activity: Option<AcpActivity>,
    #[serde(default)]
    pub leftover_worktrees: Vec<WorktreeRegistryEntry>,
}

/// One background-approval inbox entry (DES-G5-314): either a projection of
/// a run row in `needs_approval` or a company review escalation approval,
/// never an interactive-session approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalEntry {
    pub run_id: RunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_id: Option<SessionId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub schedule_id: Option<ScheduleId>,
    pub category: PermissionCategory,
    pub reason: String,
    pub details: String,
    pub action_key: String,
    pub since_at_ms: SafeU64,
    /// Present for orchestration worker approvals (PH11); `None` for
    /// background-run and company approvals.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub dispatch_id: Option<OrchDispatchId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub task_id: Option<CompanyTaskId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub review_of: Option<CompanyTaskId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub requested_by: Option<EmployeeId>,
}

/// `approvals/decide` decision (DES-G5-314): one-shot, never persistent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RunApprovalDecision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsDecideParams {
    pub run_id: RunId,
    pub action_key: String,
    pub decision: RunApprovalDecision,
    /// Orchestration dispatch id (PH11) to disambiguate two worker approvals
    /// sharing `(run_id, action_key)`; absent for background/company rows.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub dispatch_id: Option<OrchDispatchId>,
    /// Optional message for the run, stored in its log like a session steer.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub comment: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsDecideResult {
    pub run_id: RunId,
    pub state: RunState,
}

/// Host-to-UI notification: a run changed state (DES-G5-314).
/// Refresh via `run/list`, `run/get` or `manager/summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunsChangedNotification {
    pub run_id: RunId,
    pub schedule_id: ScheduleId,
    pub state: RunState,
}

impl Event for RunsChangedNotification {}

/// Host-to-UI notification: the background approval inbox size changed
/// (DES-G5-314). Refresh via `approvals/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsChangedNotification {
    pub pending_count: SafeU64,
}

impl Event for ApprovalsChangedNotification {}
