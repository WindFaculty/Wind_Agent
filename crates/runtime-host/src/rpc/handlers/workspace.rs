//! `workspace/*` handlers (API-G3-002).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, StorageMode, WORKSPACE_CLOSE, WORKSPACE_LIST, WORKSPACE_OPEN, WORKSPACE_SET_STORAGE,
    WorkspaceCloseParams, WorkspaceCloseResult, WorkspaceListParams, WorkspaceListResult,
    WorkspaceOpenParams, WorkspaceOpenResult, WorkspaceSetStorageParams, WorkspaceSetStorageResult,
    WorkspaceSummary,
};
use windagent_store::ensure_workspace_gitignore;
use windagent_store::index::WorkspaceInfo;

use super::{HandlerResult, HostContext, parse, to_value};
use crate::{actors::WorkspaceActor, rpc::Router, state::WorkspaceRecord};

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
    let workspaces = records
        .into_iter()
        .map(|record| WorkspaceSummary {
            is_open: open.contains(&record.workspace_id),
            workspace_id: record.workspace_id,
            root: record.root,
            name: record.name,
            storage_mode: record.storage_mode,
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
