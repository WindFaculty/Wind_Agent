//! G6 agent-vm · Vận hành máy ảo: `vm/orphans` (dọn máy ảo mồ côi) và
//! `vm/gui_template` (template scratch GUI).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, RpcError, SessionId, VM_GUI_TEMPLATE, VM_ORPHANS, VmGuiTemplateParams,
    VmGuiTemplateResult, VmGuiTemplateState, VmOrphan, VmOrphanKind, VmOrphansParams,
    VmOrphansResult,
};
use windagent_vm::{OrphanKind, VmError};

use super::{HostContext, parse, safe, to_value};
use crate::rpc::Router;
use windagent_vm_service::service::{GuiTemplateInfo, GuiTemplateState};

pub(crate) fn register(router: &mut Router) {
    router.register_detailed(VM_ORPHANS, "vm", |ctx, params| {
        Box::pin(orphans(ctx, params))
    });
    router.register_detailed(VM_GUI_TEMPLATE, "vm", |ctx, params| {
        Box::pin(gui_template(ctx, params))
    });
}

fn map_orphan_kind(kind: OrphanKind) -> VmOrphanKind {
    match kind {
        OrphanKind::Process => VmOrphanKind::Process,
        OrphanKind::SessionDir => VmOrphanKind::SessionDir,
        OrphanKind::TempDir => VmOrphanKind::TempDir,
    }
}

async fn orphans(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmOrphansParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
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
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))?
    .map_err(|error| {
        eprintln!("windagent-runtime-host: quét máy ảo mồ côi lỗi: {error}");
        let code = match error {
            VmError::NotFound(_) => ErrorCode::NotFound,
            VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
            _ => ErrorCode::Internal,
        };
        RpcError::from_code(code)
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
            RpcError::from_code(ErrorCode::Internal)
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
            pid: orphan.pid.map(|pid| safe(u64::from(pid))),
            path: orphan.path.map(|path| path.to_string_lossy().into_owned()),
            bytes: orphan.bytes.map(safe),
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
            bytes: Some(safe(orphan.bytes)),
            reason: "Thư mục phiên trong máy ảo dùng chung không còn phiên host".to_string(),
            cleaned: orphan.cleaned,
        });
    }
    to_value(VmOrphansResult {
        orphans,
        freed_bytes: safe(freed_bytes),
    })
    .map_err(RpcError::from_code)
}

async fn gui_template(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmGuiTemplateParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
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
        return gui_template_result(info).map_err(RpcError::from_code);
    }
    let info = state.vm.gui_template(params.build).await;
    gui_template_result(info).map_err(RpcError::from_code)
}

/// Chuyển trạng thái template GUI nội bộ sang kết quả giao thức.
pub(crate) fn gui_template_result(info: GuiTemplateInfo) -> Result<Value, ErrorCode> {
    let state = match info.state {
        GuiTemplateState::Missing => VmGuiTemplateState::Missing,
        GuiTemplateState::Building { .. } => VmGuiTemplateState::Building,
        GuiTemplateState::Ready => VmGuiTemplateState::Ready,
        GuiTemplateState::Failed { .. } => VmGuiTemplateState::Failed,
    };
    to_value(VmGuiTemplateResult {
        state,
        version: info.version,
        path: info.path,
        size_bytes: info.size_bytes.map(safe),
        message: info.message,
    })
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
        })
        .expect("value");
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
        })
        .expect("value");
        assert_eq!(failed["state"], "failed");
        assert_eq!(failed["message"], "lỗi tiếng Việt");
    }
}
