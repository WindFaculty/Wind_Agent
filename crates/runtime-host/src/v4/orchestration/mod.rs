//! `orchestration.*` and the topic `orchestration:<run_id>`.
//!
//! The views are built from the durable rows, the live executor pool and one
//! cached `SessionFacts` per worker session kept in the bridge. The cache is
//! advanced from the session event feed on model call and todo updates only,
//! so streaming text never touches the database or a log file. A snapshot and
//! the events of a run are built and published under the same lock, and every
//! list reads its watermark before its data.

mod view;

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use rusqlite::OptionalExtension;
use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::orchestration::{
    OrchestrationEvent, OrchestrationGate, OrchestrationGateResolve,
    OrchestrationGateResolveParams, OrchestrationMessage, OrchestrationMessageList,
    OrchestrationMessageListParams, OrchestrationMessageListResult, OrchestrationMessageReply,
    OrchestrationMessageReplyParams, OrchestrationRunGet, OrchestrationRunGetParams,
    OrchestrationRunGetResult, OrchestrationRunList, OrchestrationRunListParams,
    OrchestrationRunListResult, OrchestrationRunner, OrchestrationRunnerList,
    OrchestrationRunnerListResult, OrchestrationTaskList, OrchestrationTaskListParams,
    OrchestrationTaskListResult, OrchestrationTaskState, OrchestrationTopic, OrchestrationWorker,
    OrchestrationWorkerAbandon, OrchestrationWorkerLogList, OrchestrationWorkerLogListParams,
    OrchestrationWorkerLogListResult, OrchestrationWorkerParams, OrchestrationWorkerPause,
    OrchestrationWorkerReassign, OrchestrationWorkerReassignParams, OrchestrationWorkerResume,
    OrchestrationWorkerRetry, OrchestrationWorkerStop, WorkerPlace,
};
use windagent_api_v4::ns::overview::OrchestrationOverview;
use windagent_api_v4::value::Cursor;
use windagent_protocol::v3::{self, OrchDispatchId, OrchRunId, SafeU64 as V3SafeU64};
use windagent_rpc::Router;

use super::{Bridge, Result, convert, error, session};
use crate::base::notify::HostEvent;
use crate::orchestration::control::{self, ReassignWorkerInput};
use crate::orchestration::lifecycle::LifecycleError;
use crate::orchestration::orch_view::{
    self, OrchRunViewState, OrchWorkerPlace, OrchWorkerViewState, SessionFacts,
};
use crate::orchestration::worker_log;

/// State of the namespace: last published forms (to send only changes) and the
/// per-session facts cache. Lives in the bridge, never in a static.
#[derive(Default)]
pub struct Orchestration {
    inner: tokio::sync::Mutex<State>,
}

#[derive(Default)]
struct State {
    published: HashMap<String, String>,
    facts: HashMap<v3::SessionId, SessionFacts>,
    owners: HashMap<v3::SessionId, Owner>,
}

#[derive(Clone)]
struct Owner {
    run_id: OrchRunId,
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<OrchestrationRunList, _, _>(|bridge, params| async move {
        run_list(&bridge, params).await
    });
    router.handle::<OrchestrationRunGet, _, _>(|bridge, params| async move {
        run_get(&bridge, params).await
    });
    router.handle::<OrchestrationTaskList, _, _>(|bridge, params| async move {
        task_list(&bridge, params).await
    });
    router.handle::<OrchestrationRunnerList, _, _>(|bridge, _params| async move {
        Ok(runner_list(&bridge))
    });
    router.handle::<OrchestrationWorkerStop, _, _>(|bridge, params| async move {
        worker_stop(&bridge, params).await
    });
    router.handle::<OrchestrationWorkerRetry, _, _>(|bridge, params| async move {
        worker_retry(&bridge, params).await
    });
    router.handle::<OrchestrationWorkerAbandon, _, _>(|bridge, params| async move {
        worker_abandon(&bridge, params).await
    });
    router.handle::<OrchestrationWorkerPause, _, _>(|bridge, params| async move {
        worker_pause(&bridge, params).await
    });
    router.handle::<OrchestrationWorkerResume, _, _>(|bridge, params| async move {
        worker_resume(&bridge, params).await
    });
    router.handle::<OrchestrationWorkerReassign, _, _>(|bridge, params| async move {
        worker_reassign(&bridge, params).await
    });
    router.handle::<OrchestrationWorkerLogList, _, _>(|bridge, params| async move {
        worker_log_list(&bridge, params).await
    });
    router.handle::<OrchestrationGateResolve, _, _>(|bridge, params| async move {
        gate_resolve(&bridge, params).await
    });
    router.handle::<OrchestrationMessageReply, _, _>(|bridge, params| async move {
        message_reply(&bridge, params).await
    });
    router.handle::<OrchestrationMessageList, _, _>(|bridge, params| async move {
        message_list(&bridge, params).await
    });
}

