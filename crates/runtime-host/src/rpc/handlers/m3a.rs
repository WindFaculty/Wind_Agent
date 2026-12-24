//! M3a capability group stub handlers (`skills/*`, `mcp/*`, `hooks/*`,
//! `memory/*`, `checkpoint/*`, `lsp/*`).
//!
//! Phase F1 registers every M3a RPC with strict DTO validation and safe
//! defaults: `*/list` returns an empty list, while mutating/lookup methods
//! consistently return [`ErrorCode::NotFound`] until their owning phase
//! implements behaviour.

use std::sync::Arc;

use serde_json::Value;
use windagent_agent::{add_entry, delete_entry, list_memories, undo_batch, update_entry};
use windagent_protocol::v3::{
    CHECKPOINT_DIFF, CHECKPOINT_LIST, CHECKPOINT_RESTORE, CheckpointDiffParams,
    CheckpointDiffResult, CheckpointListParams, CheckpointListResult, CheckpointRestoreParams,
    CheckpointRestoreResult, ErrorCode, HOOKS_APPROVE, HOOKS_LIST, HOOKS_SET_ENABLED,
    HooksApproveParams, HooksApproveResult, HooksListParams, HooksListResult,
    HooksSetEnabledParams, HooksSetEnabledResult, LSP_INSTALL, LspInstallParams, LspInstalledEntry,
    MCP_IMPORT, MCP_LIST, MCP_LOGIN, MCP_LOGOUT, MCP_REMOVE, MCP_RESTART, MCP_UPSERT,
    MEMORY_DELETE, MEMORY_LIST, MEMORY_UNDO, MEMORY_UPDATE, McpImportParams, McpImportResult,
    McpListParams, McpListResult, McpLoginParams, McpLoginResult, McpLogoutParams, McpLogoutResult,
    McpRemoveParams, McpRemoveResult, McpRestartParams, McpRestartResult, McpUpsertParams,
    McpUpsertResult, MemoryAction, MemoryDeleteParams, MemoryDeleteResult, MemoryListParams,
    MemoryListResult, MemorySource, MemoryUndoParams, MemoryUpdateParams, MemoryUpdateResult,
    RewindScope, RpcError,
};

use crate::memory_service::workspace_memory_dir;
use crate::memory_service::{notify_memory_updated, resolve_scope_dir};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;

pub(crate) fn register_mcp(router: &mut Router) {
    router.register(MCP_LIST, "mcp", |ctx, params| {
        Box::pin(mcp_list(ctx, params))
    });
    router.register(MCP_UPSERT, "mcp", |ctx, params| {
        Box::pin(mcp_upsert(ctx, params))
    });
    router.register(MCP_REMOVE, "mcp", |ctx, params| {
        Box::pin(mcp_remove(ctx, params))
    });
    router.register(MCP_IMPORT, "mcp", |ctx, params| {
        Box::pin(mcp_import(ctx, params))
    });
    router.register(MCP_LOGIN, "mcp", |ctx, params| {
        Box::pin(mcp_login(ctx, params))
    });
    router.register(MCP_LOGOUT, "mcp", |ctx, params| {
        Box::pin(mcp_logout(ctx, params))
    });
    router.register(MCP_RESTART, "mcp", |ctx, params| {
        Box::pin(mcp_restart(ctx, params))
    });
}

pub(crate) fn register_hooks(router: &mut Router) {
    router.register(HOOKS_LIST, "hooks", |ctx, params| {
        Box::pin(hooks_list(ctx, params))
    });
    router.register_detailed(HOOKS_APPROVE, "hooks", |ctx, params| {
        Box::pin(hooks_approve(ctx, params))
    });
    router.register(HOOKS_SET_ENABLED, "hooks", |ctx, params| {
        Box::pin(hooks_set_enabled(ctx, params))
    });
}

pub(crate) fn register_memory(router: &mut Router) {
    router.register(MEMORY_LIST, "memory", |ctx, params| {
        Box::pin(memory_list(ctx, params))
    });
    router.register(MEMORY_UPDATE, "memory", |ctx, params| {
        Box::pin(memory_update(ctx, params))
    });
    router.register(MEMORY_DELETE, "memory", |ctx, params| {
        Box::pin(memory_delete(ctx, params))
    });
    router.register(MEMORY_UNDO, "memory", |ctx, params| {
        Box::pin(memory_undo(ctx, params))
    });
}

