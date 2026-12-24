//! Sessions, their history, plans and specs.
//!
//! History is a list of [`Item`]s. A snapshot returns whole items; events add
//! an item, append text to it or replace it, so a client only needs a map by
//! `item_id`.

use windagent_api_macros::dto;

use crate::ns::turn::{ContentBlock, Turn};
use crate::value::{
    BlobId, CallId, ChangeId, CheckpointId, Cursor, Empty, ItemId, JobAccepted, ModelRef,
    OrchestrationRunId, ProviderId, SafeU64, SessionId, ToolCallId, TurnId, Watermark, WorkspaceId,
};

crate::methods! {
    group A;
    /// Creates a session. No turn runs until `turn.start`.
    command "session.create" SessionCreate(SessionCreateParams) -> SessionCreateResult, v3 ["session/new"];
    /// Lists the sessions of a workspace, last used first.
    query "session.list" SessionList(SessionListParams) -> SessionListResult, v3 ["session/list"];
    /// Snapshot of one session with its newest items. Older items follow `next_cursor`.
    query "session.get" SessionGet(SessionGetParams) -> SessionGetResult, v3 ["session/load"];
    /// Continues a turn that a restart interrupted.
    command "session.resume" SessionResume(SessionResumeParams) -> SessionResumeResult, v3 ["session/resume"];
    /// Summarises old history to free context.
    job "session.compact" SessionCompact(SessionIdParams) -> JobAccepted => Empty, v3 ["session/compact"];
    /// Deletes a session and its history.
    command "session.delete" SessionDelete(SessionIdParams) -> Empty, v3 ["session/delete"];
    /// Changes the title.
    command "session.rename" SessionRename(SessionRenameParams) -> Session, v3 ["session/rename"];
    /// Switches between chat, plan, spec and the other modes.
    command "session.mode.set" SessionModeSet(SessionModeSetParams) -> Session, v3 ["session/set_mode"];
    /// Changes the model, the permission or the number of workers. Takes effect on the next step.
    command "session.config.set" SessionConfigSet(SessionConfigSetParams) -> Session, v3 ["session/set_model"];
    /// Carries out a proposed plan or one task of a spec.
    command "plan.execute" PlanExecute(PlanExecuteParams) -> PlanExecuteResult, v3 ["plan/execute"];
    /// Reads a spec and its tasks.
    query "spec.get" SpecGet(SpecGetParams) -> Spec, v3 ["spec/get"];
    /// Changes the status of one task.
    command "spec.task.update" SpecTaskUpdate(SpecTaskUpdateParams) -> Spec, v3 ["spec/update_task"];
}

crate::topics! {
    /// Everything that happens inside one session.
    keyed "session" SessionTopic => SessionEvent;
    /// Sessions created, renamed, finished or deleted, in every workspace.
    single "sessions" SessionsTopic => SessionsEvent;
}

#[dto]
pub enum SessionMode {
    Normal,
    Plan,
    Spec,
    Autonomous,
    Orchestrate,
}

/// Where the tools of a session run.
#[dto]
pub enum Execution {
    Host,
    Vm,
}

/// When the agent has to ask the user.
#[dto]
pub enum Permission {
    /// Rules decide; risky actions wait for an approval.
    AskRisky,
    /// The safety model allows or blocks every action. Nothing waits for the user.
    Auto,
    /// Actions that change anything are refused.
    ReadOnly,
}

