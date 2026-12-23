//! Schedules, background runs, triggers, the attention inbox and insights.

use windagent_api_macros::dto;

use crate::ns::session::{SessionMode, TokenUsage};
use crate::value::{
    ApprovalId, AttentionId, ChangeId, CheckpointId, Cursor, Empty, InsightId, ItemId, JobAccepted,
    ModelRef, RunId, SafeU64, ScheduleId, SessionId, TriggerId, Watermark, WorkspaceId,
};

crate::methods! {
    group C;
    /// Lists schedules, optionally of one workspace, newest first.
    query "schedule.list" ScheduleList(ScheduleListParams) -> ScheduleListResult, v3 ["schedule/list"];
    /// Creates a schedule, or replaces the one with the same id; `expected_revision` must match.
    command "schedule.upsert" ScheduleUpsert(ScheduleUpsertParams) -> Schedule, v3 ["schedule/upsert"];
    /// Deletes a schedule and its upcoming runs.
    command "schedule.remove" ScheduleRemove(ScheduleIdParams) -> Empty, v3 ["schedule/remove"];
    /// Starts a background run of the schedule now; the result is the new run.
    command "schedule.run_now" ScheduleRunNow(ScheduleIdParams) -> Run, v3 ["schedule/run_now"];
    /// Pauses or unpauses the schedule without changing its settings.
    command "schedule.pause" SchedulePause(SchedulePauseParams) -> Schedule, v3 ["schedule/pause"];
    /// Switches background runs on or off for the host.
    command "schedule.background.set" ScheduleBackgroundSet(ScheduleBackgroundSetParams) -> Empty, v3 ["background/set_enabled"];
    /// Lists background runs, newest first, optionally filtered.
    query "run.list" RunList(RunListParams) -> RunListResult, v3 ["run/list"];
    /// Reads one background run with its settings and live activity.
    query "run.get" RunGet(RunGetParams) -> RunGetResult, v3 ["run/get"];
    /// Cancels a background run that has not finished.
    command "run.cancel" RunCancel(RunGetParams) -> Run, v3 ["run/cancel"];
    /// Starts a fresh attempt of a failed or interrupted run.
    command "run.retry" RunRetry(RunGetParams) -> Run, v3 ["run/retry"];
    /// Lists triggers, optionally of one workspace.
    query "trigger.list" TriggerList(TriggerListParams) -> TriggerListResult, v3 ["orch/trigger.list"];
    /// Creates or replaces a trigger; `expected_revision` must match when `trigger_id` is set.
    command "trigger.upsert" TriggerUpsert(TriggerUpsertParams) -> Trigger, v3 ["orch/trigger.upsert"];
    /// Deletes a trigger.
    command "trigger.remove" TriggerRemove(TriggerRemoveParams) -> Empty, v3 ["orch/trigger.remove"];
    /// Polls the trigger once for new events.
    command "trigger.poll" TriggerPoll(TriggerPollParams) -> TriggerPollResult, v3 ["orch/trigger.poll"];
    /// Lists the attention inbox, newest first.
    query "attention.list" AttentionList(Empty) -> AttentionListResult, v3 ["orch/attention.list"];
    /// Marks an attention item as seen; dismissing twice keeps the first time.
    command "attention.dismiss" AttentionDismiss(AttentionDismissParams) -> AttentionItem, v3 ["orch/attention.dismiss"];
    /// Lists the latest insight reports, newest first, optionally of one workspace.
    query "insight.list" InsightList(InsightListParams) -> InsightListResult, v3 ["look_around/list"];
    /// Starts an insight report now; `Job.result` is the new `InsightReport`.
    job "insight.run_now" InsightRunNow(Empty) -> JobAccepted => InsightReport, v3 ["look_around/run_now"];
    /// Dismisses one insight report.
    command "insight.dismiss" InsightDismiss(InsightDismissParams) -> InsightReport, v3 ["look_around/dismiss"];
}

crate::topics! {
    /// Schedules, background runs, triggers, the attention inbox and insights.
    single "run" RunTopic => RunEvent;
}

#[dto]
pub enum RunIsolation {
    Shared,
    Worktree,
}

#[dto]
pub enum SessionReuse {
    Fresh,
    Pinned,
    Thread,
}

/// When a schedule fires: once, every interval or on a 5-field cron expression.
#[dto]
pub enum ScheduleTrigger {
    At {
        at_ms: SafeU64,
    },
    Every {
        every_ms: SafeU64,
    },
    Cron {
        expr: String,
        timezone: Option<String>,
    },
}

