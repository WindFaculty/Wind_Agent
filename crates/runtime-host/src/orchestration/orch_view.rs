//! Read model for the v4 orchestration screens: one read function per type
//! (`OrchestrationWorker`, `OrchestrationTask`, `OrchestrationRun`) returning
//! core structs of this crate. Fields whose source data does not exist are left
//! empty or `None`; nothing is estimated.
//!
//! Sources: durable rows (`orch_*`), the live executor pool (waiting phase),
//! the worker session event log (model calls, token usage, todo list) and the
//! search index (session log path, change set files).

use std::sync::Arc;

use windagent_protocol::v3::{
    ModelRef, OrchDispatch, OrchDispatchId, OrchDispatchState, OrchRunId, OrchTaskId, OrchTaskKind,
    OrchTaskState, OrchWorkerState, SafeU64, SessionId, WorkspaceId,
};
use windagent_store::eventlog::{StoredEvent, read_log};

use super::lifecycle::LifecycleError;
use super::store::{fetch_orch_tasks, fetch_orch_worker_meta};
use super::workers::ExecutorPhase;
use crate::scheduler::store::SchedulerStore;
use crate::state::HostState;

/// State of a worker as the v4 screen shows it. Unlike the v3 enum this one
/// has `Paused` and folds `start_unknown`/`stop_unknown` into `Uncertain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchWorkerViewState {
    Queued,
    Starting,
    Running,
    WaitingUser,
    Paused,
    Stopping,
    Stopped,
    Succeeded,
    Failed,
    Uncertain,
    Abandoned,
}

