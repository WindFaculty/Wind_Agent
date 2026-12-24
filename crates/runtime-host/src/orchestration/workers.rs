//! Internal orchestration workers (DOC-AUTO-005 · DES-ORCH-004/007/008/009/
//! 010/012/013, TASK-ORCH-008).
//!
//! `WorkerPool` consumes `pending` dispatches created by the coordinator tools
//! (`orch_start`, `orch_retry`): it creates the worker session (a child
//! `SessionActor` in `Normal` mode), the optional worktree from HEAD, binds the
//! worker-only tools (`orch_ask`, `orch_note`, `orch_done`) and drives one
//! worker turn. `orch_done` merges the worktree synchronously and completes
//! the dispatch with a `worker_done` message in the same transaction; a turn
//! that ends without `orch_done` fails the dispatch and reports a host
//! `worker_done` instead. Stopping a dispatch stops its helper subtree first.
//!
//! Store-facing helpers (`mark_worker_started`, `complete_worker_dispatch`,
//! `settle_worker_stopped`, `mark_worker_stop_unknown`,
//! `fail_worker_launch`) live here and reuse the PH05 transition rules and
//! receipt helper so `lifecycle.rs` stays untouched for parallel fixes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchDoneParams, OrchNoteParams, OrchWorkerCaller,
    OrchWorkerDoneOutcome, OrchestrationWorkerContext, OrchestrationWorkerService,
};
use windagent_agent::tools::desktop::DesktopService;
use windagent_agent::worker_kind::WorkerKind;
use windagent_agent::{BackgroundOptions, ModelCallOptions, ToolRegistry};
use windagent_gateway::ReasoningEffort;
use windagent_protocol::v3::{
    ChangeSetId, ChangeSource, ContentBlock, ErrorCode, HostSettings, OrchDispatch, OrchDispatchId,
    OrchDispatchState, OrchIsolation, OrchMessage, OrchMessageKind, OrchOutcome, OrchRun,
    OrchRunId, OrchTask, OrchTaskId, OrchTaskState, OrchWorkerState, SafeU64, SessionId,
    SessionMode, ToolCallId, TurnId, TurnState, WorktreeState,
};
use windagent_store::eventlog::now_ms;
use windagent_workspace::ChangeSetMeta;

use super::approvals;
use super::commands;
use super::events::flush_orch_updates;
use super::lifecycle::{
    self, CompleteDispatchRequest, DispatchCompletion, LifecycleError, ReceiptOutcome, with_receipt,
};
use super::limits;
use super::mailbox::{
    self, SendMessage, SendOptions, dispatch_mailbox, run_mailbox, send_message_tx,
};
use super::store::{
    StopCause, bare, fetch_orch_dispatch, fetch_worker_stop_cause, mark_worker_started_clock,
    set_worker_activity, to_i64,
};
use super::tokens;
use super::worker_log::{
    append_worker_log_tx, completion_lines, finish_worker_tx, record_worker_activity,
};
use crate::actors::SessionActor;
use crate::base::Base;

/// What a running worker is doing, shown as one line in Vietnamese.
const ACTIVITY_WORKING: &str = "Đang làm việc";
const ACTIVITY_WAITING_ANSWER: &str = "Chờ agent chính trả lời";
const ACTIVITY_WAITING_HELPERS: &str = "Chờ worker phụ";
const ACTIVITY_WAITING_APPROVAL: &str = "Chờ bạn duyệt";

/// Vietnamese line for a worker that failed without a readable reason from a limit.
fn failure_display(failure: &Option<limits::WorkerFailure>, wake_error: &Option<String>) -> String {
    match (failure, wake_error) {
        (Some(failure), _) => failure.display(),
        (None, Some(_)) => "Dừng vì lỗi khi đánh thức worker".to_string(),
        (None, None) => "Dừng vì worker kết thúc mà chưa báo kết quả".to_string(),
    }
}

mod acp;
use crate::scheduler::executor::discard_worktree_by_id;
use crate::scheduler::store::SchedulerStore;
use crate::scheduler::{SlotGuard, WorktreeRow};
use crate::state::HostState;
use crate::subagents::{Worktree, create_worktree_from_head, merge_worktree_changes};

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn store_msg(error: impl std::fmt::Display) -> String {
    format!("internal: {error}")
}

fn lifecycle_msg(error: LifecycleError) -> String {
    format!("{}: {}", error.code().as_str(), error.message)
}

pub(crate) fn truncate_chars(value: &str, max: usize) -> String {
    if value.chars().count() <= max {
        return value.to_string();
    }
    let mut out: String = value.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn touch_run_tx(tx: &Connection, run_id: &OrchRunId, now: SafeU64) -> Result<(), LifecycleError> {
    tx.execute(
        "UPDATE orch_runs SET updated_ms=?2 WHERE id=?1",
        params![run_id.as_str(), to_i64(now)],
    )?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Worker preamble (DES-ORCH-009)
// ---------------------------------------------------------------------------

/// Which names the preamble uses for the worker tools: internal sessions get
/// `orch_ask`/`orch_note`/`orch_done`/`orch_start`; external MCP workers
/// (PH12/13) get `ask`/`note`/`done`/`start`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreambleTools {
    Internal,
    ExternalMcp,
}

pub struct WorkerPreambleInput<'a> {
    pub task_id: &'a OrchTaskId,
    pub dispatch_id: &'a OrchDispatchId,
    pub task_spec: &'a str,
    pub depth: u32,
    pub max_depth: u32,
    pub base_behind: Option<&'a crate::worktree::BaseBehind>,
    pub tools: PreambleTools,
    /// Loại worker nội bộ; `None` với worker ngoài hoặc không đặt loại.
    pub kind: Option<WorkerKind>,
}

/// Retries of one model call after a dropped connection or a provider 5xx.
const WORKER_STREAM_RETRIES: u32 = 3;

/// Pure builder of the fixed worker contract preamble (DES-ORCH-009): sections
/// 1–10 and 13 always; section 11 only when `depth < max_depth`; section 12
/// only when `base_behind` is a real warning (`behind > 0`).
pub fn worker_preamble(input: &WorkerPreambleInput<'_>) -> String {
    let (ask, note, done, start, tools_label) = match input.tools {
        PreambleTools::Internal => (
            "orch_ask",
            "orch_note",
            "orch_done",
            "orch_start",
            "orch tools",
        ),
        PreambleTools::ExternalMcp => ("ask", "note", "done", "start", "tools"),
    };
    let mut sections: Vec<String> = Vec::new();
    sections.push(format!(
        "You are a dispatched worker.\nYour task ID is: {}\nYour dispatch ID is: {}",
        input.task_id, input.dispatch_id
    ));
    sections.push(format!(
        "The coordinator cannot see this session. Reach it with the {tools_label} below: ask, report a blocker, and finish with one {done}; it needs no progress mail unless the task asks."
    ));
    sections.push(format!(
        "Use {note} for passive progress (up to 500 characters); it does not wake the coordinator."
    ));
    sections.push(format!(
        "Ask the coordinator with {ask}, then end your turn; you will be woken with the answer. Never use a local question prompt such as AskUserQuestion; the coordinator cannot see or answer it. If a tool call pauses for permission approval, end your turn; when the answer arrives, retry the same call with the same arguments only if it was approved."
    ));
    sections.push(format!(
        "Send {done} exactly once, even on failure: outcome succeeded means you finished the task even if results are bad (for example tests found bugs); failed means only that you could not finish (for example no access to the repository). List the problems in the summary. The summary is three sentences: what you did, what you found, what is left. Add files_modified only with real values. If any requirement or given example is knowingly not met, start the summary with \"NOT MET:\" and say what is missing."
    ));
    sections.push(format!(
        "Unless the task asks you to keep waiting, if your work is waiting on CI or a review, send {done} now and say what is still pending; task waiting instructions override this rule."
    ));
    sections.push(
        "Do only this task, yourself: no subagents or helper workers unless the task asks."
            .to_string(),
    );
    sections.push(format!(
        "{done} ends your turn for this task: return to an idle prompt. Do not start other work, do not run a sleep/poll loop, and do not keep checking for mail. A direct instruction from the user takes precedence over this idle rule."
    ));
    if input.tools == PreambleTools::ExternalMcp {
        sections.push(
            "If a tool permission request is paused, end your turn; you will be woken with the decision. If it is granted, retry the same action; if it is denied, do not repeat it."
                .to_string(),
        );
    }
    if input.tools == PreambleTools::Internal {
        sections.push(
            "File paths are relative to your workspace root; there is no /workspace directory. Put scratch files in .windagent/tmp/: they are never merged into the project, so do not delete them. In a VM session scratch files stay in /tmp."
                .to_string(),
        );
    }
    if input.kind == Some(WorkerKind::Code) {
        let mut code = "Read the task and the files it needs. As soon as you have one approach, write a complete runnable version to the target file; only then test, measure and improve it: a slow or unproven draft beats no file. Before you report an algorithm or input/output code as done, test it in run_command with `solution_check --brute .windagent/tmp/brute.py --gen .windagent/tmp/gen.py solution.py` (brute force plus random inputs) instead of writing your own compare script. run_command already starts in the workspace root and solution_check is available there."
            .to_string();
        if let Some(python) = windagent_agent::tools::solution_check::python_note() {
            code.push_str(python);
        }
        sections.push(code);
    }
    if input.depth < input.max_depth && input.tools == PreambleTools::Internal {
        sections.push(format!(
            "If the task asks for helper workers, start them with {start}; they report to you. Wait until every helper has settled before reporting your own, and name any that failed. Nesting is capped at depth {}.",
            input.max_depth
        ));
    }
    if let Some(info) = input.base_behind
        && info.behind > 0
        && let Some(warning) = crate::worktree::base_behind_warning(info)
    {
        sections.push(warning);
    }
    sections.push(format!("=== TASK ===\n{}", input.task_spec));
    sections.join("\n\n")
}

/// Đề nói rõ chỉ đọc hoặc chỉ báo cáo: không nhắc ghi bản nháp. Chỉ nhận
/// cụm từ tường minh; đề khác vẫn được nhắc, và lời nhắc đầu có điều kiện.
fn report_only(task_spec: &str) -> bool {
    const PHRASES: [&str; 12] = [
        "read-only",
        "read only task",
        "do not modify",
        "do not edit",
        "do not change any",
        "don't modify",
        "without changing",
        "report only",
        "only report",
        "không sửa",
        "chỉ đọc",
        "chỉ báo cáo",
    ];
    let spec = task_spec.to_lowercase();
    PHRASES.iter().any(|phrase| spec.contains(phrase))
}

/// Để `git status` trong worktree của worker không liệt kê tệp nháp:
/// `.windagent/tmp/.gitignore` chứa `*` tự bỏ qua cả thư mục. Không ghi vào
/// thư mục git chung của repo người dùng. Lỗi thì bỏ qua: chỉ mất phần lọc.
fn ignore_scratch(worktree: &std::path::Path) {
    let windagent = worktree.join(".windagent");
    let tmp = windagent.join("tmp");
    // Repo có thể theo dõi một symlink ở đây; không ghi xuyên qua nó.
    let linked = |path: &std::path::Path| {
        std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
    };
    if linked(&windagent) || linked(&tmp) || std::fs::create_dir_all(&tmp).is_err() {
        return;
    }
    if let Ok(mut file) = std::fs::File::create_new(tmp.join(".gitignore")) {
        let _ = std::io::Write::write_all(&mut file, b"*\n");
    }
}

/// Worker tool registry: m1 tools + the three worker tools, without the six
/// coordinator management tools; `orch_start` is kept only below `max_depth`
/// and workers at the depth cap also lose `spawn_agent`.
pub(crate) fn worker_registry(depth: u32, max_depth: u32) -> ToolRegistry {
    let mut registry = ToolRegistry::m1();
    registry.register_worker_orch_tools();
    for name in [
        "orch_plan",
        "orch_status",
        "orch_reply",
        "orch_gate",
        "orch_stop",
        "orch_retry",
    ] {
        registry = registry.without(name);
    }
    if depth >= max_depth {
        registry = registry.without("orch_start").without("spawn_agent");
    }
    registry
}

pub(crate) const DESKTOP_KIND_DISABLED: &str = "loại desktop cần bật Điều phối và cài đặt \
     \"Cho phép worker đọc và thao tác ứng dụng Windows\" (orchestration.worker_desktop)";

pub(crate) fn browser_enabled(settings: &HostSettings) -> bool {
    settings
        .browser
        .as_ref()
        .is_none_or(|browser| browser.enabled)
}

/// Tool của một worker: bộ worker, cộng tool mà loại cần, rồi lọc theo loại.
/// `browser_*` chỉ cho loại `web`; `desktop` chỉ có khi worker được điều khiển máy.
pub(crate) fn worker_tools(
    depth: u32,
    max_depth: u32,
    kind: Option<WorkerKind>,
    browser_enabled: bool,
    desktop: Option<Arc<dyn DesktopService>>,
) -> ToolRegistry {
    let mut registry = worker_registry(depth, max_depth);
    if kind == Some(WorkerKind::Web) && browser_enabled {
        registry.register_browser_tools();
    }
    if let Some(service) = desktop {
        registry.register_desktop_tools(service);
    }
    if let Some(kind) = kind {
        kind.apply(&mut registry);
    }
    registry
}

// ---------------------------------------------------------------------------
// In-memory executor map
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutorPhase {
    Starting,
    Running,
    WaitingAnswer,
    WaitingHelpers,
    WaitingApproval,
    Stopping,
    Done,
}

impl ExecutorPhase {
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "starting",
            Self::Running => "running",
            Self::WaitingAnswer => "waiting_answer",
            Self::WaitingHelpers => "waiting_helpers",
            Self::WaitingApproval => "waiting_approval",
            Self::Stopping => "stopping",
            Self::Done => "done",
        }
    }
}

/// Snapshot of a live worker executor (PH09 compares these with durable state
/// after a host restart; right after boot the list is empty).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveExecutor {
    pub dispatch_id: OrchDispatchId,
    pub session_id: Option<SessionId>,
    pub parent_dispatch_id: Option<OrchDispatchId>,
    pub depth: u32,
    pub phase: &'static str,
}

pub(crate) struct WorkerWorktree {
    pub(crate) worktree_id: String,
    pub(crate) worktree: Worktree,
}

/// One mailbox batch handed to a waiting worker runner by the wake pump
/// (PH09). The runner prompts the worker session and acknowledges the batch
/// after `prompt` succeeds.
#[derive(Debug, Clone)]
pub(crate) struct WorkerWakeItem {
    pub(crate) batch_id: String,
    pub(crate) content: String,
}

pub(crate) struct WorkerExecutor {
    pub(crate) dispatch_id: OrchDispatchId,
    pub(crate) parent_dispatch_id: Option<OrchDispatchId>,
    pub(crate) depth: u32,
    pub(crate) cancel: CancellationToken,
    session_id: StdMutex<Option<SessionId>>,
    phase: StdMutex<ExecutorPhase>,
    pub(crate) worktree: tokio::sync::Mutex<Option<WorkerWorktree>>,
    finished_tx: tokio::sync::watch::Sender<bool>,
    wake_tx: tokio::sync::mpsc::UnboundedSender<WorkerWakeItem>,
    wake_rx: StdMutex<Option<tokio::sync::mpsc::UnboundedReceiver<WorkerWakeItem>>>,
    /// Parallel slot held for the whole worker lifetime (PH10); dropped in
    /// `release_resources` when the runner ends.
    slot: StdMutex<Option<SlotGuard>>,
    /// Shared-workspace write lock (PH10) held only while a `isolation=shared`
    /// worker is actively running a turn. The exclusive holder and the slot
    /// stay held for the whole worker lifetime; the write lock is released
    /// when the worker enters a waiting phase (WaitingAnswer/WaitingHelpers)
    /// so the coordinator and other read-lock turns can run, and re-acquired
    /// before the next turn.
    write_guard: StdMutex<Option<tokio::sync::OwnedRwLockWriteGuard<()>>>,
    exclusive_holder: StdMutex<Option<crate::actors::ExclusiveHolderGuard>>,
    /// Debug-only test seam: simulates the PH10 wall-clock deadline while the
    /// runner is waiting (e.g. WaitingApproval). Never fired in production.
    #[cfg(debug_assertions)]
    debug_timeout: tokio::sync::Notify,
    /// Set when the dispatch completed through the MCP bridge (`done_binding`)
    /// so an external ACP runner can stop its process (PH13).
    terminal_tx: tokio::sync::watch::Sender<bool>,
    /// Set by `pause_worker`: the runner finishes the turn in flight and then
    /// parks the worker instead of starting another turn.
    pause_requested: AtomicBool,
    /// Wakes a waiting runner so it notices the pause request promptly.
    pause_notify: tokio::sync::Notify,
    /// Serialises the runner parking a paused worker (`try_pause_worker_now`)
    /// with `resume_worker` cancelling the pause while the runner is live.
    pause_decision: tokio::sync::Mutex<()>,
    /// Set by `reassign_worker`: stop without merging or discarding the
    /// worktree, so the replacement worker finds the files.
    keep_worktree: AtomicBool,
    /// Session to reopen when this runner continues a paused worker.
    resume_session: StdMutex<Option<SessionId>>,
}

impl WorkerExecutor {
    fn new(
        dispatch: &OrchDispatch,
        parent_dispatch_id: Option<OrchDispatchId>,
        slot: SlotGuard,
        exclusive_holder: Option<crate::actors::ExclusiveHolderGuard>,
    ) -> Self {
        let (finished_tx, _) = tokio::sync::watch::channel(false);
        let (terminal_tx, _) = tokio::sync::watch::channel(false);
        let (wake_tx, wake_rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            dispatch_id: dispatch.id.clone(),
            parent_dispatch_id,
            depth: u32::try_from(dispatch.depth.get()).unwrap_or(u32::MAX),
            cancel: CancellationToken::new(),
            session_id: StdMutex::new(None),
            phase: StdMutex::new(ExecutorPhase::Starting),
            worktree: tokio::sync::Mutex::new(None),
            finished_tx,
            wake_tx,
            wake_rx: StdMutex::new(Some(wake_rx)),
            slot: StdMutex::new(Some(slot)),
            write_guard: StdMutex::new(None),
            exclusive_holder: StdMutex::new(exclusive_holder),
            #[cfg(debug_assertions)]
            debug_timeout: tokio::sync::Notify::new(),
            terminal_tx,
            pause_requested: AtomicBool::new(false),
            pause_notify: tokio::sync::Notify::new(),
            pause_decision: tokio::sync::Mutex::new(()),
            keep_worktree: AtomicBool::new(false),
            resume_session: StdMutex::new(None),
        }
    }