/// Bounds the host enforces when a schedule fires; unset fields are unbounded.
#[dto]
#[derive(Default)]
pub struct SchedulePolicy {
    pub max_runs_per_day: Option<u32>,
    pub cooldown_ms: Option<SafeU64>,
    pub expires_at_ms: Option<SafeU64>,
}

/// What the user fills in when creating or editing a schedule.
#[dto]
pub struct ScheduleInput {
    /// Absent creates a new schedule.
    pub schedule_id: Option<ScheduleId>,
    pub name: String,
    pub enabled: bool,
    pub trigger: ScheduleTrigger,
    pub workspace_id: WorkspaceId,
    pub prompt: String,
    /// Automatic model when omitted.
    pub model_ref: Option<ModelRef>,
    /// `normal` when omitted.
    pub mode: Option<SessionMode>,
    /// `worktree` when omitted.
    pub isolation: Option<RunIsolation>,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u32>,
    pub per_run_max_tokens: Option<SafeU64>,
    pub per_run_timeout_ms: Option<SafeU64>,
    /// No bounds when omitted.
    pub policy: Option<SchedulePolicy>,
    /// `fresh` when omitted.
    pub session_reuse: Option<SessionReuse>,
}

#[dto]
pub struct Schedule {
    pub schedule_id: ScheduleId,
    pub name: String,
    pub enabled: bool,
    /// Paused by `schedule.pause`; a paused schedule does not fire.
    pub paused: bool,
    pub trigger: ScheduleTrigger,
    pub workspace_id: WorkspaceId,
    pub prompt: String,
    /// Automatic model when omitted.
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u32>,
    pub per_run_max_tokens: Option<SafeU64>,
    pub per_run_timeout_ms: Option<SafeU64>,
    pub policy: SchedulePolicy,
    pub session_reuse: SessionReuse,
    pub next_run_at_ms: Option<SafeU64>,
    pub last_run_at_ms: Option<SafeU64>,
    pub last_outcome: Option<RunState>,
    pub run_count: SafeU64,
    pub skipped_count: SafeU64,
    /// Warnings about the prompt, in Vietnamese.
    pub warnings: Vec<String>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
    pub revision: SafeU64,
}

