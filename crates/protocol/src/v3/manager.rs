//! DES-G5-301..316 · Background manager: schedules, runs, approvals and the
//! ACP registry/agent surface (ADR-G5-010..012).

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::budgets::BudgetStatus;
use crate::v3::common::*;
use crate::v3::company::{CompanyTaskId, EmployeeId, TaskKind};
use crate::v3::notification::TokenUsage;
use crate::v3::orch::OrchDispatchId;
use crate::v3::session::SessionMode;
use crate::v3::settings::{AcpAgentSource, AcpInstallMethod};

pub const SCHEDULE_LIST: &str = "schedule/list";
pub const SCHEDULE_UPSERT: &str = "schedule/upsert";
pub const SCHEDULE_REMOVE: &str = "schedule/remove";
pub const SCHEDULE_RUN_NOW: &str = "schedule/run_now";
pub const SCHEDULE_PAUSE: &str = "schedule/pause";
pub const RUN_LIST: &str = "run/list";
pub const RUN_GET: &str = "run/get";
pub const RUN_CANCEL: &str = "run/cancel";
pub const RUN_RETRY: &str = "run/retry";
pub const APPROVALS_LIST: &str = "approvals/list";
pub const APPROVALS_DECIDE: &str = "approvals/decide";
pub const BACKGROUND_SET_ENABLED: &str = "background/set_enabled";
pub const MANAGER_SUMMARY: &str = "manager/summary";
pub const ACP_REGISTRY: &str = "acp/registry";
pub const ACP_AGENTS_LIST: &str = "acp/agents/list";
pub const ACP_AGENTS_PROBE: &str = "acp/agents/probe";

pub const SCHEDULES_CHANGED: &str = "schedules/changed";
pub const RUNS_CHANGED: &str = "runs/changed";
pub const APPROVALS_CHANGED: &str = "approvals/changed";

const fn zero_safe() -> SafeU64 {
    SafeU64::new(0)
}

fn default_task_kinds() -> Vec<TaskKind> {
    vec![TaskKind::Work]
}

/// Bounds for heartbeat/routine schedules (Phase 4): a daily run cap,
/// a cooldown after the last materialized run, and an expiry after
/// which the schedule disables itself. Host-enforced at materialize
/// time; every bound unset means unbounded (today's behaviour).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchedulePolicy {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_runs_per_day: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cooldown_secs: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub expires_at_ms: Option<SafeU64>,
}

/// Whether a schedule's runs may reuse one session across occurrences.
/// The field is persisted now; the executor honours `Fresh` (today's
/// behaviour) for every value until a per-schedule session mechanism
/// exists.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionReuse {
    #[default]
    Fresh,
    Pinned,
    Thread,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    Queued,
    Running,
    NeedsApproval,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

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

/// Schedule trigger (DES-G5-302): `at` once, `every` interval or 5-field cron.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ScheduleTrigger {
    At {
        at_ms: SafeU64,
    },
    Every {
        every_seconds: SafeU64,
    },
    Cron {
        expr: String,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "optional::deserialize"
        )]
        timezone: Option<String>,
    },
}

/// One schedule row (DES-G5-302). Used for both `schedule/upsert` input
/// (absent `id` creates) and list/upsert results; host-derived counters and
/// timestamps default so a composer payload may omit them, and `warnings`
/// is computed server-side from the prompt (SEC-G5-109).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub id: Option<ScheduleId>,
    pub name: String,
    pub enabled: bool,
    pub paused: bool,
    pub trigger: ScheduleTrigger,
    pub workspace_id: WorkspaceId,
    pub prompt: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    #[serde(default)]
    pub mode: SessionMode,
    #[serde(default)]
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
    pub per_run_max_turns: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub per_run_max_tokens: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub per_run_timeout_secs: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub next_run_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_run_at_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_outcome: Option<RunState>,
    #[serde(default = "zero_safe")]
    pub run_count: SafeU64,
    #[serde(default = "zero_safe")]
    pub skipped_count: SafeU64,
    #[serde(default = "zero_safe")]
    pub created_at_ms: SafeU64,
    #[serde(default = "zero_safe")]
    pub updated_at_ms: SafeU64,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Company employee this schedule runs for (Phase 4); unset for
    /// plain schedules. Legacy marker-linked schedules resolve through
    /// the prompt marker fallback in the executor.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub employee_id: Option<EmployeeId>,
    /// Task kinds this employee may claim (default `[Work]`). Only
    /// applied when `employee_id` is set.
    #[serde(default = "default_task_kinds")]
    pub task_kinds: Vec<TaskKind>,
    #[serde(default)]
    pub policy: SchedulePolicy,
    #[serde(default)]
    pub session_reuse: SessionReuse,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeState {
    Creating,
    Ready,
    Merging,
    Discarded,
    Leftover,
}

