//! Read model for the v4 orchestration screens: one read function per type
//! (`OrchestrationWorker`, `OrchestrationTask`, `OrchestrationRun`) returning
//! core structs of this crate. Fields whose source data does not exist are left
//! empty or `None`; nothing is estimated.
//!
//! Sources: durable rows (`orch_*`), the live executor pool (waiting phase),
//! the worker session event log (model calls, token usage, todo list) and the
//! search index (session log path, change set files).

use std::collections::HashMap;
use std::sync::Arc;

use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchTaskKind, OrchTaskState, OrchWorkerState,
};
use windagent_session_api::SessionUpdate;
use windagent_session_api::log::StoredEvent;
use windagent_session_store::read_log;
use windagent_types::{
    ModelId, ModelRef, OrchDispatchId, OrchRunId, OrchTaskId, ProviderId, SafeU64, SessionId,
    WorkspaceId,
};

use super::lifecycle::LifecycleError;
use super::workers::ExecutorPhase;
use crate::orchestration::Orchestrator;
use windagent_host_base::base::Base;
use windagent_host_base::models::Models;
use windagent_host_base::work::WorkStore;
use windagent_orchestration::store::{fetch_orch_tasks, fetch_orch_worker_meta};

/// State of a worker as the v4 screen shows it. Unlike the v3 enum this one
/// has `Pausing` and `Paused` and folds `start_unknown`/`stop_unknown` into `Uncertain`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrchWorkerViewState {
    Queued,
    Starting,
    Running,
    WaitingUser,
    /// Asked to pause; the step in flight is not finished yet.
    Pausing,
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

/// Workspace of a run: the one of its coordinator session, when indexed.
pub async fn run_workspace(state: &Base, coordinator: &SessionId) -> Option<WorkspaceId> {
    let id = coordinator.clone();
    state
        .index
        .reader(move |reader| reader.session(&id))
        .await
        .ok()
        .flatten()
        .map(|row| row.workspace_id)
}

/// Facts read from one worker session (model calls, token usage, cost, todo
/// progress). API v4 keeps one per session in the host bridge and advances it
/// from the session event feed, so building a view never re-reads the log.
#[derive(Default, Clone)]
pub struct SessionFacts {
    calls: u64,
    usage: OrchTokenUsage,
    any_tokens: bool,
    /// Set once a billed call's model has no known price.
    cost_unknown: bool,
    micros: u64,
    progress: Option<f64>,
    last_seq: u64,
    /// Provider and model of calls started but not yet finished.
    pending_calls: HashMap<String, (ProviderId, ModelId)>,
}

impl SessionFacts {
    /// Newest session event sequence already counted.
    #[must_use]
    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    #[must_use]
    fn visible_usage(&self) -> Option<OrchTokenUsage> {
        self.any_tokens.then_some(self.usage)
    }

    #[must_use]
    fn visible_cost(&self) -> Option<String> {
        (self.any_tokens && !self.cost_unknown).then(|| windagent_gateway::format_usd(self.micros))
    }

    /// Reads the whole session log once (first view after a start).
    pub async fn load(
        state: &windagent_host_machines::vm::Machines,
        session_id: &SessionId,
    ) -> Self {
        let id = session_id.clone();
        let row = state
            .index
            .reader(move |reader| reader.session(&id))
            .await
            .ok()
            .flatten();
        let Some(row) = row else {
            return Self::default();
        };
        let path = std::path::PathBuf::from(row.log_path);
        let state = Arc::clone(state);
        tokio::task::spawn_blocking(move || match read_log(&path) {
            Ok(read) => {
                let mut facts = Self::default();
                for record in &read.events {
                    facts.last_seq = facts.last_seq.max(record.seq);
                    match &record.event {
                        StoredEvent::ModelCallStarted(started) => {
                            facts.pending_calls.insert(
                                started.call_id.as_str().to_owned(),
                                (started.provider_id.clone(), started.model_id.clone()),
                            );
                        }
                        StoredEvent::ModelCallFinished(call) => {
                            facts.pending_calls.remove(call.call_id.as_str());
                            facts.calls += 1;
                            let has_tokens = call.input_tokens.is_some()
                                || call.output_tokens.is_some()
                                || call.reasoning_tokens.is_some()
                                || call.cache_read_tokens.is_some()
                                || call.cache_write_tokens.is_some();
                            if !has_tokens {
                                continue;
                            }
                            facts.any_tokens = true;
                            facts.usage.input_tokens += call.input_tokens.unwrap_or(0);
                            facts.usage.output_tokens += call.output_tokens.unwrap_or(0);
                            facts.usage.reasoning_tokens += call.reasoning_tokens.unwrap_or(0);
                            facts.usage.cached_tokens += call.cache_read_tokens.unwrap_or(0)
                                + call.cache_write_tokens.unwrap_or(0);
                            facts.add_cost(
                                &state,
                                &call.provider_id,
                                &call.model_id,
                                call.input_tokens.unwrap_or(0),
                                call.output_tokens.unwrap_or(0),
                            );
                        }
                        StoredEvent::TodoUpdated(update) => {
                            facts.set_todo(&update.items);
                        }
                        _ => {}
                    }
                }
                facts
            }
            Err(_) => Self::default(),
        })
        .await
        .unwrap_or_default()
    }