/// Where a worker runs. Orchestration workers only run on the host today.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OrchWorkerPlace {
    Host,
    Vm { vm_id: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchTaskViewState {
    Pending,
    Ready,
    Running,
    Completed,
    Failed,
    Blocked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchRunViewState {
    Idle,
    Running,
    WaitingUser,
    Completed,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchFileKind {
    Created,
    Modified,
    Deleted,
    Renamed,
}

/// Token counters of the worker's finished model calls.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct OrchTokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cached_tokens: u64,
}

/// One file a worker created, changed or deleted. `kind`, `added_lines` and
/// `removed_lines` are filled from the worker's change set when there is one;
/// for a path listed by `orch_done` without a change set they stay `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchFileChange {
    pub path: String,
    pub old_path: Option<String>,
    pub kind: Option<OrchFileKind>,
    pub added_lines: Option<u64>,
    pub removed_lines: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrchWorkerView {
    pub worker_id: OrchDispatchId,
    pub task_id: OrchTaskId,
    pub title: String,
    pub runner: String,
    pub model_ref: Option<ModelRef>,
    pub place: OrchWorkerPlace,
    pub state: OrchWorkerViewState,
    /// Current activity, one line in Vietnamese; `None` when never recorded.
    pub activity: Option<String>,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    /// Finished model calls of the worker's session.
    pub calls: u64,
    /// `None` when the session log has no finished call with token data.
    pub usage: Option<OrchTokenUsage>,
    /// Decimal US-dollar sum, `None` when a used model has no known price.
    pub cost_usd: Option<String>,
    pub files: Vec<OrchFileChange>,
    /// Share of the worker's todo list done, 0..=1; `None` without a todo list.
    pub progress: Option<f64>,
    pub session_id: Option<SessionId>,
    pub spec: String,
    /// Pending approval of this worker, when there is one.
    pub approval_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrchTaskView {
    pub task_id: OrchTaskId,
    pub run_id: OrchRunId,
    pub parent_id: Option<OrchTaskId>,
    pub kind: OrchTaskKind,
    pub title: String,
    pub spec: String,
    pub deps: Vec<OrchTaskId>,
    pub state: OrchTaskViewState,
    pub result: Option<String>,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    pub progress: Option<f64>,
    /// Workers of the task, oldest first.
    pub workers: Vec<OrchWorkerView>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct OrchRunView {
    pub run_id: OrchRunId,
    pub objective: String,
    /// Workspace of the coordinator session when the session is indexed.
    pub workspace_id: Option<WorkspaceId>,
    pub coordinator_session_id: SessionId,
    pub state: OrchRunViewState,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    pub progress: Option<f64>,
    pub created_ms: SafeU64,
    pub updated_ms: SafeU64,
}

#[derive(Default)]
struct SessionFacts {
    calls: u64,
    usage: Option<OrchTokenUsage>,
    cost_usd: Option<String>,
    progress: Option<f64>,
}

/// Waiting or stopping phase of a live executor, when there is one.
fn live_phase(state: &HostState, worker_id: &OrchDispatchId) -> Option<OrchWorkerViewState> {
    let executor = state.orchestration_workers.lookup_dispatch(worker_id)?;
    match executor.phase() {
        ExecutorPhase::Starting => Some(OrchWorkerViewState::Starting),
        ExecutorPhase::Running => Some(OrchWorkerViewState::Running),
        ExecutorPhase::WaitingAnswer
        | ExecutorPhase::WaitingHelpers
        | ExecutorPhase::WaitingApproval => Some(OrchWorkerViewState::WaitingUser),
        ExecutorPhase::Stopping => Some(OrchWorkerViewState::Stopping),
        ExecutorPhase::Done => None,
    }
}

fn worker_view_state(
    state: &HostState,
    worker_id: &OrchDispatchId,
    dispatch_state: OrchDispatchState,
    worker_state: OrchWorkerState,
    paused: bool,
) -> OrchWorkerViewState {
    match dispatch_state {
        OrchDispatchState::Pending => OrchWorkerViewState::Queued,
        OrchDispatchState::Completed => OrchWorkerViewState::Succeeded,
        OrchDispatchState::CircuitBroken => OrchWorkerViewState::Failed,
        OrchDispatchState::Failed => match worker_state {
            OrchWorkerState::Stopped => OrchWorkerViewState::Stopped,
            OrchWorkerState::Abandoned => OrchWorkerViewState::Abandoned,
            OrchWorkerState::StartUnknown | OrchWorkerState::StopUnknown => {
                OrchWorkerViewState::Uncertain
            }
            OrchWorkerState::Succeeded => OrchWorkerViewState::Succeeded,
            _ => OrchWorkerViewState::Failed,
        },
        OrchDispatchState::Dispatched => {
            if paused {
                return OrchWorkerViewState::Paused;
            }
            if worker_state == OrchWorkerState::Ready
                && let Some(live) = live_phase(state, worker_id)
            {
                return live;
            }
            match worker_state {
                OrchWorkerState::Starting => OrchWorkerViewState::Starting,
                OrchWorkerState::Ready => OrchWorkerViewState::Running,
                OrchWorkerState::Stopping => OrchWorkerViewState::Stopping,
                OrchWorkerState::Succeeded => OrchWorkerViewState::Succeeded,
                OrchWorkerState::Failed => OrchWorkerViewState::Failed,
                OrchWorkerState::Stopped => OrchWorkerViewState::Stopped,
                OrchWorkerState::Abandoned => OrchWorkerViewState::Abandoned,
                OrchWorkerState::StartUnknown | OrchWorkerState::StopUnknown => {
                    OrchWorkerViewState::Uncertain
                }
            }
        }
    }
}

fn usage_from_events(state: &HostState, events: &[StoredEvent]) -> SessionFacts {
    let mut facts = SessionFacts::default();
    let mut usage = OrchTokenUsage::default();
    let mut any_tokens = false;
    let mut cost_known = true;
    let mut micros: u64 = 0;
    for event in events {
        match event {
            StoredEvent::ModelCallFinished(call) => {
                facts.calls += 1;
                let has_tokens = call.input_tokens.is_some()
                    || call.output_tokens.is_some()
                    || call.reasoning_tokens.is_some()
                    || call.cache_read_tokens.is_some()
                    || call.cache_write_tokens.is_some();
                if !has_tokens {
                    continue;
                }
                any_tokens = true;
                usage.input_tokens += call.input_tokens.unwrap_or(0);
                usage.output_tokens += call.output_tokens.unwrap_or(0);
                usage.reasoning_tokens += call.reasoning_tokens.unwrap_or(0);
                usage.cached_tokens +=
                    call.cache_read_tokens.unwrap_or(0) + call.cache_write_tokens.unwrap_or(0);
                if cost_known {
                    match state.gateway.model_cost_usd(
                        &call.provider_id,
                        &call.model_id,
                        call.input_tokens.unwrap_or(0),
                        call.output_tokens.unwrap_or(0),
                    ) {
                        Some(cost) => match windagent_gateway::parse_usd_micros(&cost) {
                            Some(value) => micros = micros.saturating_add(value),
                            None => cost_known = false,
                        },
                        None => cost_known = false,
                    }
                }
            }
            StoredEvent::TodoUpdated(update) => {
                let total = update.items.len();
                if total > 0 {
                    let done = update.items.iter().filter(|item| item.done).count();
                    facts.progress = Some(done as f64 / total as f64);
                }
            }
            _ => {}
        }
    }
    facts.usage = any_tokens.then_some(usage);
    facts.cost_usd = (any_tokens && cost_known).then(|| windagent_gateway::format_usd(micros));
    facts
}

async fn session_facts(state: &Arc<HostState>, session_id: &SessionId) -> SessionFacts {
    let id = session_id.clone();
    let row = state
        .index
        .reader(move |reader| reader.session(&id))
        .await
        .ok()
        .flatten();
    let Some(row) = row else {
        return SessionFacts::default();
    };
    let path = std::path::PathBuf::from(row.log_path);
    let state = Arc::clone(state);
    tokio::task::spawn_blocking(move || match read_log(&path) {
        Ok(read) => {
            let events: Vec<StoredEvent> = read.events.into_iter().map(|rec| rec.event).collect();
            usage_from_events(&state, &events)
        }
        Err(_) => SessionFacts::default(),
    })
    .await
    .unwrap_or_default()
}

async fn files_of(state: &Arc<HostState>, dispatch: &OrchDispatch) -> Vec<OrchFileChange> {
    if let Some(changeset_id) = dispatch.changeset_id.clone() {
        let rows = state
            .index
            .reader(move |reader| reader.changeset_files(&changeset_id))
            .await
            .unwrap_or_default();
        if !rows.is_empty() {
            return rows
                .into_iter()
                .map(|row| OrchFileChange {
                    path: row.path,
                    old_path: row.old_path,
                    kind: Some(match row.op.as_str() {
                        "create" => OrchFileKind::Created,
                        "delete" => OrchFileKind::Deleted,
                        "rename" => OrchFileKind::Renamed,
                        _ => OrchFileKind::Modified,
                    }),
                    added_lines: Some(row.added),
                    removed_lines: Some(row.removed),
                })
                .collect();
        }
    }
    dispatch
        .files_modified
        .iter()
        .map(|path| OrchFileChange {
            path: path.clone(),
            old_path: None,
            kind: None,
            added_lines: None,
            removed_lines: None,
        })
        .collect()
}

fn pending_approval(store: &SchedulerStore, worker_id: &OrchDispatchId) -> Option<String> {
    store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT id FROM orch_approvals WHERE dispatch_id=?1 \
                     AND state IN ('pending', 'deciding') ORDER BY created_ms, rowid LIMIT 1",
                    rusqlite::params![worker_id.as_str()],
                    |row| row.get::<_, String>(0),
                )
                .ok())
        })
        .ok()
        .flatten()
}

