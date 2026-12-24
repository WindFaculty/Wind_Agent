//! Owner controls over orchestration workers: pause, resume and reassign.
//!
//! A paused worker keeps its dispatch row: the v3 worker state stays `ready`
//! (the v3 enum has no paused value) and the durable `paused_ms` column marks
//! it. The runner finishes the model/tool turn in flight, parks the session on
//! disk and gives back its parallel slot, so the scheduler hands it no more
//! work and a host restart still sees it paused. Resume reopens the same
//! session on the same dispatch and worktree. Reassign stops the old worker
//! without merging or discarding its worktree, then starts a new dispatch of
//! the same task with the requested runner/model/place, reusing the worktree
//! so the files the old worker changed stay; the old dispatch, its session and
//! its log remain readable.

use std::sync::Arc;
use std::time::Duration;

use rusqlite::{Transaction, params};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchOutcome, OrchTask, OrchTaskState,
    OrchWorkerState,
};
use windagent_types::{ErrorCode, ModelRef, OrchDispatchId, OrchRunId, SafeU64, SessionId};

mod worktree_guard;

use worktree_guard::{coordinator_workspace_id, validate_worktree_resume};

use super::commands::{self, WorkerSpec};
use super::lifecycle::LifecycleError;
use super::orch_view::OrchWorkerPlace;
use super::tokens::{self, WorkerToken};
use super::worker_log::append_worker_log_tx;
use super::workers::{self, WorkerExecutor};
use crate::orchestration::Orchestrator;
use windagent_host_base::work::{StoreResult, WorkStore};
use windagent_host_machines::vm::session::VmSessionManager;
use windagent_orchestration::store::{
    bare, clear_worker_paused, fetch_orch_dispatch, fetch_orch_dispatches_for_task,
    fetch_orch_task, fetch_orch_worker_meta, orch_dispatch_parent, set_worker_activity,
    set_worker_paused, to_i64, worker_is_paused,
};
use windagent_run::{ParallelSlots, SlotKey};

/// Runner built into this program.
const INTERNAL: &str = "internal";
/// Activity line of a worker that still finishes its current step (same wording
/// as the v4 mock).
pub const PAUSING_ACTIVITY: &str = "Đang dừng sau bước đang làm";
/// Activity line of a paused worker (same wording as the v4 mock).
pub const PAUSED_ACTIVITY: &str = "Tạm dừng theo yêu cầu của bạn";
/// Activity line right after resume, before the next turn starts.
pub const RESUMED_ACTIVITY: &str = "Tiếp tục công việc";
/// Activity line of a freshly created replacement dispatch.
pub const QUEUED_ACTIVITY: &str = "Chờ tới lượt";
/// Summary/activity of a worker taken over by `reassign_worker`.
pub use super::outcome::REASSIGN_SUMMARY;
const REASSIGN_ACTIVITY: &str = "Đã giao lại cho worker khác";

/// Parameters of `orchestration.worker.reassign` in API v4. Omitted fields
/// keep the old worker's runner, model and place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReassignWorkerInput {
    pub worker_id: OrchDispatchId,
    pub runner: Option<String>,
    pub model_ref: Option<ModelRef>,
    pub place: Option<OrchWorkerPlace>,
}

/// Result of a reassign: the settled old dispatch, the new dispatch and the
/// task now running it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReassignOutcome {
    pub previous: OrchDispatch,
    pub worker: OrchDispatch,
    pub task: OrchTask,
}

fn runtime_enabled(state: &crate::runs::Runs) -> Result<(), LifecycleError> {
    if state.orchestration_runtime_enabled() {
        Ok(())
    } else {
        Err(LifecycleError {
            code: Box::new(ErrorCode::PolicyDenied),
            message: "orchestration đang tắt (orchestration.enabled=false)".to_string(),
        })
    }
}

fn touch_run_tx(
    tx: &Transaction<'_>,
    run_id: &OrchRunId,
    now: SafeU64,
) -> Result<(), LifecycleError> {
    tx.execute(
        "UPDATE orch_runs SET updated_ms=?2 WHERE id=?1",
        params![run_id.as_str(), to_i64(now)],
    )?;
    Ok(())
}

