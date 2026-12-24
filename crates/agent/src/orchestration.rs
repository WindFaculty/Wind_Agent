//! Orchestration coordinator tools contract (DOC-AUTO-005 · DES-ORCH-010/011).
//!
//! The coordinator tools live in `crates/agent/src/tools/orch.rs` but the
//! orchestration store, lifecycle and mailbox live in `runtime-host`. The host
//! implements [`OrchestrationService`] and attaches it to every session that
//! may coordinate a Run (`Session::set_orchestration_service`), the same way
//! `spawn_agent` reaches [`crate::subagent::SubagentService`].

use futures_util::future::BoxFuture;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_orchestration_api::{
    OrchApprovalDecision, OrchDispatch, OrchDispatchState, OrchGate, OrchIsolation, OrchMessage,
    OrchOutcome, OrchTask, OrchTaskState,
};
use windagent_types::{
    OrchDispatchId, OrchMessageId, OrchRunId, OrchTaskId, SessionId, ToolCallId,
};

/// Coordinator tool names (DES-ORCH-010). Only registered for model calls in
/// `SessionMode::Orchestrate`; other modes never see or run them.
pub const ORCH_COORDINATOR_TOOL_NAMES: &[&str] = &[
    "orch_plan",
    "orch_start",
    "orch_status",
    "orch_reply",
    "orch_gate",
    "orch_stop",
    "orch_retry",
];

/// Worker-only tool names (DES-ORCH-010), attached only to orchestration
/// worker sessions by the host.
pub const ORCH_WORKER_TOOL_NAMES: &[&str] = &["orch_ask", "orch_note", "orch_done"];

/// `true` when `name` is one of the coordinator tools.
#[must_use]
pub fn is_orchestration_tool(name: &str) -> bool {
    ORCH_COORDINATOR_TOOL_NAMES.contains(&name)
}

/// `true` when `name` is one of the internal worker tools.
#[must_use]
pub fn is_worker_orchestration_tool(name: &str) -> bool {
    ORCH_WORKER_TOOL_NAMES.contains(&name)
}

/// Host-filled identity of an orchestration worker session (DES-ORCH-010:
/// worker tools never take ids from the model). Set by the host before the
/// worker's first turn; ordinary sessions and coordinators never have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchestrationWorkerContext {
    pub run_id: OrchRunId,
    pub task_id: OrchTaskId,
    pub task_title: String,
    pub dispatch_id: OrchDispatchId,
    pub parent_dispatch_id: Option<OrchDispatchId>,
    pub depth: u32,
    pub max_depth: u32,
    pub agent: String,
}

impl OrchestrationWorkerContext {
    /// `true` when this worker may start helper workers (depth below the cap).
    #[must_use]
    pub fn can_start_helpers(&self) -> bool {
        self.depth < self.max_depth
    }
}

