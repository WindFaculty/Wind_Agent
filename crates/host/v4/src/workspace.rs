//! `workspace.*` and the topics `workspace:<id>` and `workspaces`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::sync::Mutex;
use windagent_api_v4::ns::change::ChangeSource;
use windagent_api_v4::ns::session::SessionsTopic;
use windagent_api_v4::ns::workspace::{
    Workspace, WorkspaceClose, WorkspaceCodeGraph, WorkspaceCodeGraphSemantic,
    WorkspaceCodeGraphState, WorkspaceEvent, WorkspaceFilesChanged, WorkspaceIdParams,
    WorkspaceList, WorkspaceListResult, WorkspaceLock, WorkspaceOpen, WorkspaceOpenParams,
    WorkspaceStorageSet, WorkspaceStorageSetParams, WorkspaceTopic, WorkspaceWriteGrant,
    WorkspaceWriteRevoke, WorkspaceWriteRevokeResult, WorkspacesEvent, WorkspacesTopic,
};
use windagent_code_api::graph::{GraphSemanticState, GraphState};
use windagent_events::AnyEvent;
use windagent_rpc::Router;
use windagent_session_store::index::{IndexReader, SessionRow};
use windagent_types::RunState;

use super::{Bridge, Result, convert, error};
use windagent_host_base::base::settings::WorkspaceRecord;
use windagent_host_sessions::workspace::ops;

/// What the topic `workspaces` last said.
#[derive(Default)]
pub struct Workspaces {
    /// Views already sent, so unchanged ones are not sent again. Held while a
    /// view is computed, so events leave in view order.
    published: Mutex<HashMap<String, String>>,
    /// Set when a count may have moved without the topic `sessions` moving.
    stale: AtomicBool,
}

const TICK: Duration = Duration::from_millis(250);

pub fn register(router: &mut Router<Bridge>) {
    router
        .handle::<WorkspaceOpen, _, _>(|bridge, params| async move { open(&bridge, params).await });
    router.handle::<WorkspaceClose, _, _>(
        |bridge, params| async move { close(&bridge, params).await },
    );
    router.handle::<WorkspaceList, _, _>(|bridge, _params| async move { list(&bridge).await });
    router.handle::<WorkspaceStorageSet, _, _>(|bridge, params| async move {
        set_storage(&bridge, params).await
    });
    router.handle::<WorkspaceWriteGrant, _, _>(|bridge, params| async move {
        grant_write(&bridge, params).await
    });
    router.handle::<WorkspaceWriteRevoke, _, _>(|bridge, params| async move {
        revoke_write(&bridge, params).await
    });
}

/// Republishes the workspaces whose number of sessions or workers moved. A new,
/// deleted, started or finished session moves the topic `sessions`, so watch
/// its position instead of every event of a streaming turn.
pub fn start(bridge: &Arc<Bridge>) {
    let bridge = Arc::clone(bridge);
    tokio::spawn(async move {
        let position = |bridge: &Bridge| bridge.hub.watermark::<SessionsTopic>(None).seq.get();
        let mut seen = position(&bridge);
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = bridge.stop.cancelled() => break,
                _ = tick.tick() => {}
            }
            let now = position(&bridge);
            let stale = bridge.workspaces.stale.swap(false, Ordering::AcqRel);
            if now == seen && !stale {
                continue;
            }
            seen = now;
            for record in bridge.state.records() {
                publish_view(&bridge, &record, false).await;
            }
        }
    });
}

pub async fn project(bridge: &Bridge, event: &AnyEvent) {
    if let Some(notification) = event.get::<windagent_workspace_api::WorkspaceUpdateNotification>()
    {
        project_workspace(bridge, notification).await;
    } else if event
        .get::<windagent_orchestration_api::OrchUpdateNotification>()
        .is_some()
        || event
            .get::<windagent_run_api::RunsChangedNotification>()
            .is_some()
    {
        bridge.workspaces.stale.store(true, Ordering::Release);
    }
}