pub(crate) fn register_checkpoint(router: &mut Router) {
    router.register(CHECKPOINT_LIST, "checkpoint", |ctx, params| {
        Box::pin(checkpoint_list(ctx, params))
    });
    router.register(CHECKPOINT_DIFF, "checkpoint", |ctx, params| {
        Box::pin(checkpoint_diff(ctx, params))
    });
    router.register(CHECKPOINT_RESTORE, "checkpoint", |ctx, params| {
        Box::pin(checkpoint_restore(ctx, params))
    });
}

pub(crate) fn register_lsp(router: &mut Router) {
    router.register_detailed(LSP_INSTALL, "lsp", |ctx, params| {
        Box::pin(lsp_install(ctx, params))
    });
}

async fn mcp_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpListParams = parse(params)?;
    let servers = crate::sessions::mcp_ops::list(ctx.state()).await;
    to_value(McpListResult { servers })
}

async fn mcp_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpUpsertParams = parse(params)?;
    let server_id =
        crate::sessions::mcp_ops::upsert(ctx.state(), params.server, params.secrets).await?;
    to_value(McpUpsertResult { server_id })
}

async fn mcp_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpRemoveParams = parse(params)?;
    crate::sessions::mcp_ops::remove(ctx.state(), &params.server_id).await?;
    to_value(McpRemoveResult {})
}

async fn mcp_import(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpImportParams = parse(params)?;
    let server_ids = crate::sessions::mcp_ops::import(ctx.state(), &params.config_json).await?;
    to_value(McpImportResult { server_ids })
}

async fn mcp_login(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpLoginParams = parse(params)?;
    let started = crate::sessions::mcp_ops::login(ctx.state(), &params.server_id).await?;
    to_value(McpLoginResult { started })
}

async fn mcp_logout(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpLogoutParams = parse(params)?;
    crate::sessions::mcp_ops::logout(ctx.state(), &params.server_id).await?;
    to_value(McpLogoutResult {})
}

async fn mcp_restart(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpRestartParams = parse(params)?;
    let server_state = crate::sessions::mcp_ops::restart(ctx.state(), &params.server_id).await?;
    to_value(McpRestartResult {
        server_id: params.server_id,
        state: server_state,
    })
}

async fn hooks_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: HooksListParams = parse(params)?;
    let listed = crate::sessions::hooks_ops::list(ctx.state(), &params.workspace_id);
    to_value(HooksListResult {
        hooks: listed.hooks,
        warnings: listed.warnings,
    })
}

async fn hooks_approve(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: HooksApproveParams = parse(params).map_err(RpcError::from_code)?;
    let approved = crate::sessions::hooks_ops::approve(
        ctx.state(),
        params.workspace_id.as_ref(),
        &params.hook_id,
        &params.approved_hash,
    )
    .map_err(crate::sessions::hooks_ops::HookError::into_rpc)?;
    to_value(HooksApproveResult {
        hook_id: approved.hook_id,
        hash: approved.hash,
    })
    .map_err(RpcError::from_code)
}

async fn hooks_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: HooksSetEnabledParams = parse(params)?;
    crate::sessions::hooks_ops::set_enabled(
        ctx.state(),
        params.workspace_id.as_ref(),
        &params.hook_id,
        params.enabled,
    )
    .await?;
    to_value(HooksSetEnabledResult {
        hook_id: params.hook_id,
        enabled: params.enabled,
    })
}

async fn memory_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: MemoryListParams = parse(params)?;
    let state = ctx.state();
    let user_dir = state.profile_root.memory_dir();
    let ws_dir = workspace_memory_dir(state, &params.workspace_id);
    let mark_seen = params.mark_seen.unwrap_or(false);
    let entries =
        list_memories(&user_dir, ws_dir.as_deref(), mark_seen).map_err(|_| ErrorCode::Internal)?;
    to_value(MemoryListResult { entries })
}