/// Projects host events into the topic `orchestration:<run_id>`.
pub async fn project(bridge: &Arc<Bridge>, event: &HostEvent) {
    match event {
        HostEvent::Orchestration(update) => refresh_run(bridge, &update.run_id).await,
        HostEvent::WorkerLog(notice) => {
            let _state = bridge.orchestration.inner.lock().await;
            let logged = OrchestrationEvent::WorkerLogged {
                worker_id: notice.worker_id.as_str().into(),
                entry: view::log_entry(notice.entry.clone()),
            };
            bridge
                .hub
                .publish::<OrchestrationTopic>(Some(notice.run_id.as_str()), &logged);
        }
        HostEvent::Session(notification) => session_update(bridge, notification).await,
        _ => {}
    }
}

fn now_safe() -> V3SafeU64 {
    V3SafeU64::new(u64::try_from(convert::now_ms().max(0)).unwrap_or(0))
}

fn request_id(kind: &str) -> String {
    format!("v4-{kind}-{}", uuid::Uuid::new_v4())
}

fn not_found_run() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Không tìm thấy lần điều phối.")
}

fn not_found_worker() -> ApiError {
    ApiError::new(ErrorCode::NotFound, "Không tìm thấy worker.")
}

/// Translates a core lifecycle error: the common worker mistakes get a clear
/// Vietnamese message; anything else keeps the v3 mapping.
fn lifecycle_error(error: LifecycleError) -> ApiError {
    let LifecycleError { code, message } = error;
    let code = *code;
    match code {
        v3::ErrorCode::NotFound => ApiError::new(ErrorCode::NotFound, "Không tìm thấy mục này."),
        v3::ErrorCode::InvalidParams => {
            ApiError::new(ErrorCode::InvalidParams, "Thông tin gửi lên chưa hợp lệ.")
        }
        v3::ErrorCode::LifecycleConflict | v3::ErrorCode::StaleDispatch => ApiError::new(
            ErrorCode::InvalidState,
            "Worker không ở trạng thái cho phép việc này.",
        ),
        v3::ErrorCode::PolicyDenied => ApiError::new(
            ErrorCode::PolicyDenied,
            "Việc này đang bị tắt trong cài đặt.",
        ),
        other => error::from_v3(v3::RpcError {
            code: other.rpc_code(),
            message,
            data: other,
        }),
    }
}

