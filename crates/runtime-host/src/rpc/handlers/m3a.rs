//! M3a capability group stub handlers (`skills/*`, `mcp/*`, `hooks/*`,
//! `memory/*`, `checkpoint/*`, `lsp/*`).
//!
//! Phase F1 registers every M3a RPC with strict DTO validation and safe
//! defaults: `*/list` returns an empty list, while mutating/lookup methods
//! consistently return [`ErrorCode::NotFound`] until their owning phase
//! implements behaviour.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use windagent_agent::{add_entry, delete_entry, list_memories, undo_batch, update_entry};
use windagent_protocol::v3::{
    CHECKPOINT_DIFF, CHECKPOINT_LIST, CHECKPOINT_RESTORE, CheckpointDiffParams,
    CheckpointDiffResult, CheckpointKind, CheckpointListParams, CheckpointListResult,
    CheckpointRestoreParams, CheckpointRestoreResult, ErrorCode, HOOKS_APPROVE, HOOKS_LIST,
    HOOKS_SET_ENABLED, HookSource, HooksApproveParams, HooksApproveResult, HooksListParams,
    HooksListResult, HooksSetEnabledParams, HooksSetEnabledResult, LSP_INSTALL, LspInstallParams,
    LspInstalledEntry, MCP_IMPORT, MCP_LIST, MCP_LOGIN, MCP_LOGOUT, MCP_REMOVE, MCP_RESTART,
    MCP_UPSERT, MEMORY_DELETE, MEMORY_LIST, MEMORY_UNDO, MEMORY_UPDATE, McpImportParams,
    McpImportResult, McpListParams, McpListResult, McpLoginParams, McpLoginResult, McpLogoutParams,
    McpLogoutResult, McpRemoveParams, McpRemoveResult, McpRestartParams, McpRestartResult,
    McpTransport, McpUpsertParams, McpUpsertResult, MemoryAction, MemoryDeleteParams,
    MemoryDeleteResult, MemoryListParams, MemoryListResult, MemoryScope, MemorySource,
    MemoryUndoParams, MemoryUpdateParams, MemoryUpdateResult, RewindScope, RpcError,
    SKILLS_CONFIRM_INSTALL, SKILLS_INSTALL, SKILLS_LIST, SKILLS_REMOVE, SKILLS_SET_ENABLED,
    SKILLS_UPSERT, SkillsConfirmInstallParams, SkillsInstallParams, SkillsListParams,
    SkillsListResult, SkillsRemoveParams, SkillsSetEnabledParams, SkillsUpsertParams, WorkspaceId,
};
use windagent_store::{AuditKind, AuditRecord, ProfileRoot};

use super::{
    HandlerResult, HostContext, parse, require_session, require_workspace, safe, to_value,
};
use crate::actors::SessionActor;
use crate::checkpoints::CheckpointError;
use crate::hooks;
use crate::rpc::Router;
use crate::state::HostState;