fn append_log(
    tx: &Transaction<'_>,
    worker_id: &OrchDispatchId,
    run_id: &OrchRunId,
    text: &str,
    now: SafeU64,
) -> Result<(), LifecycleError> {
    append_worker_log_tx(tx, worker_id, run_id, text, now)?;
    Ok(())
}

/// Pauses a running worker. The worker finishes the step in flight (one model
/// call with its tools), then stays parked with its session on disk; the DB flag keeps it paused across host
/// restarts. Fails with `lifecycle_conflict` unless the worker is dispatched
/// and `starting`/`ready` (the v4 screen's `starting`/`running`).
pub async fn pause_worker(
    state: &Arc<Orchestrator>,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    runtime_enabled(state)?;
    let store = &state.work;
    let current = store
        .get_orch_dispatch(worker_id)
        .map_err(LifecycleError::from)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {worker_id} not found")))?;
    if current.worker.agent.trim() != "internal" {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} runs {}; only internal workers can be paused",
            current.worker.agent
        )));
    }
    if state.orchestration_workers.has_active_children(worker_id) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} has helper workers running"
        )));
    }
    let company_task = store
        .with_conn(|conn| windagent_company::store::tasks::get_meta(conn, current.task_id.as_str()))
        .map_err(LifecycleError::from)?
        .is_some();
    if company_task {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} belongs to a company task; pausing it is not supported"
        )));
    }
    let dispatch = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = pause_tx(&tx, worker_id, now);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })??;
    if let Some(executor) = state.orchestration_workers.lookup_dispatch(worker_id) {
        executor.request_pause();
    }
    flush(state).await;
    Ok(dispatch)
}

fn pause_tx(
    tx: &Transaction<'_>,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, worker_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {worker_id} not found")))?;
    if dispatch.state != OrchDispatchState::Dispatched
        || !matches!(
            dispatch.worker.state,
            OrchWorkerState::Starting | OrchWorkerState::Ready
        )
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is {:?}/{:?} and cannot be paused",
            dispatch.state, dispatch.worker.state
        )));
    }
    if !set_worker_paused(tx, worker_id, now)? {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is already paused"
        )));
    }
    set_worker_activity(tx, worker_id, PAUSING_ACTIVITY)?;
    append_log(tx, worker_id, &dispatch.run_id, "Bạn tạm dừng", now)?;
    touch_run_tx(tx, &dispatch.run_id, now)?;
    dispatch.updated_ms = now;
    Ok(dispatch)
}

/// Notes that the runner of a paused worker is gone. The change it makes is what
/// tells clients that the worker went from `pausing` to `paused`.
pub fn record_parked(store: &WorkStore, dispatch: &OrchDispatch, now: SafeU64) -> StoreResult<()> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        // A reassign may already have taken the task over.
        if worker_is_paused(&tx, &dispatch.id)? {
            set_worker_activity(&tx, &dispatch.id, PAUSED_ACTIVITY)?;
            append_worker_log_tx(&tx, &dispatch.id, &dispatch.run_id, "Đã tạm dừng", now)?;
        }
        tx.commit()?;
        Ok(())
    })
}

