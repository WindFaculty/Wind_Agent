//! `workspace/*` handlers (API-G3-002).

use std::sync::Arc;

use serde_json::Value;
use windagent_agent::wire::WireCode as _;
use windagent_protocol::v3::{
    ErrorCode, SafeU64, SandboxMode, StorageMode, WORKSPACE_CLOSE, WORKSPACE_GRANT_WRITE,
    WORKSPACE_LIST, WORKSPACE_OPEN, WORKSPACE_REVOKE_WRITE, WORKSPACE_SET_STORAGE,
    WorkspaceCloseParams, WorkspaceCloseResult, WorkspaceGrantWriteParams,
    WorkspaceGrantWriteResult, WorkspaceListParams, WorkspaceListResult, WorkspaceOpenParams,
    WorkspaceOpenResult, WorkspaceRevokeWriteParams, WorkspaceRevokeWriteResult,
    WorkspaceSetStorageParams, WorkspaceSetStorageResult, WorkspaceSummary, WriteGrant,
};
use windagent_store::ensure_workspace_gitignore;
use windagent_store::index::WorkspaceInfo;

use super::{HandlerResult, HostContext, parse, to_value};
use crate::{base::settings::WorkspaceRecord, rpc::Router, sessions::WorkspaceActor};

pub(crate) fn register(router: &mut Router) {
    router.register(WORKSPACE_OPEN, "workspace", |ctx, params| {
        Box::pin(open(ctx, params))
    });
    router.register(WORKSPACE_CLOSE, "workspace", |ctx, params| {
        Box::pin(close(ctx, params))
    });
    router.register(WORKSPACE_LIST, "workspace", |ctx, params| {
        Box::pin(list(ctx, params))
    });
    router.register(WORKSPACE_SET_STORAGE, "workspace", |ctx, params| {
        Box::pin(set_storage(ctx, params))
    });
    router.register(WORKSPACE_REVOKE_WRITE, "workspace", |ctx, params| {
        Box::pin(revoke_write(ctx, params))
    });
    router.register(WORKSPACE_GRANT_WRITE, "workspace", |ctx, params| {
        Box::pin(grant_write(ctx, params))
    });
}

async fn open(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceOpenParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let workspace = state
        .registry
        .open(&params.path)
        .map_err(|error| error.error_code())?;
    if let Some(existing) = state.workspace(workspace.id()) {
        let storage_mode = existing.storage_mode();
        let record = WorkspaceRecord {
            workspace_id: existing.workspace.id().clone(),
            root: existing
                .workspace
                .display_root()
                .to_string_lossy()
                .into_owned(),
            name: existing.workspace.name().to_string(),
            storage_mode,
            last_opened: windagent_store::now_ms(),
        };
        state
            .upsert_workspace_record(record)
            .await
            .map_err(|_| ErrorCode::Internal)?;
        return to_value(WorkspaceOpenResult {
            workspace_id: existing.workspace.id().clone(),
            root: existing
                .workspace
                .display_root()
                .to_string_lossy()
                .into_owned(),
            name: existing.workspace.name().to_string(),
            storage_mode,
        });
    }
    let record = state.record(workspace.id());
    let storage_mode = record
        .as_ref()
        .map(|record| record.storage_mode)
        .unwrap_or(StorageMode::AppData);
    let actor = WorkspaceActor::open(Arc::clone(state), workspace, storage_mode).await?;
    let workspace_id = actor.workspace.id().clone();
    {
        let mut workspaces = state.workspaces.write().map_err(|_| ErrorCode::Internal)?;
        workspaces.insert(workspace_id.clone(), Arc::clone(&actor));
    }
    let record = WorkspaceRecord {
        workspace_id: workspace_id.clone(),
        root: actor
            .workspace
            .display_root()
            .to_string_lossy()
            .into_owned(),
        name: actor.workspace.name().to_string(),
        storage_mode,
        last_opened: windagent_store::now_ms(),
    };
    state
        .upsert_workspace_record(record)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    to_value(WorkspaceOpenResult {
        workspace_id,
        root: actor
            .workspace
            .display_root()
            .to_string_lossy()
            .into_owned(),
        name: actor.workspace.name().to_string(),
        storage_mode,
    })
}

