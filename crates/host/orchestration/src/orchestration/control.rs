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

use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchTask, OrchTaskState, OrchWorkerState,
};
use windagent_types::{ErrorCode, ModelRef, OrchDispatchId, SafeU64, SessionId};

mod worktree_guard;

use worktree_guard::{coordinator_workspace_id, validate_worktree_resume};

use super::commands::{self};
use super::lifecycle::LifecycleError;
use super::orch_view::OrchWorkerPlace;
use super::workers::{self, WorkerExecutor};
use crate::orchestration::Orchestrator;
use windagent_host_base::work::WorkStore;
use windagent_host_machines::vm::session::VmSessionManager;
use windagent_orchestration::control::{self, NextWorker, Takeover};
use windagent_orchestration::store::{
    fetch_orch_dispatches_for_task, fetch_orch_worker_meta, orch_dispatch_parent, worker_is_paused,
};
use windagent_run::{ParallelSlots, SlotKey};

/// Runner built into this program.
const INTERNAL: &str = "internal";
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
    let dispatch = control::pause(store, worker_id, now)?;
    if let Some(executor) = state.orchestration_workers.lookup_dispatch(worker_id) {
        executor.request_pause();
    }
    flush(state).await;
    Ok(dispatch)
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
    let (dispatch, session_id) = control::resume(store, worker_id, now)?;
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

/// Settles the old dispatch (when still open) and starts the replacement
/// dispatch in one transaction, then enqueues it.
async fn finish_reassignment(
    state: &Arc<Orchestrator>,
    old: OrchDispatch,
    next: NextWorker,
    now: SafeU64,
) -> Result<ReassignOutcome, LifecycleError> {
    let store = &state.work;
    let replacement = control::replace(store, &old, next, now)?;
    let takeover = replacement.takeover;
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
