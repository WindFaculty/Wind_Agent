//! Multi-worker orchestration: a coordinator's plan of tasks, the workers
//! that carry them out, the gates that wait for the owner and their mail.

use windagent_api_macros::dto;

use crate::ns::session::{FileChange, TokenUsage};
use crate::value::{
    ApprovalId, Cursor, Empty, GateId, MessageId, ModelRef, OrchestrationRunId, SafeU64, SessionId,
    TaskId, VmId, Watermark, WorkerId, WorkspaceId,
};

crate::methods! {
    group C;
    /// Lists orchestration runs, newest first, optionally of one workspace.
    query "orchestration.run.list" OrchestrationRunList(OrchestrationRunListParams) -> OrchestrationRunListResult, v3 ["orch/run.list"];
    /// Snapshot of one run with its tasks, workers and gates; follow topic `orchestration:<run_id>`.
    query "orchestration.run.get" OrchestrationRunGet(OrchestrationRunGetParams) -> OrchestrationRunGetResult, v3 ["orch/run.get"];
    /// Lists the tasks of a run, optionally only those in one state.
    query "orchestration.task.list" OrchestrationTaskList(OrchestrationTaskListParams) -> OrchestrationTaskListResult, v3 ["orch/task.list"];
    /// Lists the runners a worker can get, and whether each is usable now; `runner` is what `orchestration.worker.reassign` takes.
    query "orchestration.runner.list" OrchestrationRunnerList(Empty) -> OrchestrationRunnerListResult, v3 [];
    /// Asks a worker to stop. Fails with `invalid_state` when it cannot stop.
    command "orchestration.worker.stop" OrchestrationWorkerStop(OrchestrationWorkerParams) -> OrchestrationWorker, v3 ["orch/worker.stop"];
    /// Starts a new worker for the same task after a failed one; the result is the new worker.
    command "orchestration.worker.retry" OrchestrationWorkerRetry(OrchestrationWorkerParams) -> OrchestrationWorker, v3 ["orch/worker.retry"];
    /// Fences a worker whose start or stop outcome is unknown, marking it `abandoned`.
    command "orchestration.worker.abandon" OrchestrationWorkerAbandon(OrchestrationWorkerParams) -> OrchestrationWorker, v3 ["orch/worker.abandon"];
    /// Pauses a running worker; `orchestration.worker.resume` continues it.
    command "orchestration.worker.pause" OrchestrationWorkerPause(OrchestrationWorkerParams) -> OrchestrationWorker, v3 [];
    /// Continues a paused worker.
    command "orchestration.worker.resume" OrchestrationWorkerResume(OrchestrationWorkerParams) -> OrchestrationWorker, v3 [];
    /// Hands a task to a new worker with another runner, model or place; omitted fields stay.
    command "orchestration.worker.reassign" OrchestrationWorkerReassign(OrchestrationWorkerReassignParams) -> OrchestrationWorker, v3 [];
    /// Lists the newest log entries of one worker, oldest first; older entries follow `next_cursor`.
    query "orchestration.worker.log.list" OrchestrationWorkerLogList(OrchestrationWorkerLogListParams) -> OrchestrationWorkerLogListResult, v3 [];
    /// Answers a gate waiting for the owner; the first answer wins.
    command "orchestration.gate.resolve" OrchestrationGateResolve(OrchestrationGateResolveParams) -> OrchestrationGate, v3 ["orch/gate.resolve"];
    /// Answers a question message; approvals are answered with `approval.decide`.
    command "orchestration.message.reply" OrchestrationMessageReply(OrchestrationMessageReplyParams) -> OrchestrationMessage, v3 ["orch/message.reply"];
    /// Lists the messages of a run, oldest first.
    query "orchestration.message.list" OrchestrationMessageList(OrchestrationMessageListParams) -> OrchestrationMessageListResult, v3 ["orch/message.list"];
}

crate::topics! {
    /// Tasks, workers, gates, messages and worker logs of one run.
    keyed "orchestration" OrchestrationTopic => OrchestrationEvent;
}

/// State of a run as the owner sees it, derived from its tasks, workers and gates.
#[dto]
pub enum OrchestrationRunState {
    /// No task has started yet.
    Idle,
    Running,
    /// A gate or an approval waits for the owner.
    WaitingUser,
    Completed,
    Failed,
}