pub(crate) fn register_skills(router: &mut Router) {
    router.register(SKILLS_LIST, "skills", |ctx, params| {
        Box::pin(skills_list(ctx, params))
    });
    router.register(SKILLS_INSTALL, "skills", |ctx, params| {
        Box::pin(skills_install(ctx, params))
    });
    router.register(SKILLS_CONFIRM_INSTALL, "skills", |ctx, params| {
        Box::pin(skills_confirm_install(ctx, params))
    });
    router.register(SKILLS_UPSERT, "skills", |ctx, params| {
        Box::pin(skills_upsert(ctx, params))
    });
    router.register(SKILLS_REMOVE, "skills", |ctx, params| {
        Box::pin(skills_remove(ctx, params))
    });
    router.register(SKILLS_SET_ENABLED, "skills", |ctx, params| {
        Box::pin(skills_set_enabled(ctx, params))
    });
}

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
    router.register(HOOKS_APPROVE, "hooks", |ctx, params| {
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

async fn skills_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SkillsListParams = parse(params)?;
    to_value(SkillsListResult { skills: Vec::new() })
}

async fn skills_install(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SkillsInstallParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn skills_confirm_install(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SkillsConfirmInstallParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn skills_upsert(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SkillsUpsertParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn skills_remove(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SkillsRemoveParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn skills_set_enabled(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SkillsSetEnabledParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn mcp_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpListParams = parse(params)?;
    let servers = ctx.state().mcp.list_views().await;
    to_value(McpListResult { servers })
}

async fn mcp_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpUpsertParams = parse(params)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;

    let (config, secrets_to_store) =
        crate::mcp::import::prepare_upsert(state.profile, params.server, params.secrets)
            .map_err(|_| ErrorCode::InvalidParams)?;
    let server_id = config.id.clone();

    for (target, value) in &secrets_to_store {
        state
            .mcp_credentials
            .write(target, value)
            .map_err(|_| ErrorCode::Internal)?;
    }

    let mut next_settings = state.settings_snapshot();
    let servers = next_settings.mcp_servers.get_or_insert_with(Vec::new);
    if let Some(existing) = servers.iter_mut().find(|s| s.id == server_id) {
        *existing = config;
    } else {
        servers.push(config);
    }
    crate::state::validate_settings(&next_settings).map_err(|_| ErrorCode::InvalidParams)?;
    crate::state::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    let updated_configs = next_settings.mcp_servers.clone().unwrap_or_default();
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }

    state.mcp.sync_configs(&updated_configs).await;
    state.refresh_sessions_mcp().await;
    to_value(McpUpsertResult { server_id })
}

async fn mcp_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpRemoveParams = parse(params)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;

    let mut next_settings = state.settings_snapshot();
    let servers = next_settings.mcp_servers.get_or_insert_with(Vec::new);
    let Some(pos) = servers.iter().position(|s| s.id == params.server_id) else {
        return Err(ErrorCode::NotFound);
    };
    let removed = servers.remove(pos);

    crate::state::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    let updated_configs = next_settings.mcp_servers.clone().unwrap_or_default();
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }

    // Clean up declared env/header and OAuth/PAT credentials for this server.
    // Remembered tool approvals in mcp-approvals.json are intentionally kept (SEC-G5-004).
    let var_refs = match &removed.transport {
        McpTransport::Stdio { env, .. } => env.as_slice(),
        McpTransport::Http { headers, .. } => headers.as_slice(),
    };
    for var in var_refs {
        let _ = state.mcp_credentials.delete(&var.credential);
    }
    let _ = crate::mcp::oauth::clear_server_auth_credentials(
        state.profile,
        &removed.id,
        state.mcp_credentials.as_ref(),
    );

    state.mcp.sync_configs(&updated_configs).await;
    state.refresh_sessions_mcp().await;
    to_value(McpRemoveResult {})
}

async fn mcp_import(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpImportParams = parse(params)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;

    let imported = crate::mcp::import::parse_mcp_import(state.profile, &params.config_json)
        .map_err(|_| ErrorCode::InvalidParams)?;

    for item in &imported {
        for (target, value) in &item.secrets {
            state
                .mcp_credentials
                .write(target, value)
                .map_err(|_| ErrorCode::Internal)?;
        }
    }

    let mut next_settings = state.settings_snapshot();
    let servers = next_settings.mcp_servers.get_or_insert_with(Vec::new);
    let mut server_ids = Vec::with_capacity(imported.len());
    for item in imported {
        server_ids.push(item.config.id.clone());
        if let Some(existing) = servers.iter_mut().find(|s| s.id == item.config.id) {
            *existing = item.config;
        } else {
            servers.push(item.config);
        }
    }
    crate::state::validate_settings(&next_settings).map_err(|_| ErrorCode::InvalidParams)?;
    crate::state::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    let updated_configs = next_settings.mcp_servers.clone().unwrap_or_default();
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }

    state.mcp.sync_configs(&updated_configs).await;
    state.refresh_sessions_mcp().await;
    to_value(McpImportResult { server_ids })
}

async fn mcp_login(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpLoginParams = parse(params)?;
    let started = ctx.state().mcp.start_login(&params.server_id).await?;
    to_value(McpLoginResult { started })
}

async fn mcp_logout(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpLogoutParams = parse(params)?;
    let state = ctx.state();
    state.mcp.logout(&params.server_id).await?;
    state.refresh_sessions_mcp().await;
    to_value(McpLogoutResult {})
}

async fn mcp_restart(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: McpRestartParams = parse(params)?;
    let state = ctx.state();
    let refresh_state = Arc::clone(state);
    let server_state = state
        .mcp
        .restart_server(&params.server_id, async move {
            refresh_state.refresh_sessions_mcp().await;
        })
        .await?;
    state.refresh_sessions_mcp().await;
    to_value(McpRestartResult {
        server_id: params.server_id,
        state: server_state,
    })
}