/// One durable worktree-registry row (DES-G5-307).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WorktreeRegistryEntry {
    pub worktree_id: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub run_id: Option<RunId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    pub path: String,
    pub base_head_sha: String,
    pub state: WorktreeState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
    pub created_at_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub finished_at_ms: Option<SafeU64>,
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
pub struct ScheduleListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleListResult {
    pub schedules: Vec<Schedule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleUpsertParams {
    pub schedule: Schedule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleUpsertResult {
    pub schedule: Schedule,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRemoveParams {
    pub schedule_id: ScheduleId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRemoveResult {
    pub schedule_id: ScheduleId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRunNowParams {
    pub schedule_id: ScheduleId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ScheduleRunNowResult {
    pub run_id: RunId,
    pub state: RunState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchedulePauseParams {
    pub schedule_id: ScheduleId,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchedulePauseResult {
    pub schedule_id: ScheduleId,
    pub paused: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub schedule_id: Option<ScheduleId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub state: Option<RunState>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub limit: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunListResult {
    pub runs: Vec<RunSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunGetParams {
    pub run_id: RunId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunGetResult {
    pub run: RunDetail,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunCancelParams {
    pub run_id: RunId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunCancelResult {
    pub run_id: RunId,
    pub state: RunState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunRetryParams {
    pub run_id: RunId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RunRetryResult {
    pub run_id: RunId,
    pub state: RunState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsListParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub workspace_id: Option<WorkspaceId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsListResult {
    pub approvals: Vec<ApprovalEntry>,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsDecideResult {
    pub run_id: RunId,
    pub state: RunState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSetEnabledParams {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BackgroundSetEnabledResult {
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManagerSummaryParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ManagerSummaryResult {
    pub counts_by_state: BTreeMap<RunState, SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub background_budget: Option<BudgetStatus>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub next_due_at_ms: Option<SafeU64>,
}

/// One ACP Registry catalogue entry (DES-G5-315): declares an install
/// method and parameters only; it never carries an executable shell string.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RegistryAgent {
    pub id: String,
    pub name: String,
    pub install_method: AcpInstallMethod,
    pub command: String,
    pub args: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub description: Option<String>,
}

/// Merged preset/registry/user ACP agent view (DES-G5-315); `probed` is
/// derived from the durable probe key, never from `resolved_command`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentInfo {
    pub id: String,
    pub name: String,
    pub source: AcpAgentSource,
    pub command: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolved_command: Option<String>,
    pub enabled: bool,
    pub probed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpRegistryParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub force_refresh: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpRegistryResult {
    pub agents: Vec<RegistryAgent>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub fetched_at_ms: Option<SafeU64>,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentsListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentsListResult {
    pub agents: Vec<AcpAgentInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentsProbeParams {
    pub agent_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentsProbeResult {
    pub agent_id: String,
    pub reachable: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub protocol_version: Option<SafeU64>,
    pub capabilities: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
}

/// Host-to-UI notification: a schedule was created/edited/removed/paused
/// or its next due time changed (DES-G5-314). Refresh via `schedule/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SchedulesChangedNotification {
    pub schedule_id: ScheduleId,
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

/// Host-to-UI notification: the background approval inbox size changed
/// (DES-G5-314). Refresh via `approvals/list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ApprovalsChangedNotification {
    pub pending_count: SafeU64,
}
