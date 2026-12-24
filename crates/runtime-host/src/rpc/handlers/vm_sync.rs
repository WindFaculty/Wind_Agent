//! G6 V6 · Xem tệp đồng bộ giữa máy ảo và workspace: `vm/changes`,
//! `vm/diff`, `vm/sync_log`.

use std::sync::Arc;
use std::time::Instant;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, VM_CHANGES, VM_DIFF, VM_SYNC_LOG, VmChangesParams, VmChangesResult, VmDiffParams,
    VmSyncLogParams, VmSyncLogResult,
};

use super::{HandlerResult, HostContext, parse, require_session, safe, to_value};
use crate::rpc::Router;

pub(crate) fn register(router: &mut Router) {
    router.register(VM_CHANGES, "vm", |ctx, params| {
        Box::pin(changes(ctx, params))
    });
    router.register(VM_DIFF, "vm", |ctx, params| Box::pin(diff(ctx, params)));
    router.register(VM_SYNC_LOG, "vm", |ctx, params| {
        Box::pin(sync_log(ctx, params))
    });
}

async fn changes(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmChangesParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let started = Instant::now();
    if crate::vm::session::shared_vm_name(state, &actor)
        .await
        .is_some()
    {
        let files = match state.vm_sessions.get(&params.session_id).await {
            Some(proxy) => proxy.preview_changes().await.map_err(|error| {
                eprintln!(
                    "windagent-runtime-host: liệt kê thay đổi phiên dùng chung {} lỗi: {error}",
                    params.session_id
                );
                ErrorCode::Internal
            })?,
            None => Vec::new(),
        };
        let computed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        return to_value(VmChangesResult {
            files,
            computed_ms: safe(computed_ms),
        });
    }
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    let files = state
        .vm
        .changes_preview(
            params.session_id.as_str(),
            &crate::ports::vm::folder(&ws.workspace),
        )
        .await
        .map_err(|e| {
            eprintln!("windagent-runtime-host: liệt kê thay đổi máy ảo lỗi: {e}");
            ErrorCode::Internal
        })?;
    let computed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    to_value(VmChangesResult {
        files,
        computed_ms: safe(computed_ms),
    })
}

async fn diff(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmDiffParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        let result = state
            .vm
            .shared_diff_files(
                &vm_name,
                params.session_id.as_str(),
                ws.workspace.root(),
                &params.path,
            )
            .await?;
        return to_value(result);
    }
    let result = state
        .vm
        .diff_files(
            params.session_id.as_str(),
            ws.workspace.root(),
            &params.path,
        )
        .await?;
    to_value(result)
}

async fn sync_log(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmSyncLogParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let limit = params.limit.map(|v| v.get()).unwrap_or(100);
    // Phiên dùng chung không có đồng bộ từng lệnh: nhật ký rỗng, thay đổi lấy
    // trực tiếp từ `changes/export` của guest (`vm/changes`).
    let entries = state.vm.sync_log(params.session_id.as_str(), limit);
    to_value(VmSyncLogResult { entries })
}