async fn read_worker_with(
    state: &Arc<HostState>,
    dispatch: &OrchDispatch,
    task: Option<&windagent_protocol::v3::OrchTask>,
) -> OrchWorkerView {
    let store = state.scheduler.store();
    let meta = store
        .with_conn(|conn| fetch_orch_worker_meta(conn, &dispatch.id))
        .ok()
        .flatten()
        .unwrap_or_default();
    let paused = meta.paused_ms.is_some();
    let state_view = worker_view_state(
        state,
        &dispatch.id,
        dispatch.state,
        dispatch.worker.state,
        paused,
    );
    let facts = match &dispatch.worker.session_id {
        Some(session_id) => session_facts(state, session_id).await,
        None => SessionFacts::default(),
    };
    OrchWorkerView {
        worker_id: dispatch.id.clone(),
        task_id: dispatch.task_id.clone(),
        title: task.map(|task| task.title.clone()).unwrap_or_default(),
        runner: dispatch.worker.agent.clone(),
        model_ref: dispatch.worker.model_ref.clone(),
        place: OrchWorkerPlace::Host,
        state: state_view,
        activity: meta.activity,
        started_ms: meta.started_ms,
        finished_ms: meta.finished_ms,
        calls: facts.calls,
        usage: facts.usage,
        cost_usd: facts.cost_usd,
        files: files_of(state, dispatch).await,
        progress: facts.progress,
        session_id: dispatch.worker.session_id.clone(),
        spec: task.map(|task| task.spec.clone()).unwrap_or_default(),
        approval_id: pending_approval(store, &dispatch.id),
    }
}