fn workspace_root_for(state: &HostState, workspace_id: &WorkspaceId) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(actor.workspace.display_root().to_path_buf());
    }
    state
        .record(workspace_id)
        .map(|record| PathBuf::from(record.root))
}

fn is_workspace_hook_in_any_open_workspace(state: &HostState, hook_id: &str) -> bool {
    let roots: Vec<PathBuf> = state
        .workspaces
        .read()
        .map(|map| {
            map.values()
                .map(|actor| actor.workspace.display_root().to_path_buf())
                .collect()
        })
        .unwrap_or_default();
    roots.iter().any(|root| {
        hooks::load_workspace_hooks(root)
            .hooks
            .iter()
            .any(|hook| hook.hook_id() == hook_id)
    })
}

async fn hooks_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: HooksListParams = parse(params)?;
    let state = ctx.state();
    let settings = state.settings_snapshot();
    let ws_root = workspace_root_for(state, &params.workspace_id);
    let loaded = hooks::load_merged_hooks(&settings, ws_root.as_deref());
    let views = loaded
        .hooks
        .iter()
        .map(|hook| {
            hooks::build_hook_view(
                hook,
                Some(&params.workspace_id),
                ws_root.as_deref(),
                &state.hook_approvals,
                settings.hooks.as_ref(),
            )
        })
        .collect();
    to_value(HooksListResult {
        hooks: views,
        warnings: loaded.warnings,
    })
}

async fn hooks_approve(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: HooksApproveParams = parse(params)?;
    let state = ctx.state();
    let settings = state.settings_snapshot();

    let (hook, ws_context) = match params.workspace_id.as_ref() {
        Some(ws_id) => {
            let ws_root = workspace_root_for(state, ws_id).ok_or(ErrorCode::NotFound)?;
            let ws_hooks = hooks::load_workspace_hooks(&ws_root);
            if let Some(found) = ws_hooks
                .hooks
                .into_iter()
                .find(|entry| entry.hook_id() == params.hook_id)
            {
                (found, Some((ws_id.clone(), ws_root)))
            } else if let Some(found) = hooks::load_profile_hooks(&settings)
                .hooks
                .into_iter()
                .find(|entry| entry.hook_id() == params.hook_id)
            {
                (found, Some((ws_id.clone(), ws_root)))
            } else {
                return Err(ErrorCode::NotFound);
            }
        }
        None => {
            if let Some(found) = hooks::load_profile_hooks(&settings)
                .hooks
                .into_iter()
                .find(|entry| entry.hook_id() == params.hook_id)
            {
                (found, None)
            } else if is_workspace_hook_in_any_open_workspace(state, &params.hook_id) {
                return Err(ErrorCode::InvalidParams);
            } else {
                return Err(ErrorCode::NotFound);
            }
        }
    };

    let hook_id = hook.hook_id();
    let analysis = match ws_context.as_ref() {
        Some((_, root)) => hooks::analyze_command_scripts(hook.effective_command(), root),
        None => hooks::ScriptAnalysis::default(),
    };
    // Oversized scripts are never shown in full, so they cannot be approved:
    // fail before any hash comparison and store nothing.
    if analysis.oversized {
        return Err(ErrorCode::InvalidParams);
    }
    let current_hash = hooks::compute_approval_hash(&hook_id, &analysis.scripts);
    if current_hash != params.approved_hash {
        return Err(ErrorCode::HookChanged {
            hook_id,
            current_hash,
        });
    }

    if hook.source == HookSource::Workspace {
        let Some((ws_id, _)) = ws_context else {
            return Err(ErrorCode::InvalidParams);
        };
        state
            .hook_approvals
            .set(&ws_id, &hook_id, &current_hash)
            .map_err(|_| ErrorCode::Internal)?;
        let _ = state.audit.append(AuditRecord::new(
            AuditKind::Hook,
            json!({
                "action": "approve",
                "workspace_id": ws_id.as_str(),
                "hook_id": hook_id,
                "hash": current_hash,
            }),
        ));
    }

    to_value(HooksApproveResult {
        hook_id,
        hash: current_hash,
    })
}

