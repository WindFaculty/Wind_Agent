//! `workspace.*` and the topics `workspace:<id>` and `workspaces`.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, LazyLock, PoisonError};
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
use windagent_protocol::v3::{self, GraphSemanticState, GraphState, RunState, SandboxMode};
use windagent_rpc::{EventHub, Router};
use windagent_store::index::{IndexReader, SessionRow};

use super::{Bridge, Result, convert, error};
use crate::rpc::HostEvent;
use crate::state::{HostState, WorkspaceRecord};

/// Views already sent on `workspaces`, so unchanged counts are not sent again.
static PUBLISHED: LazyLock<std::sync::Mutex<HashMap<String, String>>> =
    LazyLock::new(Default::default);
/// Serialises computing and publishing a view, so events leave in view order.
static REFRESH: LazyLock<Mutex<()>> = LazyLock::new(Default::default);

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

/// Republishes a workspace when the number of its sessions or workers moves.
/// A new or deleted session only shows on the topic `sessions`, so watch its
/// position; turns and workers are already events of the host.
pub fn start(bridge: &Arc<Bridge>) {
    let state = Arc::clone(&bridge.state);
    let hub = Arc::clone(&bridge.hub);
    let stop = bridge.stop.clone();
    tokio::spawn(async move {
        let mut seen = hub.watermark::<SessionsTopic>(None).seq.get();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                _ = tick.tick() => {
                    let now = hub.watermark::<SessionsTopic>(None).seq.get();
                    if now == seen {
                        continue;
                    }
                    seen = now;
                    for record in state.records() {
                        publish_view(&state, &hub, &record, false).await;
                    }
                }
            }
        }
    });
}

pub async fn project(bridge: &Bridge, event: &HostEvent) {
    match event {
        HostEvent::Workspace(notification) => project_workspace(bridge, notification).await,
        HostEvent::Session(notification) => {
            if let Some(actor) = bridge.state.session(&notification.session_id) {
                refresh(bridge, &actor.workspace_id).await;
            }
        }
        HostEvent::Orchestration(update) => {
            let run_id = update.run_id.clone();
            let run = bridge
                .state
                .scheduler
                .store()
                .with_conn(|conn| crate::orchestration::store::fetch_orch_run(conn, &run_id));
            if let Ok(Some(run)) = run
                && let Some(actor) = bridge.state.session(&run.coordinator_session_id)
            {
                refresh(bridge, &actor.workspace_id).await;
            }
        }
        _ => {}
    }
}