/// Continues a paused worker on the same dispatch and session.
pub async fn resume_worker(
    state: &Arc<Orchestrator>,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    runtime_enabled(state)?;
    let store = &state.work;
    if state.orchestration_workers.has_active_children(worker_id) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} has helper workers running"
        )));
    }
    // A worktree worker can only continue in its own checkout: refuse with a
    // clear error (keeping the pause) when that checkout is gone or foreign.
    let current = store
        .get_orch_dispatch(worker_id)
        .map_err(LifecycleError::from)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {worker_id} not found")))?;
    let paused_in_db = store
        .with_conn(|conn| worker_is_paused(conn, worker_id))
        .map_err(LifecycleError::from)?;
    if current.worker.isolation == OrchIsolation::Worktree
        && paused_in_db
        && current.state == OrchDispatchState::Dispatched
        && current.worker.state == OrchWorkerState::Ready
    {
        let run = store
            .get_orch_run(&current.run_id)
            .map_err(LifecycleError::from)?
            .ok_or_else(|| {
                LifecycleError::not_found(format!("run {} not found", current.run_id))
            })?;
        let workspace_id = coordinator_workspace_id(state, &run.coordinator_session_id).await?;
        validate_worktree_resume(state, &current, &workspace_id)?;
    }
    // The runner may still be finishing the step in flight: serialise with
    // its parking decision so the pause is either cancelled (runner keeps
    // going) or the runner is already parked (a resumed runner is spawned).
    let live = state.orchestration_workers.lookup_dispatch(worker_id);
    let decision = match &live {
        Some(executor) => Some(executor.pause_decision().lock().await),
        None => None,
    };
    let (dispatch, session_id) = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        match resume_tx(&tx, worker_id, now) {
            Ok(value) => {
                tx.commit()?;
                Ok(Ok(value))
            }
            Err(error) => Ok(Err(error)),
        }
    })??;
    let still_live = live.as_ref().is_some_and(|holder| {
        state
            .orchestration_workers
            .lookup_dispatch(worker_id)
            .is_some_and(|live| Arc::ptr_eq(&live, holder))
    });
    if still_live && let Some(executor) = &live {
        executor.cancel_pause();
    }
    drop(decision);
    if still_live {
        flush(state).await;
        return Ok(dispatch);
    }
    let parent = store
        .with_conn(|conn| orch_dispatch_parent(conn, worker_id))
        .map_err(LifecycleError::from)?;
    spawn_resumed(state, worker_id.clone(), parent, session_id);
    flush(state).await;
    Ok(dispatch)
}

fn resume_tx(
    tx: &Transaction<'_>,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<(OrchDispatch, SessionId), LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, worker_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {worker_id} not found")))?;
    if dispatch.worker.agent.trim() != "internal" {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} runs {}; only internal workers can continue",
            dispatch.worker.agent
        )));
    }
    if dispatch.state != OrchDispatchState::Dispatched
        || dispatch.worker.state != OrchWorkerState::Ready
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is {:?}/{:?} and cannot continue",
            dispatch.state, dispatch.worker.state
        )));
    }
    if !clear_worker_paused(tx, worker_id)? {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is not paused"
        )));
    }
    let Some(session_id) = dispatch.worker.session_id.clone() else {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} has no session to continue"
        )));
    };
    set_worker_activity(tx, worker_id, RESUMED_ACTIVITY)?;
    append_log(tx, worker_id, &dispatch.run_id, "Bạn cho tiếp tục", now)?;
    touch_run_tx(tx, &dispatch.run_id, now)?;
    dispatch.updated_ms = now;
    Ok((dispatch, session_id))
}