    /// Advances the facts by one session update from the host feed. Returns
    /// whether the worker view (calls, usage, cost or progress) changed;
    /// streaming text updates cost nothing.
    pub fn apply_update(&mut self, state: &Models, seq: u64, update: &SessionUpdate) -> bool {
        if seq <= self.last_seq {
            return false;
        }
        self.last_seq = seq;
        match update {
            SessionUpdate::ModelCallStarted {
                call_id,
                provider_id,
                model_id,
                ..
            } => {
                self.pending_calls.insert(
                    call_id.as_str().to_owned(),
                    (provider_id.clone(), model_id.clone()),
                );
                false
            }
            SessionUpdate::ModelCallFinished { call_id, usage, .. } => {
                self.calls += 1;
                let Some(usage) = usage else {
                    return true;
                };
                self.any_tokens = true;
                self.usage.input_tokens += usage.input_tokens.get();
                self.usage.output_tokens += usage.output_tokens.get();
                self.usage.reasoning_tokens += usage.reasoning_tokens.get();
                self.usage.cached_tokens += usage.cache_tokens.get();
                match self.pending_calls.remove(call_id.as_str()) {
                    Some((provider_id, model_id)) => self.add_cost(
                        state,
                        &provider_id,
                        &model_id,
                        usage.input_tokens.get(),
                        usage.output_tokens.get(),
                    ),
                    None => self.cost_unknown = true,
                }
                true
            }
            SessionUpdate::TodoUpdated { items } => {
                let previous = self.progress;
                self.set_todo(items);
                self.progress != previous
            }
            _ => false,
        }
    }

    fn set_todo(&mut self, items: &[windagent_session_api::TodoItem]) {
        if !items.is_empty() {
            let done = items.iter().filter(|item| item.done).count();
            self.progress = Some(done as f64 / items.len() as f64);
        }
    }

    fn add_cost(
        &mut self,
        state: &Models,
        provider_id: &ProviderId,
        model_id: &ModelId,
        input_tokens: u64,
        output_tokens: u64,
    ) {
        if self.cost_unknown {
            return;
        }
        match state
            .gateway
            .model_cost_usd(provider_id, model_id, input_tokens, output_tokens)
        {
            Some(cost) => match windagent_gateway::parse_usd_micros(&cost) {
                Some(value) => self.micros = self.micros.saturating_add(value),
                None => self.cost_unknown = true,
            },
            None => self.cost_unknown = true,
        }
    }
}

/// Waiting or stopping phase of a live executor, when there is one.
fn live_phase(state: &Orchestrator, worker_id: &OrchDispatchId) -> Option<OrchWorkerViewState> {
    let executor = state.orchestration_workers.lookup_dispatch(worker_id)?;
    match executor.phase() {
        ExecutorPhase::Starting => Some(OrchWorkerViewState::Starting),
        ExecutorPhase::Running | ExecutorPhase::WaitingAnswer | ExecutorPhase::WaitingHelpers => {
            Some(OrchWorkerViewState::Running)
        }
        ExecutorPhase::WaitingApproval => Some(OrchWorkerViewState::WaitingUser),
        ExecutorPhase::Stopping => Some(OrchWorkerViewState::Stopping),
        ExecutorPhase::Done => None,
    }
}