async fn memory_update(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: MemoryUpdateParams = parse(params)?;
    let state = ctx.state();
    let dir = resolve_scope_dir(state, params.scope, params.workspace_id.as_ref())?;
    let (entry, action) = match params.memory_id.as_deref() {
        Some(id) => (
            update_entry(
                &dir,
                params.scope,
                id,
                &params.text,
                MemorySource::User,
                false,
            )?,
            MemoryAction::Updated,
        ),
        None => add_entry(
            &dir,
            params.scope,
            &params.text,
            None,
            MemorySource::User,
            false,
        )?,
    };
    notify_memory_updated(
        state,
        params.scope,
        params.workspace_id.as_ref(),
        &entry.id,
        action,
        false,
        None,
    )
    .await;
    to_value(MemoryUpdateResult { entry })
}

async fn memory_delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: MemoryDeleteParams = parse(params)?;
    let state = ctx.state();
    let dir = resolve_scope_dir(state, params.scope, params.workspace_id.as_ref())?;
    delete_entry(&dir, params.scope, &params.memory_id)?;
    notify_memory_updated(
        state,
        params.scope,
        params.workspace_id.as_ref(),
        &params.memory_id,
        MemoryAction::Deleted,
        false,
        None,
    )
    .await;
    to_value(MemoryDeleteResult {})
}

async fn memory_undo(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: MemoryUndoParams = parse(params)?;
    let state = ctx.state();
    let dir = resolve_scope_dir(state, params.scope, params.workspace_id.as_ref())?;
    let result = undo_batch(&dir, params.scope, &params.batch_id)?;
    if result.undone {
        crate::memory_upkeep::mark_undone(
            state,
            params.scope,
            params.workspace_id.as_ref(),
            &params.batch_id,
        );
        notify_memory_updated(
            state,
            params.scope,
            params.workspace_id.as_ref(),
            &params.batch_id,
            MemoryAction::Undone,
            false,
            Some(params.batch_id.clone()),
        )
        .await;
    }
    to_value(result)
}

async fn checkpoint_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CheckpointListParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let workspace = state.ensure_workspace(&params.workspace_id).await?;
    let limit = params.limit.map(|value| value.get() as usize);
    let checkpoints =
        crate::checkpoints::ops::list(&state.checkpoints, &workspace.workspace, limit).await?;
    to_value(CheckpointListResult { checkpoints })
}

async fn checkpoint_diff(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CheckpointDiffParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let workspace = state.ensure_workspace(&params.workspace_id).await?;
    let files = crate::checkpoints::ops::diff(
        &state.checkpoints,
        state.models().base().as_ref(),
        &workspace.workspace,
        &params.checkpoint_id,
        params.against.as_deref(),
    )
    .await?;
    to_value(CheckpointDiffResult { files })
}

async fn checkpoint_restore(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CheckpointRestoreParams = parse(params)?;
    if params.files.is_some() && params.scope != RewindScope::Files {
        return Err(ErrorCode::InvalidParams);
    }
    if params.scope != RewindScope::Files && params.session_id.is_none() {
        return Err(ErrorCode::InvalidParams);
    }
    let state = ctx.state();
    state.wait_journals().await;
    let outcome = crate::sessions::checkpoint_ops::restore(
        state,
        crate::checkpoints::ops::RestoreInput {
            workspace_id: params.workspace_id,
            checkpoint_id: params.checkpoint_id,
            scope: params.scope,
            session_id: params.session_id,
            files: params.files,
        },
    )
    .await?;
    to_value(CheckpointRestoreResult {
        rescue_checkpoint_id: outcome.rescue_checkpoint_id,
        cutoff_seq: outcome.cutoff_seq,
    })
}

async fn lsp_install(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: LspInstallParams = parse(params).map_err(RpcError::from_code)?;
    // This host-only RPC is the explicit installation action. Tools and
    // discovery never invoke it or download artifacts.
    let state = ctx.state();
    let result = state.lsp.install(params.language).await.map_err(|error| {
        let mut rpc = RpcError::from_code(*error.code);
        rpc.message = error.message;
        rpc
    })?;
    let _lock = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    let lsp = settings.lsp.get_or_insert_with(Default::default);
    lsp.installed
        .retain(|entry| entry.language != result.language);
    lsp.installed.push(LspInstalledEntry {
        language: result.language,
        path: result.path.clone(),
        version: result.version.clone(),
        artifacts: result.artifacts.clone(),
    });
    let mut saved = state
        .settings
        .write()
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
    crate::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
    *saved = settings;
    to_value(result).map_err(RpcError::from_code)
}