    /// Executor for a runner that continues a paused worker's session.
    pub(crate) fn new_resumed(
        dispatch: &OrchDispatch,
        parent_dispatch_id: Option<OrchDispatchId>,
        slot: SlotGuard,
        session_id: SessionId,
    ) -> Self {
        let executor = Self::new(dispatch, parent_dispatch_id, slot, None);
        *executor
            .resume_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session_id);
        executor
    }

    pub(crate) fn request_pause(&self) {
        self.pause_requested.store(true, Ordering::SeqCst);
        self.pause_notify.notify_one();
    }

    pub(crate) fn pause_requested(&self) -> bool {
        self.pause_requested.load(Ordering::SeqCst)
    }

    /// Called by `resume_worker` while this runner is still live: the pause is
    /// withdrawn and the runner keeps going without parking.
    pub(crate) fn cancel_pause(&self) {
        self.pause_requested.store(false, Ordering::SeqCst);
    }

    pub(crate) fn pause_decision(&self) -> &tokio::sync::Mutex<()> {
        &self.pause_decision
    }

    pub(crate) fn resume_session(&self) -> Option<SessionId> {
        self.resume_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn request_keep_worktree(&self) {
        self.keep_worktree.store(true, Ordering::SeqCst);
    }

    pub(crate) fn keep_worktree(&self) -> bool {
        self.keep_worktree.load(Ordering::SeqCst)
    }

    /// Debug-only seam: consume the simulated deadline at the next wait.
    #[cfg(debug_assertions)]
    fn trigger_debug_timeout(&self) {
        self.debug_timeout.notify_one();
    }

    /// Marks the dispatch as completed through the MCP bridge (PH13).
    pub(crate) fn notify_terminal(&self) {
        let _ = self.terminal_tx.send(true);
    }

    fn is_terminal(&self) -> bool {
        *self.terminal_tx.borrow()
    }

    fn terminal_rx(&self) -> tokio::sync::watch::Receiver<bool> {
        self.terminal_tx.subscribe()
    }

    fn set_write_guard(&self, guard: tokio::sync::OwnedRwLockWriteGuard<()>) {
        if let Ok(mut slot) = self.write_guard.lock() {
            *slot = Some(guard);
        }
    }

    fn has_write_guard(&self) -> bool {
        self.write_guard
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false)
    }

    /// Yields the workspace write lock while keeping the exclusive holder and
    /// the slot (PH10 waiting rule).
    fn release_write_guard(&self) {
        let guard = self
            .write_guard
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        drop(guard);
    }

    fn has_exclusive_holder(&self) -> bool {
        self.exclusive_holder
            .lock()
            .map(|slot| slot.is_some())
            .unwrap_or(false)
    }

    fn set_exclusive_holder(&self, holder: crate::actors::ExclusiveHolderGuard) {
        if let Ok(mut slot) = self.exclusive_holder.lock() {
            *slot = Some(holder);
        }
    }

    /// Releases the workspace lock and parallel slot (PH10). The workspace
    /// hold is released before the slot so the pump triggered by the slot drop
    /// sees the workspace as free.
    pub(crate) fn release_resources(&self) {
        let write = self
            .write_guard
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        drop(write);
        let holder = self
            .exclusive_holder
            .lock()
            .ok()
            .and_then(|mut slot| slot.take());
        drop(holder);
        let slot = self.slot.lock().ok().and_then(|mut slot| slot.take());
        drop(slot);
    }

    fn take_wake_rx(&self) -> Option<tokio::sync::mpsc::UnboundedReceiver<WorkerWakeItem>> {
        self.wake_rx
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn send_wake(&self, item: WorkerWakeItem) -> Result<(), String> {
        self.wake_tx
            .send(item)
            .map_err(|_| "worker executor is gone".to_string())
    }

    pub(crate) fn set_phase(&self, phase: ExecutorPhase) {
        let mut guard = self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *guard != ExecutorPhase::Done {
            *guard = phase;
        }
    }

    pub(crate) fn phase(&self) -> ExecutorPhase {
        *self
            .phase
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_session(&self, session_id: SessionId) {
        *self
            .session_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(session_id);
    }

    pub(crate) fn session_id(&self) -> Option<SessionId> {
        self.session_id
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn finish(&self) {
        self.set_phase(ExecutorPhase::Done);
        let _ = self.finished_tx.send(true);
    }

    async fn wait_finished(&self) {
        let mut rx = self.finished_tx.subscribe();
        if *rx.borrow() {
            return;
        }
        let _ = rx.wait_for(|done| *done).await;
    }
}

#[derive(Default)]
struct PoolInner {
    executors: HashMap<OrchDispatchId, Arc<WorkerExecutor>>,
    by_session: HashMap<SessionId, OrchDispatchId>,
    /// Parent link per dispatch, kept after the executor is gone so a retry
    /// can still route its `worker_done` (helpers report to their parent).
    parents: HashMap<OrchDispatchId, Option<OrchDispatchId>>,
    /// Dispatches reserved for launch or owned by a live executor (PH10):
    /// the parallel pump skips them.
    scheduled: HashSet<OrchDispatchId>,
    /// Dispatches already sent the "worker waiting for free disk" status mail
    /// in their current blocked episode (PH10).
    disk_blocked: HashSet<OrchDispatchId>,
}

/// In-memory registry of running/waiting internal workers. One instance lives
/// on `HostState` (`orchestration_workers`).
#[derive(Default)]
pub struct WorkerPool {
    inner: StdMutex<PoolInner>,
}

impl WorkerPool {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PoolInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Snapshot of live executors for PH09 restart reconciliation (empty right
    /// after host boot).
    #[must_use]
    pub fn live_executors(&self) -> Vec<LiveExecutor> {
        let inner = self.lock();
        inner
            .executors
            .values()
            .map(|executor| LiveExecutor {
                dispatch_id: executor.dispatch_id.clone(),
                session_id: executor.session_id(),
                parent_dispatch_id: executor.parent_dispatch_id.clone(),
                depth: executor.depth,
                phase: executor.phase().label(),
            })
            .collect()
    }

    pub(crate) fn lookup_dispatch(
        &self,
        dispatch_id: &OrchDispatchId,
    ) -> Option<Arc<WorkerExecutor>> {
        self.lock().executors.get(dispatch_id).cloned()
    }

    /// Debug-only seam for deterministic timeout tests: fires the simulated
    /// wall-clock deadline of one live worker executor.
    #[cfg(debug_assertions)]
    pub(crate) fn debug_expire_timeout(&self, dispatch_id: &OrchDispatchId) -> bool {
        let Some(executor) = self.lookup_dispatch(dispatch_id) else {
            return false;
        };
        executor.trigger_debug_timeout();
        true
    }

    /// Dispatches whose live executor is busy (`starting`, `running` or
    /// `stopping`); waiting workers are idle for `@idle` addressing (PH09).
    #[must_use]
    pub fn busy_dispatches(&self) -> Vec<OrchDispatchId> {
        self.lock()
            .executors
            .values()
            .filter(|executor| {
                matches!(
                    executor.phase(),
                    ExecutorPhase::Starting | ExecutorPhase::Running | ExecutorPhase::Stopping
                )
            })
            .map(|executor| executor.dispatch_id.clone())
            .collect()
    }

    pub(crate) fn has_executor(&self, dispatch_id: &OrchDispatchId) -> bool {
        self.lock().executors.contains_key(dispatch_id)
    }

    pub(crate) fn lookup_session(&self, session_id: &SessionId) -> Option<Arc<WorkerExecutor>> {
        let inner = self.lock();
        let dispatch_id = inner.by_session.get(session_id)?;
        inner.executors.get(dispatch_id).cloned()
    }

    pub(crate) fn parent_of(&self, dispatch_id: &OrchDispatchId) -> Option<OrchDispatchId> {
        self.lock().parents.get(dispatch_id).cloned().flatten()
    }

    /// True when `ancestor` is a strict ancestor of `dispatch_id` in the
    /// remembered parent chain (PH10 shared-workspace ownership: a shared
    /// helper may start while its shared parent holds the exclusive claim).
    pub(crate) fn has_ancestor(
        &self,
        dispatch_id: &OrchDispatchId,
        ancestor: &OrchDispatchId,
    ) -> bool {
        let inner = self.lock();
        let mut current = inner.parents.get(dispatch_id).cloned().flatten();
        let mut hops = 0;
        while let Some(parent) = current {
            if &parent == ancestor {
                return true;
            }
            hops += 1;
            if hops > 16 {
                break;
            }
            current = inner.parents.get(&parent).cloned().flatten();
        }
        false
    }

    /// Records the parent link before the dispatch is launched (PH10
    /// enqueue/reconcile).
    pub(crate) fn remember_parent(
        &self,
        dispatch_id: &OrchDispatchId,
        parent: Option<OrchDispatchId>,
    ) {
        self.lock().parents.insert(dispatch_id.clone(), parent);
    }

    /// True when the dispatch is reserved for launch or has a live executor.
    pub(crate) fn is_scheduled(&self, dispatch_id: &OrchDispatchId) -> bool {
        let inner = self.lock();
        inner.scheduled.contains(dispatch_id) || inner.executors.contains_key(dispatch_id)
    }

    /// Reserves a dispatch for launch; false when already reserved/running.
    pub(crate) fn try_reserve(&self, dispatch_id: &OrchDispatchId) -> bool {
        let mut inner = self.lock();
        if inner.executors.contains_key(dispatch_id) {
            return false;
        }
        inner.scheduled.insert(dispatch_id.clone())
    }

    /// Releases a launch reservation that did not result in an executor.
    pub(crate) fn release_scheduled(&self, dispatch_id: &OrchDispatchId) {
        self.lock().scheduled.remove(dispatch_id);
    }

    /// Marks a dispatch as already notified about the free-disk block; returns
    /// true when this is the first report of the current blocked episode.
    pub(crate) fn mark_disk_blocked(&self, dispatch_id: &OrchDispatchId) -> bool {
        self.lock().disk_blocked.insert(dispatch_id.clone())
    }

    /// Clears the disk-blocked flag; returns true when it was set.
    pub(crate) fn clear_disk_blocked(&self, dispatch_id: &OrchDispatchId) -> bool {
        self.lock().disk_blocked.remove(dispatch_id)
    }

    /// Drops disk-blocked flags for dispatches that are no longer pending.
    pub(crate) fn retain_disk_blocked(&self, pending: &HashSet<OrchDispatchId>) {
        self.lock()
            .disk_blocked
            .retain(|dispatch_id| pending.contains(dispatch_id));
    }

    pub(crate) fn insert(&self, executor: Arc<WorkerExecutor>) {
        let mut inner = self.lock();
        inner.parents.insert(
            executor.dispatch_id.clone(),
            executor.parent_dispatch_id.clone(),
        );
        inner.scheduled.insert(executor.dispatch_id.clone());
        inner
            .executors
            .insert(executor.dispatch_id.clone(), executor);
    }

    fn bind_session(&self, session_id: SessionId, dispatch_id: OrchDispatchId) {
        self.lock().by_session.insert(session_id, dispatch_id);
    }

    fn unbind_session(&self, session_id: &SessionId) {
        self.lock().by_session.remove(session_id);
    }

    pub(crate) fn remove(&self, dispatch_id: &OrchDispatchId) -> Option<Arc<WorkerExecutor>> {
        let mut inner = self.lock();
        inner.scheduled.remove(dispatch_id);
        let executor = inner.executors.remove(dispatch_id);
        if let Some(executor) = &executor
            && let Some(session_id) = executor.session_id()
        {
            inner.by_session.remove(&session_id);
        }
        executor
    }

    pub(crate) fn children_of(
        &self,
        parent_dispatch_id: &OrchDispatchId,
    ) -> Vec<Arc<WorkerExecutor>> {
        let inner = self.lock();
        inner
            .executors
            .values()
            .filter(|executor| executor.parent_dispatch_id.as_ref() == Some(parent_dispatch_id))
            .cloned()
            .collect()
    }

    pub(crate) fn has_active_children(&self, parent_dispatch_id: &OrchDispatchId) -> bool {
        let inner = self.lock();
        inner.executors.values().any(|executor| {
            executor.parent_dispatch_id.as_ref() == Some(parent_dispatch_id)
                && executor.phase() != ExecutorPhase::Done
        })
    }
}

// ---------------------------------------------------------------------------
// Durable worker lifecycle helpers (one transaction each)
// ---------------------------------------------------------------------------

/// Result stored in the `orch_done`/`orch_worker_exit` receipt: the dispatch
/// completion plus the `worker_done` message created in the same transaction
/// (replay never duplicates the message).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkerCompletion {
    pub(crate) completion: DispatchCompletion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) worker_done: Option<OrchMessage>,
}

/// Result of settling a stopped/failed launch worker.
#[derive(Debug, Clone)]
pub(crate) struct WorkerSettlement {
    pub(crate) dispatch: OrchDispatch,
    #[allow(dead_code)]
    pub(crate) task: Option<OrchTask>,
    pub(crate) worker_done: Option<OrchMessage>,
    #[allow(dead_code)]
    pub(crate) escalation: Option<OrchMessage>,
}

/// Notifies the wake pump for every message committed with a completion
/// (`worker_done`, `escalation`, `stuck`).
pub(crate) fn notify_completion_messages(state: &Arc<HostState>, completion: &WorkerCompletion) {
    if let Some(message) = &completion.worker_done {
        state.orchestration_wake.notify_message(message);
    }
    if let Some(message) = &completion.completion.escalation {
        state.orchestration_wake.notify_message(message);
    }
    if let Some(message) = &completion.completion.stuck {
        state.orchestration_wake.notify_message(message);
    }
}

/// Notifies the wake pump for a stop/launch-failure settlement.
pub(crate) fn notify_settlement_messages(state: &Arc<HostState>, settlement: &WorkerSettlement) {
    if let Some(message) = &settlement.worker_done {
        state.orchestration_wake.notify_message(message);
    }
    if let Some(message) = &settlement.escalation {
        state.orchestration_wake.notify_message(message);
    }
    // `settle_worker_stopped`/`fail_worker_launch` run stuck detection after
    // their transaction; re-checking the Run mailbox delivers a `stuck` mail.
    state
        .orchestration_wake
        .notify_mailbox(&run_mailbox(&settlement.dispatch.run_id));
}

/// `pending -> dispatched` and worker `starting -> ready` in one transaction,
/// recording the worker `session_id`.
pub(crate) fn mark_worker_started(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    session_id: &SessionId,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = mark_worker_started_tx(&tx, dispatch_id, session_id, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn mark_worker_started_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    session_id: &SessionId,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.state != OrchDispatchState::Pending {
        return Err(LifecycleError::stale_dispatch(format!(
            "dispatch {dispatch_id} is {:?}, expected pending",
            dispatch.state
        )));
    }
    if dispatch.worker.state != OrchWorkerState::Starting {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?}, expected starting",
            dispatch.worker.state
        )));
    }
    if !lifecycle::dispatch_transition_allowed(dispatch.state, OrchDispatchState::Dispatched)
        || !lifecycle::worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Ready)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} cannot move to dispatched/ready"
        )));
    }
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&OrchDispatchState::Dispatched),
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Pending),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while starting"
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, session_id=?2 WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Ready),
            session_id.as_str(),
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Starting),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while starting"
        )));
    }
    touch_run_tx(tx, &dispatch.run_id, now_ms)?;
    mark_worker_started_clock(tx, dispatch_id, now_ms, ACTIVITY_WORKING)?;
    append_worker_log_tx(
        tx,
        dispatch_id,
        &dispatch.run_id,
        "Bắt đầu làm việc",
        now_ms,
    )?;
    dispatch.state = OrchDispatchState::Dispatched;
    dispatch.updated_ms = now_ms;
    dispatch.worker.state = OrchWorkerState::Ready;
    dispatch.worker.session_id = Some(session_id.clone());
    Ok(dispatch)
}

/// Completes a dispatch and sends the `worker_done` message in one
/// transaction wrapped in a receipt on `(request.method, request.request_id)`.
/// Replaying the same key/payload returns the stored completion without
/// duplicating the message.
pub(crate) fn complete_worker_dispatch(
    store: &SchedulerStore,
    request: &CompleteDispatchRequest,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    let payload = lifecycle::completion_payload(request);
    complete_worker_dispatch_with_payload(
        store,
        request,
        &payload,
        worker_done,
        breaker_threshold,
        now_ms,
    )
}

/// Like [`complete_worker_dispatch`] but with an explicit receipt payload
/// (hashed by `with_receipt`). The MCP `done` path uses the raw client
/// `OrchDoneParams` so a revoked-token replay in the bridge can recompute the
/// same payload hash without knowing the effective merged worktree result.
pub(crate) fn complete_worker_dispatch_with_display(
    store: &SchedulerStore,
    request: &CompleteDispatchRequest,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
    display: Option<&str>,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    let payload = lifecycle::completion_payload(request);
    complete_worker_dispatch_with_payload_and_display(
        store,
        request,
        &payload,
        worker_done,
        breaker_threshold,
        now_ms,
        display,
    )
}

pub(crate) fn complete_worker_dispatch_with_payload(
    store: &SchedulerStore,
    request: &CompleteDispatchRequest,
    payload: &serde_json::Value,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    complete_worker_dispatch_with_payload_and_display(
        store,
        request,
        payload,
        worker_done,
        breaker_threshold,
        now_ms,
        None,
    )
}

fn complete_worker_dispatch_with_payload_and_display(
    store: &SchedulerStore,
    request: &CompleteDispatchRequest,
    payload: &serde_json::Value,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
    display: Option<&str>,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let Some(dispatch) = fetch_orch_dispatch(&tx, &request.dispatch_id)? else {
            return Ok(Err(LifecycleError::not_found(format!(
                "dispatch {} not found",
                request.dispatch_id
            ))));
        };
        let outcome = with_receipt(
            &tx,
            &request.method,
            &request.request_id,
            &dispatch.run_id,
            payload,
            now_ms,
            |tx| {
                let completion =
                    lifecycle::apply_complete_dispatch(tx, request, breaker_threshold, now_ms)?;
                let (activity, text) = match display {
                    Some(line) => (line.to_string(), line.to_string()),
                    None => completion_lines(
                        completion.dispatch.outcome.as_ref(),
                        completion.dispatch.summary.as_deref(),
                    ),
                };
                finish_worker_tx(
                    tx,
                    &completion.dispatch.id,
                    &completion.dispatch.run_id,
                    &activity,
                    &text,
                    now_ms,
                )?;
                let message = send_message_tx(tx, worker_done, &SendOptions::default(), now_ms)?;
                Ok(WorkerCompletion {
                    completion,
                    worker_done: Some(message),
                })
            },
        );
        match outcome {
            Ok(receipt) => {
                tx.commit()?;
                Ok(Ok(receipt))
            }
            Err(error) => Ok(Err(error)),
        }
    })?
}

fn failure_count_tx(tx: &Connection, task_id: &OrchTaskId) -> Result<u64, LifecycleError> {
    let failures: i64 = tx.query_row(
        "SELECT COUNT(*) FROM orch_dispatches WHERE task_id=?1 \
         AND state IN ('failed', 'circuit_broken')",
        params![task_id.as_str()],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(failures.max(0)).unwrap_or(0))
}

#[allow(clippy::too_many_arguments)]
fn worker_done_draft(
    run_id: &OrchRunId,
    dispatch: &OrchDispatch,
    task_id: &OrchTaskId,
    parent_dispatch_id: Option<&OrchDispatchId>,
    from: String,
    outcome: OrchOutcome,
    summary: &str,
    changeset_id: Option<&ChangeSetId>,
    files_modified: &[String],
) -> SendMessage {
    let word = bare(&outcome);
    let mut body = format!("outcome: {word}\n{summary}");
    if let Some(id) = changeset_id {
        body.push_str(&format!("\nchangeset: {}", id.as_str()));
    }
    if !files_modified.is_empty() {
        body.push_str(&format!("\nfiles_modified: {}", files_modified.join(", ")));
    }
    SendMessage {
        run_id: run_id.clone(),
        from,
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: match parent_dispatch_id {
            Some(parent) => dispatch_mailbox(parent),
            None => run_mailbox(run_id),
        },
        kind: OrchMessageKind::WorkerDone,
        subject: format!("task {task_id} {word}"),
        body,
        thread_id: None,
    }
}

fn escalation_draft(dispatch: &OrchDispatch, task: &OrchTask, failures: u64) -> SendMessage {
    let last_error = dispatch
        .summary
        .clone()
        .or_else(|| dispatch.worker.last_error.clone())
        .unwrap_or_else(|| "unknown error".to_string());
    SendMessage {
        run_id: dispatch.run_id.clone(),
        from: "system".to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: run_mailbox(&dispatch.run_id),
        kind: OrchMessageKind::Escalation,
        subject: format!("circuit breaker: task {} failed {failures} times", task.id),
        body: format!(
            "Task {} tripped the circuit breaker after {failures} consecutive dispatch \
             failures (attempt {}); last error: {last_error}",
            task.id,
            task.attempt.get()
        ),
        thread_id: None,
    }
}

/// Fields used when a `stopping` worker is confirmed stopped.
pub(crate) struct WorkerStopSettlement {
    pub(crate) summary: String,
    pub(crate) files_modified: Vec<String>,
    pub(crate) changeset_id: Option<ChangeSetId>,
    pub(crate) cause: StopCause,
}

/// Confirms a stop: worker `stopping -> stopped`, dispatch `dispatched ->
/// failed|circuit_broken`, task `dispatched -> ready|failed`, plus the host
/// `worker_done` (from `system`) and an `escalation` mail on breaker trip, all
/// in one transaction. A dispatch that already ended is returned unchanged.
pub(crate) fn settle_worker_stopped(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    settlement: &WorkerStopSettlement,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<WorkerSettlement, LifecycleError> {
    let outcome = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = settle_worker_stopped_tx(
            &tx,
            dispatch_id,
            settlement,
            breaker_threshold,
            now_ms,
            parent_dispatch_id,
        );
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })??;
    if outcome.worker_done.is_some() {
        let _ = lifecycle::detect_stuck(store, &outcome.dispatch.run_id, now_ms);
    }
    Ok(outcome)
}