/// Waits for a parallel slot, then spawns the resumed runner on the dispatch.
/// The wait re-checks the durable state so a new pause or reassign cancels the
/// pending launch instead of starting a stale runner.
fn spawn_resumed(
    state: &Arc<Orchestrator>,
    dispatch_id: OrchDispatchId,
    parent: Option<OrchDispatchId>,
    session_id: SessionId,
) {
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let wait_state = Arc::clone(state);
    handle.spawn(async move {
        loop {
            if wait_state.shutdown.is_cancelled() {
                return;
            }
            let store = &wait_state.work;
            let Ok(dispatch) = store.get_orch_dispatch(&dispatch_id) else {
                return;
            };
            let Some(dispatch) = dispatch else {
                return;
            };
            let paused = store
                .with_conn(|conn| worker_is_paused(conn, &dispatch_id))
                .unwrap_or(false);
            if dispatch.state != OrchDispatchState::Dispatched
                || dispatch.worker.state != OrchWorkerState::Ready
                || paused
                || wait_state.orchestration_workers.has_executor(&dispatch_id)
            {
                return;
            }
            if let Some(mut guard) = wait_state.slots.try_acquire() {
                ParallelSlots::bind(&mut guard, SlotKey::Worker(dispatch_id.clone()));
                let executor = Arc::new(WorkerExecutor::new_resumed(
                    &dispatch,
                    parent.clone(),
                    guard,
                    session_id.clone(),
                ));
                wait_state
                    .orchestration_workers
                    .insert(Arc::clone(&executor));
                let Ok(run_handle) = tokio::runtime::Handle::try_current() else {
                    wait_state.orchestration_workers.remove(&dispatch_id);
                    executor.release_resources();
                    executor.finish();
                    return;
                };
                let run_state = Arc::clone(&wait_state);
                run_handle.spawn(async move {
                    workers::run_worker(run_state, executor).await;
                });
                flush(&wait_state).await;
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    });
}

async fn flush(state: &Arc<Orchestrator>) {
    super::events::flush_orch_updates(state).await;
}

fn ensure_latest_dispatch(
    store: &WorkStore,
    dispatch: &OrchDispatch,
) -> Result<(), LifecycleError> {
    let dispatches = store
        .with_conn(|conn| fetch_orch_dispatches_for_task(conn, &dispatch.task_id))
        .map_err(LifecycleError::from)?;
    if dispatches.last().map(|item| item.id.as_str()) != Some(dispatch.id.as_str()) {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} was replaced by a newer worker of the task",
            dispatch.id
        )));
    }
    Ok(())
}

/// Hands the task to a new worker with the requested runner/model/place; the
/// old worker is stopped without merging its worktree. Omitted fields keep the
/// old worker's values. Fails with `lifecycle_conflict` when the worker is
/// not the task's latest dispatch or cannot be taken over.
pub async fn reassign_worker(
    state: &Arc<Orchestrator>,
    input: &ReassignWorkerInput,
    now: SafeU64,
) -> Result<ReassignOutcome, LifecycleError> {
    runtime_enabled(state)?;
    if input
        .runner
        .as_deref()
        .is_some_and(|runner| runner.trim().is_empty())
    {
        return Err(LifecycleError::invalid_params("runner must not be empty"));
    }
    let store = &state.work;
    let old = store
        .get_orch_dispatch(&input.worker_id)
        .map_err(LifecycleError::from)?
        .ok_or_else(|| {
            LifecycleError::not_found(format!("worker {} not found", input.worker_id))
        })?;
    ensure_latest_dispatch(store, &old)?;
    let agent = match input.runner.as_deref().map(str::trim) {
        Some(runner) => {
            if runner != INTERNAL {
                if !super::service::valid_external_agent(runner) {
                    return Err(LifecycleError::invalid_params(format!(
                        "runner không hỗ trợ: {runner}; dùng internal, codex, claude_code hoặc acp:<name>"
                    )));
                }
                if old.worker.isolation != OrchIsolation::Worktree {
                    return Err(LifecycleError::invalid_params(format!(
                        "runner {runner} chỉ chạy với isolation=worktree"
                    )));
                }
            }
            runner.to_string()
        }
        None => old.worker.agent.clone(),
    };
    let vm_name = worker_place(state, &old, &agent, input.place.as_ref())?;
    let next = NextWorker {
        agent,
        model_ref: input
            .model_ref
            .clone()
            .or_else(|| old.worker.model_ref.clone()),
        vm_name,
    };
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();

    match (old.state, old.worker.state) {
        (OrchDispatchState::Dispatched, OrchWorkerState::Starting | OrchWorkerState::Ready) => {
            if let Some(executor) = state.orchestration_workers.lookup_dispatch(&old.id) {
                // Live runner: stop it cooperatively; its worktree is kept.
                executor.request_keep_worktree();
                stop_begin(state, &old.id, threshold, now)?;
                workers::stop_tree_and_wait(
                    state,
                    &old.id,
                    now,
                    threshold,
                    windagent_orchestration::store::StopCause::Reassign,
                )
                .await?;
                let settled = store
                    .get_orch_dispatch(&old.id)
                    .map_err(LifecycleError::from)?
                    .unwrap_or_else(|| old.clone());
                if settled.state != OrchDispatchState::Failed {
                    return Err(LifecycleError::lifecycle_conflict(format!(
                        "worker {} could not be stopped ({:?}/{:?}); fence it before reassigning",
                        old.id, settled.state, settled.worker.state
                    )));
                }
                finish_reassignment(state, settled, next, now).await
            } else if store
                .with_conn(|conn| worker_is_paused(conn, &old.id))
                .map_err(LifecycleError::from)?
            {
                finish_reassignment(state, old, next, now).await
            } else {
                Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {} has no live runner; its state is uncertain",
                    old.id
                )))
            }
        }
        (OrchDispatchState::Pending, OrchWorkerState::Starting) => {
            finish_reassignment(state, old, next, now).await
        }
        (OrchDispatchState::Failed, _) => {
            let task = store
                .get_orch_task(&old.task_id)
                .map_err(LifecycleError::from)?
                .ok_or_else(|| {
                    LifecycleError::not_found(format!("task {} not found", old.task_id))
                })?;
            if task.state != OrchTaskState::Ready {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "task {} is {:?}; reassign needs a ready task",
                    task.id, task.state
                )));
            }
            finish_reassignment(state, old, next, now).await
        }
        (state_now, worker_now) => Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} is {state_now:?}/{worker_now:?} and cannot be reassigned",
            old.id
        ))),
    }
}