/// Reads one worker the way `OrchestrationWorker` in API v4 wants it.
/// `Ok(None)` when the worker row does not exist.
pub async fn read_worker(
    state: &Arc<HostState>,
    worker_id: &OrchDispatchId,
) -> Result<Option<OrchWorkerView>, LifecycleError> {
    let store = state.scheduler.store();
    let Some(dispatch) = store
        .get_orch_dispatch(worker_id)
        .map_err(LifecycleError::from)?
    else {
        return Ok(None);
    };
    let task = store
        .get_orch_task(&dispatch.task_id)
        .map_err(LifecycleError::from)?;
    Ok(Some(
        read_worker_with(state, &dispatch, task.as_ref()).await,
    ))
}

fn task_view_state(state: OrchTaskState) -> OrchTaskViewState {
    match state {
        OrchTaskState::Pending => OrchTaskViewState::Pending,
        OrchTaskState::Ready => OrchTaskViewState::Ready,
        OrchTaskState::Dispatched => OrchTaskViewState::Running,
        OrchTaskState::Completed => OrchTaskViewState::Completed,
        OrchTaskState::Failed => OrchTaskViewState::Failed,
        OrchTaskState::Blocked => OrchTaskViewState::Blocked,
    }
}

async fn build_tasks(
    state: &Arc<HostState>,
    run_id: &OrchRunId,
) -> Result<Vec<OrchTaskView>, LifecycleError> {
    let store = state.scheduler.store();
    let tasks = store
        .with_conn(|conn| fetch_orch_tasks(conn, run_id, None))
        .map_err(LifecycleError::from)?;
    let dispatches = store
        .list_orch_dispatches(run_id)
        .map_err(LifecycleError::from)?;
    let mut worker_views: Vec<OrchWorkerView> = Vec::new();
    for dispatch in &dispatches {
        let task = tasks.iter().find(|task| task.id == dispatch.task_id);
        worker_views.push(read_worker_with(state, dispatch, task).await);
    }
    let mut views: Vec<OrchTaskView> = tasks
        .iter()
        .map(|task| {
            let workers: Vec<OrchWorkerView> = worker_views
                .iter()
                .filter(|worker| worker.task_id == task.id)
                .cloned()
                .collect();
            let state = task_view_state(task.state);
            OrchTaskView {
                task_id: task.id.clone(),
                run_id: task.run_id.clone(),
                parent_id: task.parent_id.clone(),
                kind: task.kind,
                title: task.title.clone(),
                spec: task.spec.clone(),
                deps: task.deps.clone(),
                state,
                result: task.result.clone(),
                started_ms: workers.iter().filter_map(|w| w.started_ms).min(),
                finished_ms: if matches!(
                    state,
                    OrchTaskViewState::Completed | OrchTaskViewState::Failed
                ) {
                    workers.iter().filter_map(|w| w.finished_ms).max()
                } else {
                    None
                },
                progress: None,
                workers,
            }
        })
        .collect();
    // Progress: completed tasks are done; a parent averages its children; a
    // leaf takes its latest worker's todo progress; otherwise it stays empty.
    fn progress_of(views: &[OrchTaskView], view: &OrchTaskView) -> Option<f64> {
        if view.state == OrchTaskViewState::Completed {
            return Some(1.0);
        }
        let children: Vec<&OrchTaskView> = views
            .iter()
            .filter(|task| task.parent_id.as_ref() == Some(&view.task_id))
            .collect();
        if children.is_empty() {
            return view.workers.last().and_then(|worker| worker.progress);
        }
        let values: Vec<f64> = children
            .iter()
            .filter_map(|child| progress_of(views, child))
            .collect();
        (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
    }
    for index in 0..views.len() {
        let progress = progress_of(&views, &views[index]);
        views[index].progress = progress;
    }
    Ok(views)
}

/// Reads one task with its workers, clocks and progress.
pub async fn read_task(
    state: &Arc<HostState>,
    task_id: &OrchTaskId,
) -> Result<Option<OrchTaskView>, LifecycleError> {
    let store = state.scheduler.store();
    let Some(task) = store.get_orch_task(task_id).map_err(LifecycleError::from)? else {
        return Ok(None);
    };
    let views = build_tasks(state, &task.run_id).await?;
    Ok(views.into_iter().find(|view| &view.task_id == task_id))
}

/// Reads one run with its state, clocks and progress derived from its tasks
/// and workers.
pub async fn read_run(
    state: &Arc<HostState>,
    run_id: &OrchRunId,
) -> Result<Option<OrchRunView>, LifecycleError> {
    let store = state.scheduler.store();
    let Some(run) = store.get_orch_run(run_id).map_err(LifecycleError::from)? else {
        return Ok(None);
    };
    let tasks = build_tasks(state, run_id).await?;
    let approval_pending = store
        .with_conn(|conn| {
            Ok(conn
                .prepare(
                    "SELECT 1 FROM orch_approvals WHERE run_id=?1 \
                     AND state IN ('pending','deciding')",
                )?
                .exists(rusqlite::params![run.id.as_str()])?)
        })
        .unwrap_or(false);
    let workspace_id = {
        let id = run.coordinator_session_id.clone();
        state
            .index
            .reader(move |reader| reader.session(&id))
            .await
            .ok()
            .flatten()
            .map(|row| row.workspace_id)
    };
    let top: Vec<&OrchTaskView> = tasks
        .iter()
        .filter(|task| task.parent_id.is_none())
        .collect();
    let all_workers: Vec<&OrchWorkerView> = tasks.iter().flat_map(|task| &task.workers).collect();
    let started_ms = all_workers.iter().filter_map(|w| w.started_ms).min();
    let any_open = all_workers.iter().any(|w| {
        matches!(
            w.state,
            OrchWorkerViewState::Queued
                | OrchWorkerViewState::Starting
                | OrchWorkerViewState::Running
                | OrchWorkerViewState::WaitingUser
                | OrchWorkerViewState::Paused
                | OrchWorkerViewState::Stopping
        )
    });
    let state_view = if top.is_empty() {
        OrchRunViewState::Idle
    } else if top
        .iter()
        .all(|task| task.state == OrchTaskViewState::Completed)
    {
        OrchRunViewState::Completed
    } else if approval_pending
        || all_workers
            .iter()
            .any(|w| w.state == OrchWorkerViewState::WaitingUser)
    {
        OrchRunViewState::WaitingUser
    } else if top
        .iter()
        .any(|task| task.state == OrchTaskViewState::Failed)
        && !any_open
    {
        OrchRunViewState::Failed
    } else if started_ms.is_some() {
        OrchRunViewState::Running
    } else {
        OrchRunViewState::Idle
    };
    let finished_ms = if state_view == OrchRunViewState::Completed {
        all_workers.iter().filter_map(|w| w.finished_ms).max()
    } else {
        None
    };
    let progress_values: Vec<f64> = top.iter().filter_map(|task| task.progress).collect();
    let progress = if state_view == OrchRunViewState::Completed {
        Some(1.0)
    } else if progress_values.is_empty() {
        None
    } else {
        Some(progress_values.iter().sum::<f64>() / progress_values.len() as f64)
    };
    Ok(Some(OrchRunView {
        run_id: run.id,
        objective: run.objective,
        workspace_id,
        coordinator_session_id: run.coordinator_session_id,
        state: state_view,
        started_ms,
        finished_ms,
        progress,
        created_ms: run.created_ms,
        updated_ms: run.updated_ms,
    }))
}