async fn hooks_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: HooksSetEnabledParams = parse(params)?;
    let state = ctx.state();
    let settings_snapshot = state.settings_snapshot();

    let (source, scoped_ws_id) = match params.workspace_id.as_ref() {
        Some(ws_id) => {
            let ws_root = workspace_root_for(state, ws_id).ok_or(ErrorCode::NotFound)?;
            let ws_hooks = hooks::load_workspace_hooks(&ws_root);
            if ws_hooks
                .hooks
                .iter()
                .any(|entry| entry.hook_id() == params.hook_id)
            {
                (HookSource::Workspace, Some(ws_id.clone()))
            } else if hooks::load_profile_hooks(&settings_snapshot)
                .hooks
                .iter()
                .any(|entry| entry.hook_id() == params.hook_id)
            {
                (HookSource::Profile, None)
            } else {
                return Err(ErrorCode::NotFound);
            }
        }
        None => {
            if hooks::load_profile_hooks(&settings_snapshot)
                .hooks
                .iter()
                .any(|entry| entry.hook_id() == params.hook_id)
            {
                (HookSource::Profile, None)
            } else if is_workspace_hook_in_any_open_workspace(state, &params.hook_id) {
                return Err(ErrorCode::InvalidParams);
            } else {
                return Err(ErrorCode::NotFound);
            }
        }
    };

    let key = hooks::disabled_key(source, scoped_ws_id.as_ref(), &params.hook_id);
    {
        let _guard = state.settings_lock.lock().await;
        let mut updated = state.settings_snapshot();
        let hooks_cfg = updated.hooks.get_or_insert_with(Default::default);
        if params.enabled {
            hooks_cfg.disabled.retain(|entry| entry != &key);
        } else if !hooks_cfg.disabled.iter().any(|entry| entry == &key) {
            hooks_cfg.disabled.push(key);
        }
        crate::state::save_settings(&state.profile_root, &updated)
            .map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = state.settings.write() {
            *slot = updated;
        }
    }

    let _ = state.audit.append(AuditRecord::new(
        AuditKind::Hook,
        json!({
            "action": "set_enabled",
            "workspace_id": scoped_ws_id.as_ref().map(|id| id.as_str()),
            "hook_id": params.hook_id,
            "enabled": params.enabled,
        }),
    ));

    to_value(HooksSetEnabledResult {
        hook_id: params.hook_id,
        enabled: params.enabled,
    })
}

fn workspace_memory_dir(state: &HostState, workspace_id: &WorkspaceId) -> Option<PathBuf> {
    if let Some(actor) = state.workspace(workspace_id) {
        return Some(ProfileRoot::workspace_local(actor.workspace.root()).memory_dir());
    }
    state
        .record(workspace_id)
        .map(|record| ProfileRoot::workspace_local(Path::new(&record.root)).memory_dir())
}

fn resolve_scope_dir(
    state: &HostState,
    scope: MemoryScope,
    workspace_id: Option<&WorkspaceId>,
) -> Result<PathBuf, ErrorCode> {
    match scope {
        MemoryScope::User => Ok(state.profile_root.memory_dir()),
        MemoryScope::Workspace => {
            let Some(ws_id) = workspace_id else {
                return Err(ErrorCode::InvalidParams);
            };
            workspace_memory_dir(state, ws_id).ok_or(ErrorCode::NotFound)
        }
    }
}

async fn notify_memory_updated(
    state: &Arc<HostState>,
    scope: MemoryScope,
    workspace_id: Option<&WorkspaceId>,
    memory_id: &str,
    action: MemoryAction,
    is_new: bool,
    batch_id: Option<String>,
) {
    let sessions: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for actor in sessions {
        let matches = match scope {
            MemoryScope::User => true,
            MemoryScope::Workspace => workspace_id.is_some_and(|id| &actor.workspace_id == id),
        };
        if !matches {
            continue;
        }
        let _ = actor
            .session
            .emit_memory_updated(
                memory_id.to_string(),
                scope,
                action,
                is_new,
                batch_id.clone(),
            )
            .await;
        actor.index_now().await;
    }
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
    let workspace = require_workspace(state, &params.workspace_id).await?;
    let limit = params.limit.map(|value| value.get() as usize);
    let checkpoints = state
        .checkpoints
        .list(workspace.workspace.id(), limit)
        .await
        .map_err(CheckpointError::into_error_code)?;
    to_value(CheckpointListResult { checkpoints })
}