/// Who takes the task over, and where they run.
struct NextWorker {
    agent: String,
    model_ref: Option<ModelRef>,
    vm_name: Option<String>,
}

/// The shared VM the next worker runs in, `None` for the host. An omitted
/// place keeps the old one unless the new runner cannot follow it there.
fn worker_place(
    state: &Orchestrator,
    old: &OrchDispatch,
    agent: &str,
    asked: Option<&OrchWorkerPlace>,
) -> Result<Option<String>, LifecycleError> {
    let refused = |reason: &str| LifecycleError {
        code: Box::new(ErrorCode::CapabilityNotNegotiated),
        message: reason.to_owned(),
    };
    let vm_name = match asked {
        Some(OrchWorkerPlace::Host) => return Ok(None),
        Some(OrchWorkerPlace::Vm { vm_id }) => vm_id.clone(),
        None => {
            let kept = state
                .work
                .with_conn(|conn| fetch_orch_worker_meta(conn, &old.id))
                .map_err(LifecycleError::from)?
                .and_then(|meta| meta.vm_name);
            match kept {
                Some(vm_name) if agent == INTERNAL => vm_name,
                _ => return Ok(None),
            }
        }
    };
    let settings = state.settings_snapshot();
    if vm_name != VmSessionManager::default_vm_name(&settings) {
        return Err(refused("Worker chỉ chạy được trong máy ảo dùng chung."));
    }
    if agent != INTERNAL {
        return Err(refused(
            "Trong máy ảo chỉ chạy được worker nội bộ; hãy chọn trình chạy nội bộ.",
        ));
    }
    if old.worker.kind.as_deref() == Some("desktop") {
        return Err(refused(
            "Worker điều khiển màn hình của máy này không chạy trong máy ảo được.",
        ));
    }
    let company = state
        .work
        .with_conn(|conn| windagent_company::store::tasks::get_meta(conn, old.task_id.as_str()))
        .map_err(LifecycleError::from)?;
    if company.is_some() {
        return Err(refused("Việc của công ty chưa chạy trong máy ảo được."));
    }
    if !VmSessionManager::shared_sessions_enabled(&settings) {
        return Err(refused("Máy ảo dùng chung đang tắt trong cài đặt."));
    }
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) = state.vm.probe() {
        return Err(refused(&reason));
    }
    Ok(Some(vm_name))
}

/// Moves a `dispatched` worker to `stopping` (normal stop transition).
fn stop_begin(
    state: &windagent_host_sessions::sessions::Sessions,
    worker_id: &OrchDispatchId,
    threshold: u32,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let store = &state.work;
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = commands::stop_dispatch_tx(
            &tx,
            worker_id,
            threshold,
            now,
            windagent_orchestration::store::StopCause::Reassign,
        );
        match outcome {
            Ok(dispatch) => {
                tx.commit()?;
                Ok(Ok(dispatch))
            }
            Err(error) => Ok(Err(error)),
        }
    })?
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takeover {
    AlreadySettled,
    Paused,
    Pending,
}

