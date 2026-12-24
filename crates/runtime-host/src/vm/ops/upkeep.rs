//! G6 agent-vm · Vận hành máy ảo: `vm/orphans` (dọn máy ảo mồ côi) và
//! `vm/gui_template` (template scratch GUI).

use std::sync::Arc;

use windagent_protocol::v3::{
    VmGuiTemplateParams, VmGuiTemplateResult, VmOrphansParams, VmOrphansResult,
};
use windagent_types::{ErrorCode, Failure, SafeU64, SessionId};
use windagent_vm::{OrphanKind, VmError};
use windagent_vm_api::{VmGuiTemplateState, VmOrphan, VmOrphanKind};

use crate::vm::Machines;
use windagent_vm_service::service::{GuiTemplateInfo, GuiTemplateState};

fn map_orphan_kind(kind: OrphanKind) -> VmOrphanKind {
    match kind {
        OrphanKind::Process => VmOrphanKind::Process,
        OrphanKind::SessionDir => VmOrphanKind::SessionDir,
        OrphanKind::TempDir => VmOrphanKind::TempDir,
    }
}

pub(crate) async fn orphans(
    state: &Arc<Machines>,
    params: VmOrphansParams,
) -> Result<VmOrphansResult, Failure> {
    let live = state.live_session_ids().await;
    let manager = Arc::clone(state.vm.manager());
    let apply = params.apply;
    // Build template GUI đang chạy phiên tạm `guitpl-*`: không bao giờ dọn.
    let protected_prefixes = if state.vm.gui_template_building() {
        vec!["guitpl-".to_string()]
    } else {
        Vec::new()
    };
    let protected_for_shared = protected_prefixes.clone();
    let live_for_old = live.clone();
    let found = tokio::task::spawn_blocking(move || {
        manager.find_orphans(&live_for_old, &protected_prefixes, apply)
    })
    .await
    .map_err(|_| Failure::from(ErrorCode::Internal))?
    .map_err(|error| {
        eprintln!("windagent-runtime-host: quét máy ảo mồ côi lỗi: {error}");
        let code = match error {
            VmError::NotFound(_) => ErrorCode::NotFound,
            VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
            _ => ErrorCode::Internal,
        };
        Failure::from(code)
    })?;
    let settings = state.settings_snapshot();
    let shared_vm = crate::vm::session::VmSessionManager::default_vm_name(&settings);
    let shared_orphans = state
        .vm
        .agent_vm()
        .find_shared_orphans(&shared_vm, &live, &protected_for_shared, apply)
        .await
        .map_err(|error| {
            eprintln!(
                "windagent-runtime-host: quét thư mục phiên mồ côi trong AgentVm {shared_vm} lỗi: {error}"
            );
            Failure::from(ErrorCode::Internal)
        })?;
    let shared_freed: u64 = shared_orphans
        .iter()
        .filter(|orphan| orphan.cleaned)
        .map(|orphan| orphan.bytes)
        .sum();
    let freed_bytes: u64 = found
        .iter()
        .filter(|orphan| orphan.cleaned)
        .filter_map(|orphan| orphan.bytes)
        .sum::<u64>()
        .saturating_add(shared_freed);
    let mut orphans: Vec<VmOrphan> = found
        .into_iter()
        .map(|orphan| VmOrphan {
            kind: map_orphan_kind(orphan.kind),
            session_id: orphan.session_id.map(SessionId::from),
            pid: orphan.pid.map(|pid| SafeU64::saturating(u64::from(pid))),
            path: orphan.path.map(|path| path.to_string_lossy().into_owned()),
            bytes: orphan.bytes.map(SafeU64::saturating),
            reason: orphan.reason,
            cleaned: orphan.cleaned,
        })
        .collect();
    for orphan in shared_orphans {
        orphans.push(VmOrphan {
            kind: VmOrphanKind::SessionDir,
            session_id: Some(SessionId::from(orphan.session_id)),
            pid: None,
            path: Some(orphan.path),
            bytes: Some(SafeU64::saturating(orphan.bytes)),
            reason: "Thư mục phiên trong máy ảo dùng chung không còn phiên host".to_string(),
            cleaned: orphan.cleaned,
        });
    }
    Ok(VmOrphansResult {
        orphans,
        freed_bytes: SafeU64::saturating(freed_bytes),
    })
}

pub(crate) async fn gui_template(
    state: &Arc<Machines>,
    params: VmGuiTemplateParams,
) -> Result<VmGuiTemplateResult, Failure> {
    if crate::vm::session::VmSessionManager::shared_sessions_enabled(&state.settings_snapshot()) {
        let settings = state.settings_snapshot();
        let vm = windagent_vm_service::shared::AgentVmService::resolve_name(
            settings
                .agent_vm
                .as_ref()
                .and_then(|cfg| cfg.vm_name.as_deref()),
        );
        let info = state
            .vm
            .agent_vm()
            .shared_gui_template(&vm, params.build)
            .await;
        return Ok(gui_template_result(info));
    }
    let info = state.vm.gui_template(params.build).await;
    Ok(gui_template_result(info))
}

/// Chuyển trạng thái template GUI nội bộ sang kết quả giao thức.
pub(crate) fn gui_template_result(info: GuiTemplateInfo) -> VmGuiTemplateResult {
    let state = match info.state {
        GuiTemplateState::Missing => VmGuiTemplateState::Missing,
        GuiTemplateState::Building { .. } => VmGuiTemplateState::Building,
        GuiTemplateState::Ready => VmGuiTemplateState::Ready,
        GuiTemplateState::Failed { .. } => VmGuiTemplateState::Failed,
    };
    VmGuiTemplateResult {
        state,
        version: info.version,
        path: info.path,
        size_bytes: info.size_bytes.map(SafeU64::saturating),
        message: info.message,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ket_qua_gui_template_giu_version_path_size_khi_ready() {
        let value = gui_template_result(GuiTemplateInfo {
            state: GuiTemplateState::Ready,
            version: Some("gui-1+cua-driver-0.76.7".to_string()),
            path: Some("C:/data/templates/gui-1+cua-driver-0.76.7.ext4".to_string()),
            size_bytes: Some(1024),
            message: None,
        });
        let value = serde_json::to_value(value).expect("value");
        assert_eq!(value["state"], "ready");
        assert_eq!(value["version"], "gui-1+cua-driver-0.76.7");
        assert_eq!(value["size_bytes"], 1024);
        assert!(value["path"].is_string());

        let failed = gui_template_result(GuiTemplateInfo {
            state: GuiTemplateState::Failed {
                message: "lỗi tiếng Việt".to_string(),
            },
            version: None,
            path: None,
            size_bytes: None,
            message: Some("lỗi tiếng Việt".to_string()),
        });
        let failed = serde_json::to_value(failed).expect("value");
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["message"], "lỗi tiếng Việt");
    }
}