fn settle_worker_stopped_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    settlement: &WorkerStopSettlement,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<WorkerSettlement, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    let mut task = fetch_task_tx(tx, &dispatch.task_id)?;
    if dispatch.state != OrchDispatchState::Dispatched {
        // Already terminal (e.g. orch_done won the race): no-op.
        return Ok(WorkerSettlement {
            dispatch,
            task: Some(task),
            worker_done: None,
            escalation: None,
        });
    }
    if dispatch.worker.state != OrchWorkerState::Stopping {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?}, expected stopping",
            dispatch.worker.state
        )));
    }
    let failures = failure_count_tx(tx, &task.id)?;
    let failure_total = failures.saturating_add(1);
    let tripped = u64::from(breaker_threshold) <= failure_total;
    let dispatch_to = if tripped {
        OrchDispatchState::CircuitBroken
    } else {
        OrchDispatchState::Failed
    };
    let task_to = if tripped {
        OrchTaskState::Failed
    } else {
        OrchTaskState::Ready
    };
    if !lifecycle::dispatch_transition_allowed(dispatch.state, dispatch_to)
        || !lifecycle::task_transition_allowed(task.state, task_to)
        || !lifecycle::worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Stopped)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "stop settlement for {dispatch_id} is not a legal transition"
        )));
    }
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, files_modified=?4, \
         changeset_id=?5, updated_ms=?6 WHERE id=?7 AND state=?8",
        params![
            bare(&dispatch_to),
            bare(&OrchOutcome::Failed),
            settlement.summary.as_str(),
            serde_json::to_string(&settlement.files_modified)?,
            settlement.changeset_id.as_ref().map(ChangeSetId::as_str),
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Dispatched),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while settling stop"
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, last_error=?2, paused_ms=NULL \
         WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Stopped),
            settlement.summary.as_str(),
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Stopping),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while settling stop"
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&task_to),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&OrchTaskState::Dispatched),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while settling stop",
            task.id
        )));
    }
    dispatch.state = dispatch_to;
    dispatch.outcome = Some(OrchOutcome::Failed);
    dispatch.summary = Some(settlement.summary.clone());
    dispatch.files_modified = settlement.files_modified.clone();
    dispatch.changeset_id = settlement.changeset_id.clone();
    dispatch.updated_ms = now_ms;
    dispatch.worker.state = OrchWorkerState::Stopped;
    dispatch.worker.last_error = Some(settlement.summary.clone());
    task.state = task_to;
    task.updated_ms = now_ms;
    let escalation = if tripped {
        Some(send_message_tx(
            tx,
            &escalation_draft(&dispatch, &task, failure_total),
            &SendOptions::default(),
            now_ms,
        )?)
    } else {
        None
    };
    let draft = worker_done_draft(
        &dispatch.run_id,
        &dispatch,
        &task.id,
        parent_dispatch_id,
        "system".to_string(),
        OrchOutcome::Failed,
        &settlement.summary,
        settlement.changeset_id.as_ref(),
        &settlement.files_modified,
    );
    let worker_done = Some(send_message_tx(
        tx,
        &draft,
        &SendOptions::default(),
        now_ms,
    )?);
    touch_run_tx(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    crate::scheduler::trigger::attention::record_terminal_dispatch_tx(tx, &dispatch, now_ms)?;
    let (activity, text) = match settlement.cause {
        StopCause::Reassign => (
            "Đã giao lại cho worker khác".to_string(),
            settlement.summary.clone(),
        ),
        StopCause::User | StopCause::Coordinator => {
            let line = settlement.cause.stop_text().to_string();
            (line.clone(), line)
        }
        StopCause::Other => ("Đã dừng".to_string(), "Đã dừng".to_string()),
    };
    finish_worker_tx(tx, &dispatch.id, &dispatch.run_id, &activity, &text, now_ms)?;
    Ok(WorkerSettlement {
        dispatch,
        task: Some(task),
        worker_done,
        escalation,
    })
}

fn fetch_task_tx(conn: &Connection, task_id: &OrchTaskId) -> Result<OrchTask, LifecycleError> {
    super::store::fetch_orch_task(conn, task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {task_id} not found")))
}

/// Marks a `stopping` worker `stop_unknown` (dispatch/task stay as they are)
/// and inserts one `status` mail into the Run mailbox.
pub(crate) fn mark_worker_stop_unknown(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
) -> Result<(OrchDispatch, Option<OrchMessage>), LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = mark_worker_stop_unknown_tx(&tx, dispatch_id, reason, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn mark_worker_stop_unknown_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
) -> Result<(OrchDispatch, Option<OrchMessage>), LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.worker.state == OrchWorkerState::StopUnknown {
        return Ok((dispatch, None));
    }
    if dispatch.state != OrchDispatchState::Dispatched
        || dispatch.worker.state != OrchWorkerState::Stopping
        || !lifecycle::worker_transition_allowed(
            dispatch.worker.state,
            OrchWorkerState::StopUnknown,
        )
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?}/{:?} and cannot move to stop_unknown",
            dispatch.state, dispatch.worker.state
        )));
    }
    tx.execute(
        "UPDATE orch_workers SET state=?2, last_error=?3 WHERE dispatch_id=?1",
        params![
            dispatch.id.as_str(),
            bare(&OrchWorkerState::StopUnknown),
            reason,
        ],
    )?;
    let body = format!(
        "Worker {} stop was not confirmed: {reason}. The worker may still be running; \
         dispatch {} remains dispatched until it is fenced.",
        dispatch.id, dispatch.id
    );
    let draft = SendMessage {
        run_id: dispatch.run_id.clone(),
        from: "system".to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: run_mailbox(&dispatch.run_id),
        kind: OrchMessageKind::Status,
        subject: format!("worker {} stop not confirmed", dispatch.id),
        body,
        thread_id: None,
    };
    let message = send_message_tx(tx, &draft, &SendOptions::default(), now_ms)?;
    touch_run_tx(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    let text = "Không xác nhận được việc dừng worker";
    set_worker_activity(tx, dispatch_id, text)?;
    append_worker_log_tx(tx, dispatch_id, &dispatch.run_id, text, now_ms)?;
    dispatch.worker.state = OrchWorkerState::StopUnknown;
    dispatch.worker.last_error = Some(reason.to_string());
    Ok((dispatch, Some(message)))
}

/// Fails a `pending` dispatch whose worker could not be started: worker
/// `starting -> failed`, dispatch `pending -> failed|circuit_broken`, task
/// `dispatched -> ready|failed`, host `worker_done` from `system`, plus
/// `escalation` on breaker trip, in one transaction. Returns `None` when the
/// dispatch is no longer pending (e.g. it was stopped before launch).
pub(crate) fn fail_worker_launch(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<Option<WorkerSettlement>, LifecycleError> {
    let outcome = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = fail_worker_launch_tx(
            &tx,
            dispatch_id,
            reason,
            breaker_threshold,
            now_ms,
            parent_dispatch_id,
        );
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })??;
    if let Some(settlement) = &outcome
        && settlement.worker_done.is_some()
    {
        let _ = lifecycle::detect_stuck(store, &settlement.dispatch.run_id, now_ms);
    }
    Ok(outcome)
}

fn fail_worker_launch_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<Option<WorkerSettlement>, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.state != OrchDispatchState::Pending {
        return Ok(None);
    }
    if dispatch.worker.state != OrchWorkerState::Starting
        || !lifecycle::worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Failed)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?} and cannot fail a launch",
            dispatch.worker.state
        )));
    }
    let mut task = fetch_task_tx(tx, &dispatch.task_id)?;
    let failures = failure_count_tx(tx, &task.id)?;
    let failure_total = failures.saturating_add(1);
    let tripped = u64::from(breaker_threshold) <= failure_total;
    let dispatch_to = if tripped {
        OrchDispatchState::CircuitBroken
    } else {
        OrchDispatchState::Failed
    };
    let task_to = if tripped {
        OrchTaskState::Failed
    } else {
        OrchTaskState::Ready
    };
    if !lifecycle::dispatch_transition_allowed(dispatch.state, dispatch_to)
        || !lifecycle::task_transition_allowed(task.state, task_to)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "launch failure for {dispatch_id} is not a legal transition"
        )));
    }
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, files_modified='[]', \
         updated_ms=?4 WHERE id=?5 AND state=?6",
        params![
            bare(&dispatch_to),
            bare(&OrchOutcome::Failed),
            reason,
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Pending),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while failing launch"
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, last_error=?2 WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Failed),
            reason,
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Starting),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while failing launch"
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&task_to),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&OrchTaskState::Dispatched),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while failing launch",
            task.id
        )));
    }
    dispatch.state = dispatch_to;
    dispatch.outcome = Some(OrchOutcome::Failed);
    dispatch.summary = Some(reason.to_string());
    dispatch.files_modified = Vec::new();
    dispatch.updated_ms = now_ms;
    dispatch.worker.state = OrchWorkerState::Failed;
    dispatch.worker.last_error = Some(reason.to_string());
    task.state = task_to;
    task.updated_ms = now_ms;
    let escalation = if tripped {
        Some(send_message_tx(
            tx,
            &escalation_draft(&dispatch, &task, failure_total),
            &SendOptions::default(),
            now_ms,
        )?)
    } else {
        None
    };
    let draft = worker_done_draft(
        &dispatch.run_id,
        &dispatch,
        &task.id,
        parent_dispatch_id,
        "system".to_string(),
        OrchOutcome::Failed,
        reason,
        None,
        &[],
    );
    let worker_done = Some(send_message_tx(
        tx,
        &draft,
        &SendOptions::default(),
        now_ms,
    )?);
    touch_run_tx(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    crate::scheduler::trigger::attention::record_terminal_dispatch_tx(tx, &dispatch, now_ms)?;
    let text = "Không khởi động được worker".to_string();
    let activity = "Không khởi động được worker".to_string();
    finish_worker_tx(tx, &dispatch.id, &dispatch.run_id, &activity, &text, now_ms)?;
    Ok(Some(WorkerSettlement {
        dispatch,
        task: Some(task),
        worker_done,
        escalation,
    }))
}

// ---------------------------------------------------------------------------
// Worker service (orch_ask / orch_note / orch_done host side)
// ---------------------------------------------------------------------------

pub(crate) struct WorkerBinding {
    run: OrchRun,
    task: OrchTask,
    dispatch: OrchDispatch,
    parent_dispatch_id: Option<OrchDispatchId>,
    executor: Option<Arc<WorkerExecutor>>,
}

/// Session/turn/tool identity used for a worktree changeset on `done`. The
/// internal worker tools supply all three; the MCP bridge (PH12) supplies the
/// dispatch's worker session when one is recorded.
pub(crate) struct DoneMeta {
    pub(crate) session_id: Option<SessionId>,
    pub(crate) turn_id: Option<TurnId>,
    pub(crate) tool_call_id: Option<ToolCallId>,
}

impl DoneMeta {
    fn from_caller(caller: &OrchWorkerCaller) -> Self {
        Self {
            session_id: Some(caller.session_id.clone()),
            turn_id: Some(caller.turn_id.clone()),
            tool_call_id: Some(caller.tool_call_id.clone()),
        }
    }
}

const MAX_QUESTION_CHARS: usize = 4000;
const MAX_OPTIONS: usize = 20;
const MAX_OPTION_CHARS: usize = 200;
const MAX_NOTE_CHARS: usize = 500;
const MAX_SUMMARY_CHARS: usize = 4000;
const MAX_FILES_MODIFIED: usize = 200;
const MAX_FILE_PATH_CHARS: usize = 500;

fn find_worker_dispatch_by_session(
    store: &SchedulerStore,
    session_id: &SessionId,
) -> Result<OrchDispatchId, String> {
    let found: Option<String> = store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT dispatch_id FROM orch_workers WHERE session_id=?1",
                    params![session_id.as_str()],
                    |row| row.get(0),
                )
                .optional()?)
        })
        .map_err(store_msg)?;
    found
        .map(OrchDispatchId::from)
        .ok_or_else(|| "policy_denied: session is not bound to an orchestration worker".to_string())
}

fn resolve_binding(
    state: &Arc<HostState>,
    session_id: &SessionId,
) -> Result<WorkerBinding, String> {
    let pool = &state.orchestration_workers;
    let executor = pool.lookup_session(session_id);
    let store = state.scheduler.store();
    let dispatch_id = match &executor {
        Some(executor) => executor.dispatch_id.clone(),
        None => find_worker_dispatch_by_session(store, session_id)?,
    };
    let dispatch = store
        .get_orch_dispatch(&dispatch_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("not_found: dispatch {dispatch_id} not found"))?;
    if dispatch
        .worker
        .session_id
        .as_ref()
        .is_some_and(|bound| bound != session_id)
    {
        return Err("policy_denied: worker session does not own this dispatch".to_string());
    }
    binding_for_dispatch_with_executor(state, dispatch, executor)
}

/// Builds the worker binding for a dispatch resolved outside a session (the
/// MCP bridge resolves the dispatch from its token hash).
pub(crate) fn binding_for_dispatch(
    state: &Arc<HostState>,
    dispatch: OrchDispatch,
) -> Result<WorkerBinding, String> {
    let executor = state.orchestration_workers.lookup_dispatch(&dispatch.id);
    binding_for_dispatch_with_executor(state, dispatch, executor)
}

fn binding_for_dispatch_with_executor(
    state: &Arc<HostState>,
    dispatch: OrchDispatch,
    executor: Option<Arc<WorkerExecutor>>,
) -> Result<WorkerBinding, String> {
    let store = state.scheduler.store();
    let task = store
        .get_orch_task(&dispatch.task_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("not_found: task {} not found", dispatch.task_id))?;
    let run = store
        .get_orch_run(&dispatch.run_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("not_found: run {} not found", dispatch.run_id))?;
    let parent_dispatch_id = store
        .with_conn(|conn| super::store::orch_dispatch_parent(conn, &dispatch.id))
        .map_err(store_msg)?
        .or_else(|| {
            executor
                .as_ref()
                .and_then(|executor| executor.parent_dispatch_id.clone())
        })
        .or_else(|| state.orchestration_workers.parent_of(&dispatch.id));
    Ok(WorkerBinding {
        run,
        task,
        dispatch,
        parent_dispatch_id,
        executor,
    })
}

fn precheck_completable(dispatch: &OrchDispatch) -> Result<(), String> {
    match dispatch.state {
        OrchDispatchState::Dispatched => {
            if dispatch.worker.state == OrchWorkerState::Stopping {
                return Err(format!(
                    "lifecycle_conflict: worker {} is stopping",
                    dispatch.id
                ));
            }
            Ok(())
        }
        OrchDispatchState::Pending => Err(format!(
            "lifecycle_conflict: dispatch {} is pending, not dispatched",
            dispatch.id
        )),
        other => Err(format!(
            "stale_dispatch: dispatch {} already ended ({other:?})",
            dispatch.id
        )),
    }
}