fn worker_view_state(
    state: &Orchestrator,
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
                return if state.orchestration_workers.has_executor(worker_id) {
                    OrchWorkerViewState::Pausing
                } else {
                    OrchWorkerViewState::Paused
                };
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

async fn files_of(state: &Base, dispatch: &OrchDispatch) -> Vec<OrchFileChange> {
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

fn pending_approval(store: &WorkStore, worker_id: &OrchDispatchId) -> Option<String> {
    store
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT run_id, action_key FROM orch_approvals WHERE dispatch_id=?1 \
                     AND state IN ('pending', 'deciding') ORDER BY created_ms, rowid LIMIT 1",
                    rusqlite::params![worker_id.as_str()],
                    |row| {
                        let run_id: String = row.get(0)?;
                        let action_key: String = row.get(1)?;
                        Ok(super::approvals::background_approval_id(
                            &run_id,
                            Some(worker_id.as_str()),
                            &action_key,
                        ))
                    },
                )
                .ok())
        })
        .ok()
        .flatten()
}

async fn read_worker_with(
    state: &Arc<Orchestrator>,
    dispatch: &OrchDispatch,
    task: Option<&windagent_orchestration_api::OrchTask>,
    facts_map: &HashMap<SessionId, SessionFacts>,
) -> OrchWorkerView {
    let store = &state.work;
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
        Some(session_id) => match facts_map.get(session_id) {
            Some(facts) => facts.clone(),
            None => SessionFacts::load(state, session_id).await,
        },
        None => SessionFacts::default(),
    };
    OrchWorkerView {
        worker_id: dispatch.id.clone(),
        task_id: dispatch.task_id.clone(),
        title: task.map(|task| task.title.clone()).unwrap_or_default(),
        runner: dispatch.worker.agent.clone(),
        model_ref: dispatch.worker.model_ref.clone(),
        place: match meta.vm_name {
            Some(vm_id) => OrchWorkerPlace::Vm { vm_id },
            None => OrchWorkerPlace::Host,
        },
        state: state_view,
        activity: meta.activity,
        started_ms: meta.started_ms,
        finished_ms: meta.finished_ms,
        calls: facts.calls,
        usage: facts.visible_usage(),
        cost_usd: facts.visible_cost(),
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
    state: &Arc<Orchestrator>,
    worker_id: &OrchDispatchId,
) -> Result<Option<OrchWorkerView>, LifecycleError> {
    read_worker_with_facts(state, worker_id, &HashMap::new()).await
}

/// Like [`read_worker`], using the caller's cached session facts (a session
/// missing from the map is read from its log once).
pub async fn read_worker_with_facts(
    state: &Arc<Orchestrator>,
    worker_id: &OrchDispatchId,
    facts: &HashMap<SessionId, SessionFacts>,
) -> Result<Option<OrchWorkerView>, LifecycleError> {
    let store = &state.work;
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
        read_worker_with(state, &dispatch, task.as_ref(), facts).await,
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
    state: &Arc<Orchestrator>,
    run_id: &OrchRunId,
    facts: &HashMap<SessionId, SessionFacts>,
) -> Result<Vec<OrchTaskView>, LifecycleError> {
    let store = &state.work;
    let tasks = store
        .with_conn(|conn| fetch_orch_tasks(conn, run_id, None))
        .map_err(LifecycleError::from)?;
    let dispatches = store
        .list_orch_dispatches(run_id)
        .map_err(LifecycleError::from)?;
    let mut worker_views: Vec<OrchWorkerView> = Vec::new();
    for dispatch in &dispatches {
        let task = tasks.iter().find(|task| task.id == dispatch.task_id);
        worker_views.push(read_worker_with(state, dispatch, task, facts).await);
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
    views = in_plan_tree_order(views);
    // Progress: completed tasks are done; a parent averages all its children
    // (a child without a number counts as zero); a leaf takes its latest
    // worker's todo progress; otherwise it stays empty.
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
        let total: f64 = children
            .iter()
            .map(|child| progress_of(views, child).unwrap_or(0.0))
            .sum();
        Some(round_progress(total / children.len() as f64))
    }
    for index in 0..views.len() {
        let progress = progress_of(&views, &views[index]);
        views[index].progress = progress;
    }
    Ok(views)
}

