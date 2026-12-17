//! G6 agent-vm · Vận hành máy ảo: `vm/orphans` (dọn máy ảo mồ côi) và
//! `vm/gui_template` (template scratch GUI).
//!
//! STUB của lead (hợp đồng cố định): giai đoạn P3 hiện thực `vm/orphans`,
//! giai đoạn P4 hiện thực `vm/gui_template`.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, RpcError, VM_GUI_TEMPLATE, VM_ORPHANS, VmGuiTemplateParams, VmGuiTemplateResult,
    VmGuiTemplateState, VmOrphansParams,
};

use super::{HostContext, parse, safe, to_value};
use crate::rpc::Router;
use crate::vm::{GuiTemplateInfo, GuiTemplateState};

pub(crate) fn register(router: &mut Router) {
    router.register_detailed(VM_ORPHANS, "vm", |ctx, params| {
        Box::pin(orphans(ctx, params))
    });
    router.register_detailed(VM_GUI_TEMPLATE, "vm", |ctx, params| {
        Box::pin(gui_template(ctx, params))
    });
}

fn not_implemented(method: &str) -> RpcError {
    RpcError {
        code: ErrorCode::Internal.rpc_code(),
        message: format!("{method} chưa được triển khai"),
        data: ErrorCode::Internal,
    }
}

async fn orphans(_ctx: std::sync::Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let _params: VmOrphansParams = parse(params).map_err(RpcError::from_code)?;
    Err(not_implemented(VM_ORPHANS))
}

async fn gui_template(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmGuiTemplateParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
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