async fn close(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceCloseParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let removed = state
        .workspaces
        .write()
        .map_err(|_| ErrorCode::Internal)?
        .remove(&params.workspace_id);
    if removed.is_none() {
        return Err(ErrorCode::NotFound);
    }
    // Close open sessions belonging to this workspace so SessionEnd hooks run
    // before workspace processes are terminated (DES-G5-109, TASK-G5-007).
    let closing_sessions: Vec<Arc<crate::sessions::SessionActor>> = state
        .sessions
        .write()
        .map(|mut sessions| {
            let ids: Vec<_> = sessions
                .iter()
                .filter(|(_, actor)| actor.workspace_id == params.workspace_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| sessions.remove(&id))
                .collect()
        })
        .unwrap_or_default();
    for actor in closing_sessions {
        actor.cancel_running().await;
        actor.close().await;
    }
    state.codegraph.close(&params.workspace_id);
    state.lsp.close_workspace(&params.workspace_id).await;
    state
        .supervisor
        .stop_workspace(params.workspace_id.as_str());
    let _ = state.registry.close(&params.workspace_id);
    to_value(WorkspaceCloseResult {})
}

async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: WorkspaceListParams = parse(params)?;
    let state = ctx.state();
    let open: std::collections::HashSet<_> = state
        .workspaces
        .read()
        .map(|workspaces| workspaces.keys().cloned().collect())
        .unwrap_or_default();
    let mut records = state.records();
    records.sort_by_key(|record| std::cmp::Reverse(record.last_opened));
    let sandbox_mode = state
        .settings_snapshot()
        .sandbox
        .map(|sandbox| sandbox.mode)
        .unwrap_or(SandboxMode::Restricted);
    let workspaces = records
        .into_iter()
        .map(|record| {
            let write_grant = match sandbox_mode {
                SandboxMode::Restricted => {
                    if windagent_platform::sandbox::is_workspace_write_revoked(
                        state.profile_root.root(),
                        std::path::Path::new(&record.root),
                    )
                    // Unknown state is shown as revoked: run_command refuses then.
                    .unwrap_or(true)
                    {
                        WriteGrant::Revoked
                    } else {
                        WriteGrant::Granted
                    }
                }
                SandboxMode::JobOnly => WriteGrant::NotApplicable,
            };
            WorkspaceSummary {
                is_open: open.contains(&record.workspace_id),
                workspace_id: record.workspace_id,
                root: record.root,
                name: record.name,
                storage_mode: record.storage_mode,
                write_grant,
            }
        })
        .collect();
    to_value(WorkspaceListResult { workspaces })
}

async fn set_storage(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceSetStorageParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let record = state
        .record(&params.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    state
        .set_storage_mode(&params.workspace_id, params.mode)
        .map_err(|_| ErrorCode::Internal)?;
    if params.mode == StorageMode::Workspace
        && let Err(error) = ensure_workspace_gitignore(std::path::Path::new(&record.root))
    {
        state.log.log(
            "workspace_gitignore_failed",
            serde_json::json!({ "error": error.to_string() }),
        );
    }
    if let Some(actor) = state.workspace(&params.workspace_id) {
        actor.set_storage_mode(params.mode);
    }
    if let Some(access) = state.index.try_access().await {
        let _ = access.writer.upsert_workspace(WorkspaceInfo {
            id: record.workspace_id,
            root: record.root,
            name: record.name,
            storage_mode: params.mode,
            last_opened: record.last_opened,
        });
    }
    to_value(WorkspaceSetStorageResult {})
}

async fn revoke_write(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceRevokeWriteParams = parse(params)?;
    let state = ctx.state();
    let (root, active_runs) = if let Some(actor) = state.workspace(&params.workspace_id) {
        (
            actor.workspace.display_root().to_path_buf(),
            actor.workspace.active_command_runs(),
        )
    } else if let Some(record) = state.record(&params.workspace_id) {
        (std::path::PathBuf::from(record.root), 0)
    } else {
        return Err(ErrorCode::NotFound);
    };
    windagent_platform::sandbox::revoke_workspace_write(state.profile_root.root(), &root)
        .map_err(|_| ErrorCode::Internal)?;
    state.log.log(
        "workspace_revoke_write",
        serde_json::json!({
            "workspace_id": params.workspace_id.as_str(),
            "active_runs": active_runs,
        }),
    );
    to_value(WorkspaceRevokeWriteResult {
        workspace_id: params.workspace_id,
        active_runs: SafeU64::saturating(active_runs),
    })
}

async fn grant_write(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceGrantWriteParams = parse(params)?;
    let state = ctx.state();
    let root = if let Some(actor) = state.workspace(&params.workspace_id) {
        actor.workspace.display_root().to_path_buf()
    } else if let Some(record) = state.record(&params.workspace_id) {
        std::path::PathBuf::from(record.root)
    } else {
        return Err(ErrorCode::NotFound);
    };
    windagent_platform::sandbox::grant_workspace_write(state.profile_root.root(), &root)
        .map_err(|_| ErrorCode::Internal)?;
    state.log.log(
        "workspace_grant_write",
        serde_json::json!({ "workspace_id": params.workspace_id.as_str() }),
    );
    to_value(WorkspaceGrantWriteResult {})
}
