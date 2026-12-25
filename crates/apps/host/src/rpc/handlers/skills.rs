//! `skills/*` RPC handlers (DES-G5-008, DES-G5-103, DES-G5-105, SEC-G5-005).
//!
//! Logic nằm ở miền `windagent_extension`; handler chỉ đổi kiểu.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, RpcError, SKILLS_CONFIRM_INSTALL, SKILLS_INSTALL, SKILLS_LIST, SKILLS_REMOVE,
    SKILLS_RESTORE, SKILLS_SET_BINDING, SKILLS_SET_ENABLED, SKILLS_UPSERT, SKILLS_VERSIONS,
    SkillsConfirmInstallParams, SkillsConfirmInstallResult, SkillsInstallParams, SkillsListParams,
    SkillsListResult, SkillsRemoveParams, SkillsRemoveResult, SkillsRestoreParams,
    SkillsRestoreResult, SkillsSetBindingParams, SkillsSetBindingResult, SkillsSetEnabledParams,
    SkillsSetEnabledResult, SkillsUpsertParams, SkillsUpsertResult, SkillsVersionsParams,
    SkillsVersionsResult,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;

pub(crate) fn register(router: &mut Router) {
    router.register(SKILLS_LIST, "skills", |ctx, params| {
        Box::pin(skills_list(ctx, params))
    });
    router.register(SKILLS_INSTALL, "skills", |ctx, params| {
        Box::pin(skills_install(ctx, params))
    });
    router.register_detailed(SKILLS_CONFIRM_INSTALL, "skills", |ctx, params| {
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
    router.register(SKILLS_VERSIONS, "skills", |ctx, params| {
        Box::pin(skills_versions(ctx, params))
    });
    router.register_detailed(SKILLS_RESTORE, "skills", |ctx, params| {
        Box::pin(skills_restore(ctx, params))
    });
    router.register_detailed(SKILLS_SET_BINDING, "skills", |ctx, params| {
        Box::pin(skills_set_binding(ctx, params))
    });
}

async fn skills_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsListParams = parse(params)?;
    let skills = ctx
        .state()
        .extension
        .list_skills(&params.workspace_id)
        .await;
    to_value(SkillsListResult { skills })
}

async fn skills_install(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsInstallParams = parse(params)?;
    let preview = ctx
        .state()
        .extension
        .preview_skill_install(&params.source_url)
        .await?;
    to_value(preview)
}

async fn skills_confirm_install(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsConfirmInstallParams = parse(params).map_err(RpcError::from_code)?;
    ctx.state()
        .extension
        .confirm_skill_install(&params.staging_id, params.replace)
        .await
        .map_err(RpcError::from)?;
    to_value(SkillsConfirmInstallResult {}).map_err(RpcError::from_code)
}

async fn skills_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsUpsertParams = parse(params)?;
    ctx.state()
        .extension
        .upsert_skill(&params.name, &params.description, &params.body)
        .await?;
    to_value(SkillsUpsertResult {})
}

async fn skills_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsRemoveParams = parse(params)?;
    ctx.state().extension.remove_skill(&params.name).await?;
    to_value(SkillsRemoveResult {})
}

async fn skills_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsSetEnabledParams = parse(params)?;
    let enabled = params.enabled;
    let name = ctx
        .state()
        .extension
        .set_skill_enabled(&params.name, params.source, params.workspace_id, enabled)
        .await?;
    to_value(SkillsSetEnabledResult { name, enabled })
}

async fn skills_versions(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsVersionsParams = parse(params)?;
    let versions = ctx.state().extension.skill_versions(&params.name)?;
    to_value(SkillsVersionsResult { versions })
}

async fn skills_restore(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsRestoreParams = parse(params).map_err(RpcError::from_code)?;
    let version = ctx
        .state()
        .extension
        .restore_skill(&params.name, &params.version, &params.expected_head_version)
        .await
        .map_err(RpcError::from)?;
    serde_json::to_value(SkillsRestoreResult {
        name: version.name,
        version: version.version,
    })
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

async fn skills_set_binding(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsSetBindingParams = parse(params).map_err(RpcError::from_code)?;
    let binding = ctx
        .state()
        .extension
        .set_skill_binding(
            &params.employee_id,
            &params.skill,
            &params.version,
            &params.override_reason,
        )
        .map_err(RpcError::from)?;
    serde_json::to_value(SkillsSetBindingResult { binding })
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}
