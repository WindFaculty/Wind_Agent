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
use windagent_toolset::BuiltinTools as _;

use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio_util::sync::CancellationToken;
use windagent_agent_api::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchDoneParams, OrchNoteParams, OrchWorkerCaller,
    OrchWorkerDoneOutcome,
};
use windagent_agent_api::tool::ToolRegistry;
use windagent_clock::now_ms;
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchMessage, OrchMessageKind, OrchOutcome,
    OrchRun, OrchTask, OrchTaskState, OrchWorkerState,
};
use windagent_scm_api::WorktreeState;
use windagent_session_api::TurnState;
use windagent_setting_api::HostSettings;
use windagent_tools_gui::desktop::DesktopService;
use windagent_toolset::worker_kind::WorkerKind;
use windagent_types::{
    ChangeSetId, ErrorCode, OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, SessionId, ToolCallId,
    TurnId,
};
use windagent_workspace::ChangeSetMeta;
use windagent_workspace_api::ChangeSource;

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
use super::tokens;
use super::worker_log::{append_worker_log_tx, completion_lines, finish_worker_tx};
use crate::base::Base;
use crate::sessions::SessionActor;
use windagent_orchestration::store::{
    StopCause, bare, fetch_orch_dispatch, fetch_worker_stop_cause, mark_worker_started_clock,
    set_worker_activity, to_i64,
};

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
mod run_exit;
mod run_load;
mod run_session;
mod run_state;
mod run_turn;
mod run_vm;
mod run_wait;
use crate::orchestration::Orchestrator;
use crate::runs::worktrees::discard_worktree_by_id;
use crate::subagents::{Worktree, merge_worktree_changes};
use crate::work::WorkStore;
use windagent_run::SlotGuard;

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

fn store_msg(error: impl std::fmt::Display) -> String {
    format!("internal: {error}")
}