async fn project_workspace(
    bridge: &Bridge,
    notification: &windagent_workspace_api::WorkspaceUpdateNotification,
) {
    let key = notification.workspace_id.as_str();
    let event = match &notification.update {
        windagent_workspace_api::WorkspaceUpdate::FilesChanged { paths, source } => {
            WorkspaceEvent::FilesChanged(WorkspaceFilesChanged {
                paths: paths.clone(),
                source: convert::change_source(*source),
                external: false,
            })
        }
        // Another program changed the files; there is no session behind it.
        windagent_workspace_api::WorkspaceUpdate::ExternalChangeDetected { paths } => {
            WorkspaceEvent::FilesChanged(WorkspaceFilesChanged {
                paths: paths.clone(),
                source: ChangeSource::User,
                external: true,
            })
        }
        windagent_workspace_api::WorkspaceUpdate::LockChanged { locked, by_turn_id } => {
            WorkspaceEvent::LockChanged(WorkspaceLock {
                locked: *locked,
                by_turn_id: by_turn_id.as_ref().map(|id| id.as_str().into()),
            })
        }
        windagent_workspace_api::WorkspaceUpdate::ReviewChanged { changeset_id } => {
            match super::change::load(bridge, changeset_id.as_str(), None).await {
                Ok(change) => WorkspaceEvent::ReviewChanged(change),
                Err(_) => {
                    bridge.hub.invalidate::<WorkspaceTopic>(Some(key));
                    return;
                }
            }
        }
        windagent_workspace_api::WorkspaceUpdate::CodegraphChanged {
            snapshot,
            state,
            semantic,
            changed_files,
        } => WorkspaceEvent::CodeGraphChanged(WorkspaceCodeGraph {
            snapshot: convert::num(*snapshot),
            state: codegraph_state(*state),
            semantic: codegraph_semantic(*semantic),
            changed_files: changed_files.clone(),
        }),
    };
    bridge.hub.publish::<WorkspaceTopic>(Some(key), &event);
}

fn codegraph_state(state: GraphState) -> WorkspaceCodeGraphState {
    match state {
        GraphState::Idle => WorkspaceCodeGraphState::Idle,
        GraphState::Indexing => WorkspaceCodeGraphState::Indexing,
        GraphState::Ready => WorkspaceCodeGraphState::Ready,
        GraphState::Failed => WorkspaceCodeGraphState::Failed,
    }
}

fn codegraph_semantic(state: GraphSemanticState) -> WorkspaceCodeGraphSemantic {
    match state {
        GraphSemanticState::Unavailable => WorkspaceCodeGraphSemantic::Unavailable,
        GraphSemanticState::Idle => WorkspaceCodeGraphSemantic::Idle,
        GraphSemanticState::Running => WorkspaceCodeGraphSemantic::Running,
        GraphSemanticState::Ready => WorkspaceCodeGraphSemantic::Ready,
        GraphSemanticState::Stale => WorkspaceCodeGraphSemantic::Stale,
        GraphSemanticState::Failed => WorkspaceCodeGraphSemantic::Failed,
    }
}

async fn open(bridge: &Bridge, params: WorkspaceOpenParams) -> Result<Workspace> {
    let path = params.path.trim().to_owned();
    if path.is_empty() {
        return Err(error::invalid(
            "path",
            "Đường dẫn workspace không được để trống.",
        ));
    }
    if !Path::new(&path).is_absolute() {
        return Err(error::invalid(
            "path",
            "Đường dẫn workspace phải là đường dẫn tuyệt đối.",
        ));
    }
    let is_folder = {
        let probe = path.clone();
        tokio::task::spawn_blocking(move || Path::new(&probe).is_dir())
            .await
            .map_err(error::internal)?
    };
    if !is_folder {
        return Err(error::invalid("path", "Không tìm thấy thư mục này."));
    }
    bridge.state.wait_journals().await;
    let opened = ops::open(&bridge.state, &path)
        .await
        .map_err(error::from_code)?;
    bridge.settled().await;
    publish_current(bridge, &opened.workspace_id, opened.created).await
}

async fn close(bridge: &Bridge, params: WorkspaceIdParams) -> Result<Workspace> {
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    bridge.state.wait_journals().await;
    ops::close(&bridge.state, &workspace_id)
        .await
        .map_err(error::from_code)?;
    bridge.settled().await;
    publish_current(bridge, &workspace_id, false).await
}

async fn list(bridge: &Bridge) -> Result<WorkspaceListResult> {
    bridge.state.wait_journals().await;
    bridge.settled().await;
    let watermark = bridge.hub.watermark::<WorkspacesTopic>(None);
    let mut records = bridge.state.records();
    records.sort_by_key(|record| std::cmp::Reverse(record.last_opened));
    let mut items = Vec::with_capacity(records.len());
    for record in &records {
        items.push(view_of(&bridge.state, record).await);
    }
    Ok(WorkspaceListResult { items, watermark })
}

async fn set_storage(bridge: &Bridge, params: WorkspaceStorageSetParams) -> Result<Workspace> {
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    bridge.state.wait_journals().await;
    ops::set_storage(
        &bridge.state,
        &workspace_id,
        convert::domain_storage_mode(params.mode),
    )
    .await
    .map_err(error::from_code)?;
    bridge.settled().await;
    publish_current(bridge, &workspace_id, false).await
}

async fn grant_write(bridge: &Bridge, params: WorkspaceIdParams) -> Result<Workspace> {
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    ops::grant_write(&bridge.state, &workspace_id).map_err(error::from_code)?;
    bridge.settled().await;
    publish_current(bridge, &workspace_id, false).await
}

