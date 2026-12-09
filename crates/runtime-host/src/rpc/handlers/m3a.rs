//! M3a capability group stub handlers (`skills/*`, `mcp/*`, `hooks/*`,
//! `memory/*`, `checkpoint/*`, `lsp/*`).
//!
//! Phase F1 registers every M3a RPC with strict DTO validation and safe
//! defaults: `*/list` returns an empty list, while mutating/lookup methods
//! consistently return [`ErrorCode::NotFound`] until their owning phase
//! implements behaviour.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    CHECKPOINT_DIFF, CHECKPOINT_LIST, CHECKPOINT_RESTORE, CheckpointDiffParams,
    CheckpointListParams, CheckpointListResult, CheckpointRestoreParams, ErrorCode, HOOKS_APPROVE,
    HOOKS_LIST, HOOKS_SET_ENABLED, HooksApproveParams, HooksListParams, HooksListResult,
    HooksSetEnabledParams, LSP_INSTALL, LspInstallParams, MCP_IMPORT, MCP_LIST, MCP_LOGIN,
    MCP_LOGOUT, MCP_REMOVE, MCP_RESTART, MCP_UPSERT, MEMORY_DELETE, MEMORY_LIST, MEMORY_UNDO,
    MEMORY_UPDATE, McpImportParams, McpListParams, McpListResult, McpLoginParams, McpLogoutParams,
    McpRemoveParams, McpRestartParams, McpUpsertParams, MemoryDeleteParams, MemoryListParams,
    MemoryListResult, MemoryUndoParams, MemoryUpdateParams, SKILLS_CONFIRM_INSTALL, SKILLS_INSTALL,
    SKILLS_LIST, SKILLS_REMOVE, SKILLS_SET_ENABLED, SKILLS_UPSERT, SkillsConfirmInstallParams,
    SkillsInstallParams, SkillsListParams, SkillsListResult, SkillsRemoveParams,
    SkillsSetEnabledParams, SkillsUpsertParams,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;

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
    router.register(LSP_INSTALL, "lsp", |ctx, params| {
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

async fn mcp_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpListParams = parse(params)?;
    to_value(McpListResult {
        servers: Vec::new(),
    })
}

async fn mcp_upsert(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpUpsertParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn mcp_remove(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpRemoveParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn mcp_import(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpImportParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn mcp_login(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpLoginParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn mcp_logout(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpLogoutParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn mcp_restart(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: McpRestartParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn hooks_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: HooksListParams = parse(params)?;
    to_value(HooksListResult { hooks: Vec::new() })
}

async fn hooks_approve(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: HooksApproveParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn hooks_set_enabled(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: HooksSetEnabledParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn memory_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: MemoryListParams = parse(params)?;
    to_value(MemoryListResult {
        entries: Vec::new(),
    })
}

async fn memory_update(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: MemoryUpdateParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn memory_delete(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: MemoryDeleteParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn memory_undo(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: MemoryUndoParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn checkpoint_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CheckpointListParams = parse(params)?;
    to_value(CheckpointListResult {
        checkpoints: Vec::new(),
    })
}

async fn checkpoint_diff(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CheckpointDiffParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn checkpoint_restore(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CheckpointRestoreParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn lsp_install(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: LspInstallParams = parse(params)?;
    Err(ErrorCode::NotFound)
}