fn lifecycle_msg(error: LifecycleError) -> String {
    format!("{}: {}", error.code().as_str(), error.message)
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
    pub base_behind: Option<&'a windagent_scm::worktree::base::BaseBehind>,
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
        if let Some(python) = windagent_tools_verify::solution_check::python_note() {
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
        && let Some(warning) = windagent_scm::worktree::base::base_behind_warning(info)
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
    exclusive_holder: StdMutex<Option<crate::sessions::ExclusiveHolderGuard>>,
    /// Debug-only test seam: simulates the PH10 wall-clock deadline while the
    /// runner is waiting (e.g. WaitingApproval). Never fired in production.
    #[cfg(debug_assertions)]
    debug_timeout: tokio::sync::Notify,
    /// Set when the dispatch completed through the MCP bridge (`done_binding`)
    /// so an external ACP runner can stop its process (PH13).
    terminal_tx: tokio::sync::watch::Sender<bool>,
    /// Set by `pause_worker`: the turn in flight stops after its current step
    /// and the runner parks the worker instead of starting another turn.
    pause_tx: tokio::sync::watch::Sender<bool>,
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
        exclusive_holder: Option<crate::sessions::ExclusiveHolderGuard>,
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
            pause_tx: tokio::sync::watch::Sender::new(false),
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
        self.pause_tx.send_replace(true);
    }

    pub(crate) fn pause_requested(&self) -> bool {
        *self.pause_tx.borrow()
    }

    /// Resolves once a pause is requested, at once when it already is.
    async fn pause_wanted(&self) {
        let _ = self.pause_tx.subscribe().wait_for(|on| *on).await;
    }

    /// Passes every pause request and withdrawal to the running turn. Runs
    /// until dropped.
    async fn follow_pause<F>(&self, tell: impl Fn(bool) -> F) -> std::convert::Infallible
    where
        F: Future<Output = Result<(), String>>,
    {
        let mut wanted = self.pause_tx.subscribe();
        let mut told = false;
        loop {
            let on = *wanted.borrow_and_update();
            if on != told {
                if let Err(error) = tell(on).await {
                    eprintln!(
                        "windagent-runtime-host: worker {} pauses only when its turn ends: {error}",
                        self.dispatch_id
                    );
                }
                told = on;
            }
            if wanted.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }

    /// Called by `resume_worker` while this runner is still live: the pause is
    /// withdrawn and the runner keeps going without parking.
    pub(crate) fn cancel_pause(&self) {
        self.pause_tx.send_replace(false);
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

    fn set_exclusive_holder(&self, holder: crate::sessions::ExclusiveHolderGuard) {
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
/// on `Orchestrator` (`orchestration_workers`).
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
pub(crate) fn notify_completion_messages(state: &Arc<Orchestrator>, completion: &WorkerCompletion) {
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
pub(crate) fn notify_settlement_messages(state: &Arc<Orchestrator>, settlement: &WorkerSettlement) {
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
    store: &WorkStore,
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
    store: &WorkStore,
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
    store: &WorkStore,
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
    store: &WorkStore,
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
    store: &WorkStore,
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
    store: &WorkStore,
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
    windagent_orchestration::attention::record_terminal_dispatch_tx(tx, &dispatch, now_ms)?;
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
    windagent_orchestration::store::fetch_orch_task(conn, task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {task_id} not found")))
}

/// Marks a `stopping` worker `stop_unknown` (dispatch/task stay as they are)
/// and inserts one `status` mail into the Run mailbox.
pub(crate) fn mark_worker_stop_unknown(
    store: &WorkStore,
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
    store: &WorkStore,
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
    windagent_orchestration::attention::record_terminal_dispatch_tx(tx, &dispatch, now_ms)?;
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
    store: &WorkStore,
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
    state: &Arc<Orchestrator>,
    session_id: &SessionId,
) -> Result<WorkerBinding, String> {
    let pool = &state.orchestration_workers;
    let executor = pool.lookup_session(session_id);
    let store = &state.work;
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
    state: &Arc<Orchestrator>,
    dispatch: OrchDispatch,
) -> Result<WorkerBinding, String> {
    let executor = state.orchestration_workers.lookup_dispatch(&dispatch.id);
    binding_for_dispatch_with_executor(state, dispatch, executor)
}

fn binding_for_dispatch_with_executor(
    state: &Arc<Orchestrator>,
    dispatch: OrchDispatch,
    executor: Option<Arc<WorkerExecutor>>,
) -> Result<WorkerBinding, String> {
    let store = &state.work;
    let task = store
        .get_orch_task(&dispatch.task_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("not_found: task {} not found", dispatch.task_id))?;
    let run = store
        .get_orch_run(&dispatch.run_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("not_found: run {} not found", dispatch.run_id))?;
    let parent_dispatch_id = store
        .with_conn(|conn| windagent_orchestration::store::orch_dispatch_parent(conn, &dispatch.id))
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
    state: &Arc<Orchestrator>,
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
        windagent_text::clip_chars(&one_line, 80)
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
        .work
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
        if let Ok(Some(sent)) = state.work.get_orch_message(&outcome.result.message_id) {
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
    state: &Arc<Orchestrator>,
    binding: &WorkerBinding,
    request_id: &str,
    params: OrchNoteParams,
) -> Result<ReceiptOutcome<OrchTask>, String> {
    validate_note_params(&params)?;
    let payload = serde_json::to_value(&params).map_err(|error| format!("internal: {error}"))?;
    let now = now_safe();
    let outcome = state
        .work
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
    state: &Arc<Orchestrator>,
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
        .work
        .with_conn(|conn| windagent_company::store::tasks::get_meta(conn, binding.task.id.as_str()))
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
        &state.work,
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
            state
                .company_dispatch_ended(
                    &binding.dispatch,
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
    state: &Arc<Orchestrator>,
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
    state: &Arc<Orchestrator>,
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
    state: &Arc<Orchestrator>,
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
    state: &Arc<Orchestrator>,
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
    let _ =
        state
            .work
            .runs()
            .update_worktree_state(&worktree_id, WorktreeState::Merging, None, None);
    let Some(coordinator) = state.session(&run.coordinator_session_id) else {
        let _ = state.work.runs().update_worktree_state(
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
    let main_workspace = Arc::clone(&coordinator.workspace);
    match merge_worktree_changes(state, &main_workspace, &slot.worktree, meta).await {
        Ok(merged) => {
            let changeset_id = merged
                .changeset
                .as_ref()
                .map(|changeset| changeset.id.clone());
            if let Some(changeset) = &merged.changeset {
                let _ = coordinator.session.record_changeset(changeset).await;
                let _ = state.work.runs().update_worktree_state(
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
            let _ = state.work.runs().update_worktree_state(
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
/// parent link and wakes `Orchestrator::pump_parallel`, which grants a slot in
/// global FIFO order after workspace/disk checks. Never launches inline.
pub(crate) fn enqueue(
    state: &Arc<Orchestrator>,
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
    workspace: &crate::sessions::WorkspaceActor,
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
        () = executor.pause_wanted() => SharedLockOutcome::Paused,
        guard = workspace.execution_lock.clone().write_owned() => {
            SharedLockOutcome::Acquired(guard)
        }
    }
}

/// Settles a worker that was stopped (or cancelled) while waiting for the
/// shared write lock or between turns.
#[allow(clippy::too_many_arguments)]
async fn stop_worker_between_turns(
    state: &Arc<Orchestrator>,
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
    state: &Arc<Orchestrator>,
    dispatch_id: OrchDispatchId,
    parent_dispatch_id: Option<OrchDispatchId>,
    guard: SlotGuard,
    exclusive_holder: Option<crate::sessions::ExclusiveHolderGuard>,
) {
    let pool = &state.orchestration_workers;
    let mut guard = Some(guard);
    let mut exclusive_holder = exclusive_holder;
    let mut executor_to_spawn: Option<Arc<WorkerExecutor>> = None;
    if state.orchestration_runtime_enabled()
        && !pool.has_executor(&dispatch_id)
        && let Ok(Some(dispatch)) = state.work.get_orch_dispatch(&dispatch_id)
        && dispatch.state == OrchDispatchState::Pending
        && dispatch.worker.state == OrchWorkerState::Starting
        && let Ok(Some(run)) = state.work.get_orch_run(&dispatch.run_id)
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
    state: &Arc<Orchestrator>,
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
    state: &Arc<Orchestrator>,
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
    state: &crate::sessions::Sessions,
    dispatch_id: &OrchDispatchId,
    now: SafeU64,
    threshold: u32,
    cause: StopCause,
) {
    let store = &state.work;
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
    state: &Arc<Orchestrator>,
    dispatch_id: &OrchDispatchId,
    now: SafeU64,
    threshold: u32,
    cause: StopCause,
) -> Result<(), LifecycleError> {
    let children = state.orchestration_workers.children_of(dispatch_id);
    for child in children {
        let child_id = child.dispatch_id.clone();
        let dispatch = state
            .work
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
    state: &Arc<Orchestrator>,
    initial: OrchDispatch,
    now: SafeU64,
    threshold: u32,
    cause: StopCause,
) -> Result<OrchDispatch, LifecycleError> {
    let store = &state.work;
    let current = store
        .get_orch_dispatch(&initial.id)
        .map_err(LifecycleError::from)?
        .unwrap_or(initial);
    if !state.orchestration_workers.has_executor(&current.id) {
        // A paused worker has no live runner: settle its stop right here.
        let paused = store
            .with_conn(|conn| windagent_orchestration::store::worker_is_paused(conn, &current.id))
            .unwrap_or(false);
        if paused
            && current.state == OrchDispatchState::Dispatched
            && current.worker.state == OrchWorkerState::Stopping
        {
            let parent = store
                .with_conn(|conn| {
                    windagent_orchestration::store::orch_dispatch_parent(conn, &current.id)
                })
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
            close_paused_session(state, &current).await;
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

/// Ends what a paused worker left running in the shared machine once nobody will
/// continue it.
pub(super) async fn close_paused_session(state: &Orchestrator, dispatch: &OrchDispatch) {
    if let Some(session_id) = &dispatch.worker.session_id {
        state.vm_sessions.close_session(session_id, true).await;
    }
}

/// RPC `orch/worker.stop`: same stop as `orch_stop` but without a coordinator
/// session ownership check, wrapped in an `orch/worker.stop` receipt keyed by
/// `request_id`.
pub(crate) async fn stop_dispatch_rpc(
    state: &Arc<Orchestrator>,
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
    let store = &state.work;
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
    desktop: Option<crate::desktop::worker::WorkerDesktopGuard>,
    /// Workspace actor opened for a resumed worktree worker; kept alive for the
    /// runner lifetime.
    _workspace_actor: Option<Arc<crate::sessions::WorkspaceActor>>,
}

async fn abort_launch(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
) {
    state.orchestration_tokens.remove(&executor.dispatch_id);
    if let Some(actor) = cleanup.actor.take() {
        let _ = actor.session.flush().await;
        actor.close().await;
    }
    if let Some(session_id) = cleanup.session_id.take() {
        state.vm_sessions.close_session(&session_id, false).await;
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
    state: &Arc<Orchestrator>,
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
        state.vm_sessions.close_session(session_id, true).await;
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

pub(crate) async fn run_worker(state: Arc<Orchestrator>, executor: Arc<WorkerExecutor>) {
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
                    &state.work,
                    &executor.dispatch_id,
                    &error,
                    threshold,
                    now_safe(),
                    executor.parent_dispatch_id.as_ref(),
                ) {
                    notify_settlement_messages(&state, &settlement);
                }
                state.company_dispatch_settled(&executor.dispatch_id);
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
            state.company_dispatch_settled(&executor.dispatch_id);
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
async fn fail_resumed_launch(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    error: &str,
) {
    let store = &state.work;
    let Ok(Some(dispatch)) = store.get_orch_dispatch(&executor.dispatch_id) else {
        return;
    };
    if dispatch.state != OrchDispatchState::Dispatched {
        return;
    }
    let paused = store
        .with_conn(|conn| {
            windagent_orchestration::store::worker_is_paused(conn, &executor.dispatch_id)
        })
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
    state.company_dispatch_settled(&dispatch.id);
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
    state: &crate::vm::Machines,
    worktree_id: Option<&str>,
    before_task_id: Option<&str>,
    accept_leftover: bool,
) -> Option<(String, Worktree)> {
    let worktree_id = worktree_id?;
    let row = state.work.runs().get_worktree(worktree_id).ok()??;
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
                .work
                .runs()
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
            setup_state: windagent_scm::worktree::SetupState::NotApplicable,
            setup_log_tail: None,
            config_warnings: Vec::new(),
        },
    ))
}

fn set_worker_worktree_id(
    store: &WorkStore,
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
    outcome: &Result<windagent_agent::turn::TurnOutcome, String>,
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
                    windagent_text::clip_chars(trimmed, 200)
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
    state: &Arc<Orchestrator>,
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
        .work
        .with_conn(|conn| {
            windagent_company::store::tasks::get_meta(conn, dispatch.task_id.as_str())
        })
        .ok()
        .flatten();
    let company_task = state.work.get_orch_task(&dispatch.task_id).ok().flatten();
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
        let Some(run) = state.work.get_orch_run(run_id).ok().flatten() else {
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
            .work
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
        &state.work,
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
        && let Some(_task) = company_task.as_ref()
    {
        state
            .company_dispatch_ended(dispatch, OrchOutcome::Failed, Some(executor), None)
            .await;
    }
    finish_worker(state, executor, Some(actor), Some(session_id)).await;
}

/// Parks a paused worker after its turn stopped: cancels pending approvals,
/// keeps the worktree registry row for resume/reassign, closes the session
/// actor (its log stays on disk and indexed) and frees the parallel slot. In
/// the shared machine the worker's process and screen stay as they are, for the
/// user to look at and for the resumed worker to go on with. The durable
/// `paused_ms` flag was already set by `pause_worker`.
async fn finalize_paused(
    state: &Arc<Orchestrator>,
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
    if let Err(error) = super::control::record_parked(&state.work, dispatch, now_safe()) {
        eprintln!(
            "windagent-runtime-host: worker {} paused without a log line: {error}",
            dispatch.id
        );
    }
    flush_orch_updates(state).await;
}

/// Parks the worker when the durable pause is still set; returns `false` and
/// keeps the runner going when `resume_worker` already withdrew the pause.
#[allow(clippy::too_many_arguments)]
async fn try_pause_worker_now(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    session_id: &SessionId,
    dispatch: &OrchDispatch,
) -> bool {
    let _decision = executor.pause_decision().lock().await;
    let still_paused = state
        .work
        .with_conn(|conn| windagent_orchestration::store::worker_is_paused(conn, &dispatch.id))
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
    state: &crate::vm::Machines,
    worker_workspace: &Arc<windagent_workspace::Workspace>,
    main_workspace_id: &windagent_types::WorkspaceId,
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
            .unwrap_or(windagent_workspace_api::StorageMode::Workspace);
        let actor = crate::sessions::WorkspaceActor::open(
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

/// Mục lục của một lần chạy worker: mỗi bước là một hàm trả `WorkerStep` nói
/// bước kế tiếp; dữ liệu đi qua `WorkerRun`.
async fn run_worker_inner(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
) -> Result<(), String> {
    let mut run = run_state::WorkerRun::new(executor);
    let mut next = run_state::WorkerStep::Load;
    loop {
        next = match next {
            run_state::WorkerStep::Load => run_load::load(state, executor, &mut run).await?,
            run_state::WorkerStep::Worktree => {
                run_load::prepare_worktree(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::Session => {
                run_session::create_session(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::Configure => {
                run_session::configure(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::Prompt => run_session::prompt(state, executor, &mut run).await?,
            run_state::WorkerStep::RunTurn => {
                run_turn::run_turn(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::WaitReady => {
                run_wait::wait_ready(state, executor, &mut run).await?
            }
            run_state::WorkerStep::AwaitWake => {
                run_wait::await_wake(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::ExitCompany => {
                run_exit::exit_company(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::ExitLegacy => {
                run_exit::exit_legacy(state, executor, cleanup, &mut run).await?
            }
            run_state::WorkerStep::Finish => return Ok(()),
        }
    }
}

/// Ghi lý do hỏng vào `last_error` của worker: lỗi provider làm turn hỏng
/// cũng phải thấy được, không chỉ timeout hay trần lượt/token.
fn record_worker_error(store: &WorkStore, dispatch_id: &OrchDispatchId, reason: &str) {
    let _ = store.with_conn(|conn| {
        conn.execute(
            "UPDATE orch_workers SET last_error=?2 WHERE dispatch_id=?1",
            params![dispatch_id.as_str(), reason],
        )?;
        Ok(())
    });
}

#[cfg(test)]
mod tests;