async fn revoke_write(
    bridge: &Bridge,
    params: WorkspaceIdParams,
) -> Result<WorkspaceWriteRevokeResult> {
    let workspace_id = windagent_types::WorkspaceId::from(params.workspace_id.0);
    let revoked = ops::revoke_write(&bridge.state, &workspace_id).map_err(error::from_code)?;
    bridge.settled().await;
    let workspace = publish_current(bridge, &workspace_id, false).await?;
    Ok(WorkspaceWriteRevokeResult {
        workspace,
        active_runs: u32::try_from(revoked.active_runs.get()).unwrap_or(u32::MAX),
    })
}

fn publish_locked(
    bridge: &Bridge,
    published: &mut HashMap<String, String>,
    view: Workspace,
    created: bool,
) {
    let text = serde_json::to_string(&view).unwrap_or_default();
    let known = published.insert(view.workspace_id.0.clone(), text.clone());
    if created {
        bridge
            .hub
            .publish::<WorkspacesTopic>(None, &WorkspacesEvent::Created(view));
    } else if known.as_ref() != Some(&text) {
        bridge
            .hub
            .publish::<WorkspacesTopic>(None, &WorkspacesEvent::Updated(view));
    }
}

/// Publishes the view when it changed; `created` always publishes as a new one.
async fn publish_view(bridge: &Bridge, record: &WorkspaceRecord, created: bool) -> Workspace {
    let mut published = bridge.workspaces.published.lock().await;
    let view = view_of(&bridge.state, record).await;
    publish_locked(bridge, &mut published, view.clone(), created);
    view
}

/// Takes the lock, reads the record again, then publishes the current view.
async fn publish_current(
    bridge: &Bridge,
    workspace_id: &windagent_types::WorkspaceId,
    created: bool,
) -> Result<Workspace> {
    let mut published = bridge.workspaces.published.lock().await;
    let record = bridge
        .state
        .record(workspace_id)
        .ok_or_else(|| error::from_code(windagent_types::ErrorCode::NotFound))?;
    let view = view_of(&bridge.state, &record).await;
    publish_locked(bridge, &mut published, view.clone(), created);
    Ok(view)
}

async fn view_of(
    state: &windagent_host_schedules::scheduler::Schedules,
    record: &WorkspaceRecord,
) -> Workspace {
    let sessions = session_count(state, &record.workspace_id).await;
    let workers = running_workers(state, &record.workspace_id);
    Workspace {
        workspace_id: record.workspace_id.as_str().into(),
        root: record.root.clone(),
        name: record.name.clone(),
        storage_mode: convert::storage_mode(record.storage_mode),
        is_open: state.workspace(&record.workspace_id).is_some(),
        write_grant: convert::write_grant(ops::write_grant(
            state.models().base().as_ref(),
            &record.root,
        )),
        session_count: u32::try_from(sessions).unwrap_or(u32::MAX),
        running_worker_count: u32::try_from(workers).unwrap_or(u32::MAX),
    }
}

async fn session_count(
    state: &windagent_host_sessions::sessions::Sessions,
    workspace_id: &windagent_types::WorkspaceId,
) -> usize {
    let mut ids: HashSet<String> = HashSet::new();
    if let Ok(sessions) = state.sessions.read() {
        for actor in sessions.values() {
            if &actor.workspace_id == workspace_id
                && actor.session.parent_session_id().ok().flatten().is_none()
            {
                ids.insert(actor.session.id().as_str().to_owned());
            }
        }
    }
    let ws = workspace_id.clone();
    let rows = match state.index.try_access().await {
        Some(access) => {
            let path = access.path.clone();
            tokio::task::spawn_blocking(move || -> Vec<SessionRow> {
                let Ok(reader) = IndexReader::open(&path) else {
                    return Vec::new();
                };
                reader.sessions(&ws).unwrap_or_default()
            })
            .await
            .unwrap_or_default()
        }
        None => Vec::new(),
    };
    for row in rows {
        if row.parent_session_id.is_none() {
            ids.insert(row.id.as_str().to_owned());
        }
    }
    ids.len()
}

fn running_workers(
    state: &windagent_host_schedules::scheduler::Schedules,
    workspace_id: &windagent_types::WorkspaceId,
) -> usize {
    let runs = state
        .scheduler
        .list_runs(None, Some(workspace_id), Some(RunState::Running), 10_000)
        .map_or(0, |runs| runs.len());
    let live = state
        .orchestration_workers
        .live_executors()
        .into_iter()
        .filter(|executor| {
            executor
                .session_id
                .as_ref()
                .and_then(|session_id| state.session(session_id))
                .is_some_and(|actor| &actor.workspace_id == workspace_id)
        })
        .count();
    runs + live
}