#[dto]
pub struct Session {
    pub session_id: SessionId,
    pub workspace_id: WorkspaceId,
    pub title: Option<String>,
    pub mode: SessionMode,
    pub model_ref: ModelRef,
    pub execution: Execution,
    pub permission: Permission,
    /// Workers that may run at the same time.
    pub max_workers: Option<u32>,
    /// Set once the agent has handed out work: read it with `orchestration.run.get`.
    pub orchestration_run_id: Option<OrchestrationRunId>,
    /// Turn that is queued or running now.
    pub active_turn_id: Option<TurnId>,
    pub last_turn_state: Option<crate::ns::turn::TurnState>,
    /// Set for the session of a sub-agent.
    pub parent_session_id: Option<SessionId>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub struct SessionIdParams {
    pub session_id: SessionId,
}

#[dto]
pub struct SessionCreateParams {
    pub workspace_id: WorkspaceId,
    pub model_ref: ModelRef,
    pub title: Option<String>,
    /// `normal` when omitted.
    pub mode: Option<SessionMode>,
    /// Taken from the settings when omitted.
    pub execution: Option<Execution>,
    /// Taken from the settings when omitted.
    pub permission: Option<Permission>,
    pub max_workers: Option<u32>,
}

#[dto]
pub struct SessionCreateResult {
    pub session: Session,
    /// Why the session runs on the host although `vm` was asked for, in Vietnamese.
    pub fallback_reason: Option<String>,
}

#[dto]
pub struct SessionListParams {
    pub workspace_id: WorkspaceId,
    /// Searches titles.
    pub query: Option<String>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct SessionListResult {
    pub items: Vec<Session>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `sessions`.
    pub watermark: Watermark,
}

#[dto]
pub struct SessionGetParams {
    pub session_id: SessionId,
    /// Continues towards older items.
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct SessionGetResult {
    pub session: Session,
    /// Oldest first.
    pub items: Vec<Item>,
    /// Turns that the returned items belong to.
    pub turns: Vec<Turn>,
    pub todos: Vec<Todo>,
    /// Older items exist when set.
    pub next_cursor: Option<Cursor>,
    /// Position in topic `session:<id>`.
    pub watermark: Watermark,
}

#[dto]
pub struct SessionResumeParams {
    pub session_id: SessionId,
    pub turn_id: TurnId,
}

#[dto]
pub struct SessionResumeResult {
    pub turn: Turn,
}

#[dto]
pub struct SessionRenameParams {
    pub session_id: SessionId,
    pub title: String,
}

#[dto]
pub struct SessionModeSetParams {
    pub session_id: SessionId,
    pub mode: SessionMode,
}

/// Fields that are omitted stay as they are.
#[dto]
pub struct SessionConfigSetParams {
    pub session_id: SessionId,
    pub model_ref: Option<ModelRef>,
    pub permission: Option<Permission>,
    pub max_workers: Option<u32>,
}

#[dto]
pub enum PlanKind {
    Plan,
    Spec,
}

#[dto]
pub enum PlanPlace {
    /// In the session that proposed it.
    Here,
    NewSession,
}

#[dto]
pub struct PlanExecuteParams {
    pub session_id: SessionId,
    pub kind: PlanKind,
    /// `plan_id` or `spec_id`.
    pub id: String,
    /// One task of a spec; the whole spec when omitted.
    pub task_id: Option<String>,
    pub place: PlanPlace,
}

#[dto]
pub struct PlanExecuteResult {
    /// Differs from the request when `place` is `new_session`.
    pub session: Session,
    pub turn: Turn,
}

#[dto]
pub struct SpecGetParams {
    pub workspace_id: WorkspaceId,
    pub spec_id: String,
}

#[dto]
pub enum SpecTaskStatus {
    Pending,
    Running,
    Done,
    Failed,
    Blocked,
}

#[dto]
pub struct SpecTask {
    pub task_id: String,
    pub title: String,
    pub status: SpecTaskStatus,
    /// `true` while a task in `depends_on` is not done.
    pub blocked: bool,
    pub depends_on: Vec<String>,
    pub parent_id: Option<String>,
}

#[dto]
pub struct Spec {
    pub spec_id: String,
    pub requirements_path: String,
    pub design_path: String,
    pub tasks_path: String,
    pub tasks: Vec<SpecTask>,
}

#[dto]
pub struct SpecTaskUpdateParams {
    pub workspace_id: WorkspaceId,
    pub spec_id: String,
    pub task_id: String,
    pub status: SpecTaskStatus,
}

#[dto]
pub struct Todo {
    pub text: String,
    pub done: bool,
}

/// One entry of the history.
#[dto]
pub struct Item {
    pub item_id: ItemId,
    pub turn_id: Option<TurnId>,
    pub created_ms: Option<SafeU64>,
    /// `false` while text is still arriving or the tool still runs.
    pub complete: bool,
    pub body: ItemBody,
}

#[dto]
pub enum MessageOrigin {
    User,
    /// Written by the host, such as a reminder to continue.
    System,
}

#[dto]
pub enum ToolKind {
    Read,
    Edit,
    Exec,
    Net,
    Agent,
    Search,
    Browser,
    Other,
}

#[dto]
pub enum ToolStatus {
    Pending,
    /// See topic `approval`.
    WaitingApproval,
    Running,
    Completed,
    Failed,
    Denied,
    Cancelled,
}

#[dto]
pub struct Citation {
    pub number: u32,
    pub title: String,
    pub url: String,
    pub date: Option<String>,
}

/// What the safety model decided about a tool call.
#[dto]
pub struct SafetyVerdict {
    pub allowed: bool,
    pub category: String,
    pub reason: String,
    pub model: String,
    pub latency_ms: SafeU64,
}

#[dto]
pub struct FileChange {
    pub path: String,
    pub kind: FileChangeKind,
    /// Previous path of a renamed file.
    pub old_path: Option<String>,
    pub added_lines: SafeU64,
    pub removed_lines: SafeU64,
}

#[dto]
pub enum FileChangeKind {
    Created,
    Modified,
    Deleted,
    Renamed,
}

#[dto]
pub enum SubagentState {
    Running,
    Completed,
    Failed,
    Cancelled,
}

#[dto]
pub enum RewindScope {
    Files,
    Conversation,
    Both,
}

/// Clients show an unknown type as a plain line and must not fail on it.
#[dto]
pub enum ItemBody {
    UserMessage {
        content: Vec<ContentBlock>,
        origin: MessageOrigin,
        /// Said in a voice call; `content` is the transcript.
        spoken: bool,
    },
    AssistantMessage {
        /// Markdown.
        text: String,
        /// Read aloud in a voice call.
        spoken: bool,
    },
    Reasoning {
        text: String,
    },
    ToolCall {
        tool_call_id: ToolCallId,
        tool: String,
        /// What the tool acts on, without a verb: `src/auth/session.ts`,
        /// `bun test`, `refresh`. A screen adds the verb that fits `kind`.
        title: String,
        kind: ToolKind,
        status: ToolStatus,
        args_preview: String,
        output_preview: Option<String>,
        /// Full output.
        output: Option<BlobId>,
        citations: Option<Vec<Citation>>,
        verdict: Option<SafetyVerdict>,
    },
    Change {
        change_id: ChangeId,
        files: Vec<FileChange>,
    },
    Plan {
        plan_id: String,
        path: String,
        title: Option<String>,
        /// Markdown.
        text: String,
        /// Session that carried the plan out.
        executed_in: Option<SessionId>,
    },
    Subagent {
        session_id: SessionId,
        agent: String,
        task: String,
        state: SubagentState,
        started_ms: Option<SafeU64>,
        finished_ms: Option<SafeU64>,
    },
    Compaction {
        tokens_before: SafeU64,
        tokens_after: Option<SafeU64>,
    },
    Checkpoint {
        checkpoint_id: CheckpointId,
        files_changed: SafeU64,
    },
    Rewind {
        checkpoint_id: CheckpointId,
        scope: RewindScope,
        /// Holds what the rewind replaced.
        rescue_checkpoint_id: Option<CheckpointId>,
    },
    /// Hooks, skills and memory updates that ran on their own.
    Activity {
        kind: ActivityKind,
        title: String,
        detail: Option<String>,
        ok: bool,
    },
}

#[dto]
pub enum ActivityKind {
    Hook,
    Skill,
    Memory,
    /// Host-written turns such as an orchestration wake mail batch.
    Orchestration,
}

#[dto]
#[derive(Default)]
pub struct TokenUsage {
    pub input_tokens: SafeU64,
    pub output_tokens: SafeU64,
    pub reasoning_tokens: SafeU64,
    pub cached_tokens: SafeU64,
}

#[dto]
pub enum ModelCallState {
    Running,
    /// Waiting `retry_delay_ms` before the next attempt.
    Retrying,
    Completed,
    Failed,
}

/// The model call that a turn is making now. Not part of the history.
#[dto]
pub struct ModelCall {
    pub call_id: CallId,
    pub provider_id: ProviderId,
    pub model_id: crate::value::ModelId,
    pub state: ModelCallState,
    pub attempt: u32,
    pub max_attempts: Option<u32>,
    pub retry_delay_ms: Option<SafeU64>,
    /// Why it is retried or failed, in Vietnamese.
    pub reason: Option<String>,
    pub usage: Option<TokenUsage>,
}

#[dto]
pub enum RoutingCause {
    /// Chosen by the automatic model.
    Auto,
    /// The previous model failed.
    Failover,
    BudgetDowngrade,
    Escalation,
}

/// The host picked or changed the model of a turn.
#[dto]
pub struct RoutingDecision {
    pub turn_id: TurnId,
    pub chosen: ModelRef,
    pub cause: RoutingCause,
    pub note: Option<String>,
}

#[dto(tag = "type", content = "data")]
pub enum SessionEvent {
    /// Title, mode, model or active turn changed.
    #[serde(rename = "session.updated")]
    SessionUpdated(Session),
    #[serde(rename = "turn.updated")]
    TurnUpdated(Turn),
    #[serde(rename = "item.added")]
    ItemAdded(Item),
    /// Append `text` to the message or reasoning item.
    #[serde(rename = "item.text")]
    ItemText { item_id: ItemId, text: String },
    /// Replaces the item with the same id.
    #[serde(rename = "item.updated")]
    ItemUpdated(Item),
    /// A rewind dropped these items from the conversation.
    #[serde(rename = "item.removed")]
    ItemRemoved { item_ids: Vec<ItemId> },
    #[serde(rename = "todo.updated")]
    TodoUpdated { todos: Vec<Todo> },
    #[serde(rename = "spec.updated")]
    SpecUpdated(Spec),
    #[serde(rename = "model_call.updated")]
    ModelCallUpdated(ModelCall),
    #[serde(rename = "routing.decided")]
    RoutingDecided(RoutingDecision),
    /// Stop playing the audio that is queued: the user interrupted the voice call.
    #[serde(rename = "audio.interrupted")]
    AudioInterrupted(Empty),
}

#[dto(tag = "type", content = "data")]
pub enum SessionsEvent {
    #[serde(rename = "session.created")]
    Created(Session),
    #[serde(rename = "session.updated")]
    Updated(Session),
    #[serde(rename = "session.deleted")]
    Deleted {
        session_id: SessionId,
        workspace_id: WorkspaceId,
    },
}
