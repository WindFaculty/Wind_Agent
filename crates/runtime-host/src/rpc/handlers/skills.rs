//! `skills/*` RPC handlers (DES-G5-008, DES-G5-103, DES-G5-105, SEC-G5-005).
//!
//! Logic nằm ở [`crate::sessions::skills_ops`]; handler chỉ đổi kiểu.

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
use crate::sessions::skills_ops::{self, SkillError};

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
    let skills = skills_ops::list(ctx.state(), &params.workspace_id).await;
    to_value(SkillsListResult { skills })
}

async fn skills_install(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsInstallParams = parse(params)?;
    let preview = skills_ops::install_preview(ctx.state(), &params.source_url).await?;
    to_value(preview)
}

async fn skills_confirm_install(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsConfirmInstallParams = parse(params).map_err(RpcError::from_code)?;
    skills_ops::confirm_install(ctx.state(), &params.staging_id, params.replace)
        .await
        .map_err(SkillError::into_rpc)?;
    to_value(SkillsConfirmInstallResult {}).map_err(RpcError::from_code)
}

async fn skills_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsUpsertParams = parse(params)?;
    skills_ops::upsert(ctx.state(), &params.name, &params.description, &params.body).await?;
    to_value(SkillsUpsertResult {})
}

async fn skills_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsRemoveParams = parse(params)?;
    skills_ops::remove(ctx.state(), &params.name).await?;
    to_value(SkillsRemoveResult {})
}

async fn skills_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsSetEnabledParams = parse(params)?;
    let enabled = params.enabled;
    let name = skills_ops::set_enabled(
        ctx.state(),
        &params.name,
        params.source,
        params.workspace_id,
        enabled,
    )
    .await?;
    to_value(SkillsSetEnabledResult { name, enabled })
}

async fn skills_versions(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SkillsVersionsParams = parse(params)?;
    let versions = skills_ops::versions(ctx.state(), &params.name)?;
    to_value(SkillsVersionsResult { versions })
}

async fn skills_restore(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsRestoreParams = parse(params).map_err(RpcError::from_code)?;
    let version = skills_ops::restore(
        ctx.state(),
        &params.name,
        &params.version,
        &params.expected_head_version,
    )
    .await
    .map_err(SkillError::into_rpc)?;
    serde_json::to_value(SkillsRestoreResult {
        name: version.name,
        version: version.version,
    })
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

async fn skills_set_binding(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SkillsSetBindingParams = parse(params).map_err(RpcError::from_code)?;
    let binding = skills_ops::set_binding(
        ctx.state(),
        &params.employee_id,
        &params.skill,
        &params.version,
        &params.override_reason,
    )
    .map_err(SkillError::into_rpc)?;
    serde_json::to_value(SkillsSetBindingResult { binding })
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}