/// Looks up the worker session's run and worker once and remembers it.
fn owner_of(bridge: &Bridge, state: &mut State, session_id: &v3::SessionId) -> Option<Owner> {
    if let Some(owner) = state.owners.get(session_id) {
        return Some(owner.clone());
    }
    let sid = session_id.clone();
    let found = bridge
        .state
        .scheduler
        .store()
        .with_conn(|conn| {
            Ok(conn
                .query_row(
                    "SELECT dispatch_id, run_id FROM orch_workers WHERE session_id=?1",
                    rusqlite::params![sid.as_str()],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?)
        })
        .ok()
        .flatten();
    let (_, run_id) = found?;
    let owner = Owner {
        run_id: OrchRunId::from(run_id),
    };
    state.owners.insert(session_id.clone(), owner.clone());
    Some(owner)
}

/// Streaming text and unrelated session updates cost nothing here: no lock,
/// no database, no file. Only model call and todo updates touch the cache.
async fn session_update(bridge: &Arc<Bridge>, notification: &v3::SessionUpdateNotification) {
    let relevant = matches!(
        &notification.update,
        v3::SessionUpdate::ModelCallStarted { .. }
            | v3::SessionUpdate::ModelCallFinished { .. }
            | v3::SessionUpdate::TodoUpdated { .. }
    );
    if !relevant {
        return;
    }
    let mut state = bridge.orchestration.inner.lock().await;
    let session_id = notification.session_id.clone();
    let Some(owner) = owner_of(bridge, &mut state, &session_id) else {
        return;
    };
    if let std::collections::hash_map::Entry::Vacant(entry) = state.facts.entry(session_id.clone())
    {
        let loaded = SessionFacts::load(&bridge.state, &session_id).await;
        entry.insert(loaded);
    }
    let seq = notification.seq.get();
    let changed = state
        .facts
        .get_mut(&session_id)
        .is_some_and(|facts| facts.apply_update(&bridge.state, seq, &notification.update));
    if !changed {
        return;
    }
    if let Err(error) = publish_changes(bridge, &mut state, &owner.run_id).await {
        eprintln!(
            "windagent-runtime-host: api v4: orchestration: {}",
            error.message
        );
    }
}

async fn refresh_run(bridge: &Arc<Bridge>, run_id: &OrchRunId) {
    let mut state = bridge.orchestration.inner.lock().await;
    if let Err(error) = publish_changes(bridge, &mut state, run_id).await {
        eprintln!(
            "windagent-runtime-host: api v4: orchestration: {}",
            error.message
        );
    }
}

fn changed<T: serde::Serialize>(state: &mut State, key: String, value: &T) -> bool {
    let text = serde_json::to_string(value).unwrap_or_default();
    if state.published.get(&key) == Some(&text) {
        return false;
    }
    state.published.insert(key, text);
    true
}

/// Rebuilds the run views under the caller's lock and publishes only what
/// differs from the last published form: workers, tasks, gates, messages and
/// the run last. Returns the views, so a snapshot never contains a change the
/// other subscribers were not sent.
async fn publish_changes(
    bridge: &Bridge,
    state: &mut State,
    run_id: &OrchRunId,
) -> std::result::Result<Option<view::Snapshot>, LifecycleError> {
    let Some(snapshot) = view::snapshot_run(bridge, state, run_id).await? else {
        return Ok(None);
    };
    let mut events = Vec::new();
    for task in &snapshot.tasks {
        for worker in &task.workers {
            if changed(state, view::key_worker(&worker.worker_id), worker) {
                events.push(OrchestrationEvent::WorkerUpdated(worker.clone()));
            }
        }
    }
    for task in &snapshot.tasks {
        if changed(state, view::key_task(&task.task_id), task) {
            events.push(OrchestrationEvent::TaskUpdated(task.clone()));
        }
    }
    for gate in &snapshot.gates {
        if changed(state, view::key_gate(&gate.gate_id), gate) {
            events.push(OrchestrationEvent::GateUpdated(gate.clone()));
        }
    }
    for message in &snapshot.messages {
        if changed(state, view::key_message(&message.message_id), message) {
            events.push(OrchestrationEvent::MessageAdded(message.clone()));
        }
    }
    if changed(state, view::key_run(&snapshot.run.run_id), &snapshot.run) {
        events.push(OrchestrationEvent::RunUpdated(snapshot.run.clone()));
    }
    for event in &events {
        bridge
            .hub
            .publish::<OrchestrationTopic>(Some(run_id.as_str()), event);
    }
    Ok(Some(snapshot))
}

async fn run_get(
    bridge: &Bridge,
    params: OrchestrationRunGetParams,
) -> Result<OrchestrationRunGetResult> {
    bridge.settled().await;
    let run_id = OrchRunId::from(params.run_id.0);
    let mut state = bridge.orchestration.inner.lock().await;
    let Some(snapshot) = publish_changes(bridge, &mut state, &run_id)
        .await
        .map_err(lifecycle_error)?
    else {
        return Err(not_found_run());
    };
    // Every publish on this topic happens under the lock held here, so the
    // watermark matches the snapshot exactly.
    let watermark = bridge
        .hub
        .watermark::<OrchestrationTopic>(Some(run_id.as_str()));
    Ok(OrchestrationRunGetResult {
        run: snapshot.run,
        tasks: snapshot.tasks,
        gates: snapshot.gates,
        plan_path: None,
        watermark,
    })
}

fn parse_cursor(cursor: Option<&Cursor>) -> Result<Option<(u64, String)>> {
    let Some(cursor) = cursor else {
        return Ok(None);
    };
    let (created, id) = cursor
        .as_str()
        .split_once('|')
        .ok_or_else(session::bad_cursor)?;
    let created: u64 = created.parse().map_err(|_| session::bad_cursor())?;
    Ok(Some((created, id.to_owned())))
}

async fn run_list(
    bridge: &Bridge,
    params: OrchestrationRunListParams,
) -> Result<OrchestrationRunListResult> {
    let after = parse_cursor(params.cursor.as_ref())?;
    bridge.settled().await;
    let limit = session::page_size(params.limit);
    let store = bridge.state.scheduler.store();
    let mut runs = store.list_orch_runs().map_err(error::internal)?;
    runs.sort_by(|left, right| {
        (right.created_ms.get(), right.id.as_str()).cmp(&(left.created_ms.get(), left.id.as_str()))
    });
    let mut state = bridge.orchestration.inner.lock().await;
    let mut items = Vec::new();
    let mut more = false;
    // Views are built only for the runs of this page: a run's first view reads
    // the session logs of its workers.
    for run in runs {
        if after.as_ref().is_some_and(|(created, id)| {
            (run.created_ms.get(), run.id.as_str()) >= (*created, id.as_str())
        }) {
            continue;
        }
        if let Some(wanted) = &params.workspace_id {
            let workspace =
                orch_view::run_workspace(&bridge.state, &run.coordinator_session_id).await;
            if workspace.is_none_or(|id| id.as_str() != wanted.as_str()) {
                continue;
            }
        }
        if items.len() == limit {
            more = true;
            break;
        }
        view::ensure_facts(bridge, &mut state, &run.id)
            .await
            .map_err(lifecycle_error)?;
        if let Some(view) = orch_view::read_run_with_facts(&bridge.state, &run.id, &state.facts)
            .await
            .map_err(lifecycle_error)?
        {
            items.push(view::run_view(view).map_err(lifecycle_error)?);
        }
    }
    let next_cursor = if more {
        items
            .last()
            .map(|last| Cursor::from(format!("{}|{}", last.created_ms.get(), last.run_id.0)))
    } else {
        None
    };
    Ok(OrchestrationRunListResult { items, next_cursor })
}

fn same_state(actual: &OrchestrationTaskState, wanted: &OrchestrationTaskState) -> bool {
    std::mem::discriminant(actual) == std::mem::discriminant(wanted)
}

async fn task_list(
    bridge: &Bridge,
    params: OrchestrationTaskListParams,
) -> Result<OrchestrationTaskListResult> {
    bridge.settled().await;
    let run_id = OrchRunId::from(params.run_id.0);
    let mut state = bridge.orchestration.inner.lock().await;
    let watermark = bridge
        .hub
        .watermark::<OrchestrationTopic>(Some(run_id.as_str()));
    let exists = bridge
        .state
        .scheduler
        .store()
        .get_orch_run(&run_id)
        .map_err(error::internal)?
        .is_some();
    if !exists {
        return Err(not_found_run());
    }
    view::ensure_facts(bridge, &mut state, &run_id)
        .await
        .map_err(lifecycle_error)?;
    let tasks = orch_view::read_tasks_with_facts(&bridge.state, &run_id, &state.facts)
        .await
        .map_err(lifecycle_error)?;
    let items = tasks
        .into_iter()
        .map(view::task)
        .filter(|task| {
            params
                .state
                .as_ref()
                .is_none_or(|wanted| same_state(&task.state, wanted))
        })
        .collect();
    Ok(OrchestrationTaskListResult { items, watermark })
}

/// Runs that are not finished yet, for `overview.get`: real worker counts,
/// task progress and workspace of each run.
pub(super) async fn overview_runs(bridge: &Bridge) -> Result<Vec<OrchestrationOverview>> {
    let mut state = bridge.orchestration.inner.lock().await;
    let runs = bridge
        .state
        .scheduler
        .store()
        .list_open_orch_runs()
        .map_err(error::internal)?;
    let mut items = Vec::new();
    for run in runs {
        view::ensure_facts(bridge, &mut state, &run.id)
            .await
            .map_err(lifecycle_error)?;
        let Some(run_view) = orch_view::read_run_with_facts(&bridge.state, &run.id, &state.facts)
            .await
            .map_err(lifecycle_error)?
        else {
            continue;
        };
        if run_view.state == OrchRunViewState::Completed {
            continue;
        }
        let Some(workspace_id) = run_view.workspace_id else {
            continue;
        };
        let tasks = orch_view::read_tasks_with_facts(&bridge.state, &run.id, &state.facts)
            .await
            .map_err(lifecycle_error)?;
        let (mut running, mut waiting, mut queued) = (0u32, 0u32, 0u32);
        for task in &tasks {
            for worker in &task.workers {
                match worker.state {
                    OrchWorkerViewState::Starting | OrchWorkerViewState::Running => running += 1,
                    OrchWorkerViewState::WaitingUser => waiting += 1,
                    OrchWorkerViewState::Queued => queued += 1,
                    _ => {}
                }
            }
        }
        items.push(OrchestrationOverview {
            orchestration_run_id: run_view.run_id.0.into(),
            session_id: run_view.coordinator_session_id.0.into(),
            workspace_id: workspace_id.0.into(),
            title: run_view.objective,
            progress: run_view.progress,
            workers_running: running,
            workers_waiting: waiting,
            workers_queued: queued,
        });
    }
    Ok(items)
}

fn runner_list(bridge: &Bridge) -> OrchestrationRunnerListResult {
    let settings = bridge.state.settings_snapshot();
    let external_off = !settings
        .orchestration
        .as_ref()
        .is_some_and(|orchestration| orchestration.external_workers_enabled);
    let enabled = |names: &[&str]| -> bool {
        settings
            .external_agents
            .iter()
            .find(|entry| names.contains(&entry.agent.as_str()))
            .is_none_or(|entry| entry.enabled)
    };
    let external = |runner: &str, name: &str, names: &[&str]| -> OrchestrationRunner {
        let reason = if external_off {
            Some("Trình chạy ngoài đang bị tắt trong cài đặt.")
        } else if !enabled(names) {
            Some("Đang bị tắt trong cài đặt.")
        } else {
            None
        };
        OrchestrationRunner {
            runner: runner.to_owned(),
            name: name.to_owned(),
            available: reason.is_none(),
            reason: reason.map(str::to_owned),
        }
    };
    let mut items: Vec<OrchestrationRunner> = vec![
        OrchestrationRunner {
            runner: "internal".to_string(),
            name: "Agent nội bộ".to_string(),
            available: true,
            reason: None,
        },
        external("codex", "Codex", &["codex", "codex-acp"]),
        external(
            "claude_code",
            "Claude Code",
            &["claude_code", "claude-agent-acp", "claude-acp", "claude"],
        ),
    ];
    let mut seen: HashSet<String> = items.iter().map(|item| item.runner.clone()).collect();
    for config in &settings.acp_agents {
        let runner = format!("acp:{}", config.name);
        if !seen.insert(runner.clone()) {
            continue;
        }
        let id = config
            .id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(config.name.as_str());
        let names = [id, config.name.as_str(), runner.as_str()];
        items.push(external(&runner, &config.name, &names));
    }
    OrchestrationRunnerListResult { items }
}

async fn worker_log_list(
    bridge: &Bridge,
    params: OrchestrationWorkerLogListParams,
) -> Result<OrchestrationWorkerLogListResult> {
    bridge.settled().await;
    let worker_id = OrchDispatchId::from(params.worker_id.0);
    let state = bridge.orchestration.inner.lock().await;
    let store = bridge.state.scheduler.store();
    let Some(dispatch) = store
        .get_orch_dispatch(&worker_id)
        .map_err(error::internal)?
    else {
        return Err(not_found_worker());
    };
    let watermark = bridge
        .hub
        .watermark::<OrchestrationTopic>(Some(dispatch.run_id.as_str()));
    let page = worker_log::list_worker_log(
        store,
        &worker_id,
        params.cursor.as_ref().map(|cursor| cursor.as_str()),
        params.limit,
    )
    .map_err(lifecycle_error)?;
    drop(state);
    Ok(OrchestrationWorkerLogListResult {
        items: page.items.into_iter().map(view::log_entry).collect(),
        next_cursor: page.next_cursor.map(Cursor::from),
        watermark,
    })
}

async fn message_list(
    bridge: &Bridge,
    params: OrchestrationMessageListParams,
) -> Result<OrchestrationMessageListResult> {
    bridge.settled().await;
    let run_id = OrchRunId::from(params.run_id.0);
    let _state = bridge.orchestration.inner.lock().await;
    let watermark = bridge
        .hub
        .watermark::<OrchestrationTopic>(Some(run_id.as_str()));
    let store = bridge.state.scheduler.store();
    if store
        .get_orch_run(&run_id)
        .map_err(error::internal)?
        .is_none()
    {
        return Err(not_found_run());
    }
    let items = store
        .list_orch_messages(&run_id, false)
        .map_err(error::internal)?
        .into_iter()
        .map(view::message)
        .collect();
    Ok(OrchestrationMessageListResult { items, watermark })
}

/// Reads the worker's latest full view after the host settled the change.
async fn current_worker(
    bridge: &Bridge,
    worker_id: &OrchDispatchId,
) -> Result<OrchestrationWorker> {
    bridge.settled().await;
    let mut state = bridge.orchestration.inner.lock().await;
    let store = bridge.state.scheduler.store();
    let Some(dispatch) = store
        .get_orch_dispatch(worker_id)
        .map_err(error::internal)?
    else {
        return Err(not_found_worker());
    };
    if let Some(session_id) = &dispatch.worker.session_id {
        state.owners.insert(
            session_id.clone(),
            Owner {
                run_id: dispatch.run_id.clone(),
            },
        );
        if let std::collections::hash_map::Entry::Vacant(entry) =
            state.facts.entry(session_id.clone())
        {
            let facts = SessionFacts::load(&bridge.state, session_id).await;
            entry.insert(facts);
        }
    }
    let worker = orch_view::read_worker_with_facts(&bridge.state, worker_id, &state.facts)
        .await
        .map_err(lifecycle_error)?
        .ok_or_else(not_found_worker)?;
    Ok(view::worker(worker))
}

async fn worker_stop(
    bridge: &Bridge,
    params: OrchestrationWorkerParams,
) -> Result<OrchestrationWorker> {
    let dispatch_id = OrchDispatchId::from(params.worker_id.0);
    let _: v3::OrchWorkerStopResult = bridge
        .v3(
            "orch/worker.stop",
            &v3::OrchWorkerStopParams {
                dispatch_id: dispatch_id.clone(),
                request_id: request_id("stop"),
            },
        )
        .await?;
    current_worker(bridge, &dispatch_id).await
}

async fn worker_retry(
    bridge: &Bridge,
    params: OrchestrationWorkerParams,
) -> Result<OrchestrationWorker> {
    let dispatch_id = OrchDispatchId::from(params.worker_id.0);
    let _: v3::OrchWorkerRetryResult = bridge
        .v3(
            "orch/worker.retry",
            &v3::OrchWorkerRetryParams {
                dispatch_id: dispatch_id.clone(),
                request_id: request_id("retry"),
            },
        )
        .await?;
    current_worker(bridge, &dispatch_id).await
}

async fn worker_abandon(
    bridge: &Bridge,
    params: OrchestrationWorkerParams,
) -> Result<OrchestrationWorker> {
    let dispatch_id = OrchDispatchId::from(params.worker_id.0);
    let _: v3::OrchWorkerAbandonResult = bridge
        .v3(
            "orch/worker.abandon",
            &v3::OrchWorkerAbandonParams {
                dispatch_id: dispatch_id.clone(),
                request_id: request_id("abandon"),
            },
        )
        .await?;
    current_worker(bridge, &dispatch_id).await
}

async fn worker_pause(
    bridge: &Bridge,
    params: OrchestrationWorkerParams,
) -> Result<OrchestrationWorker> {
    let worker_id = OrchDispatchId::from(params.worker_id.0);
    control::pause_worker(&bridge.state, &worker_id, now_safe())
        .await
        .map_err(lifecycle_error)?;
    current_worker(bridge, &worker_id).await
}

async fn worker_resume(
    bridge: &Bridge,
    params: OrchestrationWorkerParams,
) -> Result<OrchestrationWorker> {
    let worker_id = OrchDispatchId::from(params.worker_id.0);
    control::resume_worker(&bridge.state, &worker_id, now_safe())
        .await
        .map_err(lifecycle_error)?;
    current_worker(bridge, &worker_id).await
}

async fn worker_reassign(
    bridge: &Bridge,
    params: OrchestrationWorkerReassignParams,
) -> Result<OrchestrationWorker> {
    if let Some(place) = &params.place
        && !matches!(place, WorkerPlace::Host)
    {
        return Err(error::unsupported(
            "place",
            "Worker mới chỉ chạy trên máy này.",
        ));
    }
    if let Some(runner) = &params.runner
        && runner.trim().is_empty()
    {
        return Err(error::invalid("runner", "Thiếu trình chạy."));
    }
    let worker_id = OrchDispatchId::from(params.worker_id.0);
    let place = params.place.map(|place| match place {
        WorkerPlace::Host => OrchWorkerPlace::Host,
        WorkerPlace::Vm { vm_id } => OrchWorkerPlace::Vm { vm_id: vm_id.0 },
    });
    let input = ReassignWorkerInput {
        worker_id,
        runner: params.runner,
        model_ref: params.model_ref.map(convert::v3_model_ref),
        place,
    };
    let outcome = control::reassign_worker(&bridge.state, &input, now_safe())
        .await
        .map_err(lifecycle_error)?;
    current_worker(bridge, &outcome.worker.id).await
}

async fn gate_resolve(
    bridge: &Bridge,
    params: OrchestrationGateResolveParams,
) -> Result<OrchestrationGate> {
    let result: v3::OrchGateResolveResult = bridge
        .v3(
            "orch/gate.resolve",
            &v3::OrchGateResolveParams {
                gate_id: v3::OrchGateId::from(params.gate_id.0),
                resolution: params.resolution,
                request_id: request_id("gate"),
            },
        )
        .await?;
    bridge.settled().await;
    Ok(view::gate(result.gate))
}

async fn message_reply(
    bridge: &Bridge,
    params: OrchestrationMessageReplyParams,
) -> Result<OrchestrationMessage> {
    if params.body.trim().is_empty() {
        return Err(error::invalid("body", "Câu trả lời đang để trống."));
    }
    let result: v3::OrchMessageReplyResult = bridge
        .v3(
            "orch/message.reply",
            &v3::OrchMessageReplyParams {
                message_id: v3::OrchMessageId::from(params.message_id.0),
                body: params.body,
                request_id: request_id("reply"),
                decision: None,
            },
        )
        .await?;
    bridge.settled().await;
    Ok(view::message(result.message))
}