/// Caller of one worker tool (`session_id` + `tool_call_id` are filled by the
/// host from the worker session and the tool call; the host resolves the
/// bound dispatch/task/run itself).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchWorkerCaller {
    pub session_id: SessionId,
    pub turn_id: windagent_types::TurnId,
    pub tool_call_id: ToolCallId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAskParams {
    pub question: String,
    /// Optional answer hints; rendered as an `Options:` list in the message
    /// body (`OrchMessage` has no structured options field).
    #[serde(default)]
    pub options: Option<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchAskOutcome {
    pub message_id: OrchMessageId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchNoteParams {
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchDoneParams {
    pub outcome: OrchOutcome,
    pub summary: String,
    #[serde(default)]
    pub files_modified: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchWorkerDoneOutcome {
    pub dispatch_id: OrchDispatchId,
    pub outcome: OrchOutcome,
    pub state: OrchDispatchState,
    #[serde(default)]
    pub files_modified: Vec<String>,
    #[serde(default)]
    pub changeset_id: Option<String>,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub message_id: Option<OrchMessageId>,
}

/// Host-side implementation of the internal worker tools (`orch_ask`,
/// `orch_note`, `orch_done`). Only bound to orchestration worker sessions
/// (`Session::set_worker_orchestration_service`); ids come from the bound
/// dispatch, never from model parameters.
pub trait OrchestrationWorkerService: Send + Sync {
    fn ask<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchAskParams,
    ) -> BoxFuture<'a, Result<OrchAskOutcome, String>>;

    fn note<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchNoteParams,
    ) -> BoxFuture<'a, Result<OrchTask, String>>;

    fn done<'a>(
        &'a self,
        caller: OrchWorkerCaller,
        params: OrchDoneParams,
    ) -> BoxFuture<'a, Result<OrchWorkerDoneOutcome, String>>;
}

/// Who is calling a coordinator tool. `tool_call_id` doubles as the
/// idempotency `request_id` for action tools (contract rev 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchCaller {
    pub session_id: SessionId,
    pub tool_call_id: ToolCallId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchPlanTask {
    /// Lowercase batch-local key (`[a-z0-9_-]`).
    pub key: String,
    pub title: String,
    pub spec: String,
    #[serde(default)]
    pub deps: Vec<String>,
    #[serde(default)]
    pub parent_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchPlanParams {
    /// Run objective; required when this session has no current Run yet.
    #[serde(default)]
    pub objective: Option<String>,
    /// Optional explicit Run id (for future multi-Run sessions); omitted means
    /// the session's current Run.
    #[serde(default)]
    pub run_id: Option<String>,
    pub tasks: Vec<OrchPlanTask>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchPlanTaskOutcome {
    pub id: OrchTaskId,
    pub key: String,
    pub state: OrchTaskState,
    pub deps: Vec<OrchTaskId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchPlanOutcome {
    pub run_id: windagent_types::OrchRunId,
    pub created_run: bool,
    pub tasks: Vec<OrchPlanTaskOutcome>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchStartParams {
    pub task_id: String,
    /// `internal`, `codex`, `claude_code` or `acp:<name>`.
    pub agent: String,
    /// `provider/model` override.
    #[serde(default)]
    pub model_ref: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Worker kind for `internal` workers: `code`, `web`, `docs`, `desktop` or
    /// `media`. It narrows tools and sets the output budget. Omit for all tools.
    #[serde(default)]
    pub kind: Option<String>,
    pub isolation: OrchIsolation,
    #[serde(default)]
    pub worktree_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchStartOutcome {
    pub dispatch_id: OrchDispatchId,
    pub task_id: OrchTaskId,
    pub state: OrchDispatchState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchStatusParams {
    #[serde(default)]
    pub run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchReplyParams {
    pub message_id: String,
    /// Reason / free text of the reply (never parsed for allow/deny).
    pub body: String,
    /// Structured decision; required when the original message is a host
    /// `approval`, and refused on `question` messages (PH11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<OrchApprovalDecision>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrchGateAction {
    Open,
    Resolve,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchGateParams {
    pub action: OrchGateAction,
    #[serde(default)]
    pub task_id: Option<String>,
    #[serde(default)]
    pub gate_id: Option<String>,
    #[serde(default)]
    pub question: Option<String>,
    #[serde(default)]
    pub options: Option<Vec<String>>,
    #[serde(default)]
    pub resolution: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchStopParams {
    pub dispatch_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OrchRetryParams {
    pub dispatch_id: String,
    #[serde(default)]
    pub isolation: Option<OrchIsolation>,
}

/// Host-side implementation of the coordinator tools. Every method returns
/// `"<code>: <message>"` errors (snake_case protocol error codes) on failure.
pub trait OrchestrationService: Send + Sync {
    fn plan<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchPlanParams,
    ) -> BoxFuture<'a, Result<OrchPlanOutcome, String>>;

    fn start<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchStartParams,
    ) -> BoxFuture<'a, Result<OrchStartOutcome, String>>;

    /// Returns the status JSON object (run, tasks, ready_tasks, dispatches,
    /// gates, unread_messages).
    fn status<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchStatusParams,
    ) -> BoxFuture<'a, Result<Value, String>>;

    fn reply<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchReplyParams,
    ) -> BoxFuture<'a, Result<OrchMessage, String>>;

    fn gate<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchGateParams,
    ) -> BoxFuture<'a, Result<OrchGate, String>>;

    fn stop<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchStopParams,
    ) -> BoxFuture<'a, Result<OrchDispatch, String>>;

    fn retry<'a>(
        &'a self,
        caller: OrchCaller,
        params: OrchRetryParams,
    ) -> BoxFuture<'a, Result<OrchDispatch, String>>;
}