struct Replacement {
    dispatch: OrchDispatch,
    task: OrchTask,
    token: WorkerToken,
    parent: Option<OrchDispatchId>,
}

/// Settles the old dispatch (when still open) and starts the replacement
/// dispatch in one transaction, then enqueues it.
async fn finish_reassignment(
    state: &Arc<Orchestrator>,
    old: OrchDispatch,
    next: NextWorker,
    now: SafeU64,
) -> Result<ReassignOutcome, LifecycleError> {
    let takeover = match (old.state, old.worker.state) {
        (OrchDispatchState::Failed, _) => Takeover::AlreadySettled,
        (OrchDispatchState::Dispatched, OrchWorkerState::Starting | OrchWorkerState::Ready) => {
            Takeover::Paused
        }
        (OrchDispatchState::Pending, OrchWorkerState::Starting) => Takeover::Pending,
        (state_now, worker_now) => {
            return Err(LifecycleError::lifecycle_conflict(format!(
                "worker {} is {state_now:?}/{worker_now:?} and cannot be reassigned",
                old.id
            )));
        }
    };
    let store = &state.work;
    let replacement = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        match finish_reassignment_tx(&tx, &old.id, takeover, next, now) {
            Ok(replacement) => {
                tx.commit()?;
                Ok(Ok(replacement))
            }
            Err(error) => Ok(Err(error)),
        }
    })??;
    state
        .orchestration_tokens
        .store(replacement.dispatch.id.clone(), replacement.token);
    if takeover != Takeover::AlreadySettled {
        super::approvals::cancel_pending_for_dispatch(state, &old.id, "worker reassigned", now)
            .await;
    }
    if takeover == Takeover::Paused {
        workers::close_paused_session(state, &old).await;
    }
    workers::enqueue(
        state,
        replacement.dispatch.id.clone(),
        replacement.parent.clone(),
    );
    flush(state).await;
    let previous = store
        .get_orch_dispatch(&old.id)
        .map_err(LifecycleError::from)?
        .unwrap_or(old);
    Ok(ReassignOutcome {
        previous,
        worker: replacement.dispatch,
        task: replacement.task,
    })
}

