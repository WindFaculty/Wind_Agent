//! G6 V6 · Xem tệp đồng bộ giữa máy ảo và workspace: `vm/changes`,
//! `vm/diff`, `vm/sync_log`.

use std::sync::Arc;
use std::time::Instant;

use windagent_types::{Failure, SafeU64};
use windagent_vm_api::{
    VmChangesParams, VmChangesResult, VmDiffParams, VmDiffResult, VmSyncLogParams, VmSyncLogResult,
};

use super::logged;
use crate::vm::Machines;
use crate::vm::host::session_folder;
use crate::vm::session::shared_vm_name;

pub async fn changes(
    state: &Arc<Machines>,
    params: VmChangesParams,
) -> Result<VmChangesResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let started = Instant::now();
    if shared_vm_name(state, &actor).await.is_some() {
        let files = match state.vm_sessions.get(&params.session_id).await {
            Some(proxy) => proxy.preview_changes().await.map_err(logged(format!(
                "liệt kê thay đổi phiên dùng chung {}",
                params.session_id
            )))?,
            None => Vec::new(),
        };
        let computed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        return Ok(VmChangesResult {
            files,
            computed_ms: SafeU64::saturating(computed_ms),
        });
    }
    let files = state
        .vm
        .own
        .changes(session_folder(&actor))
        .await
        .map_err(logged("liệt kê thay đổi máy ảo"))?;
    let computed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(VmChangesResult {
        files,
        computed_ms: SafeU64::saturating(computed_ms),
    })
}

pub async fn diff(state: &Arc<Machines>, params: VmDiffParams) -> Result<VmDiffResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let folder = session_folder(&actor);
    match shared_vm_name(state, &actor).await {
        Some(vm_name) => {
            let shared = &state.vm.shared;
            shared.session_diff(vm_name, folder, params.path).await
        }
        None => state.vm.own.diff(folder, params.path).await,
    }
}

pub async fn sync_log(
    state: &Arc<Machines>,
    params: VmSyncLogParams,
) -> Result<VmSyncLogResult, Failure> {
    let _actor = state.open_session(&params.session_id).await?;
    let limit = params.limit.map(|v| v.get()).unwrap_or(100);
    // Phiên dùng chung không có đồng bộ từng lệnh: nhật ký rỗng, thay đổi lấy
    // trực tiếp từ `changes/export` của guest (`vm/changes`).
    let entries = state.vm.own.sync_log(params.session_id, limit).await?;
    Ok(VmSyncLogResult { entries })
}