#[dto]
pub struct OrchestrationRun {
    pub run_id: OrchestrationRunId,
    pub objective: String,
    pub workspace_id: WorkspaceId,
    pub coordinator_session_id: SessionId,
    pub state: OrchestrationRunState,
    /// When the first worker started.
    pub started_ms: Option<SafeU64>,
    /// When every task reached a final state.
    pub finished_ms: Option<SafeU64>,
    /// Share of the plan done, from 0 to 1; absent while unknown.
    pub progress: Option<f64>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[dto]
pub struct OrchestrationRunListParams {
    pub workspace_id: Option<WorkspaceId>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct OrchestrationRunListResult {
    pub items: Vec<OrchestrationRun>,
    pub next_cursor: Option<Cursor>,
}

#[dto]
pub struct OrchestrationRunGetParams {
    pub run_id: OrchestrationRunId,
}

#[dto]
pub struct OrchestrationRunGetResult {
    pub run: OrchestrationRun,
    /// Tasks in plan order.
    pub tasks: Vec<OrchestrationTask>,
    /// All gates of the run; pending ones wait for the owner.
    pub gates: Vec<OrchestrationGate>,
    /// Workspace-relative path of the plan document, when the run has one.
    pub plan_path: Option<String>,
    /// Position in topic `orchestration:<run_id>`.
    pub watermark: Watermark,
}

#[dto]
pub enum OrchestrationTaskState {
    Pending,
    Ready,
    Running,
    Completed,
    Failed,
    Blocked,
}

#[dto]
pub enum OrchestrationTaskKind {
    Work,
    Review,
    Synthesis,
}

/// One task of a plan, with the workers that took it on.
#[dto]
pub struct OrchestrationTask {
    pub task_id: TaskId,
    /// Parent task when this is a sub-task; absent for a top-level step.
    pub parent_id: Option<TaskId>,
    pub kind: OrchestrationTaskKind,
    pub title: String,
    pub spec: String,
    pub deps: Vec<TaskId>,
    pub state: OrchestrationTaskState,
    /// Short result of the last finished worker.
    pub result: Option<String>,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    /// Share done, from 0 to 1; absent while unknown.
    pub progress: Option<f64>,
    /// Workers assigned to the task, oldest first.
    pub workers: Vec<OrchestrationWorker>,
}

#[dto]
pub struct OrchestrationTaskListParams {
    pub run_id: OrchestrationRunId,
    pub state: Option<OrchestrationTaskState>,
}

#[dto]
pub struct OrchestrationTaskListResult {
    pub items: Vec<OrchestrationTask>,
    /// Position in topic `orchestration:<run_id>`.
    pub watermark: Watermark,
}

#[dto]
pub enum OrchestrationWorkerState {
    /// Waiting to start; the task's dependencies are not done yet or no slot is free.
    Queued,
    Starting,
    Running,
    /// Needs an approval or a decision from the owner.
    WaitingUser,
    /// Asked to pause: stops after the model call and tools it is in. Resuming
    /// now withdraws the pause.
    Pausing,
    /// Paused by the owner; continue with `orchestration.worker.resume`.
    Paused,
    Stopping,
    Stopped,
    Succeeded,
    Failed,
    /// The start or stop outcome is unknown, for example after a host restart.
    Uncertain,
    Abandoned,
}

/// Where a worker runs.
#[dto]
pub enum WorkerPlace {
    Host,
    Vm { vm_id: VmId },
}

#[dto]
pub struct OrchestrationWorker {
    pub worker_id: WorkerId,
    /// Task the worker works on.
    pub task_id: TaskId,
    /// Short name of the assignment, to show in lists.
    pub title: String,
    /// Program that runs the worker: `internal`, `codex`, `claude_code` or `acp:<name>`.
    pub runner: String,
    /// `auto`/`auto` when the main agent picks the model.
    pub model_ref: ModelRef,
    pub place: WorkerPlace,
    pub state: OrchestrationWorkerState,
    /// What the worker is doing now, in Vietnamese.
    pub activity: Option<String>,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    /// Model calls the worker made.
    pub calls: u32,
    pub usage: TokenUsage,
    /// Decimal string in US dollars, such as `"0.42"`.
    pub cost_usd: String,
    /// Files the worker created, changed or deleted.
    pub files: Vec<FileChange>,
    /// Share of the worker's todo list done, from 0 to 1; absent until it has one.
    pub progress: Option<f64>,
    /// Session with the worker's history; absent before it starts.
    pub session_id: Option<SessionId>,
    /// The assignment given to the worker.
    pub spec: String,
    /// Approval from `approval.*` waiting for the owner.
    pub approval_id: Option<ApprovalId>,
}

/// One worker, by id.
#[dto]
pub struct OrchestrationWorkerParams {
    pub worker_id: WorkerId,
}

#[dto]
pub struct OrchestrationWorkerReassignParams {
    pub worker_id: WorkerId,
    /// New runner, such as `codex` or `acp:<name>`; omitted keeps the current one.
    pub runner: Option<String>,
    /// New model; omitted keeps the current one.
    pub model_ref: Option<ModelRef>,
    /// New place; omitted keeps the current place. In a VM only the shared one
    /// and the runner `internal` work; anything else is `unsupported`.
    pub place: Option<WorkerPlace>,
}

#[dto]
pub struct OrchestrationRunner {
    /// What `orchestration.worker.reassign` takes: `internal`, `codex`, `claude_code` or `acp:<name>`.
    pub runner: String,
    /// Name to show, in Vietnamese.
    pub name: String,
    /// `false` when it cannot be used now; `reason` says why.
    pub available: bool,
    /// In Vietnamese; omitted when available.
    pub reason: Option<String>,
}

#[dto]
pub struct OrchestrationRunnerListResult {
    pub items: Vec<OrchestrationRunner>,
}

#[dto]
pub struct OrchestrationWorkerLogListParams {
    pub worker_id: WorkerId,
    /// Continues towards older entries.
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct OrchestrationWorkerLogListResult {
    /// Oldest first.
    pub items: Vec<WorkerLogEntry>,
    /// Older entries exist when set.
    pub next_cursor: Option<Cursor>,
    /// Position in topic `orchestration:<run_id>`.
    pub watermark: Watermark,
}

/// One line of a worker's log.
#[dto]
pub struct WorkerLogEntry {
    pub at_ms: SafeU64,
    /// What the worker did, in Vietnamese.
    pub text: String,
}

#[dto]
pub enum OrchestrationGateState {
    Pending,
    Resolved,
    Timeout,
}

#[dto]
pub struct OrchestrationGate {
    pub gate_id: GateId,
    pub task_id: TaskId,
    pub question: String,
    pub options: Vec<String>,
    pub state: OrchestrationGateState,
    pub resolution: Option<String>,
    pub created_ms: SafeU64,
    pub resolved_ms: Option<SafeU64>,
}

#[dto]
pub struct OrchestrationGateResolveParams {
    pub gate_id: GateId,
    /// One of the gate's options, or free text.
    pub resolution: String,
}

#[dto]
pub enum OrchestrationMessageKind {
    WorkerDone,
    Question,
    Answer,
    Escalation,
    Status,
    Gate,
    Stuck,
    Approval,
}

#[dto]
pub struct OrchestrationMessage {
    pub message_id: MessageId,
    /// Worker the message belongs to, when it belongs to one.
    pub worker_id: Option<WorkerId>,
    pub kind: OrchestrationMessageKind,
    /// Sender: `coordinator`, `human`, `system` or `agent:<worker_id>`.
    pub from: String,
    /// Recipient: `@all`, `@idle`, `@<runner>` or `worker:<worker_id>`.
    pub to: String,
    pub subject: String,
    pub body: String,
    pub thread_id: Option<String>,
    pub created_ms: SafeU64,
}

#[dto]
pub struct OrchestrationMessageReplyParams {
    pub message_id: MessageId,
    pub body: String,
}

#[dto]
pub struct OrchestrationMessageListParams {
    pub run_id: OrchestrationRunId,
}

#[dto]
pub struct OrchestrationMessageListResult {
    /// Oldest first.
    pub items: Vec<OrchestrationMessage>,
    /// Position in topic `orchestration:<run_id>`.
    pub watermark: Watermark,
}

#[dto(tag = "type", content = "data")]
pub enum OrchestrationEvent {
    #[serde(rename = "run.updated")]
    RunUpdated(OrchestrationRun),
    /// Full task after the change, with its workers.
    #[serde(rename = "task.updated")]
    TaskUpdated(OrchestrationTask),
    #[serde(rename = "worker.updated")]
    WorkerUpdated(OrchestrationWorker),
    #[serde(rename = "worker.logged")]
    WorkerLogged {
        worker_id: WorkerId,
        entry: WorkerLogEntry,
    },
    #[serde(rename = "gate.updated")]
    GateUpdated(OrchestrationGate),
    #[serde(rename = "message.added")]
    MessageAdded(OrchestrationMessage),
}
