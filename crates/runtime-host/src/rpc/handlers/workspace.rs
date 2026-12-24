//! `workspace/*` handlers (API-G3-002).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    WORKSPACE_CLOSE, WORKSPACE_GRANT_WRITE, WORKSPACE_LIST, WORKSPACE_OPEN, WORKSPACE_REVOKE_WRITE,
    WORKSPACE_SET_STORAGE, WorkspaceCloseParams, WorkspaceCloseResult, WorkspaceGrantWriteParams,
    WorkspaceGrantWriteResult, WorkspaceListParams, WorkspaceListResult, WorkspaceOpenParams,
    WorkspaceOpenResult, WorkspaceRevokeWriteParams, WorkspaceRevokeWriteResult,
    WorkspaceSetStorageParams, WorkspaceSetStorageResult,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::workspace::ops;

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
    let opened = ops::open(state, &params.path).await?;
    to_value(WorkspaceOpenResult {
        workspace_id: opened.workspace_id,
        root: opened.root,
        name: opened.name,
        storage_mode: opened.storage_mode,
    })
}

async fn close(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceCloseParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    ops::close(state, &params.workspace_id).await?;
    to_value(WorkspaceCloseResult {})
}

async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: WorkspaceListParams = parse(params)?;
    let state = ctx.state();
    to_value(WorkspaceListResult {
        workspaces: ops::list(state),
    })
}

async fn set_storage(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceSetStorageParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    ops::set_storage(state, &params.workspace_id, params.mode).await?;
    to_value(WorkspaceSetStorageResult {})
}

async fn revoke_write(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceRevokeWriteParams = parse(params)?;
    let state = ctx.state();
    let revoked = ops::revoke_write(state, &params.workspace_id)?;
    to_value(WorkspaceRevokeWriteResult {
        workspace_id: revoked.workspace_id,
        active_runs: revoked.active_runs,
    })
}

async fn grant_write(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorkspaceGrantWriteParams = parse(params)?;
    let state = ctx.state();
    ops::grant_write(state, &params.workspace_id)?;
    to_value(WorkspaceGrantWriteResult {})
}