fn finish_reassignment_tx(
    tx: &Transaction<'_>,
    old_id: &OrchDispatchId,
    takeover: Takeover,
    next: NextWorker,
    now: SafeU64,
) -> Result<Replacement, LifecycleError> {
    let previous = fetch_orch_dispatch(tx, old_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {old_id} not found")))?;
    match takeover {
        Takeover::AlreadySettled => {
            if previous.state != OrchDispatchState::Failed {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} is {:?}; reassign needs a failed worker",
                    previous.state
                )));
            }
        }
        Takeover::Paused => {
            if previous.state != OrchDispatchState::Dispatched
                || previous.worker.state != OrchWorkerState::Ready
                || !worker_is_paused(tx, old_id)?
            {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} is no longer paused"
                )));
            }
            // v3 has no paused state: a paused worker goes straight to
            // stopped, without counting as a failure.
            let changed = tx.execute(
                "UPDATE orch_workers SET state=?2, paused_ms=NULL, last_error=?3, \
                 finished_ms=COALESCE(finished_ms,?4), activity=?5 \
                 WHERE dispatch_id=?1 AND state=?6",
                params![
                    previous.id.as_str(),
                    bare(&OrchWorkerState::Stopped),
                    REASSIGN_SUMMARY,
                    to_i64(now),
                    REASSIGN_ACTIVITY,
                    bare(&OrchWorkerState::Ready),
                ],
            )?;
            if changed != 1 {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} changed while reassigning"
                )));
            }
            settle_open_old_tx(tx, &previous, OrchDispatchState::Dispatched, now)?;
        }
        Takeover::Pending => {
            if previous.state != OrchDispatchState::Pending
                || previous.worker.state != OrchWorkerState::Starting
            {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} is no longer queued"
                )));
            }
            let changed = tx.execute(
                "UPDATE orch_workers SET state=?2, last_error=?3, \
                 finished_ms=COALESCE(finished_ms,?4), activity=?5 \
                 WHERE dispatch_id=?1 AND state=?6",
                params![
                    previous.id.as_str(),
                    bare(&OrchWorkerState::Stopped),
                    REASSIGN_SUMMARY,
                    to_i64(now),
                    REASSIGN_ACTIVITY,
                    bare(&OrchWorkerState::Starting),
                ],
            )?;
            if changed != 1 {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} changed while reassigning"
                )));
            }
            settle_open_old_tx(tx, &previous, OrchDispatchState::Pending, now)?;
        }
    }
    let task = fetch_orch_task(tx, &previous.task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", previous.task_id)))?;
    if task.state != OrchTaskState::Ready {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} is {:?}; reassign needs a ready task",
            task.id, task.state
        )));
    }
    let parent = orch_dispatch_parent(tx, &previous.id)?;
    let spec = WorkerSpec {
        agent: next.agent,
        model_ref: next.model_ref,
        effort: previous.worker.effort.clone(),
        kind: previous.worker.kind.clone(),
        isolation: previous.worker.isolation,
        worktree_id: previous.worker.worktree_id.clone(),
        vm_name: next.vm_name,
    };
    let (mut dispatch, token) = commands::start_dispatch_tx(
        tx,
        &task.id,
        spec,
        previous.depth.get(),
        parent.as_ref(),
        now,
    )?;
    tx.execute(
        "UPDATE orch_dispatches SET retry_of=?2 WHERE id=?1",
        params![dispatch.id.as_str(), previous.id.as_str()],
    )?;
    dispatch.retry_of = Some(previous.id.clone());
    set_worker_activity(tx, &dispatch.id, QUEUED_ACTIVITY)?;
    append_log(
        tx,
        &dispatch.id,
        &dispatch.run_id,
        "Nhận việc mới, chờ tới lượt",
        now,
    )?;
    let updated_task = fetch_orch_task(tx, &task.id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", task.id)))?;
    Ok(Replacement {
        dispatch,
        task: updated_task,
        token,
        parent,
    })
}

/// Closes the open old dispatch as failed with summary `REASSIGN_SUMMARY`,
/// returns its task to `ready`, records the finish clock and one log line.
fn settle_open_old_tx(
    tx: &Transaction<'_>,
    previous: &OrchDispatch,
    from: OrchDispatchState,
    now: SafeU64,
) -> Result<(), LifecycleError> {
    let changed = tx.execute(
        "UPDATE orch_dispatches SET state=?2, outcome=?3, summary=?4, updated_ms=?5 \
         WHERE id=?1 AND state=?6",
        params![
            previous.id.as_str(),
            bare(&OrchDispatchState::Failed),
            bare(&OrchOutcome::Failed),
            REASSIGN_SUMMARY,
            to_i64(now),
            bare(&from),
        ],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} changed while reassigning",
            previous.id
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&OrchTaskState::Ready),
            to_i64(now),
            previous.task_id.as_str(),
            bare(&OrchTaskState::Dispatched),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while reassigning",
            previous.task_id
        )));
    }
    tokens::revoke_tx(tx, &previous.id, now)?;
    touch_run_tx(tx, &previous.run_id, now)?;
    let mut updated = previous.clone();
    updated.state = OrchDispatchState::Failed;
    updated.outcome = Some(OrchOutcome::Failed);
    updated.summary = Some(REASSIGN_SUMMARY.to_string());
    updated.updated_ms = now;
    updated.worker.state = OrchWorkerState::Stopped;
    updated.worker.last_error = Some(REASSIGN_SUMMARY.to_string());
    windagent_orchestration::attention::record_terminal_dispatch_tx(tx, &updated, now)?;
    append_log(tx, &previous.id, &previous.run_id, REASSIGN_SUMMARY, now)?;
    Ok(())
}
