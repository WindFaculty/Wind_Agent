//! G6 V6 · Xem tệp đồng bộ giữa máy ảo và workspace: `vm/changes`,
//! `vm/diff`, `vm/sync_log`.

use std::sync::Arc;
use std::time::Instant;

use windagent_protocol::v3::{
    VmChangesParams, VmChangesResult, VmDiffParams, VmSyncLogParams, VmSyncLogResult,
};
use windagent_types::{ErrorCode, Failure, SafeU64};
use windagent_vm_api::VmDiffResult;

use crate::vm::Machines;

pub(crate) async fn changes(
    state: &Arc<Machines>,
    params: VmChangesParams,
) -> Result<VmChangesResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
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
        return Ok(VmChangesResult {
            files,
            computed_ms: SafeU64::saturating(computed_ms),
        });
    }
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    let files = state
        .vm
        .changes_preview(
            params.session_id.as_str(),
            &crate::vm::folder::folder(&ws.workspace),
        )
        .await
        .map_err(|e| {
            eprintln!("windagent-runtime-host: liệt kê thay đổi máy ảo lỗi: {e}");
            ErrorCode::Internal
        })?;
    let computed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(VmChangesResult {
        files,
        computed_ms: SafeU64::saturating(computed_ms),
    })
}

pub(crate) async fn diff(
    state: &Arc<Machines>,
    params: VmDiffParams,
) -> Result<VmDiffResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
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
        return Ok(result);
    }
    let result = state
        .vm
        .diff_files(
            params.session_id.as_str(),
            ws.workspace.root(),
            &params.path,
        )
        .await?;
    Ok(result)
}

pub(crate) async fn sync_log(
    state: &Arc<Machines>,
    params: VmSyncLogParams,
) -> Result<VmSyncLogResult, Failure> {
    let _actor = state.open_session(&params.session_id).await?;
    let limit = params.limit.map(|v| v.get()).unwrap_or(100);
    // Phiên dùng chung không có đồng bộ từng lệnh: nhật ký rỗng, thay đổi lấy
    // trực tiếp từ `changes/export` của guest (`vm/changes`).
    let entries = state.vm.sync_log(params.session_id.as_str(), limit);
    Ok(VmSyncLogResult { entries })
}