/// Two decimals, matching what the management screen shows (1/6 -> 0.17).
fn round_progress(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Top-level tasks in plan order, each followed by its children in plan
/// order; a malformed parent link still leaves its task visible.
fn in_plan_tree_order(views: Vec<OrchTaskView>) -> Vec<OrchTaskView> {
    let ids: std::collections::HashSet<String> = views
        .iter()
        .map(|view| view.task_id.as_str().to_string())
        .collect();
    let mut children: std::collections::HashMap<String, Vec<usize>> =
        std::collections::HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (index, view) in views.iter().enumerate() {
        match &view.parent_id {
            Some(parent)
                if ids.contains(parent.as_str()) && parent.as_str() != view.task_id.as_str() =>
            {
                children
                    .entry(parent.as_str().to_string())
                    .or_default()
                    .push(index);
            }
            _ => roots.push(index),
        }
    }
    let mut order = Vec::with_capacity(views.len());
    let mut visited = vec![false; views.len()];
    for root in roots {
        let mut stack = vec![root];
        while let Some(index) = stack.pop() {
            if visited[index] {
                continue;
            }
            visited[index] = true;
            order.push(index);
            if let Some(kids) = children.get(views[index].task_id.as_str()) {
                for &kid in kids.iter().rev() {
                    if !visited[kid] {
                        stack.push(kid);
                    }
                }
            }
        }
    }
    for (index, seen) in visited.iter().enumerate() {
        if !seen {
            order.push(index);
        }
    }
    let mut slots: Vec<Option<OrchTaskView>> = views.into_iter().map(Some).collect();
    order
        .into_iter()
        .filter_map(|index| slots[index].take())
        .collect()
}

/// All tasks of a run, oldest first, using the caller's cached session facts.
pub async fn read_tasks_with_facts(
    state: &Arc<Orchestrator>,
    run_id: &OrchRunId,
    facts: &HashMap<SessionId, SessionFacts>,
) -> Result<Vec<OrchTaskView>, LifecycleError> {
    build_tasks(state, run_id, facts).await
}

/// Reads one task with its workers, clocks and progress.
pub async fn read_task(
    state: &Arc<Orchestrator>,
    task_id: &OrchTaskId,
) -> Result<Option<OrchTaskView>, LifecycleError> {
    read_task_with_facts(state, task_id, &HashMap::new()).await
}

/// Like [`read_task`], using the caller's cached session facts.
pub async fn read_task_with_facts(
    state: &Arc<Orchestrator>,
    task_id: &OrchTaskId,
    facts: &HashMap<SessionId, SessionFacts>,
) -> Result<Option<OrchTaskView>, LifecycleError> {
    let store = &state.work;
    let Some(task) = store.get_orch_task(task_id).map_err(LifecycleError::from)? else {
        return Ok(None);
    };
    let views = build_tasks(state, &task.run_id, facts).await?;
    Ok(views.into_iter().find(|view| &view.task_id == task_id))
}

/// Reads one run with its state, clocks and progress derived from its tasks
/// and workers.
pub async fn read_run(
    state: &Arc<Orchestrator>,
    run_id: &OrchRunId,
) -> Result<Option<OrchRunView>, LifecycleError> {
    Ok(read_run_and_tasks(state, run_id, &HashMap::new())
        .await?
        .map(|(run, _)| run))
}

/// One run together with the tasks its state and progress were taken from.
pub async fn read_run_and_tasks(
    state: &Arc<Orchestrator>,
    run_id: &OrchRunId,
    facts: &HashMap<SessionId, SessionFacts>,
) -> Result<Option<(OrchRunView, Vec<OrchTaskView>)>, LifecycleError> {
    let store = &state.work;
    let Some(run) = store.get_orch_run(run_id).map_err(LifecycleError::from)? else {
        return Ok(None);
    };
    let tasks = build_tasks(state, run_id, facts).await?;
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
    let gate_pending = store
        .with_conn(|conn| {
            Ok(conn
                .prepare("SELECT 1 FROM orch_gates WHERE run_id=?1 AND state='pending'")?
                .exists(rusqlite::params![run.id.as_str()])?)
        })
        .unwrap_or(false);
    let workspace_id = run_workspace(state, &run.coordinator_session_id).await;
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
                | OrchWorkerViewState::Pausing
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
        || gate_pending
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
    let progress = if state_view == OrchRunViewState::Completed {
        Some(1.0)
    } else if top.is_empty() {
        None
    } else {
        let total: f64 = top.iter().map(|task| task.progress.unwrap_or(0.0)).sum();
        Some(round_progress(total / top.len() as f64))
    };
    let view = OrchRunView {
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
    };
    Ok(Some((view, tasks)))
}