async fn project_workspace(bridge: &Bridge, notification: &v3::WorkspaceUpdateNotification) {
    let key = notification.workspace_id.as_str();
    let event = match &notification.update {
        v3::WorkspaceUpdate::FilesChanged { paths, source } => {
            WorkspaceEvent::FilesChanged(WorkspaceFilesChanged {
                paths: paths.clone(),
                source: convert::change_source(*source),
                external: false,
            })
        }
        // Another program changed the files; there is no session behind it.
        v3::WorkspaceUpdate::ExternalChangeDetected { paths } => {
            WorkspaceEvent::FilesChanged(WorkspaceFilesChanged {
                paths: paths.clone(),
                source: ChangeSource::User,
                external: true,
            })
        }
        v3::WorkspaceUpdate::LockChanged { locked, by_turn_id } => {
            WorkspaceEvent::LockChanged(WorkspaceLock {
                locked: *locked,
                by_turn_id: by_turn_id.as_ref().map(|id| id.as_str().into()),
            })
        }
        v3::WorkspaceUpdate::ReviewChanged { changeset_id } => {
            match super::change::load(bridge, changeset_id.as_str(), None).await {
                Ok(change) => WorkspaceEvent::ReviewChanged(change),
                Err(_) => {
                    bridge.hub.invalidate::<WorkspaceTopic>(Some(key));
                    return;
                }
            }
        }
        v3::WorkspaceUpdate::CodegraphChanged {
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

async fn refresh(bridge: &Bridge, workspace_id: &v3::WorkspaceId) {
    if let Some(record) = bridge.state.record(workspace_id) {
        publish_view(&bridge.state, &bridge.hub, &record, false).await;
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
    let existed = {
        let state = Arc::clone(&bridge.state);
        let probe = path.clone();
        tokio::task::spawn_blocking(move || {
            let id = windagent_platform::fs::final_path(Path::new(&probe))
                .and_then(|root| windagent_platform::fs::final_path_display(&root))
                .map(|display| windagent_workspace::workspace_id_for(&display));
            id.is_ok_and(|id| state.record(&id).is_some())
        })
        .await
        .map_err(error::internal)?
    };
    let opened: v3::WorkspaceOpenResult = bridge
        .v3("workspace/open", &v3::WorkspaceOpenParams { path })
        .await?;
    bridge.settled().await;
    let record = bridge
        .state
        .record(&opened.workspace_id)
        .ok_or_else(|| error::internal("workspace record is missing after open"))?;
    Ok(publish_view(&bridge.state, &bridge.hub, &record, !existed).await)
}

async fn close(bridge: &Bridge, params: WorkspaceIdParams) -> Result<Workspace> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.0);
    bridge
        .v3::<_, v3::WorkspaceCloseResult>(
            "workspace/close",
            &v3::WorkspaceCloseParams {
                workspace_id: workspace_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let record = bridge
        .state
        .record(&workspace_id)
        .ok_or_else(|| error::from_code(v3::ErrorCode::NotFound))?;
    Ok(publish_view(&bridge.state, &bridge.hub, &record, false).await)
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
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.0);
    bridge
        .v3::<_, v3::WorkspaceSetStorageResult>(
            "workspace/set_storage",
            &v3::WorkspaceSetStorageParams {
                workspace_id: workspace_id.clone(),
                mode: convert::v3_storage_mode(params.mode),
            },
        )
        .await?;
    bridge.settled().await;
    let record = bridge
        .state
        .record(&workspace_id)
        .ok_or_else(|| error::from_code(v3::ErrorCode::NotFound))?;
    Ok(publish_view(&bridge.state, &bridge.hub, &record, false).await)
}

async fn grant_write(bridge: &Bridge, params: WorkspaceIdParams) -> Result<Workspace> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.0);
    bridge
        .v3::<_, v3::WorkspaceGrantWriteResult>(
            "workspace/grant_write",
            &v3::WorkspaceGrantWriteParams {
                workspace_id: workspace_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let record = bridge
        .state
        .record(&workspace_id)
        .ok_or_else(|| error::from_code(v3::ErrorCode::NotFound))?;
    Ok(publish_view(&bridge.state, &bridge.hub, &record, false).await)
}

async fn revoke_write(
    bridge: &Bridge,
    params: WorkspaceIdParams,
) -> Result<WorkspaceWriteRevokeResult> {
    let workspace_id = v3::WorkspaceId::from(params.workspace_id.0);
    let revoked: v3::WorkspaceRevokeWriteResult = bridge
        .v3(
            "workspace/revoke_write",
            &v3::WorkspaceRevokeWriteParams {
                workspace_id: workspace_id.clone(),
            },
        )
        .await?;
    bridge.settled().await;
    let record = bridge
        .state
        .record(&workspace_id)
        .ok_or_else(|| error::from_code(v3::ErrorCode::NotFound))?;
    let workspace = publish_view(&bridge.state, &bridge.hub, &record, false).await;
    Ok(WorkspaceWriteRevokeResult {
        workspace,
        active_runs: u32::try_from(revoked.active_runs.get()).unwrap_or(u32::MAX),
    })
}

/// Publishes the view when it changed; `created` always publishes as a new one.
async fn publish_view(
    state: &Arc<HostState>,
    hub: &Arc<EventHub>,
    record: &WorkspaceRecord,
    created: bool,
) -> Workspace {
    let _serial = REFRESH.lock().await;
    let view = view_of(state, record).await;
    let text = serde_json::to_string(&view).unwrap_or_default();
    let mut published = PUBLISHED.lock().unwrap_or_else(PoisonError::into_inner);
    if created {
        published.insert(view.workspace_id.0.clone(), text);
        hub.publish::<WorkspacesTopic>(None, &WorkspacesEvent::Created(view.clone()));
    } else if published.get(view.workspace_id.as_str()) != Some(&text) {
        published.insert(view.workspace_id.0.clone(), text);
        hub.publish::<WorkspacesTopic>(None, &WorkspacesEvent::Updated(view.clone()));
    }
    view
}

async fn view_of(state: &Arc<HostState>, record: &WorkspaceRecord) -> Workspace {
    let sessions = session_count(state, &record.workspace_id).await;
    let workers = running_workers(state, &record.workspace_id);
    Workspace {
        workspace_id: record.workspace_id.as_str().into(),
        root: record.root.clone(),
        name: record.name.clone(),
        storage_mode: convert::storage_mode(record.storage_mode),
        is_open: state.workspace(&record.workspace_id).is_some(),
        write_grant: write_grant(state, &record.root),
        session_count: u32::try_from(sessions).unwrap_or(u32::MAX),
        running_worker_count: u32::try_from(workers).unwrap_or(u32::MAX),
    }
}

fn write_grant(state: &HostState, root: &str) -> windagent_api_v4::ns::workspace::WriteGrant {
    let mode = state
        .settings_snapshot()
        .sandbox
        .map_or(SandboxMode::Restricted, |sandbox| sandbox.mode);
    let grant = match mode {
        SandboxMode::Restricted => {
            if windagent_platform::sandbox::is_workspace_write_revoked(
                state.profile_root.root(),
                Path::new(root),
            )
            // Unknown state is shown as revoked, as in `workspace/list` of v3.
            .unwrap_or(true)
            {
                v3::WriteGrant::Revoked
            } else {
                v3::WriteGrant::Granted
            }
        }
        SandboxMode::JobOnly => v3::WriteGrant::NotApplicable,
    };
    convert::write_grant(grant)
}

async fn session_count(state: &Arc<HostState>, workspace_id: &v3::WorkspaceId) -> usize {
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

fn running_workers(state: &HostState, workspace_id: &v3::WorkspaceId) -> usize {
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