pub(crate) fn validate_ask_params(params: &OrchAskParams) -> Result<(), String> {
    if params.question.trim().is_empty() {
        return Err("invalid_params: question must not be empty".to_string());
    }
    if params.question.chars().count() > MAX_QUESTION_CHARS {
        return Err(format!(
            "invalid_params: question must be at most {MAX_QUESTION_CHARS} characters"
        ));
    }
    if let Some(options) = &params.options {
        if options.is_empty() {
            return Err("invalid_params: options must contain non-empty entries".to_string());
        }
        if options.len() > MAX_OPTIONS {
            return Err(format!(
                "invalid_params: options must contain at most {MAX_OPTIONS} entries"
            ));
        }
        for option in options {
            if option.trim().is_empty() {
                return Err("invalid_params: options must contain non-empty entries".to_string());
            }
            if option.chars().count() > MAX_OPTION_CHARS {
                return Err(format!(
                    "invalid_params: each option must be at most {MAX_OPTION_CHARS} characters"
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_note_params(params: &OrchNoteParams) -> Result<(), String> {
    if params.note.chars().count() > MAX_NOTE_CHARS {
        return Err(format!(
            "invalid_params: note must be at most {MAX_NOTE_CHARS} characters"
        ));
    }
    Ok(())
}

pub(crate) fn validate_done_params(params: &OrchDoneParams) -> Result<(), String> {
    if params.summary.trim().is_empty() {
        return Err("invalid_params: summary must not be empty".to_string());
    }
    if params.summary.chars().count() > MAX_SUMMARY_CHARS {
        return Err(format!(
            "invalid_params: summary must be at most {MAX_SUMMARY_CHARS} characters"
        ));
    }
    if params.files_modified.len() > MAX_FILES_MODIFIED {
        return Err(format!(
            "invalid_params: files_modified must contain at most {MAX_FILES_MODIFIED} entries"
        ));
    }
    for path in &params.files_modified {
        if path.trim().is_empty() {
            return Err("invalid_params: files_modified entries must not be empty".to_string());
        }
        if path.chars().count() > MAX_FILE_PATH_CHARS {
            return Err(format!(
                "invalid_params: each files_modified entry must be at most {MAX_FILE_PATH_CHARS} characters"
            ));
        }
    }
    Ok(())
}

/// `ask` core shared by the internal `orch_ask` tool and the MCP bridge:
/// sends a `question` mail to the Run mailbox from the bound worker
/// (`agent:<worker>`, `sender_dispatch_id` = dispatch). Optional `options` are
/// rendered into the body as an `Options:` list. Wrapped in an `orch_ask`
/// receipt keyed by `request_id`.
pub(crate) async fn ask_binding(
    state: &Arc<HostState>,
    binding: &WorkerBinding,
    request_id: &str,
    params: OrchAskParams,
) -> Result<ReceiptOutcome<OrchAskOutcome>, String> {
    validate_ask_params(&params)?;
    let mut body = params.question.clone();
    if let Some(options) = &params.options {
        body.push_str("\n\nOptions:");
        for option in options {
            body.push_str(&format!("\n- {option}"));
        }
    }
    let one_line = params
        .question
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let subject = if one_line.is_empty() {
        "question".to_string()
    } else {
        truncate_chars(&one_line, 80)
    };
    let draft = SendMessage {
        run_id: binding.run.id.clone(),
        from: format!("agent:{}", binding.dispatch.worker.agent),
        sender_dispatch_id: Some(binding.dispatch.id.clone()),
        to: run_mailbox(&binding.run.id),
        kind: OrchMessageKind::Question,
        subject,
        body,
        thread_id: None,
    };
    let busy = state.orchestration_workers.busy_dispatches();
    let payload = serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    let now = now_safe();
    let outcome = state
        .scheduler
        .store()
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome = with_receipt(
                &tx,
                "orch_ask",
                request_id,
                &binding.run.id,
                &payload,
                now,
                |tx| {
                    let sent = send_message_tx(
                        tx,
                        &draft,
                        &SendOptions {
                            busy_dispatches: &busy,
                        },
                        now,
                    )?;
                    Ok(OrchAskOutcome {
                        message_id: sent.id,
                    })
                },
            );
            match outcome {
                Ok(receipt) => {
                    tx.commit()?;
                    Ok(Ok(receipt))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(store_msg)?
        .map_err(lifecycle_msg)?;
    if !outcome.replayed {
        if let Ok(Some(sent)) = state
            .scheduler
            .store()
            .get_orch_message(&outcome.result.message_id)
        {
            state.orchestration_wake.notify_message(&sent);
        }
        // PH13: an external (MCP) worker calling `ask` marks its session as
        // waiting so the ACP runner enters WaitingAnswer after the turn.
        if let Some(executor) = &binding.executor
            && let Some(session_id) = executor.session_id()
            && let Some(actor) = state.session(&session_id)
        {
            actor.session.mark_worker_waiting();
        }
        flush_orch_updates(state).await;
    }
    Ok(outcome)
}

/// Human line shown for an `orch_note`: the card-status prefix stays internal.
fn note_activity(note: &str) -> String {
    let trimmed = note.trim();
    if trimmed.is_empty() {
        return "Đã xoá ghi chú".to_string();
    }
    let body = trimmed
        .strip_prefix("[status:")
        .and_then(|rest| rest.split_once(']'))
        .map_or(trimmed, |(_, rest)| rest.trim());
    if body.is_empty() {
        "Đã cập nhật ghi chú".to_string()
    } else {
        body.to_string()
    }
}

/// `note` core shared by the internal `orch_note` tool and the MCP bridge:
/// passive task note (≤500 chars, empty clears), no mail and no wake-up.
/// Wrapped in an `orch_note` receipt keyed by `request_id`.
pub(crate) async fn note_binding(
    state: &Arc<HostState>,
    binding: &WorkerBinding,
    request_id: &str,
    params: OrchNoteParams,
) -> Result<ReceiptOutcome<OrchTask>, String> {
    validate_note_params(&params)?;
    let payload = serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    let now = now_safe();
    let outcome = state
        .scheduler
        .store()
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome = with_receipt(
                &tx,
                "orch_note",
                request_id,
                &binding.run.id,
                &payload,
                now,
                |tx| {
                    let task = mailbox::set_task_note_tx(tx, &binding.task.id, &params.note, now)
                        .map_err(LifecycleError::from)?;
                    let activity = note_activity(&params.note);
                    if set_worker_activity(tx, &binding.dispatch.id, &activity)? {
                        append_worker_log_tx(
                            tx,
                            &binding.dispatch.id,
                            &binding.run.id,
                            &activity,
                            now,
                        )?;
                    }
                    Ok(task)
                },
            );
            match outcome {
                Ok(receipt) => {
                    tx.commit()?;
                    Ok(Ok(receipt))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(store_msg)?
        .map_err(lifecycle_msg)?;
    if !outcome.replayed {
        flush_orch_updates(state).await;
    }
    Ok(outcome)
}

/// `done` core shared by the internal `orch_done` tool and the MCP bridge:
/// merges the worker worktree synchronously (when isolation is `worktree`),
/// completes the dispatch and inserts the `worker_done` mail in one receipted
/// transaction (`orch_done`, `request_id`).
pub(crate) async fn done_binding(
    state: &Arc<HostState>,
    binding: &WorkerBinding,
    request_id: &str,
    meta: DoneMeta,
    params: OrchDoneParams,
) -> Result<ReceiptOutcome<OrchWorkerDoneOutcome>, String> {
    validate_done_params(&params)?;
    precheck_completable(&binding.dispatch)?;
    // Receipt payload = raw client parameters (stable across retries and
    // independent of the effective merged worktree result, so the bridge's
    // revoked-token replay can recompute the same hash).
    let receipt_payload =
        serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    let now = now_safe();
    limits::cleanup_worker_target(state, binding.dispatch.id.as_str());
    let mut effective_outcome = params.outcome;
    let mut summary = params.summary.trim().to_string();
    let is_worktree = binding.dispatch.worker.isolation == OrchIsolation::Worktree;
    let company_meta = state
        .scheduler
        .store()
        .with_conn(|conn| {
            crate::scheduler::company_orch::store::get_meta(conn, binding.task.id.as_str())
        })
        .ok()
        .flatten();
    let (files_modified, changeset_id) = if is_worktree && company_meta.is_none() {
        let Some(executor) = binding.executor.clone() else {
            return Err("internal: worker executor is missing".to_string());
        };
        let change_meta = ChangeSetMeta {
            source: ChangeSource::Subagent,
            session_id: meta.session_id.clone(),
            turn_id: meta.turn_id.clone(),
            tool_call_id: meta.tool_call_id.clone(),
        };
        let merged = merge_worktree_slot(
            state,
            &binding.run,
            &binding.dispatch.id,
            &executor,
            change_meta,
            now,
        )
        .await;
        if merged.failed || merged.reverted {
            effective_outcome = OrchOutcome::Failed;
            summary.push_str(&merged.suffix);
        }
        if merged.failed {
            (Vec::new(), None)
        } else {
            (merged.paths, merged.changeset_id)
        }
    } else {
        (params.files_modified, None)
    };
    let request = CompleteDispatchRequest {
        method: "orch_done".to_string(),
        request_id: request_id.to_string(),
        dispatch_id: binding.dispatch.id.clone(),
        outcome: effective_outcome,
        summary: Some(summary.clone()),
        files_modified: files_modified.clone(),
        changeset_id: changeset_id.clone(),
    };
    let draft = worker_done_draft(
        &binding.run.id,
        &binding.dispatch,
        &binding.task.id,
        binding.parent_dispatch_id.as_ref(),
        format!("agent:{}", binding.dispatch.worker.agent),
        effective_outcome,
        &summary,
        changeset_id.as_ref(),
        &files_modified,
    );
    let outcome = complete_worker_dispatch_with_payload(
        state.scheduler.store(),
        &request,
        &receipt_payload,
        &draft,
        threshold,
        now,
    )
    .map_err(lifecycle_msg)?;
    let replayed = outcome.replayed;
    let completion = outcome.result;
    // PH13: wake the external ACP runner so it stops its process (the
    // worktree was already merged above and the dispatch is terminal).
    if let Some(executor) = &binding.executor {
        executor.notify_terminal();
    }
    if !replayed {
        approvals::cancel_pending_for_dispatch(state, &binding.dispatch.id, "worker finished", now)
            .await;
        notify_completion_messages(state, &completion);
        flush_orch_updates(state).await;
        if company_meta.is_some() {
            crate::scheduler::company_orch::after_dispatch(
                state,
                &binding.dispatch,
                &binding.task,
                effective_outcome,
                binding.executor.as_ref(),
                None,
            )
            .await;
        }
    }
    let result = done_outcome_from_completion(completion, effective_outcome);
    Ok(ReceiptOutcome { result, replayed })
}

/// Builds the `done` tool outcome from a stored/replayed `WorkerCompletion`;
/// shared by `done_binding` and the bridge's revoked-token receipt replay so
/// both return the exact same result shape.
pub(crate) fn done_outcome_from_completion(
    completion: WorkerCompletion,
    fallback_outcome: OrchOutcome,
) -> OrchWorkerDoneOutcome {
    let worker_done_id = completion.worker_done.map(|message| message.id);
    let dispatch = completion.completion.dispatch;
    OrchWorkerDoneOutcome {
        dispatch_id: dispatch.id.clone(),
        outcome: dispatch.outcome.unwrap_or(fallback_outcome),
        state: dispatch.state,
        files_modified: dispatch.files_modified.clone(),
        changeset_id: dispatch
            .changeset_id
            .as_ref()
            .map(|id| id.as_str().to_string()),
        summary: dispatch.summary.clone().unwrap_or_default(),
        message_id: worker_done_id,
    }
}

/// `orch_ask` internal tool entry: resolves the worker session binding and
/// calls [`ask_binding`] with the tool call's idempotency key.
pub(crate) async fn worker_ask(
    state: &Arc<HostState>,
    caller: &OrchWorkerCaller,
    params: OrchAskParams,
) -> Result<OrchAskOutcome, String> {
    validate_ask_params(&params)?;
    let binding = resolve_binding(state, &caller.session_id)?;
    let request_id = format!("{}:{}", binding.dispatch.id, caller.tool_call_id);
    Ok(ask_binding(state, &binding, &request_id, params)
        .await?
        .result)
}

/// `orch_note` internal tool entry.
pub(crate) async fn worker_note(
    state: &Arc<HostState>,
    caller: &OrchWorkerCaller,
    params: OrchNoteParams,
) -> Result<OrchTask, String> {
    let binding = resolve_binding(state, &caller.session_id)?;
    let request_id = format!("{}:{}", binding.dispatch.id, caller.tool_call_id);
    Ok(note_binding(state, &binding, &request_id, params)
        .await?
        .result)
}

/// `orch_done` internal tool entry.
pub(crate) async fn worker_done(
    state: &Arc<HostState>,
    caller: &OrchWorkerCaller,
    params: OrchDoneParams,
) -> Result<OrchWorkerDoneOutcome, String> {
    validate_done_params(&params)?;
    let binding = resolve_binding(state, &caller.session_id)?;
    let request_id = format!("{}:{}", binding.dispatch.id, caller.tool_call_id);
    Ok(done_binding(
        state,
        &binding,
        &request_id,
        DoneMeta::from_caller(caller),
        params,
    )
    .await?
    .result)
}

// ---------------------------------------------------------------------------
// Worktree merge
// ---------------------------------------------------------------------------

#[derive(Default)]
struct WorkerMerge {
    changeset_id: Option<ChangeSetId>,
    paths: Vec<String>,
    reverted: bool,
    failed: bool,
    suffix: String,
}

/// Takes the executor's worktree slot and merges it into the coordinator
/// workspace as one ChangeSet (recording it on the coordinator session),
/// then discards the worktree. On merge conflict/error the worktree registry
/// row becomes `Leftover` and the directory is kept for inspection.
async fn merge_worktree_slot(
    state: &Arc<HostState>,
    run: &OrchRun,
    dispatch_id: &OrchDispatchId,
    executor: &Arc<WorkerExecutor>,
    meta: ChangeSetMeta,
    now: SafeU64,
) -> WorkerMerge {
    let slot = executor.worktree.lock().await.take();
    let Some(slot) = slot else {
        return WorkerMerge::default();
    };
    let worktree_id = slot.worktree_id;
    let _ = state
        .scheduler
        .update_worktree_state(&worktree_id, WorktreeState::Merging, None, None);
    let Some(coordinator) = state.session(&run.coordinator_session_id) else {
        let _ = state.scheduler.update_worktree_state(
            &worktree_id,
            WorktreeState::Leftover,
            None,
            Some(to_i64(now)),
        );
        return WorkerMerge {
            failed: true,
            suffix: format!(
                "\n[merge failed: coordinator session {} is not open]",
                run.coordinator_session_id
            ),
            ..WorkerMerge::default()
        };
    };
    let main_workspace = Arc::clone(coordinator.session.workspace());
    match merge_worktree_changes(state, &main_workspace, &slot.worktree, meta).await {
        Ok(merged) => {
            let changeset_id = merged
                .changeset
                .as_ref()
                .map(|changeset| changeset.id.clone());
            if let Some(changeset) = &merged.changeset {
                let _ = coordinator.session.record_changeset(changeset).await;
                let _ = state.scheduler.update_worktree_state(
                    &worktree_id,
                    WorktreeState::Merging,
                    Some(&changeset.id),
                    None,
                );
            }
            if let Err(error) = discard_worktree_by_id(state, &worktree_id).await {
                state.log.log(
                    "orch_worker_worktree_discard_failed",
                    json!({
                        "dispatch_id": dispatch_id.as_str(),
                        "worktree_id": worktree_id,
                        "error": error,
                    }),
                );
            }
            remove_worktree_baseline(state, &worktree_id);
            WorkerMerge {
                changeset_id,
                paths: merged.paths,
                reverted: merged.reverted,
                failed: false,
                suffix: merged.report_suffix,
            }
        }
        Err(error) => {
            let _ = state.scheduler.update_worktree_state(
                &worktree_id,
                WorktreeState::Leftover,
                None,
                Some(to_i64(now)),
            );
            state.log.log(
                "orch_worker_merge_failed",
                json!({
                    "dispatch_id": dispatch_id.as_str(),
                    "worktree_id": worktree_id,
                    "error": error,
                }),
            );
            WorkerMerge {
                failed: true,
                suffix: format!(
                    "\n[merge failed: {error}; the worker's changes are kept in {}]",
                    slot.worktree.path.display()
                ),
                ..WorkerMerge::default()
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Launch and worker runner
// ---------------------------------------------------------------------------

/// Enqueues a `pending` dispatch for the parallel pump (PH10): records the
/// parent link and wakes `HostState::pump_parallel`, which grants a slot in
/// global FIFO order after workspace/disk checks. Never launches inline.
pub(crate) fn enqueue(
    state: &Arc<HostState>,
    dispatch_id: OrchDispatchId,
    parent_dispatch_id: Option<OrchDispatchId>,
) {
    if !state.orchestration_runtime_enabled() {
        return;
    }
    state
        .orchestration_workers
        .remember_parent(&dispatch_id, parent_dispatch_id);
    state.on_parallel_slot_freed();
}

/// Outcome of waiting for the shared-workspace write lock before a turn.
enum SharedLockOutcome {
    Acquired(tokio::sync::OwnedRwLockWriteGuard<()>),
    Stopped,
    Paused,
    TimedOut,
}

/// Waits for the workspace write lock (shared worker about to run a turn)
/// while staying cancellable and bounded by the PH10 deadline. When another
/// turn holds a read lock (e.g. the coordinator wake turn replying to an
/// answer) this waits for it to finish.
async fn acquire_shared_write_lock(
    executor: &WorkerExecutor,
    workspace: &crate::actors::WorkspaceActor,
    deadline: tokio::time::Instant,
) -> SharedLockOutcome {
    let deadline_sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(deadline_sleep);
    #[cfg(debug_assertions)]
    let debug_timeout = executor.debug_timeout.notified();
    #[cfg(not(debug_assertions))]
    let debug_timeout = std::future::pending::<()>();
    tokio::pin!(debug_timeout);
    tokio::select! {
        biased;
        () = executor.cancel.cancelled() => SharedLockOutcome::Stopped,
        () = &mut deadline_sleep => SharedLockOutcome::TimedOut,
        () = &mut debug_timeout => SharedLockOutcome::TimedOut,
        () = executor.pause_notify.notified() => SharedLockOutcome::Paused,
        guard = workspace.execution_lock.clone().write_owned() => {
            SharedLockOutcome::Acquired(guard)
        }
    }
}

/// Settles a worker that was stopped (or cancelled) while waiting for the
/// shared write lock or between turns.
#[allow(clippy::too_many_arguments)]
async fn stop_worker_between_turns(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    session_id: &SessionId,
    run_id: &OrchRunId,
    dispatch: &OrchDispatch,
    turn_id: Option<&TurnId>,
    summary: &str,
) {
    let actor = cleanup.actor.take().expect("worker actor bound");
    cleanup.session_id = None;
    cleanup.finalized = true;
    finalize_stopped(
        state, executor, actor, session_id, run_id, dispatch, turn_id, summary,
    )
    .await;
}

/// Launches a reserved dispatch that already owns a parallel slot (PH10).
/// Re-checks the durable state; when the dispatch can no longer start the
/// reservation and slot are released and the pump wakes again.
pub(crate) async fn launch_reserved(
    state: &Arc<HostState>,
    dispatch_id: OrchDispatchId,
    parent_dispatch_id: Option<OrchDispatchId>,
    guard: SlotGuard,
    exclusive_holder: Option<crate::actors::ExclusiveHolderGuard>,
) {
    let pool = &state.orchestration_workers;
    let mut guard = Some(guard);
    let mut exclusive_holder = exclusive_holder;
    let mut executor_to_spawn: Option<Arc<WorkerExecutor>> = None;
    if state.orchestration_runtime_enabled()
        && !pool.has_executor(&dispatch_id)
        && let Ok(Some(dispatch)) = state.scheduler.store().get_orch_dispatch(&dispatch_id)
        && dispatch.state == OrchDispatchState::Pending
        && dispatch.worker.state == OrchWorkerState::Starting
        && let Ok(Some(run)) = state.scheduler.store().get_orch_run(&dispatch.run_id)
        && state.session(&run.coordinator_session_id).is_some()
    {
        let parent = parent_dispatch_id
            .clone()
            .or_else(|| pool.parent_of(&dispatch_id));
        if let Some(slot) = guard.take() {
            let executor = Arc::new(WorkerExecutor::new(
                &dispatch,
                parent,
                slot,
                exclusive_holder.take(),
            ));
            pool.insert(Arc::clone(&executor));
            executor_to_spawn = Some(executor);
        }
    }
    drop(exclusive_holder);
    if let Some(executor) = executor_to_spawn {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            pool.remove(&dispatch_id);
            executor.release_resources();
            executor.finish();
            return;
        };
        let task_state = Arc::clone(state);
        handle.spawn(async move {
            run_worker(task_state, executor).await;
        });
        flush_orch_updates(state).await;
        return;
    }
    pool.release_scheduled(&dispatch_id);
    drop(guard);
}

/// Hands one open mailbox batch to a waiting worker runner (PH09). The batch
/// stays unacknowledged until the runner's `prompt` succeeds; a missing or
/// busy executor returns an error and the pump leaves the batch open.
pub(crate) fn deliver_batch(
    state: &Arc<HostState>,
    dispatch_id: &OrchDispatchId,
    batch_id: &str,
    content: &str,
) -> Result<(), String> {
    let Some(executor) = state.orchestration_workers.lookup_dispatch(dispatch_id) else {
        return Err(format!(
            "not_found: worker executor {dispatch_id} is not running"
        ));
    };
    if !matches!(
        executor.phase(),
        ExecutorPhase::WaitingAnswer
            | ExecutorPhase::WaitingHelpers
            | ExecutorPhase::WaitingApproval
    ) {
        return Err(format!(
            "lifecycle_conflict: worker {dispatch_id} is not waiting (phase {})",
            executor.phase().label()
        ));
    }
    executor.send_wake(WorkerWakeItem {
        batch_id: batch_id.to_string(),
        content: content.to_string(),
    })
}

/// Re-queues `pending` dispatches after a host restart (PH09 reconcile) in
/// the given FIFO order. Each entry carries the durable parent link so helper
/// trees rebuild correctly; the parallel pump applies slot/disk/workspace
/// gating (PH10).
pub(crate) async fn resume_pending(
    state: &Arc<HostState>,
    pending: &[(OrchDispatchId, Option<OrchDispatchId>)],
) {
    for (dispatch_id, parent) in pending {
        state
            .orchestration_workers
            .remember_parent(dispatch_id, parent.clone());
    }
    state.pump_parallel().await;
}

/// Transitions a dispatch for a subtree stop: a `pending` dispatch settles
/// immediately (`stop_dispatch_tx`), a `dispatched` worker moves to
/// `stopping`, terminal dispatches are no-ops.
fn transition_child_stopping(
    state: &Arc<HostState>,
    dispatch_id: &OrchDispatchId,
    now: SafeU64,
    threshold: u32,
    cause: StopCause,
) {
    let store = state.scheduler.store();
    let result = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = commands::stop_dispatch_tx(&tx, dispatch_id, threshold, now, cause);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    });
    match result {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => state.log.log(
            "orch_worker_child_stop_failed",
            json!({
                "dispatch_id": dispatch_id.as_str(),
                "error": error.to_string(),
            }),
        ),
        Err(error) => state.log.log(
            "orch_worker_child_stop_failed",
            json!({
                "dispatch_id": dispatch_id.as_str(),
                "error": store_msg(error),
            }),
        ),
    }
}

/// Stops a dispatch subtree: helper workers (deepest first) are moved to
/// `stopping` and cancelled before the dispatch itself. The worker runner
/// settles each stop (`settle_worker_stopped` or `mark_worker_stop_unknown`).
pub(crate) async fn stop_tree_and_wait(
    state: &Arc<HostState>,
    dispatch_id: &OrchDispatchId,
    now: SafeU64,
    threshold: u32,
    cause: StopCause,
) -> Result<(), LifecycleError> {
    let children = state.orchestration_workers.children_of(dispatch_id);
    for child in children {
        let child_id = child.dispatch_id.clone();
        let dispatch = state
            .scheduler
            .store()
            .get_orch_dispatch(&child_id)
            .map_err(LifecycleError::from)?;
        if let Some(dispatch) = dispatch
            && matches!(
                dispatch.state,
                OrchDispatchState::Pending | OrchDispatchState::Dispatched
            )
            && dispatch.worker.state != OrchWorkerState::Stopping
        {
            transition_child_stopping(state, &child_id, now, threshold, cause);
        }
        Box::pin(stop_tree_and_wait(state, &child_id, now, threshold, cause)).await?;
    }
    if let Some(executor) = state.orchestration_workers.lookup_dispatch(dispatch_id) {
        executor.set_phase(ExecutorPhase::Stopping);
        executor.cancel.cancel();
        if tokio::time::timeout(Duration::from_secs(30), executor.wait_finished())
            .await
            .is_err()
        {
            state.log.log(
                "orch_worker_stop_timeout",
                json!({ "dispatch_id": dispatch_id.as_str() }),
            );
        }
    }
    flush_orch_updates(state).await;
    Ok(())
}

/// Finalizes a stop after the DB transition: waits for the in-process worker
/// (if any) to confirm the stop and returns the current dispatch row. With no
/// live executor the `stopping` dispatch is returned as-is (PH07 behaviour).
pub(crate) async fn finish_stop(
    state: &Arc<HostState>,
    initial: OrchDispatch,
    now: SafeU64,
    threshold: u32,
    cause: StopCause,
) -> Result<OrchDispatch, LifecycleError> {
    let store = state.scheduler.store();
    let current = store
        .get_orch_dispatch(&initial.id)
        .map_err(LifecycleError::from)?
        .unwrap_or(initial);
    if !state.orchestration_workers.has_executor(&current.id) {
        // A paused worker has no live runner: settle its stop right here.
        let paused = store
            .with_conn(|conn| super::store::worker_is_paused(conn, &current.id))
            .unwrap_or(false);
        if paused
            && current.state == OrchDispatchState::Dispatched
            && current.worker.state == OrchWorkerState::Stopping
        {
            let parent = store
                .with_conn(|conn| super::store::orch_dispatch_parent(conn, &current.id))
                .map_err(LifecycleError::from)?;
            let settlement = WorkerStopSettlement {
                summary: "stopped by coordinator".to_string(),
                files_modified: Vec::new(),
                changeset_id: None,
                cause,
            };
            if let Ok(settled) = settle_worker_stopped(
                store,
                &current.id,
                &settlement,
                threshold,
                now,
                parent.as_ref(),
            ) {
                notify_settlement_messages(state, &settled);
            }
            flush_orch_updates(state).await;
            return Ok(store
                .get_orch_dispatch(&current.id)
                .map_err(LifecycleError::from)?
                .unwrap_or(current));
        }
        return Ok(current);
    }
    if current.state == OrchDispatchState::Dispatched {
        stop_tree_and_wait(state, &current.id, now, threshold, cause).await?;
        let updated = store
            .get_orch_dispatch(&current.id)
            .map_err(LifecycleError::from)?
            .unwrap_or(current);
        return Ok(updated);
    }
    // Terminal dispatch whose runner is still launching/cleaning up (e.g. a
    // pending dispatch settled by stop just before launch finished): cancel
    // and wait for the runner cleanup without touching the terminal state.
    if let Some(executor) = state.orchestration_workers.lookup_dispatch(&current.id) {
        executor.set_phase(ExecutorPhase::Stopping);
        executor.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(30), executor.wait_finished()).await;
    }
    Ok(current)
}

/// RPC `orch/worker.stop`: same stop as `orch_stop` but without a coordinator
/// session ownership check, wrapped in an `orch/worker.stop` receipt keyed by
/// `request_id`.
pub(crate) async fn stop_dispatch_rpc(
    state: &Arc<HostState>,
    dispatch_id: &OrchDispatchId,
    request_id: &str,
) -> Result<OrchDispatch, LifecycleError> {
    if request_id.trim().is_empty() {
        return Err(LifecycleError::invalid_params(
            "request_id must not be empty",
        ));
    }
    if !state.orchestration_runtime_enabled() {
        return Err(LifecycleError {
            code: Box::new(ErrorCode::PolicyDenied),
            message: "orchestration đang tắt (orchestration.enabled=false)".to_string(),
        });
    }
    let store = state.scheduler.store();
    let dispatch = store
        .get_orch_dispatch(dispatch_id)
        .map_err(LifecycleError::from)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    let now = now_safe();
    let payload = json!({
        "dispatch_id": dispatch_id.as_str(),
        "request_id": request_id,
    });
    let outcome = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome = with_receipt(
                &tx,
                "orch/worker.stop",
                request_id,
                &dispatch.run_id,
                &payload,
                now,
                |tx| commands::stop_dispatch_tx(tx, dispatch_id, threshold, now, StopCause::User),
            );
            match outcome {
                Ok(receipt) => {
                    tx.commit()?;
                    Ok(Ok(receipt))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(LifecycleError::from)??;
    let initial = outcome.result;
    let _ = lifecycle::detect_stuck(store, &initial.run_id, now);
    flush_orch_updates(state).await;
    let result = finish_stop(state, initial, now, threshold, StopCause::User).await;
    flush_orch_updates(state).await;
    result
}

// -- worker runner ----------------------------------------------------------

#[derive(Default)]
struct WorkerCleanup {
    actor: Option<Arc<SessionActor>>,
    session_id: Option<SessionId>,
    new_worktree_id: Option<String>,
    finalized: bool,
    /// Trả quyền điều khiển máy (FW6) khi worker kết thúc theo bất kỳ ngả nào.
    desktop: Option<crate::assistant::worker_desktop::WorkerDesktopGuard>,
    /// Workspace actor opened for a resumed worktree worker; kept alive for the
    /// runner lifetime.
    _workspace_actor: Option<Arc<crate::actors::WorkspaceActor>>,
}

async fn abort_launch(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
) {
    state.orchestration_tokens.remove(&executor.dispatch_id);
    if let Some(actor) = cleanup.actor.take() {
        let _ = actor.session.flush().await;
        actor.close().await;
    }
    if let Some(session_id) = cleanup.session_id.take() {
        state.unregister_session(&session_id);
        state.orchestration_workers.unbind_session(&session_id);
    }
    drop(executor.worktree.lock().await.take());
    if let Some(worktree_id) = cleanup.new_worktree_id.take() {
        let _ = discard_worktree_by_id(state, &worktree_id).await;
        remove_worktree_baseline(state, &worktree_id);
    }
    limits::cleanup_worker_target(state, executor.dispatch_id.as_str());
    approvals::cancel_pending_for_dispatch(
        state,
        &executor.dispatch_id,
        "worker launch failed",
        now_safe(),
    )
    .await;
    state.orchestration_workers.remove(&executor.dispatch_id);
    executor.release_resources();
    executor.finish();
}

async fn finish_worker(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    actor: Option<Arc<SessionActor>>,
    session_id: Option<&SessionId>,
) {
    state.orchestration_tokens.remove(&executor.dispatch_id);
    if let Some(actor) = actor {
        let _ = actor.session.flush().await;
        actor.close().await;
    }
    if let Some(session_id) = session_id {
        state.unregister_session(session_id);
        state.orchestration_workers.unbind_session(session_id);
    }
    approvals::cancel_pending_for_dispatch(
        state,
        &executor.dispatch_id,
        "worker finished",
        now_safe(),
    )
    .await;
    state.orchestration_workers.remove(&executor.dispatch_id);
    executor.release_resources();
    executor.finish();
}

pub(crate) async fn run_worker(state: Arc<HostState>, executor: Arc<WorkerExecutor>) {
    let mut cleanup = WorkerCleanup::default();
    let resumed = executor.resume_session().is_some();
    let result = run_worker_inner(&state, &executor, &mut cleanup).await;
    match result {
        Err(error) => {
            state.log.log(
                "orch_worker_launch_failed",
                json!({
                    "dispatch_id": executor.dispatch_id.as_str(),
                    "error": error,
                }),
            );
            abort_launch(&state, &executor, &mut cleanup).await;
            if resumed {
                fail_resumed_launch(&state, &executor, &error).await;
            } else {
                let threshold = state
                    .settings_snapshot()
                    .effective_circuit_breaker_failures();
                if let Ok(Some(settlement)) = fail_worker_launch(
                    state.scheduler.store(),
                    &executor.dispatch_id,
                    &error,
                    threshold,
                    now_safe(),
                    executor.parent_dispatch_id.as_ref(),
                ) {
                    notify_settlement_messages(&state, &settlement);
                }
                crate::scheduler::company_orch::sync_meta_after_settlement(
                    &state,
                    &executor.dispatch_id,
                );
                approvals::cancel_pending_for_dispatch(
                    &state,
                    &executor.dispatch_id,
                    "worker launch failed",
                    now_safe(),
                )
                .await;
                flush_orch_updates(&state).await;
            }
        }
        Ok(()) if !cleanup.finalized => {
            abort_launch(&state, &executor, &mut cleanup).await;
            crate::scheduler::company_orch::sync_meta_after_settlement(
                &state,
                &executor.dispatch_id,
            );
            // A cancelled launch may have committed orchestration rows (e.g.
            // the worktree id) before the runner flushed them.
            flush_orch_updates(&state).await;
        }
        Ok(()) => {}
    }
}

/// Fails a resumed dispatch whose runner could not start (e.g. its worktree or
/// session is gone): completes the dispatch as failed, which reports the
/// failure to the coordinator like any other worker failure.
async fn fail_resumed_launch(state: &Arc<HostState>, executor: &Arc<WorkerExecutor>, error: &str) {
    let store = state.scheduler.store();
    let Ok(Some(dispatch)) = store.get_orch_dispatch(&executor.dispatch_id) else {
        return;
    };
    if dispatch.state != OrchDispatchState::Dispatched {
        return;
    }
    let paused = store
        .with_conn(|conn| super::store::worker_is_paused(conn, &executor.dispatch_id))
        .unwrap_or(false);
    if paused {
        // Paused again while the resumed runner was starting.
        return;
    }
    let now = now_safe();
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    let request = CompleteDispatchRequest {
        method: "orch_worker_resume".to_string(),
        request_id: format!("{}:resume:{}", dispatch.id, now.get()),
        dispatch_id: dispatch.id.clone(),
        outcome: OrchOutcome::Failed,
        summary: Some(error.to_string()),
        files_modified: Vec::new(),
        changeset_id: None,
    };
    let draft = worker_done_draft(
        &dispatch.run_id,
        &dispatch,
        &dispatch.task_id,
        executor.parent_dispatch_id.as_ref(),
        "system".to_string(),
        OrchOutcome::Failed,
        error,
        None,
        &[],
    );
    if let Ok(completion) = complete_worker_dispatch(store, &request, &draft, threshold, now) {
        record_worker_error(store, &dispatch.id, error);
        notify_completion_messages(state, &completion.result);
    }
    crate::scheduler::company_orch::sync_meta_after_settlement(state, &dispatch.id);
    flush_orch_updates(state).await;
}

/// Baseline snapshot of a worker worktree saved next to the registry so a
/// worker that reuses the worktree (resume, reassign, retry) diffs and merges
/// against the clean HEAD state instead of the files left by the earlier run.
fn save_worker_worktree_baseline(
    state: &Base,
    worktree_id: &str,
    before: &windagent_workspace::Snapshot,
) {
    let saved: BTreeMap<String, (String, u64)> = before
        .files
        .iter()
        .map(|(path, file)| (path.clone(), (file.sha256.clone(), file.size)))
        .collect();
    let Ok(text) = serde_json::to_string(&saved) else {
        return;
    };
    let dir = worktree_baseline_dir(state);
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let _ = std::fs::write(dir.join(format!("{worktree_id}.json")), text);
}

/// Baselines live outside the profile `worktrees` folder, which holds only
/// worktree checkouts (startup reconciliation and cleanup tests scan it).
fn worktree_baseline_dir(state: &Base) -> PathBuf {
    state
        .profile_root
        .root()
        .join("orchestration")
        .join("worktree-baselines")
}

fn remove_worktree_baseline(state: &Base, worktree_id: &str) {
    let _ = std::fs::remove_file(worktree_baseline_dir(state).join(format!("{worktree_id}.json")));
}

fn snapshot_from_saved(
    workspace: &windagent_workspace::Workspace,
    saved: BTreeMap<String, (String, u64)>,
) -> windagent_workspace::Snapshot {
    let mut files = BTreeMap::new();
    for (path, (sha256, size)) in saved {
        files.insert(
            path,
            windagent_workspace::FileFingerprint {
                size,
                mtime_ms: 0,
                mtime_ns: 0,
                sha256,
                racy: true,
            },
        );
    }
    windagent_workspace::Snapshot {
        workspace_id: workspace.id().clone(),
        files,
    }
}

fn saved_worktree_snapshot(
    workspace: &windagent_workspace::Workspace,
    file: PathBuf,
) -> Option<windagent_workspace::Snapshot> {
    let text = std::fs::read_to_string(file).ok()?;
    let saved = serde_json::from_str::<BTreeMap<String, (String, u64)>>(&text).ok()?;
    Some(snapshot_from_saved(workspace, saved))
}

async fn existing_worktree_to_reuse(
    state: &Arc<HostState>,
    worktree_id: Option<&str>,
    before_task_id: Option<&str>,
    accept_leftover: bool,
) -> Option<(String, Worktree)> {
    let worktree_id = worktree_id?;
    let row = state.scheduler.get_worktree(worktree_id).ok()??;
    // Startup worktree reconciliation marks worker worktrees `leftover` (their
    // row has no scheduler run); a resumed or replacement worker (retry_of /
    // resume) still owns its worktree and takes it back.
    let from_leftover = accept_leftover && row.state == WorktreeState::Leftover;
    if row.state != WorktreeState::Ready && !from_leftover {
        return None;
    }
    let path = PathBuf::from(&row.path);
    if !path.is_dir() {
        return None;
    }
    let workspace = state.registry.open(&path).ok()?;
    if from_leftover {
        let _ =
            state
                .scheduler
                .update_worktree_state(worktree_id, WorktreeState::Ready, None, None);
    }
    // Company revision/review reuse: keep the original clean-HEAD snapshot
    // saved beside the review diff so the final merge diffs against HEAD.
    let company_before = before_task_id.and_then(|task_id| {
        let file = path
            .join(".windagent/review")
            .join(format!("{task_id}.before.json"));
        saved_worktree_snapshot(&workspace, file)
    });
    // Worker worktrees save their clean-HEAD baseline when created; reusing
    // the worktree keeps diffing against that baseline so files left by the
    // earlier worker run are still merged.
    let saved_before = company_before.or_else(|| {
        let file = worktree_baseline_dir(state).join(format!("{worktree_id}.json"));
        saved_worktree_snapshot(&workspace, file)
    });
    let before = if let Some(before) = saved_before {
        before
    } else {
        let snapshot_workspace = Arc::clone(&workspace);
        tokio::task::spawn_blocking(move || windagent_workspace::snapshot(&snapshot_workspace))
            .await
            .ok()?
            .ok()?
    };
    Some((
        worktree_id.to_string(),
        Worktree {
            path,
            workspace_id: workspace.id().clone(),
            workspace,
            before,
            base_head_sha: row.base_head_sha,
            setup_state: crate::worktree::SetupState::NotApplicable,
            setup_log_tail: None,
            config_warnings: Vec::new(),
        },
    ))
}

fn set_worker_worktree_id(
    store: &SchedulerStore,
    dispatch_id: &OrchDispatchId,
    worktree_id: &str,
) -> Result<(), LifecycleError> {
    store
        .with_conn(|conn| {
            conn.execute(
                "UPDATE orch_workers SET worktree_id=?2 WHERE dispatch_id=?1",
                params![dispatch_id.as_str(), worktree_id],
            )?;
            Ok(())
        })
        .map_err(LifecycleError::from)
}

fn exit_reason(
    outcome: &Result<windagent_agent::TurnOutcome, String>,
    actor: &SessionActor,
) -> String {
    match outcome {
        Err(error) => format!("turn error: {error}"),
        Ok(turn) if turn.state == TurnState::Completed => {
            let last = actor
                .session
                .final_assistant_message()
                .ok()
                .flatten()
                .map(|(_, text)| text)
                .unwrap_or_default();
            let trimmed = last.trim();
            if trimmed.is_empty() {
                "turn completed".to_string()
            } else {
                format!(
                    "turn completed; last message: {}",
                    truncate_chars(trimmed, 200)
                )
            }
        }
        Ok(turn) => {
            let detail = turn
                .error
                .clone()
                .unwrap_or_else(|| turn.stop_reason.clone());
            format!("turn ended {:?}: {detail}", turn.state)
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_stopped(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    actor: Arc<SessionActor>,
    session_id: &SessionId,
    run_id: &OrchRunId,
    dispatch: &OrchDispatch,
    turn_id: Option<&TurnId>,
    summary_prefix: &str,
) {
    let now = now_safe();
    let keep_worktree = executor.keep_worktree();
    approvals::cancel_pending_for_dispatch(state, &dispatch.id, "worker stopped", now).await;
    // A reassigned worker hands its worktree to the next worker, so the stop
    // must not count against the task's circuit breaker.
    let threshold = if keep_worktree {
        u32::MAX
    } else {
        state
            .settings_snapshot()
            .effective_circuit_breaker_failures()
    };
    limits::cleanup_worker_target(state, dispatch.id.as_str());
    let company_meta = state
        .scheduler
        .store()
        .with_conn(|conn| {
            crate::scheduler::company_orch::store::get_meta(conn, dispatch.task_id.as_str())
        })
        .ok()
        .flatten();
    let company_task = state
        .scheduler
        .store()
        .get_orch_task(&dispatch.task_id)
        .ok()
        .flatten();
    let merged = if !keep_worktree
        && dispatch.worker.isolation == OrchIsolation::Worktree
        && company_meta.is_none()
    {
        let meta = ChangeSetMeta {
            source: ChangeSource::Subagent,
            session_id: Some(session_id.clone()),
            turn_id: turn_id.cloned(),
            tool_call_id: None,
        };
        let Some(run) = state.scheduler.store().get_orch_run(run_id).ok().flatten() else {
            return;
        };
        merge_worktree_slot(state, &run, &dispatch.id, executor, meta, now).await
    } else {
        if keep_worktree {
            // Keep the worktree registry row ready for the replacement worker;
            // only the in-memory handle goes away.
            drop(executor.worktree.lock().await.take());
        }
        WorkerMerge::default()
    };
    let mut summary = if keep_worktree {
        super::control::REASSIGN_SUMMARY.to_string()
    } else {
        summary_prefix.to_string()
    };
    let (files_modified, changeset_id) = if merged.failed {
        summary.push_str(&merged.suffix);
        (Vec::new(), None)
    } else {
        if merged.reverted {
            summary.push_str(&merged.suffix);
        }
        (merged.paths, merged.changeset_id)
    };
    let cause = if keep_worktree {
        StopCause::Reassign
    } else {
        state
            .scheduler
            .store()
            .with_conn(|conn| fetch_worker_stop_cause(conn, &dispatch.id))
            .unwrap_or_default()
    };
    let settlement = WorkerStopSettlement {
        summary,
        files_modified,
        changeset_id,
        cause,
    };
    if let Ok(settlement) = settle_worker_stopped(
        state.scheduler.store(),
        &dispatch.id,
        &settlement,
        threshold,
        now,
        executor.parent_dispatch_id.as_ref(),
    ) {
        notify_settlement_messages(state, &settlement);
    }
    flush_orch_updates(state).await;
    if company_meta.is_some()
        && let Some(task) = company_task.as_ref()
    {
        crate::scheduler::company_orch::after_dispatch(
            state,
            dispatch,
            task,
            OrchOutcome::Failed,
            Some(executor),
            None,
        )
        .await;
    }
    finish_worker(state, executor, Some(actor), Some(session_id)).await;
}

/// Parks a paused worker after its turn ended: cancels pending approvals,
/// keeps the worktree registry row for resume/reassign, closes the session
/// actor (its log stays on disk and indexed) and frees the parallel slot. The
/// durable `paused_ms` flag was already set by `pause_worker`.
async fn finalize_paused(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    actor: Arc<SessionActor>,
    session_id: &SessionId,
    dispatch: &OrchDispatch,
) {
    let now = now_safe();
    approvals::cancel_pending_for_dispatch(state, &dispatch.id, "worker paused", now).await;
    limits::cleanup_worker_target(state, dispatch.id.as_str());
    // The worktree (if any) stays registered and ready for the resumed worker.
    drop(executor.worktree.lock().await.take());
    let _ = actor.session.flush().await;
    actor.index_now().await;
    actor.close().await;
    state.unregister_session(session_id);
    state.orchestration_workers.unbind_session(session_id);
    state.orchestration_workers.remove(&executor.dispatch_id);
    executor.release_resources();
    executor.finish();
    flush_orch_updates(state).await;
}

/// Parks the worker when the durable pause is still set; returns `false` and
/// keeps the runner going when `resume_worker` already withdrew the pause.
#[allow(clippy::too_many_arguments)]
async fn try_pause_worker_now(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    session_id: &SessionId,
    dispatch: &OrchDispatch,
) -> bool {
    let _decision = executor.pause_decision().lock().await;
    let still_paused = state
        .scheduler
        .store()
        .with_conn(|conn| super::store::worker_is_paused(conn, &dispatch.id))
        .unwrap_or(false);
    if !still_paused {
        executor.cancel_pause();
        return false;
    }
    let actor = cleanup.actor.take().expect("worker actor bound");
    cleanup.session_id = None;
    cleanup.finalized = true;
    finalize_paused(state, executor, actor, session_id, dispatch).await;
    true
}

/// Reopens the paused worker's session from its log for the resumed runner,
/// on the worker's own workspace (the worktree checkout or the main
/// workspace for shared isolation).
async fn load_resumed_worker_session(
    state: &Arc<HostState>,
    worker_workspace: &Arc<windagent_workspace::Workspace>,
    main_workspace_id: &windagent_protocol::v3::WorkspaceId,
    session_id: &SessionId,
    coordinator_session_id: &SessionId,
    cleanup: &mut WorkerCleanup,
) -> Result<Arc<SessionActor>, String> {
    let id = session_id.clone();
    let row = state
        .index
        .reader(move |reader| reader.session(&id))
        .await
        .map_err(|code| format!("worker session lookup failed: {}", code.as_str()))?
        .ok_or_else(|| format!("worker session {session_id} is not indexed"))?;
    // The recorded workspace id comes from the run's coordinator session row
    // (DB), not from any request: a worker session must belong to its run.
    let coordinator_id = coordinator_session_id.clone();
    let coordinator_row = state
        .index
        .reader(move |reader| reader.session(&coordinator_id))
        .await
        .map_err(|code| format!("coordinator session lookup failed: {}", code.as_str()))?
        .ok_or_else(|| format!("coordinator session {coordinator_session_id} is not indexed"))?;
    let recorded_workspace = Some(coordinator_row.workspace_id);
    let workspace_actor = if worker_workspace.id() == main_workspace_id {
        state
            .ensure_workspace(main_workspace_id)
            .await
            .map_err(|code| {
                format!(
                    "workspace {main_workspace_id} is not open: {}",
                    code.as_str()
                )
            })?
    } else {
        let storage_mode = state
            .record(main_workspace_id)
            .map(|record| record.storage_mode)
            .unwrap_or(windagent_protocol::v3::StorageMode::Workspace);
        let actor = crate::actors::WorkspaceActor::open(
            Arc::clone(state),
            Arc::clone(worker_workspace),
            storage_mode,
        )
        .await
        .map_err(|code| format!("worker workspace open failed: {}", code.as_str()))?;
        cleanup._workspace_actor = Some(Arc::clone(&actor));
        actor
    };
    let actor = SessionActor::load_with_recorded_workspace(
        Arc::clone(state),
        workspace_actor,
        row,
        false,
        recorded_workspace,
    )
    .await
    .map_err(|code| format!("worker session load failed: {}", code.as_str()))?;
    actor.start_indexer();
    Ok(actor)
}

/// Prompt of a resumed worker: the session history is intact, so it recalls
/// the assignment and asks the worker to continue where it stopped.
fn worker_resume_prompt(
    task_id: &OrchTaskId,
    dispatch_id: &OrchDispatchId,
    task_spec: &str,
) -> String {
    format!(
        "[Orchestration worker resumed]\n\
         The owner paused this worker and has now continued it. Dispatch: {dispatch_id}. Task: {task_id}.\n\
         Your session history above is kept: do not start over. Continue the task from where you \
         stopped, and finish with orch_done (or ask/note as needed).\n\n\
         Task spec:\n{task_spec}"
    )
}

async fn run_worker_inner(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
) -> Result<(), String> {
    let store = state.scheduler.store();
    let dispatch_id = executor.dispatch_id.clone();
    let resumed_session = executor.resume_session();
    let Some(dispatch) = store.get_orch_dispatch(&dispatch_id).map_err(store_msg)? else {
        return Ok(());
    };
    if let Some(session_id) = &resumed_session {
        let paused = store
            .with_conn(|conn| super::store::worker_is_paused(conn, &dispatch_id))
            .map_err(store_msg)?;
        if dispatch.state != OrchDispatchState::Dispatched
            || dispatch.worker.state != OrchWorkerState::Ready
            || dispatch.worker.session_id.as_ref() != Some(session_id)
            || paused
        {
            // Paused again or replaced before the resumed runner got scheduled.
            return Ok(());
        }
        if dispatch.worker.agent.trim() != "internal" {
            return Err("only internal workers can continue after pause".to_string());
        }
    } else if dispatch.state != OrchDispatchState::Pending
        || dispatch.worker.state != OrchWorkerState::Starting
    {
        // Stopped before the runner got scheduled.
        return Ok(());
    }
    let task = store
        .get_orch_task(&dispatch.task_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("task {} not found", dispatch.task_id))?;
    // PH22: company tasks carry metadata in orch_company_task_meta; their
    // workers use the employee profile, company context and company prompts.
    let company_meta = store
        .with_conn(|conn| crate::scheduler::company_orch::store::get_meta(conn, task.id.as_str()))
        .map_err(store_msg)?
        .filter(|meta| meta.is_current);
    if resumed_session.is_some() && company_meta.is_some() {
        return Err(format!(
            "worker {} belongs to a company task and cannot continue after pause",
            dispatch.id
        ));
    }
    let company_profile = match &company_meta {
        Some(meta) => {
            let runtime_settings = state.settings_snapshot();
            let employee_id =
                windagent_protocol::v3::EmployeeId::new(meta.assignee.clone().unwrap_or_default());
            Some(crate::scheduler::company_orch::profile::worker_profile_for(
                store,
                &runtime_settings,
                &employee_id,
                meta.kind,
                dispatch.worker.model_ref.as_ref(),
            )?)
        }
        None => None,
    };
    let company_context = company_meta.as_ref().and_then(|meta| {
        let runtime_settings = state.settings_snapshot();
        crate::scheduler::company_orch::profile::company_context_for_task(
            state,
            meta,
            &runtime_settings,
        )
    });
    let company_before_task_id: Option<String> = company_meta.as_ref().map(|meta| {
        if meta.kind == windagent_protocol::v3::TaskKind::Review {
            meta.review_of_company_task_id
                .clone()
                .unwrap_or_else(|| meta.company_task_id.clone())
        } else {
            meta.company_task_id.clone()
        }
    });
    let run = store
        .get_orch_run(&dispatch.run_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("run {} not found", dispatch.run_id))?;
    let coordinator = state.session(&run.coordinator_session_id).ok_or_else(|| {
        format!(
            "coordinator session {} is not open",
            run.coordinator_session_id
        )
    })?;
    let main_workspace = Arc::clone(coordinator.session.workspace());
    let main_workspace_id = main_workspace.id().clone();
    let log_dir = state
        .workspace(&main_workspace_id)
        .and_then(|actor| actor.session_log_dir().ok().flatten());
    let max_depth = state
        .settings_snapshot()
        .effective_orchestration_max_depth();
    let depth = u32::try_from(dispatch.depth.get()).unwrap_or(u32::MAX);
    let background_settings = state
        .settings_snapshot()
        .background
        .clone()
        .unwrap_or_default();
    let cap_turns = background_settings.per_run_max_turns.get();
    let cap_tokens = background_settings.per_run_max_tokens.get();
    let cap_timeout_secs = background_settings.per_run_timeout_secs.get();
    // PH10: wall-clock budget from launch (the slot was granted before this
    // task started; queue time in `pending` does not count).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(cap_timeout_secs.max(1));

    // Worktree isolation: reuse a still-ready worktree (retry) or create a new
    // one from HEAD, registering it before the worker runs.
    let mut base_behind = None;
    let worker_workspace = if dispatch.worker.isolation == OrchIsolation::Worktree {
        let accept_leftover = resumed_session.is_some() || dispatch.retry_of.is_some();
        let (worktree_id, worktree, created_new) = match existing_worktree_to_reuse(
            state,
            dispatch.worker.worktree_id.as_deref(),
            company_before_task_id.as_deref(),
            accept_leftover,
        )
        .await
        {
            Some((worktree_id, worktree)) => (worktree_id, worktree, false),
            None if resumed_session.is_some() => {
                return Err(format!(
                    "worktree {} of worker {} is not available to continue",
                    dispatch.worker.worktree_id.as_deref().unwrap_or("(none)"),
                    dispatch.id
                ));
            }
            None => {
                let worktree_id = uuid::Uuid::new_v4().to_string();
                let worktree_path = state
                    .profile_root
                    .root()
                    .join("worktrees")
                    .join(&worktree_id);
                state
                    .scheduler
                    .insert_worktree(&WorktreeRow {
                        worktree_id: worktree_id.clone(),
                        run_id: None,
                        workspace_id: Some(main_workspace_id.clone()),
                        path: worktree_path.to_string_lossy().into_owned(),
                        base_head_sha: String::new(),
                        state: WorktreeState::Creating,
                        changeset_id: None,
                        created_at_ms: now_ms(),
                        finished_at_ms: None,
                    })
                    .map_err(|error| format!("worktree registry failed: {error}"))?;
                match create_worktree_from_head(
                    state,
                    &main_workspace,
                    &worktree_id,
                    &executor.cancel,
                )
                .await
                {
                    Ok(created) => {
                        cleanup.new_worktree_id = Some(worktree_id.clone());
                        let _ = state
                            .scheduler
                            .set_worktree_base_sha(&worktree_id, &created.base_head_sha);
                        let _ = state.scheduler.update_worktree_state(
                            &worktree_id,
                            WorktreeState::Ready,
                            None,
                            None,
                        );
                        state.log.log(
                            "worktree_ready",
                            json!({
                                "worktree_id": worktree_id,
                                "dispatch_id": dispatch.id.as_str(),
                                "setup_state": created.setup_state,
                                "setup_log_tail": created.setup_log_tail,
                                "warnings": created.config_warnings.len(),
                            }),
                        );
                        set_worker_worktree_id(store, &dispatch.id, &worktree_id)
                            .map_err(lifecycle_msg)?;
                        save_worker_worktree_baseline(state, &worktree_id, &created.before);
                        (worktree_id, created, true)
                    }
                    Err(error) => {
                        if matches!(worktree_path.try_exists(), Ok(false)) {
                            let _ = state.scheduler.delete_worktree(&worktree_id);
                        } else {
                            let _ = discard_worktree_by_id(state, &worktree_id).await;
                        }
                        return Err(format!("worktree create failed: {error}"));
                    }
                }
            }
        };
        let worktree_workspace = Arc::clone(&worktree.workspace);
        let worktree_path = worktree.path.clone();
        ignore_scratch(&worktree_path);
        *executor.worktree.lock().await = Some(WorkerWorktree {
            worktree_id: worktree_id.clone(),
            worktree,
        });
        if created_new {
            cleanup.new_worktree_id = Some(worktree_id);
        }
        if executor.cancel.is_cancelled() {
            return Ok(());
        }
        base_behind = crate::worktree::worktree_base_behind_configured(
            main_workspace.display_root(),
            &worktree_path,
            &executor.cancel,
        )
        .await;
        worktree_workspace
    } else {
        Arc::clone(&main_workspace)
    };
    if executor.cancel.is_cancelled() {
        return Ok(());
    }

    // Parent session: coordinator for top-level workers, the parent worker's
    // session for helpers.
    let parent_session_id = match &executor.parent_dispatch_id {
        Some(parent_dispatch) => {
            let from_pool = state
                .orchestration_workers
                .lookup_dispatch(parent_dispatch)
                .and_then(|parent| parent.session_id());
            match from_pool {
                Some(session_id) => session_id,
                None => store
                    .get_orch_worker(parent_dispatch)
                    .map_err(store_msg)?
                    .and_then(|worker| worker.session_id)
                    .ok_or_else(|| {
                        format!("parent worker session for {parent_dispatch} not found")
                    })?,
            }
        }
        None => coordinator.session.id().clone(),
    };
    let model = dispatch
        .worker
        .model_ref
        .clone()
        .or_else(|| coordinator.session.model_ref().ok())
        .ok_or_else(|| "worker model is not set".to_string())?;
    let title = format!(
        "Worker {}: {}",
        dispatch.id,
        truncate_chars(&task.title, 60)
    );
    let session_mode = match &company_meta {
        Some(meta)
            if matches!(
                meta.kind,
                windagent_protocol::v3::TaskKind::Synthesis
                    | windagent_protocol::v3::TaskKind::Review
            ) =>
        {
            SessionMode::Plan
        }
        _ => SessionMode::Normal,
    };
    let actor = if let Some(previous_session) = &resumed_session {
        load_resumed_worker_session(
            state,
            &worker_workspace,
            &main_workspace_id,
            previous_session,
            &run.coordinator_session_id,
            cleanup,
        )
        .await?
    } else {
        SessionActor::create_child(
            Arc::clone(state),
            Arc::clone(&worker_workspace),
            model.clone(),
            Some(title),
            parent_session_id,
            log_dir,
            Some(main_workspace_id.clone()),
            Some(session_mode),
            company_context.or_else(|| {
                coordinator
                    .session
                    .company_context()
                    .map(|context| context.as_ref().clone())
            }),
        )
        .await
        .map_err(|code| format!("worker session create failed: {}", code.as_str()))?
    };
    cleanup.actor = Some(Arc::clone(&actor));
    let session_id = actor.session.id().clone();
    cleanup.session_id = Some(session_id.clone());
    state.register_session(Arc::clone(&actor));
    state
        .orchestration_workers
        .bind_session(session_id.clone(), dispatch.id.clone());
    executor.set_session(session_id.clone());
    // PH22: bind the typed submit_review callback on company Review tasks.
    if let Some(meta) = &company_meta
        && meta.kind == windagent_protocol::v3::TaskKind::Review
    {
        let service = Arc::new(
            crate::scheduler::company_orch::flow::CoreCompanyReviewService {
                state: Arc::downgrade(state),
                company_task_id: windagent_protocol::v3::CompanyTaskId::new(
                    meta.company_task_id.clone(),
                ),
                reviewer: windagent_protocol::v3::EmployeeId::new(
                    meta.assignee.clone().unwrap_or_default(),
                ),
                claim_token: meta
                    .checkout
                    .as_ref()
                    .map(|checkout| checkout.claim_token.clone())
                    .unwrap_or_default(),
                reviewer_model: (!model.is_auto()).then(|| model.clone()),
                session_id: Some(session_id.clone()),
            },
        );
        let _ = actor.session.set_company_review_service(service);
    }

    if dispatch.worker.agent.trim() != "internal" {
        return acp::run_external_worker(
            state,
            executor,
            cleanup,
            acp::ExternalWorkerArgs {
                dispatch: dispatch.clone(),
                task: task.clone(),
                run: run.clone(),
                coordinator: Arc::clone(&coordinator),
                workspace: Arc::clone(&worker_workspace),
                actor: Arc::clone(&actor),
                session_id: session_id.clone(),
                main_workspace_id: main_workspace_id.clone(),
                base_behind,
                deadline,
                cap_turns,
                cap_tokens,
                cap_timeout_secs,
                max_depth,
            },
        )
        .await;
    }

    let worker_context = OrchestrationWorkerContext {
        run_id: dispatch.run_id.clone(),
        task_id: task.id.clone(),
        task_title: task.title.clone(),
        dispatch_id: dispatch.id.clone(),
        parent_dispatch_id: executor.parent_dispatch_id.clone(),
        depth,
        max_depth,
        agent: dispatch.worker.agent.clone(),
    };
    actor
        .session
        .set_worker_context(worker_context)
        .map_err(|error| format!("worker context bind failed: {error}"))?;
    let service = crate::orchestration::service::HostOrchestrationService::new(state);
    let worker_service: Arc<dyn OrchestrationWorkerService> = service.clone();
    actor
        .session
        .set_worker_orchestration_service(worker_service)
        .map_err(|error| format!("worker service bind failed: {error}"))?;
    actor
        .session
        .set_orchestration_service(service)
        .map_err(|error| format!("orchestration service bind failed: {error}"))?;
    // Kind was validated at dispatch time; a stored value this build does not
    // know fails the launch instead of silently widening the tool set.
    let kind = dispatch
        .worker
        .kind
        .as_deref()
        .map(WorkerKind::parse)
        .transpose()?;
    let settings = state.settings_snapshot();
    let desktop_ready =
        session_mode == SessionMode::Normal && settings.effective_worker_desktop_enabled();
    if kind == Some(WorkerKind::Desktop) && !desktop_ready {
        return Err(DESKTOP_KIND_DISABLED.to_string());
    }
    // Không khai loại thì giữ hành vi cũ: có desktop khi cài đặt bật.
    let mut desktop: Option<Arc<dyn DesktopService>> = None;
    if desktop_ready && matches!(kind, None | Some(WorkerKind::Desktop)) {
        cleanup.desktop = Some(state.worker_desktop.register(
            actor.session.id().clone(),
            dispatch.run_id.as_str().to_string(),
            executor.cancel.clone(),
        ));
        desktop = Some(state.worker_desktop.clone());
    }
    let registry = worker_tools(depth, max_depth, kind, browser_enabled(&settings), desktop);
    actor
        .session
        .set_tools(registry)
        .map_err(|error| format!("worker tools bind failed: {error}"))?;
    let reasoning_effort = dispatch.worker.effort.as_deref().and_then(|effort| {
        let parsed = reasoning_effort_from(effort);
        if parsed.is_none() {
            state.log.log(
                "worker_effort_ignored",
                json!({
                    "level": "warn",
                    "dispatch_id": dispatch.id.as_str(),
                    "effort": effort,
                }),
            );
        }
        parsed
    });
    let max_output_tokens = kind.map(|kind| kind.spec().max_output_tokens);
    if reasoning_effort.is_some() || max_output_tokens.is_some() {
        actor.session.set_model_call_options(ModelCallOptions {
            reasoning_effort,
            max_output_tokens,
            ..ModelCallOptions::default()
        });
    }
    if let Ok(rules) = coordinator.session.rules()
        && let Ok(mut child_rules) = actor.session.rules()
    {
        child_rules.deny_path_globs = rules.deny_path_globs;
        child_rules.deny_command_prefixes = rules.deny_command_prefixes;
        child_rules.git_guard = rules.git_guard;
        child_rules.git_guard_paths = rules.git_guard_paths.clone();
        let _ = actor.session.set_rules(child_rules);
    }
    // PH10: every worker builds into its own host-owned target dir outside the
    // worktree/workspace (chốt #4), and carries background caps/budget.
    let target_dir = limits::worker_target_dir(state.profile_root.root(), dispatch.id.as_str())
        .ok_or_else(|| format!("invalid dispatch id {}", dispatch.id))?;
    limits::prepare_worker_targets_root(state.profile_root.root())?;
    actor.session.set_command_env(vec![(
        "CARGO_TARGET_DIR".to_string(),
        target_dir.to_string_lossy().into_owned(),
    )]);
    // PH11: the single worker guard routes `Ask` (and auto-mode blocked
    // actions) into the coordinator/human approval flow instead of the
    // auto-mode safety judge; caps and budget come from PH10's background
    // settings (`BackgroundOptions`).
    actor.session.clear_safety_guard();
    let guard = approvals::WorkerApprovalGuard::new(
        Arc::downgrade(state),
        dispatch.run_id.clone(),
        task.id.clone(),
        dispatch.id.clone(),
        main_workspace_id.clone(),
    );
    let guard = if let Some(profile) = &company_profile {
        guard.with_company_policy(
            profile.mcp_servers.clone(),
            profile.acp_agents.clone(),
            profile.employee.autonomy,
        )
    } else {
        guard.with_bash_grant(approvals::bash_grant_applies(&dispatch.worker))
    };
    let guard = Arc::new(guard);
    actor.session.set_background_options(BackgroundOptions {
        guard,
        step_limit: usize::try_from(cap_turns).unwrap_or(usize::MAX),
        token_limit: cap_tokens,
        usage: Arc::default(),
    });
    if executor.cancel.is_cancelled() {
        return Ok(());
    }

    let prompt_text = if resumed_session.is_some() {
        worker_resume_prompt(&task.id, &dispatch.id, &task.spec)
    } else {
        match (&company_meta, &company_profile) {
            (Some(meta), Some(profile)) => {
                let departments = store.list_departments().unwrap_or_default();
                crate::scheduler::company_orch::profile::prompt_for_task(
                    meta,
                    &profile.employee,
                    &departments,
                    "",
                )
            }
            _ => worker_preamble(&WorkerPreambleInput {
                task_id: &task.id,
                dispatch_id: &dispatch.id,
                task_spec: &task.spec,
                depth,
                max_depth,
                base_behind: base_behind.as_ref(),
                tools: PreambleTools::Internal,
                kind,
            }),
        }
    };
    actor.session.reset_worker_turn_flags();
    if kind == Some(WorkerKind::Code) && !report_only(&task.spec) {
        actor.session.watch_for_draft(
            deadline.into_std(),
            Duration::from_secs(cap_timeout_secs.max(1)),
        );
    }
    actor
        .session
        .set_stream_retry_attempts(WORKER_STREAM_RETRIES);
    actor
        .session
        .set_stream_retry_backoff(Duration::from_secs(5), Duration::from_secs(20));
    let turn = actor
        .session
        .prompt_with_parent(vec![ContentBlock::Text { text: prompt_text }], None, None)
        .await
        .map_err(|error| format!("worker prompt failed: {error}"))?;
    actor.index_now().await;
    if resumed_session.is_some() {
        // Already `ready`; only record that the next turn is running.
        record_worker_activity(store, &dispatch.id, ACTIVITY_WORKING, now_safe());
    } else {
        mark_worker_started(store, &dispatch.id, &session_id, now_safe()).map_err(lifecycle_msg)?;
    }
    flush_orch_updates(state).await;

    let mut wake_rx = executor
        .take_wake_rx()
        .ok_or_else(|| "worker wake channel missing".to_string())?;
    let mut turn = turn;
    #[allow(unused_assignments)]
    let mut outcome: Result<windagent_agent::TurnOutcome, String> =
        Ok(windagent_agent::TurnOutcome::cancelled(turn.clone()));
    let mut wake_prompt_error: Option<String> = None;
    let mut forced_failure: Option<limits::WorkerFailure> = None;

    #[derive(Clone)]
    enum WaitingKind {
        Answer,
        Helpers,
        Approval {
            action_key: String,
            category: windagent_protocol::v3::PermissionCategory,
        },
    }

    'worker: loop {
        let mut stop_unconfirmed = false;
        let mut cancelled_by_stop = false;
        let mut timed_out = false;
        if executor.pause_requested()
            && try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await
        {
            return Ok(());
        }
        // PH10 waiting rule: a shared worker holds the workspace write lock
        // only while it is actively running a turn. It releases the lock on
        // entering a waiting phase and re-acquires it here (waiting for the
        // coordinator turn to finish) while keeping the exclusive holder and
        // slot for the whole lifetime.
        if dispatch.worker.isolation == OrchIsolation::Shared && !executor.has_write_guard() {
            let workspace_actor = state
                .workspace(&main_workspace_id)
                .ok_or_else(|| format!("workspace {main_workspace_id} is not open"))?;
            match acquire_shared_write_lock(executor, &workspace_actor, deadline).await {
                SharedLockOutcome::Acquired(guard) => {
                    executor.set_write_guard(guard);
                    if !executor.has_exclusive_holder()
                        && workspace_actor.exclusive_holder_owner().is_none()
                    {
                        let holder = workspace_actor
                            .acquire_exclusive_holder(format!("worker:{}", dispatch.id));
                        executor.set_exclusive_holder(holder);
                    }
                }
                SharedLockOutcome::Stopped => {
                    stop_worker_between_turns(
                        state,
                        executor,
                        cleanup,
                        &session_id,
                        &run.id,
                        &dispatch,
                        Some(&turn),
                        "stopped by coordinator while waiting for workspace lock",
                    )
                    .await;
                    return Ok(());
                }
                SharedLockOutcome::Paused => {
                    if try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await
                    {
                        return Ok(());
                    }
                }
                SharedLockOutcome::TimedOut => {
                    forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                    break 'worker;
                }
            }
        }
        executor.set_phase(ExecutorPhase::Running);
        if record_worker_activity(store, &dispatch.id, ACTIVITY_WORKING, now_safe()) {
            flush_orch_updates(state).await;
        }
        outcome = if executor.cancel.is_cancelled() {
            cancelled_by_stop = true;
            Ok(windagent_agent::TurnOutcome::cancelled(turn.clone()))
        } else {
            let drive = actor.session.run_turn(&turn, Arc::clone(&state.gateway));
            tokio::pin!(drive);
            let deadline_sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(deadline_sleep);
            tokio::select! {
                biased;
                () = executor.cancel.cancelled() => {
                    cancelled_by_stop = true;
                    let _ = actor.session.cancel(Some(&turn)).await;
                    match tokio::time::timeout(Duration::from_secs(5), &mut drive).await {
                        Ok(result) => result.map_err(|error| error.to_string()),
                        Err(_) => {
                            state.supervisor.stop_session(session_id.as_str());
                            stop_unconfirmed = true;
                            Ok(windagent_agent::TurnOutcome::cancelled(turn.clone()))
                        }
                    }
                }
                () = &mut deadline_sleep => {
                    timed_out = true;
                    let _ = actor.session.cancel(Some(&turn)).await;
                    match tokio::time::timeout(Duration::from_secs(5), &mut drive).await {
                        Ok(result) => result.map_err(|error| error.to_string()),
                        Err(_) => {
                            state.supervisor.stop_session(session_id.as_str());
                            Ok(windagent_agent::TurnOutcome::cancelled(turn.clone()))
                        }
                    }
                }
                result = &mut drive => result.map_err(|error| error.to_string()),
            }
        };
        let _ = actor.session.flush().await;
        actor.index_now().await;
        let pending_approval = actor.session.take_background_pending();

        let stop_requested = cancelled_by_stop
            || executor.cancel.is_cancelled()
            || executor.phase() == ExecutorPhase::Stopping;
        if stop_requested || stop_unconfirmed {
            if stop_unconfirmed {
                if let Ok((_, Some(message))) = mark_worker_stop_unknown(
                    store,
                    &dispatch.id,
                    "stop not confirmed; worker may still be running",
                    now_safe(),
                ) {
                    state.orchestration_wake.notify_message(&message);
                }
                approvals::cancel_pending_for_dispatch(
                    state,
                    &dispatch.id,
                    "worker state unknown",
                    now_safe(),
                )
                .await;
                state.log.log(
                    "orch_worker_stop_unknown",
                    json!({ "dispatch_id": dispatch.id.as_str() }),
                );
                flush_orch_updates(state).await;
                let actor = cleanup.actor.take();
                cleanup.finalized = true;
                finish_worker(state, executor, actor, Some(&session_id)).await;
                cleanup.session_id = None;
                return Ok(());
            }
            let actor = cleanup.actor.take().expect("worker actor bound");
            cleanup.session_id = None;
            finalize_stopped(
                state,
                executor,
                actor,
                &session_id,
                &run.id,
                &dispatch,
                Some(&turn),
                "stopped by coordinator",
            )
            .await;
            cleanup.finalized = true;
            return Ok(());
        }

        if actor.session.worker_done_called() {
            let actor = cleanup.actor.take();
            cleanup.session_id = None;
            cleanup.finalized = true;
            finish_worker(state, executor, actor, Some(&session_id)).await;
            return Ok(());
        }

        if executor.pause_requested()
            && try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await
        {
            return Ok(());
        }

        if let Some(reason) = limits::classify_worker_failure(
            &outcome,
            timed_out,
            cap_turns,
            cap_tokens,
            cap_timeout_secs,
        ) {
            forced_failure = Some(reason);
            break 'worker;
        }

        let turn_completed = matches!(&outcome, Ok(turn) if turn.state == TurnState::Completed);
        let waiting_kind = if let Some(pending) = pending_approval {
            Some(WaitingKind::Approval {
                action_key: pending.action_key,
                category: pending.category,
            })
        } else if turn_completed && actor.session.worker_waiting() {
            Some(WaitingKind::Answer)
        } else if turn_completed
            && state
                .orchestration_workers
                .has_active_children(&dispatch.id)
        {
            Some(WaitingKind::Helpers)
        } else {
            None
        };
        let Some(kind) = waiting_kind else {
            break 'worker;
        };
        match &kind {
            WaitingKind::Answer => {
                executor.set_phase(ExecutorPhase::WaitingAnswer);
                if record_worker_activity(store, &dispatch.id, ACTIVITY_WAITING_ANSWER, now_safe())
                {
                    flush_orch_updates(state).await;
                }
            }
            WaitingKind::Helpers => {
                executor.set_phase(ExecutorPhase::WaitingHelpers);
                if record_worker_activity(store, &dispatch.id, ACTIVITY_WAITING_HELPERS, now_safe())
                {
                    flush_orch_updates(state).await;
                }
            }
            WaitingKind::Approval {
                action_key,
                category,
            } => {
                executor.set_phase(ExecutorPhase::WaitingApproval);
                if record_worker_activity(
                    store,
                    &dispatch.id,
                    ACTIVITY_WAITING_APPROVAL,
                    now_safe(),
                ) {
                    flush_orch_updates(state).await;
                }
                state.log.log(
                    "orch_worker_waiting_approval",
                    json!({
                        "dispatch_id": dispatch.id.as_str(),
                        "action_key": action_key,
                        "category": category,
                    }),
                );
            }
        }
        // PH10 waiting rule: yield the workspace write lock while keeping the
        // exclusive holder and slot, so the coordinator can be woken and run a
        // turn (read lock) to answer this worker without deadlocking. PH11:
        // WaitingApproval is one of the waiting phases that release the lock;
        // the next loop iteration re-acquires it before running the next turn.
        executor.release_write_guard();
        if matches!(kind, WaitingKind::Approval { .. }) {
            // The worker is paused on an approval request: mail (the answer)
            // may have arrived before we entered Waiting.
            state
                .orchestration_wake
                .notify_mailbox(&dispatch_mailbox(&dispatch.id));
        } else {
            // Turn ended and the worker is idle between turns: re-check the
            // dispatch mailbox (mail that arrived before we entered Waiting).
            state.orchestration_wake.on_turn_finished(&session_id);
        }

        'wait: loop {
            if executor.cancel.is_cancelled() || executor.phase() == ExecutorPhase::Stopping {
                let summary = match &kind {
                    WaitingKind::Answer => "stopped by coordinator while waiting for an answer",
                    WaitingKind::Helpers => {
                        "stopped by coordinator while waiting for helper workers"
                    }
                    WaitingKind::Approval { .. } => {
                        "stopped by coordinator while waiting for approval"
                    }
                };
                stop_worker_between_turns(
                    state,
                    executor,
                    cleanup,
                    &session_id,
                    &run.id,
                    &dispatch,
                    Some(&turn),
                    summary,
                )
                .await;
                return Ok(());
            }
            if executor.pause_requested() {
                if try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await {
                    return Ok(());
                }
                continue 'wait;
            }
            if tokio::time::Instant::now() >= deadline {
                forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                break 'worker;
            }
            let deadline_sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(deadline_sleep);
            #[cfg(debug_assertions)]
            let debug_timeout = executor.debug_timeout.notified();
            #[cfg(not(debug_assertions))]
            let debug_timeout = std::future::pending::<()>();
            tokio::pin!(debug_timeout);
            let pause_wait = executor.pause_notify.notified();
            tokio::pin!(pause_wait);
            let item = tokio::select! {
                biased;
                () = executor.cancel.cancelled() => continue 'wait,
                () = &mut pause_wait => continue 'wait,
                () = &mut deadline_sleep => {
                    forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                    break 'worker;
                }
                () = &mut debug_timeout => {
                    forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                    break 'worker;
                }
                maybe = wake_rx.recv() => maybe,
            };
            let Some(item) = item else {
                wake_prompt_error = Some("worker wake channel closed".to_string());
                break 'worker;
            };
            actor.session.reset_worker_turn_flags();
            match actor
                .session
                .prompt_with_parent(vec![ContentBlock::Text { text: item.content }], None, None)
                .await
            {
                Ok(next_turn) => {
                    let mailbox = dispatch_mailbox(&dispatch.id);
                    if let Err(error) =
                        mailbox::ack_batch(store, &mailbox, &item.batch_id, now_safe())
                    {
                        state.log.log(
                            "orch_wake_ack_failed",
                            json!({
                                "mailbox": mailbox,
                                "batch_id": item.batch_id,
                                "error": error.to_string(),
                            }),
                        );
                    }
                    // Acknowledge stamps changed on the batch rows.
                    flush_orch_updates(state).await;
                    actor.index_now().await;
                    turn = next_turn;
                    continue 'worker;
                }
                Err(windagent_agent::SessionError::Busy(_)) => {
                    // Raced with another prompt on the same session: the
                    // batch stays open and unacknowledged; when the other
                    // turn finishes its hook re-notifies the mailbox.
                    state.log.log(
                        "orch_worker_wake_busy",
                        json!({ "dispatch_id": dispatch.id.as_str() }),
                    );
                    continue 'wait;
                }
                Err(error) => {
                    state.log.log(
                        "orch_worker_wake_prompt_failed",
                        json!({
                            "dispatch_id": dispatch.id.as_str(),
                            "error": error.to_string(),
                        }),
                    );
                    wake_prompt_error = Some(format!("worker wake prompt failed: {error}"));
                    break 'worker;
                }
            }
        }
    }

    // PH22 company tasks: a clean turn end counts as success (same contract
    // as the legacy company background runs); the worktree is never merged
    // here because the company review gate owns the merge.
    if company_meta.is_some() {
        let now = now_safe();
        let cancel_reason = if matches!(
            forced_failure.as_ref(),
            Some(limits::WorkerFailure::Timeout(_))
        ) {
            "worker timeout"
        } else {
            "worker finished"
        };
        approvals::cancel_pending_for_dispatch(state, &dispatch.id, cancel_reason, now).await;
        let threshold = state
            .settings_snapshot()
            .effective_circuit_breaker_failures();
        limits::cleanup_worker_target(state, dispatch.id.as_str());
        let turn_completed = matches!(&outcome, Ok(turn) if turn.state == TurnState::Completed);
        let succeeded = forced_failure.is_none() && wake_prompt_error.is_none() && turn_completed;
        let dispatch_outcome = if succeeded {
            OrchOutcome::Succeeded
        } else {
            OrchOutcome::Failed
        };
        let summary = if succeeded {
            format!("turn completed: {}", exit_reason(&outcome, &actor))
        } else {
            match (&forced_failure, &wake_prompt_error) {
                (Some(failure), _) => failure.summary(),
                (None, Some(error)) => error.clone(),
                (None, None) => format!("worker ended: {}", exit_reason(&outcome, &actor)),
            }
        };
        let request = CompleteDispatchRequest {
            method: "orch_worker_exit".to_string(),
            request_id: format!("{}:{}", dispatch.id, turn),
            dispatch_id: dispatch.id.clone(),
            outcome: dispatch_outcome,
            summary: Some(summary.clone()),
            files_modified: Vec::new(),
            changeset_id: None,
        };
        let draft = worker_done_draft(
            &run.id,
            &dispatch,
            &task.id,
            executor.parent_dispatch_id.as_ref(),
            if succeeded {
                format!("agent:{}", dispatch.worker.agent)
            } else {
                "system".to_string()
            },
            dispatch_outcome,
            &summary,
            None,
            &[],
        );
        let display = if succeeded {
            None
        } else {
            Some(failure_display(&forced_failure, &wake_prompt_error))
        };
        match complete_worker_dispatch_with_display(
            store,
            &request,
            &draft,
            threshold,
            now,
            display.as_deref(),
        ) {
            Ok(completion) => {
                if !succeeded {
                    record_worker_error(store, &dispatch.id, &summary);
                }
                notify_completion_messages(state, &completion.result);
            }
            Err(error) => {
                state.log.log(
                    "orch_worker_exit_failed",
                    json!({
                        "dispatch_id": dispatch.id.as_str(),
                        "error": error.to_string(),
                    }),
                );
            }
        }
        let final_text = actor
            .session
            .final_assistant_message()
            .ok()
            .flatten()
            .map(|(_, text)| text);
        crate::scheduler::company_orch::after_dispatch(
            state,
            &dispatch,
            &task,
            dispatch_outcome,
            Some(executor),
            final_text.as_deref(),
        )
        .await;
        flush_orch_updates(state).await;
        let actor = cleanup.actor.take();
        cleanup.session_id = None;
        cleanup.finalized = true;
        finish_worker(state, executor, actor, Some(&session_id)).await;
        return Ok(());
    }

    // Exit without orch_done: merge the worktree (if any), fail the dispatch
    // and report a host worker_done in one receipted transaction.
    let now = now_safe();
    let cancel_reason = if matches!(
        forced_failure.as_ref(),
        Some(limits::WorkerFailure::Timeout(_))
    ) {
        "worker timeout"
    } else {
        "worker finished"
    };
    approvals::cancel_pending_for_dispatch(state, &dispatch.id, cancel_reason, now).await;
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    limits::cleanup_worker_target(state, dispatch.id.as_str());
    let merged = if dispatch.worker.isolation == OrchIsolation::Worktree {
        let meta = ChangeSetMeta {
            source: ChangeSource::Subagent,
            session_id: Some(session_id.clone()),
            turn_id: Some(turn.clone()),
            tool_call_id: None,
        };
        merge_worktree_slot(state, &run, &dispatch.id, executor, meta, now).await
    } else {
        WorkerMerge::default()
    };
    let (files_modified, changeset_id) = if merged.failed {
        (Vec::new(), None)
    } else {
        (merged.paths, merged.changeset_id)
    };
    let mut summary = match (&forced_failure, &wake_prompt_error) {
        (Some(failure), _) => failure.summary(),
        (None, Some(error)) => error.clone(),
        (None, None) => format!(
            "worker ended turn without orch_done: {}",
            exit_reason(&outcome, &actor)
        ),
    };
    if merged.failed || merged.reverted {
        summary.push_str(&merged.suffix);
    }
    let request = CompleteDispatchRequest {
        method: "orch_worker_exit".to_string(),
        request_id: format!("{}:{}", dispatch.id, turn),
        dispatch_id: dispatch.id.clone(),
        outcome: OrchOutcome::Failed,
        summary: Some(summary.clone()),
        files_modified: files_modified.clone(),
        changeset_id: changeset_id.clone(),
    };
    let draft = worker_done_draft(
        &run.id,
        &dispatch,
        &task.id,
        executor.parent_dispatch_id.as_ref(),
        "system".to_string(),
        OrchOutcome::Failed,
        &summary,
        changeset_id.as_ref(),
        &files_modified,
    );
    let display = failure_display(&forced_failure, &wake_prompt_error);
    match complete_worker_dispatch_with_display(
        store,
        &request,
        &draft,
        threshold,
        now,
        Some(&display),
    ) {
        Ok(outcome) => {
            record_worker_error(store, &dispatch.id, &summary);
            notify_completion_messages(state, &outcome.result);
        }
        Err(error) => {
            state.log.log(
                "orch_worker_exit_failed",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "error": error.to_string(),
                }),
            );
        }
    }
    flush_orch_updates(state).await;
    let actor = cleanup.actor.take();
    cleanup.session_id = None;
    cleanup.finalized = true;
    finish_worker(state, executor, actor, Some(&session_id)).await;
    Ok(())
}

/// Ghi lý do hỏng vào `last_error` của worker: lỗi provider làm turn hỏng
/// cũng phải thấy được, không chỉ timeout hay trần lượt/token.
fn record_worker_error(store: &SchedulerStore, dispatch_id: &OrchDispatchId, reason: &str) {
    let _ = store.with_conn(|conn| {
        conn.execute(
            "UPDATE orch_workers SET last_error=?2 WHERE dispatch_id=?1",
            params![dispatch_id.as_str(), reason],
        )?;
        Ok(())
    });
}

/// `effort` của dispatch (low/medium/high) thành giá trị gửi cho model.
fn reasoning_effort_from(effort: &str) -> Option<ReasoningEffort> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "low" => Some(ReasoningEffort::Low),
        "medium" => Some(ReasoningEffort::Medium),
        "high" => Some(ReasoningEffort::High),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;
    use windagent_protocol::v3::SessionId;

    use super::*;
    use crate::orchestration::mailbox::{receive_batch, run_mailbox};
    use crate::orchestration::service::{plan_in_store, start_helper_in_store, start_in_store};
    use crate::orchestration::store::{new_orch_run_id, new_orch_task_id};
    use crate::scheduler::store::SchedulerStore;
    use windagent_agent::orchestration::{OrchPlanParams, OrchPlanTask, OrchStartParams};

    fn open_store() -> (SchedulerStore, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn sample_run(session: &str) -> OrchRun {
        OrchRun {
            id: new_orch_run_id(),
            objective: "worker test".to_string(),
            coordinator_session_id: SessionId::from(session),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        }
    }

    fn sample_task(run_id: &OrchRunId, title: &str) -> OrchTask {
        OrchTask {
            id: new_orch_task_id(),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: title.to_string(),
            spec: format!("Spec for {title}"),
            deps: Vec::new(),
            state: OrchTaskState::Ready,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        }
    }

    fn worker_spec(isolation: OrchIsolation) -> commands::WorkerSpec {
        commands::WorkerSpec {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation,
            worktree_id: None,
        }
    }

    fn start_dispatch_on(store: &SchedulerStore, task: &OrchTask) -> OrchDispatch {
        let run = sample_run("sess_coord");
        store.insert_orch_run(&run).unwrap();
        let mut task = task.clone();
        task.run_id = run.id.clone();
        store.insert_orch_task(&task).unwrap();
        commands::start_dispatch(
            store,
            &task.id,
            worker_spec(OrchIsolation::Shared),
            1,
            None,
            SafeU64::new(2_000),
        )
        .unwrap()
    }

    fn done_draft(
        dispatch: &OrchDispatch,
        from: &str,
        outcome: OrchOutcome,
        summary: &str,
    ) -> SendMessage {
        SendMessage {
            run_id: dispatch.run_id.clone(),
            from: from.to_string(),
            sender_dispatch_id: Some(dispatch.id.clone()),
            to: run_mailbox(&dispatch.run_id),
            kind: OrchMessageKind::WorkerDone,
            subject: "task done".to_string(),
            body: format!("outcome: {}\n{summary}", bare(&outcome)),
            thread_id: None,
        }
    }

    fn stop_to_stopping(store: &SchedulerStore, dispatch_id: &OrchDispatchId, now: SafeU64) {
        let outcome = store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                let outcome =
                    commands::stop_dispatch_tx(&tx, dispatch_id, 3, now, StopCause::Coordinator);
                if outcome.is_ok() {
                    tx.commit()?;
                }
                Ok(outcome)
            })
            .unwrap();
        outcome.unwrap();
    }

    #[test]
    fn preamble_names_scratch_dir_and_solution_check_only_for_code() {
        let task_id = OrchTaskId::from("task_1");
        let dispatch_id = OrchDispatchId::from("disp_1");
        let text = |kind, tools| {
            worker_preamble(&WorkerPreambleInput {
                task_id: &task_id,
                dispatch_id: &dispatch_id,
                task_spec: "x",
                depth: 1,
                max_depth: 1,
                base_behind: None,
                tools,
                kind,
            })
        };
        let code = text(Some(WorkerKind::Code), PreambleTools::Internal);
        assert!(code.contains(".windagent/tmp/") && code.contains("solution_check"));
        // FW10: skill bundled cũng dặn như vậy (test trong `bundled_skills`).
        assert!(code.contains("do not delete them"));
        assert!(code.contains("start the summary with \"NOT MET:\""));
        assert!(code.ends_with("=== TASK ===\nx"));
        let docs = text(Some(WorkerKind::Docs), PreambleTools::Internal);
        assert!(docs.contains(".windagent/tmp/") && !docs.contains("solution_check"));
        assert!(!text(None, PreambleTools::ExternalMcp).contains(".windagent"));
    }

    #[test]
    fn worker_scratch_files_do_not_show_in_git_status() {
        let repo = tempdir().unwrap();
        let git = |args: &[&str]| {
            let output = std::process::Command::new("git")
                .arg("-C")
                .arg(repo.path())
                .args(args)
                .output()
                .expect("git");
            assert!(output.status.success(), "git {args:?}");
            String::from_utf8_lossy(&output.stdout).into_owned()
        };
        git(&["init", "-q"]);
        ignore_scratch(repo.path());
        ignore_scratch(repo.path());
        std::fs::write(repo.path().join(".windagent/tmp/gen.py"), "pass\n").unwrap();
        std::fs::write(repo.path().join("solution.py"), "pass\n").unwrap();
        assert_eq!(
            git(&["status", "--porcelain", "-uall"]).trim(),
            "?? solution.py"
        );
    }

    #[test]
    fn only_an_explicit_read_only_task_skips_the_draft_reminder() {
        for yes in [
            "Read-only review of src/a.rs",
            "Find the bug. Do not modify files.",
            "Khảo sát và chỉ báo cáo",
        ] {
            assert!(report_only(yes), "{yes}");
        }
        for no in ["Implement solve() in solution.py", "Fix the failing test"] {
            assert!(!report_only(no), "{no}");
        }
    }

    #[test]
    fn preamble_contains_all_required_sections_and_task_last() {
        let task_id = OrchTaskId::from("task_abc123");
        let dispatch_id = OrchDispatchId::from("disp_xyz789");
        let text = worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "Edit the file and report back.",
            depth: 1,
            max_depth: 2,
            base_behind: None,
            tools: PreambleTools::Internal,
            kind: None,
        });
        for needle in [
            "You are a dispatched worker.",
            "Your task ID is: task_abc123",
            "Your dispatch ID is: disp_xyz789",
            "The coordinator cannot see this session.",
            "finish with one orch_done",
            "Use orch_note for passive progress (up to 500 characters); it does not wake the coordinator.",
            "Ask the coordinator with orch_ask, then end your turn; you will be woken with the answer.",
            "Never use a local question prompt such as AskUserQuestion; the coordinator cannot see or answer it.",
            "Send orch_done exactly once, even on failure",
            "outcome succeeded means you finished the task even if results are bad (for example tests found bugs); failed means only that you could not finish (for example no access to the repository). List the problems in the summary.",
            "The summary is three sentences: what you did, what you found, what is left. Add files_modified only with real values.",
            "Unless the task asks you to keep waiting, if your work is waiting on CI or a review, send orch_done now and say what is still pending; task waiting instructions override this rule.",
            "Do only this task, yourself: no subagents or helper workers unless the task asks.",
            "orch_done ends your turn for this task: return to an idle prompt. Do not start other work, do not run a sleep/poll loop, and do not keep checking for mail. A direct instruction from the user takes precedence over this idle rule.",
            "If the task asks for helper workers, start them with orch_start; they report to you. Wait until every helper has settled before reporting your own, and name any that failed. Nesting is capped at depth 2.",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        assert!(
            text.ends_with("=== TASK ===\nEdit the file and report back."),
            "{text}"
        );
        assert!(!text.contains("worktree HEAD"), "{text}");
    }

    #[test]
    fn preamble_omits_helper_section_at_max_depth_and_varies_cap() {
        let task_id = OrchTaskId::from("task_a");
        let dispatch_id = OrchDispatchId::from("disp_b");
        let depth_two = worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "spec",
            depth: 2,
            max_depth: 2,
            base_behind: None,
            tools: PreambleTools::Internal,
            kind: None,
        });
        assert!(
            !depth_two.contains("If the task asks for helper workers"),
            "{depth_two}"
        );
        assert!(!depth_two.contains("orch_start"), "{depth_two}");
        assert!(!depth_two.contains("Nesting is capped"), "{depth_two}");
        assert!(depth_two.contains("orch_ask"));
        assert!(depth_two.contains("orch_done"));

        let custom_cap = worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "spec",
            depth: 1,
            max_depth: 4,
            base_behind: None,
            tools: PreambleTools::Internal,
            kind: None,
        });
        assert!(
            custom_cap.contains("Nesting is capped at depth 4."),
            "{custom_cap}"
        );
    }

    #[test]
    fn preamble_includes_base_behind_only_when_behind_is_positive() {
        let task_id = OrchTaskId::from("task_a");
        let dispatch_id = OrchDispatchId::from("disp_b");
        let info = crate::worktree::BaseBehind {
            base: "main".to_string(),
            behind: 3,
            subjects: vec![
                "one".to_string(),
                "two".to_string(),
                "three".to_string(),
                "four".to_string(),
                "five".to_string(),
            ],
        };
        let text = worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "spec",
            depth: 1,
            max_depth: 2,
            base_behind: Some(&info),
            tools: PreambleTools::Internal,
            kind: None,
        });
        assert!(
            text.contains("Your worktree HEAD is 3 commits behind main."),
            "{text}"
        );
        for subject in ["one", "two", "three", "four", "five"] {
            assert!(text.contains(subject), "{text}");
        }
        assert!(
            text.contains("If any look relevant to your task, either pull them in or escalate to the coordinator before starting."),
            "{text}"
        );

        let zero = crate::worktree::BaseBehind {
            base: "main".to_string(),
            behind: 0,
            subjects: Vec::new(),
        };
        let no_warning = worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "spec",
            depth: 1,
            max_depth: 2,
            base_behind: Some(&zero),
            tools: PreambleTools::Internal,
            kind: None,
        });
        assert!(!no_warning.contains("worktree HEAD"), "{no_warning}");
    }

    #[test]
    fn browser_tools_only_reach_the_web_kind_with_the_browser_enabled() {
        let has = |kind, enabled| {
            worker_tools(1, 2, kind, enabled, None)
                .names()
                .iter()
                .any(|name| name.starts_with("browser_"))
        };
        assert!(has(Some(WorkerKind::Web), true));
        assert!(!has(Some(WorkerKind::Web), false));
        for kind in [None, Some(WorkerKind::Code), Some(WorkerKind::Docs)] {
            assert!(!has(kind, true), "{kind:?}");
        }
        let web = worker_tools(1, 2, Some(WorkerKind::Web), true, None).names();
        for name in windagent_agent::tools::browser::BROWSER_TOOL_NAMES {
            assert!(web.contains(&name.to_string()), "web thiếu {name}");
        }
    }

    #[test]
    fn desktop_tools_reach_only_untyped_and_desktop_workers() {
        let service: Arc<dyn DesktopService> = crate::assistant::worker_desktop::WorkerDesktop::new(
            Arc::new(crate::assistant::worker_desktop::WindowsDesktop),
        );
        for (kind, expected) in [
            (None, true),
            (Some(WorkerKind::Desktop), true),
            (Some(WorkerKind::Code), false),
            (Some(WorkerKind::Web), false),
        ] {
            let names = worker_tools(1, 2, kind, true, Some(service.clone())).names();
            assert_eq!(
                names.contains(&"desktop_act".to_string()),
                expected,
                "{kind:?}"
            );
        }
    }

    #[test]
    fn worker_registry_exposes_worker_tools_and_depth_limits() {
        let depth_one = worker_registry(1, 2);
        let names = depth_one.names();
        for name in [
            "orch_ask",
            "orch_note",
            "orch_done",
            "orch_start",
            "spawn_agent",
        ] {
            assert!(
                names.contains(&name.to_string()),
                "depth1 missing {name}: {names:?}"
            );
        }
        for name in [
            "orch_plan",
            "orch_status",
            "orch_reply",
            "orch_gate",
            "orch_stop",
            "orch_retry",
        ] {
            assert!(
                !names.contains(&name.to_string()),
                "depth1 must not have {name}: {names:?}"
            );
        }
        let depth_two = worker_registry(2, 2);
        let names = depth_two.names();
        for name in ["orch_ask", "orch_note", "orch_done"] {
            assert!(
                names.contains(&name.to_string()),
                "depth2 missing {name}: {names:?}"
            );
        }
        for name in ["orch_start", "spawn_agent"] {
            assert!(
                !names.contains(&name.to_string()),
                "depth2 must not have {name}: {names:?}"
            );
        }
    }

    #[test]
    fn mark_worker_started_moves_pending_to_dispatched_and_records_session() {
        let (store, _dir) = open_store();
        let task = sample_task(&OrchRunId::from("run_unused"), "Task");
        let dispatch = start_dispatch_on(&store, &task);
        assert_eq!(dispatch.depth, SafeU64::new(1));
        let session_id = SessionId::from("sess_worker_1");
        let started =
            mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_000)).unwrap();
        assert_eq!(started.state, OrchDispatchState::Dispatched);
        assert_eq!(started.worker.state, OrchWorkerState::Ready);
        assert_eq!(started.worker.session_id.as_ref(), Some(&session_id));
        let stored = store.get_orch_dispatch(&dispatch.id).unwrap().unwrap();
        assert_eq!(stored.state, OrchDispatchState::Dispatched);
        assert_eq!(stored.worker.session_id.as_ref(), Some(&session_id));

        let again = mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_100))
            .unwrap_err();
        assert_eq!(again.code(), &ErrorCode::StaleDispatch);
    }

    #[test]
    fn complete_worker_dispatch_sends_once_and_rejects_second_done() {
        let (store, _dir) = open_store();
        let task = sample_task(&OrchRunId::from("run_unused"), "Task");
        let dispatch = start_dispatch_on(&store, &task);
        let session_id = SessionId::from("sess_worker_2");
        mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_000)).unwrap();
        let request = CompleteDispatchRequest {
            method: "orch_done".to_string(),
            request_id: format!("{}:call-1", dispatch.id),
            dispatch_id: dispatch.id.clone(),
            outcome: OrchOutcome::Succeeded,
            summary: Some("Did it. Found it. Done.".to_string()),
            files_modified: vec!["a.txt".to_string()],
            changeset_id: None,
        };
        let draft = done_draft(
            &dispatch,
            "agent:internal",
            OrchOutcome::Succeeded,
            "Did it. Found it. Done.",
        );
        let outcome =
            complete_worker_dispatch(&store, &request, &draft, 3, SafeU64::new(3_500)).unwrap();
        assert!(!outcome.replayed);
        let completion = &outcome.result.completion;
        assert_eq!(completion.dispatch.state, OrchDispatchState::Completed);
        assert_eq!(completion.dispatch.worker.state, OrchWorkerState::Succeeded);
        assert_eq!(completion.task.state, OrchTaskState::Completed);
        let message = outcome.result.worker_done.as_ref().unwrap();
        assert_eq!(message.kind, OrchMessageKind::WorkerDone);
        assert_eq!(message.r#from, "agent:internal");
        assert_eq!(message.dispatch_id.as_ref(), Some(&dispatch.id));
        assert_eq!(message.to, run_mailbox(&dispatch.run_id));

        let batch = receive_batch(
            &store,
            &run_mailbox(&dispatch.run_id),
            None,
            SafeU64::new(3_600),
        )
        .unwrap()
        .expect("worker_done batch");
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, message.id);

        // Same (method, request_id) + same payload: replay, no duplicate mail.
        let replayed =
            complete_worker_dispatch(&store, &request, &draft, 3, SafeU64::new(3_700)).unwrap();
        assert!(replayed.replayed);
        assert_eq!(
            replayed.result.completion.dispatch.id,
            completion.dispatch.id
        );
        let all = store.list_orch_messages(&dispatch.run_id, false).unwrap();
        assert_eq!(
            all.iter()
                .filter(|m| m.kind == OrchMessageKind::WorkerDone)
                .count(),
            1
        );

        // A second orch_done with a fresh request id is stale_dispatch.
        let second = CompleteDispatchRequest {
            request_id: format!("{}:call-2", dispatch.id),
            ..request.clone()
        };
        let error =
            complete_worker_dispatch(&store, &second, &draft, 3, SafeU64::new(3_800)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::StaleDispatch);
        assert_eq!(
            store
                .list_orch_messages(&dispatch.run_id, false)
                .unwrap()
                .iter()
                .filter(|m| m.kind == OrchMessageKind::WorkerDone)
                .count(),
            1
        );
    }

    #[test]
    fn failed_completion_with_low_threshold_trips_breaker_and_escalates() {
        let (store, _dir) = open_store();
        let task = sample_task(&OrchRunId::from("run_unused"), "Task");
        let dispatch = start_dispatch_on(&store, &task);
        mark_worker_started(
            &store,
            &dispatch.id,
            &SessionId::from("sess_w"),
            SafeU64::new(3_000),
        )
        .unwrap();
        let request = CompleteDispatchRequest {
            method: "orch_worker_exit".to_string(),
            request_id: format!("{}:turn_1", dispatch.id),
            dispatch_id: dispatch.id.clone(),
            outcome: OrchOutcome::Failed,
            summary: Some("worker ended turn without orch_done: turn completed".to_string()),
            files_modified: Vec::new(),
            changeset_id: None,
        };
        let draft = done_draft(
            &dispatch,
            "system",
            OrchOutcome::Failed,
            "worker ended turn without orch_done: turn completed",
        );
        let outcome =
            complete_worker_dispatch(&store, &request, &draft, 1, SafeU64::new(3_500)).unwrap();
        let completion = &outcome.result.completion;
        assert_eq!(completion.dispatch.state, OrchDispatchState::CircuitBroken);
        assert_eq!(completion.task.state, OrchTaskState::Failed);
        assert_eq!(completion.dispatch.worker.state, OrchWorkerState::Failed);
        assert!(completion.escalation.is_some());
        let message = outcome.result.worker_done.as_ref().unwrap();
        assert_eq!(message.r#from, "system");
        assert_eq!(message.kind, OrchMessageKind::WorkerDone);
        let kinds: Vec<OrchMessageKind> = store
            .list_orch_messages(&dispatch.run_id, false)
            .unwrap()
            .iter()
            .map(|message| message.kind)
            .collect();
        assert!(kinds.contains(&OrchMessageKind::Escalation), "{kinds:?}");
        assert_eq!(
            kinds
                .iter()
                .filter(|kind| **kind == OrchMessageKind::WorkerDone)
                .count(),
            1
        );
    }

    #[test]
    fn settle_worker_stopped_and_stop_unknown_paths() {
        let (store, _dir) = open_store();
        // Settle stopped path.
        let task = sample_task(&OrchRunId::from("run_unused"), "Task stop");
        let dispatch = start_dispatch_on(&store, &task);
        let session_id = SessionId::from("sess_stop");
        mark_worker_started(&store, &dispatch.id, &session_id, SafeU64::new(3_000)).unwrap();
        stop_to_stopping(&store, &dispatch.id, SafeU64::new(3_100));
        let settlement = WorkerStopSettlement {
            summary: "stopped by coordinator".to_string(),
            files_modified: Vec::new(),
            changeset_id: None,
            cause: StopCause::Coordinator,
        };
        let settled = settle_worker_stopped(
            &store,
            &dispatch.id,
            &settlement,
            3,
            SafeU64::new(3_200),
            None,
        )
        .unwrap();
        assert_eq!(settled.dispatch.state, OrchDispatchState::Failed);
        assert_eq!(settled.dispatch.worker.state, OrchWorkerState::Stopped);
        assert_eq!(
            settled.task.as_ref().map(|task| task.state),
            Some(OrchTaskState::Ready)
        );
        let message = settled.worker_done.as_ref().unwrap();
        assert_eq!(message.r#from, "system");
        assert_eq!(message.kind, OrchMessageKind::WorkerDone);
        assert!(message.body.contains("outcome: failed"));

        // Stop unknown path.
        let task2 = sample_task(&OrchRunId::from("run_unused"), "Task unknown");
        let dispatch2 = start_dispatch_on(&store, &task2);
        mark_worker_started(
            &store,
            &dispatch2.id,
            &SessionId::from("sess_u"),
            SafeU64::new(4_000),
        )
        .unwrap();
        stop_to_stopping(&store, &dispatch2.id, SafeU64::new(4_100));
        let (unknown, mail) = mark_worker_stop_unknown(
            &store,
            &dispatch2.id,
            "stop not confirmed",
            SafeU64::new(4_200),
        )
        .unwrap();
        assert_eq!(unknown.state, OrchDispatchState::Dispatched);
        assert_eq!(unknown.worker.state, OrchWorkerState::StopUnknown);
        let mail = mail.expect("status mail");
        assert_eq!(mail.kind, OrchMessageKind::Status);
        assert_eq!(mail.r#from, "system");
        assert!(mail.body.contains("stop not confirmed"), "{}", mail.body);
        let (_, again) = mark_worker_stop_unknown(
            &store,
            &dispatch2.id,
            "stop not confirmed",
            SafeU64::new(4_300),
        )
        .unwrap();
        assert!(again.is_none());
        assert_eq!(
            store
                .list_orch_messages(&dispatch2.run_id, false)
                .unwrap()
                .iter()
                .filter(|m| m.kind == OrchMessageKind::Status)
                .count(),
            1
        );
    }

    #[test]
    fn fail_worker_launch_settles_pending_dispatch_once_and_rearms_stuck() {
        let (store, _dir) = open_store();
        let task = sample_task(&OrchRunId::from("run_unused"), "Task fail");
        let dispatch = start_dispatch_on(&store, &task);
        let settled = fail_worker_launch(
            &store,
            &dispatch.id,
            "worktree create failed",
            3,
            SafeU64::new(3_000),
            None,
        )
        .unwrap()
        .expect("settled");
        assert_eq!(settled.dispatch.state, OrchDispatchState::Failed);
        assert_eq!(settled.dispatch.worker.state, OrchWorkerState::Failed);
        assert_eq!(
            settled.task.as_ref().map(|task| task.state),
            Some(OrchTaskState::Ready)
        );
        let message = settled.worker_done.as_ref().unwrap();
        assert_eq!(message.r#from, "system");
        assert!(message.body.contains("worktree create failed"));
        let second =
            fail_worker_launch(&store, &dispatch.id, "again", 3, SafeU64::new(3_100), None)
                .unwrap();
        assert!(second.is_none());
        assert_eq!(
            store
                .list_orch_messages(&dispatch.run_id, false)
                .unwrap()
                .iter()
                .filter(|m| m.kind == OrchMessageKind::WorkerDone)
                .count(),
            1
        );
    }

    #[test]
    fn helper_start_enforces_max_depth_and_run_ownership() {
        let (store, _dir) = open_store();
        let owner = SessionId::from("sess_coord");
        let plan = plan_in_store(
            &store,
            &owner,
            OrchPlanParams {
                objective: Some("Ship".to_string()),
                run_id: None,
                tasks: vec![
                    OrchPlanTask {
                        key: "a".to_string(),
                        title: "A".to_string(),
                        spec: "A".to_string(),
                        deps: Vec::new(),
                        parent_key: None,
                    },
                    OrchPlanTask {
                        key: "b".to_string(),
                        title: "B".to_string(),
                        spec: "B".to_string(),
                        deps: Vec::new(),
                        parent_key: None,
                    },
                ],
            },
            SafeU64::new(1_000),
        )
        .unwrap();
        let task_b = plan.tasks[1].id.clone();
        let params = OrchStartParams {
            task_id: task_b.as_str().to_string(),
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation: OrchIsolation::Shared,
            worktree_id: None,
        };
        let max_depth = 2;
        let depth_two = OrchestrationWorkerContext {
            run_id: plan.run_id.clone(),
            task_id: plan.tasks[0].id.clone(),
            task_title: "Task parent".to_string(),
            dispatch_id: OrchDispatchId::from("disp_parent"),
            parent_dispatch_id: None,
            depth: 2,
            max_depth,
            agent: "internal".to_string(),
        };
        let error = start_helper_in_store(
            &store,
            &depth_two,
            params.clone(),
            SafeU64::new(1_100),
            max_depth,
        )
        .unwrap_err();
        assert!(
            error.starts_with("invalid_params:") && error.contains("cannot start helper"),
            "{error}"
        );

        let depth_one = OrchestrationWorkerContext {
            depth: 1,
            ..depth_two.clone()
        };
        let started = start_helper_in_store(
            &store,
            &depth_one,
            params.clone(),
            SafeU64::new(1_200),
            max_depth,
        )
        .unwrap();
        let dispatch = store
            .get_orch_dispatch(&started.dispatch_id)
            .unwrap()
            .unwrap();
        assert_eq!(dispatch.depth, SafeU64::new(2));

        // Coordinator start with max_depth 0 is rejected; an external agent
        // (PH13) requires isolation=worktree.
        let zero =
            start_in_store(&store, &owner, params.clone(), SafeU64::new(1_300), 0).unwrap_err();
        assert!(
            zero.starts_with("invalid_params:") && zero.contains("max_depth"),
            "{zero}"
        );
        let external = start_in_store(
            &store,
            &owner,
            OrchStartParams {
                agent: "codex".to_string(),
                ..params.clone()
            },
            SafeU64::new(1_300),
            2,
        )
        .unwrap_err();
        assert!(
            external.starts_with("invalid_params:") && external.contains("worktree"),
            "{external}"
        );
    }
    #[test]
    fn external_mcp_preamble_uses_ask_note_done_without_helpers_and_mentions_approval() {
        let task_id = OrchTaskId::from("task_ext");
        let dispatch_id = OrchDispatchId::from("disp_ext");
        let text = worker_preamble(&WorkerPreambleInput {
            task_id: &task_id,
            dispatch_id: &dispatch_id,
            task_spec: "Do the external task.",
            depth: 1,
            max_depth: 2,
            base_behind: None,
            tools: PreambleTools::ExternalMcp,
            kind: None,
        });
        for needle in [
            "finish with one done",
            "Use note for passive progress",
            "Ask the coordinator with ask, then end your turn",
            "Send done exactly once, even on failure",
            "If a tool permission request is paused, end your turn; you will be woken with the decision. If it is granted, retry the same action; if it is denied, do not repeat it.",
            "=== TASK ===\nDo the external task.",
        ] {
            assert!(text.contains(needle), "missing {needle:?} in:\n{text}");
        }
        assert!(
            !text.contains("If the task asks for helper workers"),
            "{text}"
        );
        assert!(!text.contains("orch_start"), "{text}");
    }

    #[test]
    fn dispatch_effort_maps_to_reasoning_effort_and_ignores_unknown() {
        assert_eq!(reasoning_effort_from("low"), Some(ReasoningEffort::Low));
        assert_eq!(
            reasoning_effort_from(" Medium "),
            Some(ReasoningEffort::Medium)
        );
        assert_eq!(reasoning_effort_from("high"), Some(ReasoningEffort::High));
        assert_eq!(reasoning_effort_from("xhigh"), None);
    }
}