async fn checkpoint_diff(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CheckpointDiffParams = parse(params)?;
    let state = ctx.state();
    let workspace = require_workspace(state, &params.workspace_id).await?;
    let max_untracked_bytes = state
        .settings_snapshot()
        .checkpoints
        .unwrap_or_default()
        .max_untracked_bytes
        .get();
    let files = state
        .checkpoints
        .diff(
            &workspace.workspace,
            &params.checkpoint_id,
            params.against.as_deref(),
            max_untracked_bytes,
        )
        .await
        .map_err(CheckpointError::into_error_code)?;
    to_value(CheckpointDiffResult { files })
}

async fn checkpoint_restore(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CheckpointRestoreParams = parse(params)?;
    if params.files.is_some() && params.scope != RewindScope::Files {
        return Err(ErrorCode::InvalidParams);
    }
    if matches!(params.scope, RewindScope::Conversation | RewindScope::Both)
        && params.session_id.is_none()
    {
        return Err(ErrorCode::InvalidParams);
    }

    let state = ctx.state();
    let workspace = require_workspace(state, &params.workspace_id).await?;
    let target_meta = state
        .checkpoints
        .get_meta(&params.workspace_id, &params.checkpoint_id)
        .await
        .map_err(CheckpointError::into_error_code)?;

    let session_actor = if let Some(ref session_id) = params.session_id {
        let actor = require_session(state, session_id).await?;
        if actor.workspace_id != params.workspace_id {
            return Err(ErrorCode::InvalidParams);
        }
        if let Ok(Some(turn_id)) = actor.session.active_turn() {
            return Err(ErrorCode::WorkspaceBusy { turn_id });
        }
        Some(actor)
    } else {
        None
    };

    if let Some(turn_id) = workspace.busy_turn() {
        return Err(ErrorCode::WorkspaceBusy { turn_id });
    }

    let rescue_actor = session_actor
        .clone()
        .or_else(|| state.session(&target_meta.session_id));
    let rescue_session_id = rescue_actor
        .as_ref()
        .map(|actor| actor.session.id().clone())
        .unwrap_or_else(|| target_meta.session_id.clone());
    let rescue_seq = rescue_actor
        .as_ref()
        .map(|actor| actor.session.current_seq())
        .unwrap_or(target_meta.seq);

    let max_untracked_bytes = state
        .settings_snapshot()
        .checkpoints
        .unwrap_or_default()
        .max_untracked_bytes
        .get();
    let restore_files_to_disk = matches!(params.scope, RewindScope::Files | RewindScope::Both);

    let outcome = state
        .checkpoints
        .restore_files(
            &workspace.workspace,
            &params.checkpoint_id,
            &rescue_session_id,
            rescue_seq,
            params.files.as_deref(),
            restore_files_to_disk,
            max_untracked_bytes,
        )
        .await
        .map_err(CheckpointError::into_error_code)?;

    if !outcome.restored_paths.is_empty() {
        let loaded_sessions: Vec<Arc<crate::actors::SessionActor>> = state
            .sessions
            .read()
            .map(|sessions| {
                sessions
                    .values()
                    .filter(|actor| actor.workspace_id == params.workspace_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        for actor in loaded_sessions {
            actor
                .session
                .forget_versions(outcome.restored_paths.iter().map(String::as_str));
        }
    }

    if let Some(ref actor) = rescue_actor {
        let _ = actor
            .session
            .emit_checkpoint_created(
                outcome.rescue.checkpoint_id.clone(),
                outcome.rescue.turn_id.clone(),
                CheckpointKind::Rescue,
                outcome.rescue.files_changed,
            )
            .await;
    }

    let cutoff_seq = if matches!(params.scope, RewindScope::Conversation | RewindScope::Both) {
        let actor = session_actor.ok_or(ErrorCode::InvalidParams)?;
        let cutoff = target_meta.seq;
        actor
            .session
            .record_rewound(
                &params.checkpoint_id,
                params.scope,
                Some(cutoff),
                Some(&outcome.rescue.checkpoint_id),
            )
            .await
            .map_err(|error| error.code())?;
        actor.index_now().await;
        Some(safe(cutoff))
    } else {
        None
    };

    to_value(CheckpointRestoreResult {
        rescue_checkpoint_id: outcome.rescue.checkpoint_id,
        cutoff_seq,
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
    crate::state::save_settings(&state.profile_root, &settings)
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
    *saved = settings;
    to_value(result).map_err(RpcError::from_code)
}