#[dto]
pub struct ScheduleListParams {
    pub workspace_id: Option<WorkspaceId>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct ScheduleListResult {
    pub items: Vec<Schedule>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `run`.
    pub watermark: Watermark,
}

#[dto]
pub struct ScheduleUpsertParams {
    pub schedule: ScheduleInput,
    /// Required when `schedule.schedule_id` is set.
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ScheduleIdParams {
    pub schedule_id: ScheduleId,
}

#[dto]
pub struct SchedulePauseParams {
    pub schedule_id: ScheduleId,
    pub paused: bool,
}

#[dto]
pub struct ScheduleBackgroundSetParams {
    pub enabled: bool,
}

#[dto]
pub enum RunState {
    Queued,
    Running,
    NeedsApproval,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

#[dto]
pub enum MergeState {
    None,
    PendingReview,
    Merged,
    Conflict,
    Cleaned,
}

#[dto]
pub struct Run {
    pub run_id: RunId,
    pub schedule_id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub state: RunState,
    pub due_at_ms: SafeU64,
    /// `true` when the run caught up on an occurrence the host missed.
    pub catch_up: bool,
    pub session_id: Option<SessionId>,
    pub attempt: u32,
    pub turns_used: u32,
    pub tokens_used: SafeU64,
    /// Decimal string in US dollars, such as `"0.42"`.
    pub cost_usd: String,
    pub merge_state: MergeState,
    /// Approval from `approval.*` waiting for the owner; set while state is `needs_approval`.
    pub approval_id: Option<ApprovalId>,
    /// Why the run stopped, such as `max_turns` or `budget_exhausted`.
    pub stop_reason: Option<String>,
    /// Why the run failed, in Vietnamese.
    pub error: Option<String>,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
}

#[dto]
pub enum RunActivityPhase {
    Thinking,
    Tool,
    Blocked,
    Done,
}

#[dto]
pub struct RunFileDelta {
    pub path: String,
    pub added_lines: SafeU64,
    pub removed_lines: SafeU64,
}

/// Live state of an external agent while a run is going on.
#[dto]
pub struct RunActivity {
    pub phase: RunActivityPhase,
    /// Tool the agent is running now.
    pub current_tool: Option<String>,
    pub changes: Vec<RunFileDelta>,
    pub usage: Option<TokenUsage>,
}

#[dto]
pub struct RunGetParams {
    pub run_id: RunId,
}

#[dto]
pub struct RunGetResult {
    pub run: Run,
    /// The prompt the schedule fired with.
    pub prompt: String,
    /// Automatic model when omitted.
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    /// Checkpoint taken before the run changed shared files.
    pub checkpoint_id: Option<CheckpointId>,
    /// Session item with the run's summary.
    pub summary_item_id: Option<ItemId>,
    /// Changeset with the files the run changed.
    pub change_id: Option<ChangeId>,
    pub activity: Option<RunActivity>,
}

#[dto]
pub struct RunListParams {
    pub workspace_id: Option<WorkspaceId>,
    pub schedule_id: Option<ScheduleId>,
    pub state: Option<RunState>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct RunListResult {
    pub items: Vec<Run>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `run`.
    pub watermark: Watermark,
}

#[dto]
pub enum TriggerKind {
    GithubPoll,
    Webhook,
}

#[dto]
pub enum GithubPollEvent {
    PrOpened,
    CheckFailed,
    Mention,
}

#[dto]
pub struct GithubPoll {
    /// Repository slug `owner/name`.
    pub repo: String,
    pub events: Vec<GithubPollEvent>,
    /// Only check failures of pull requests into this branch.
    pub branch: Option<String>,
    /// Host default when omitted.
    pub poll_interval_ms: Option<SafeU64>,
    /// Login mentioned in comments; resolved from the signed-in GitHub user when omitted.
    pub mention_login: Option<String>,
}

#[dto]
pub struct Webhook {
    /// GitHub event keys such as `pull_request.opened`; every supported event when empty.
    pub event_filter: Vec<String>,
    /// Login mentioned in comments; any `@login` mention counts when omitted.
    pub mention_login: Option<String>,
}

#[dto]
pub struct TriggerTemplate {
    pub objective_template: String,
    pub task_title_template: String,
    /// Must contain `{untrusted_content}`; the event text is placed there.
    pub task_spec_template: String,
    /// Runner of the worker the trigger starts, such as `internal` or `codex`.
    pub runner: String,
    pub isolation: RunIsolation,
    /// Automatic model when omitted.
    pub model_ref: Option<ModelRef>,
    pub max_runs_per_hour: u32,
    pub cooldown_ms: SafeU64,
}

/// What the user fills in when creating or editing a trigger.
#[dto]
pub struct TriggerInput {
    /// Absent creates a new trigger.
    pub trigger_id: Option<TriggerId>,
    pub name: String,
    pub enabled: bool,
    pub kind: TriggerKind,
    pub workspace_id: WorkspaceId,
    /// Set for a `github_poll` trigger.
    pub github_poll: Option<GithubPoll>,
    /// Set for a `webhook` trigger.
    pub webhook: Option<Webhook>,
    pub template: TriggerTemplate,
    /// GitHub logins allowed to trigger; at least one.
    pub allowed_actors: Vec<String>,
}

#[dto]
pub struct TriggerPollState {
    pub etag: Option<String>,
    pub cursor: Option<String>,
    pub last_poll_at_ms: Option<SafeU64>,
    pub next_poll_at_ms: Option<SafeU64>,
    /// Runs this trigger has created so far.
    pub runs_created: SafeU64,
    pub backoff_until_ms: Option<SafeU64>,
    pub consecutive_failures: u32,
    /// Why the last poll failed, in Vietnamese.
    pub last_error: Option<String>,
    /// The trigger needs a GitHub login before it can poll.
    pub auth_required: bool,
}

#[dto]
pub struct Trigger {
    pub trigger_id: TriggerId,
    pub name: String,
    pub enabled: bool,
    pub kind: TriggerKind,
    pub workspace_id: WorkspaceId,
    /// Set for a `github_poll` trigger.
    pub github_poll: Option<GithubPoll>,
    /// Set for a `webhook` trigger.
    pub webhook: Option<Webhook>,
    pub template: TriggerTemplate,
    /// GitHub logins allowed to trigger; at least one.
    pub allowed_actors: Vec<String>,
    /// A webhook secret is stored; the secret itself is never returned.
    pub has_secret: bool,
    /// Latest poll state; absent for a webhook trigger.
    pub poll: Option<TriggerPollState>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
    pub revision: SafeU64,
}

#[dto]
pub struct TriggerListParams {
    pub workspace_id: Option<WorkspaceId>,
}

#[dto]
pub struct TriggerListResult {
    pub items: Vec<Trigger>,
    /// Position in topic `run`.
    pub watermark: Watermark,
}

#[dto]
pub struct TriggerUpsertParams {
    pub trigger: TriggerInput,
    /// Write-only webhook secret, 16 to 256 printable ASCII characters; stored in the credential store.
    pub webhook_secret: Option<String>,
    /// Required when `trigger.trigger_id` is set.
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct TriggerRemoveParams {
    pub trigger_id: TriggerId,
}

#[dto]
pub struct TriggerPollParams {
    pub trigger_id: TriggerId,
}

#[dto]
pub enum TriggerPollStatus {
    Polled,
    NotModified,
    Disabled,
    Error,
}

#[dto]
pub struct TriggerPollResult {
    pub status: TriggerPollStatus,
    /// GitHub events the poll saw.
    pub events: u32,
    pub runs_created: u32,
    /// Why the poll failed, in Vietnamese.
    pub error: Option<String>,
}

#[dto]
pub enum AttentionKind {
    TriggerResult,
}

#[dto]
pub enum AttentionOutcome {
    Succeeded,
    Failed,
}

/// One item of the "needs you" inbox, from a trigger-origin background run.
#[dto]
pub struct AttentionItem {
    pub attention_id: AttentionId,
    pub kind: AttentionKind,
    /// Background run the item is about.
    pub run_id: RunId,
    pub workspace_id: WorkspaceId,
    pub trigger_id: TriggerId,
    pub trigger_name: String,
    pub trigger_kind: TriggerKind,
    pub event_id: String,
    /// `pr_opened`, `check_failed`, `mention`, ...
    pub event_type: String,
    pub repo: String,
    pub pr_number: Option<u32>,
    pub check_id: Option<String>,
    pub event_title: String,
    pub outcome: AttentionOutcome,
    /// Short result, in Vietnamese.
    pub summary: String,
    pub change_id: Option<ChangeId>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
    pub dismissed_ms: Option<SafeU64>,
}

#[dto]
pub struct AttentionListResult {
    pub items: Vec<AttentionItem>,
    /// Position in topic `run`.
    pub watermark: Watermark,
}

#[dto]
pub struct AttentionDismissParams {
    pub attention_id: AttentionId,
}

#[dto]
pub enum InsightStatus {
    Ok,
    InvalidOutput,
    Failed,
}

#[dto]
pub enum InsightTrigger {
    Schedule,
    Manual,
}

#[dto]
pub enum InsightRefKind {
    Run,
    Task,
    Gate,
    Approval,
    Pr,
    Ci,
    Other,
}

#[dto]
pub struct InsightSuggestion {
    pub title: String,
    pub detail: String,
    pub ref_kind: Option<InsightRefKind>,
    /// Id of the object `ref_kind` points to.
    pub ref_id: Option<String>,
    pub url: Option<String>,
}

/// How many objects an insight report looked at.
#[dto]
#[derive(Default)]
pub struct InsightInputCounts {
    pub runs: SafeU64,
    pub tasks: SafeU64,
    pub gates: SafeU64,
    pub workers: SafeU64,
    pub messages: SafeU64,
    pub approvals: SafeU64,
    pub runs_awaiting_approval: SafeU64,
    pub pull_requests: SafeU64,
    pub checks: SafeU64,
}

#[dto]
pub struct InsightReport {
    pub insight_id: InsightId,
    pub created_ms: SafeU64,
    pub trigger: InsightTrigger,
    pub workspace_id: Option<WorkspaceId>,
    pub model_ref: Option<ModelRef>,
    pub status: InsightStatus,
    /// Short summary, in Vietnamese.
    pub summary: String,
    pub suggestions: Vec<InsightSuggestion>,
    pub input_counts: InsightInputCounts,
    pub dismissed_ms: Option<SafeU64>,
}

#[dto]
pub struct InsightListParams {
    pub workspace_id: Option<WorkspaceId>,
}

#[dto]
pub struct InsightListResult {
    pub items: Vec<InsightReport>,
    /// Position in topic `run`.
    pub watermark: Watermark,
}

#[dto]
pub struct InsightDismissParams {
    pub insight_id: InsightId,
}

#[dto(tag = "type", content = "data")]
pub enum RunEvent {
    #[serde(rename = "schedule.updated")]
    ScheduleUpdated(Schedule),
    #[serde(rename = "schedule.removed")]
    ScheduleRemoved { schedule_id: ScheduleId },
    #[serde(rename = "run.updated")]
    RunUpdated(Run),
    #[serde(rename = "trigger.updated")]
    TriggerUpdated(Trigger),
    #[serde(rename = "trigger.removed")]
    TriggerRemoved { trigger_id: TriggerId },
    /// An attention item was added or dismissed.
    #[serde(rename = "attention.updated")]
    AttentionUpdated(AttentionItem),
    /// An insight report was stored or dismissed.
    #[serde(rename = "insight.updated")]
    InsightUpdated(InsightReport),
}
