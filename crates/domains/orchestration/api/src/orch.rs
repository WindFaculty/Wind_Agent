use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{
    ChangeSetId, Event, ModelRef, OrchDispatchId, OrchGateId, OrchMessageId, OrchRunId, OrchTaskId,
    SafeU64, SessionId, optional,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchTaskState {
    Pending,
    Ready,
    Dispatched,
    Completed,
    Failed,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchDispatchState {
    Pending,
    Dispatched,
    Completed,
    Failed,
    CircuitBroken,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchWorkerState {
    Starting,
    Ready,
    StartUnknown,
    Stopping,
    StopUnknown,
    Succeeded,
    Failed,
    Stopped,
    Abandoned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchGateState {
    Pending,
    Resolved,
    Timeout,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchMessageKind {
    WorkerDone,
    Question,
    Answer,
    Escalation,
    Status,
    Gate,
    Stuck,
    Approval,
}

/// Structured decision for an orchestration worker approval (PH11). Sent as
/// `decision` on `orch_reply` / `orch/message.reply`; never parsed from body.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchApprovalDecision {
    Allow,
    Deny,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchOutcome {
    Succeeded,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchIsolation {
    Shared,
    Worktree,
}

/// Task kind (PH22): company tasks reuse the orchestration task table and
/// distinguish work, independent review and CEO synthesis tasks. Older tasks
/// deserialize as `work`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchTaskKind {
    #[default]
    Work,
    Review,
    Synthesis,
}

/// One orchestration run (a coordinator session's DAG of tasks).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRun {
    pub id: OrchRunId,
    pub objective: String,
    pub coordinator_session_id: SessionId,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// One task in a run's DAG.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchTask {
    pub id: OrchTaskId,
    pub run_id: OrchRunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub parent_id: Option<OrchTaskId>,
    #[serde(default)]
    pub kind: OrchTaskKind,
    pub title: String,
    pub spec: String,
    pub deps: Vec<OrchTaskId>,
    pub state: OrchTaskState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub result: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub note: Option<String>,
    /// Number of dispatches created for this task so far; starts at 0.
    pub attempt: SafeU64,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// One dispatch of a task to a worker (a retry points back via `retry_of`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchDispatch {
    pub id: OrchDispatchId,
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub retry_of: Option<OrchDispatchId>,
    pub state: OrchDispatchState,
    pub worker: OrchWorker,
    pub depth: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub outcome: Option<OrchOutcome>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub summary: Option<String>,
    pub files_modified: Vec<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub changeset_id: Option<ChangeSetId>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

/// The worker a dispatch runs on. `agent` is `internal`, `codex`,
/// `claude_code` or `acp:<name>`; the host validates it, so it stays a string
/// on the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorker {
    pub agent: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub model_ref: Option<ModelRef>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub effort: Option<String>,
    /// Loại việc (`code`, `web`, `docs`, `desktop`, `media`); không có thì
    /// worker giữ hành vi mặc định.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub kind: Option<String>,
    pub isolation: OrchIsolation,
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
    pub session_id: Option<SessionId>,
    pub state: OrchWorkerState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_error: Option<String>,
}

/// One message in a run's mailbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessage {
    pub id: OrchMessageId,
    pub run_id: OrchRunId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub dispatch_id: Option<OrchDispatchId>,
    pub kind: OrchMessageKind,
    /// Sender: `agent:<worker>`, `coordinator`, `human` or `system`
    /// (host-generated only, e.g. escalation/stuck; never accepted from a tool).
    #[serde(rename = "from")]
    pub r#from: String,
    /// Recipient: `run:<id>`, `dispatch:<id>`, `@all`, `@idle` or `@<agent>`.
    pub to: String,
    pub subject: String,
    pub body: String,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub thread_id: Option<String>,
    pub created_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub delivered_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub acknowledged_ms: Option<SafeU64>,
}

/// One question a worker or the run raises for the human/coordinator to
/// resolve.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchGate {
    pub id: OrchGateId,
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    pub question: String,
    pub options: Vec<String>,
    pub state: OrchGateState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolution: Option<String>,
    pub created_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub resolved_ms: Option<SafeU64>,
}

/// One change pushed over `orch/update`. Tagged with `type`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum OrchChange {
    RunUpserted { run: OrchRun },
    TaskUpserted { task: OrchTask },
    DispatchUpserted { dispatch: OrchDispatch },
    MessageAdded { message: OrchMessage },
    GateUpserted { gate: OrchGate },
}

/// `request_id` is generated by the client to deduplicate the action; a
/// repeated id returns the original receipt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchMessageReplyParams {
    pub message_id: OrchMessageId,
    pub body: String,
    pub request_id: String,
    /// Required when the original message is a host `approval`; must be absent
    /// for `question` messages (PH11).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub decision: Option<OrchApprovalDecision>,
}

/// Host-to-UI notification: an orchestration run changed (DOC-AUTO-004 PH02).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchUpdateNotification {
    pub run_id: OrchRunId,
    pub change: OrchChange,
}

impl Event for OrchUpdateNotification {}

/// A run with everything in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRunGetResult {
    pub run: OrchRun,
    pub tasks: Vec<OrchTask>,
    pub dispatches: Vec<OrchDispatch>,
    pub gates: Vec<OrchGate>,
}
