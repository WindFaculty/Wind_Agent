//! G6 agent-vm · Vận hành máy ảo: `vm/orphans` (dọn máy ảo mồ côi) và
//! `vm/gui_template` (template scratch GUI).
//!
//! STUB của lead (hợp đồng cố định): giai đoạn P3 hiện thực `vm/orphans`,
//! giai đoạn P4 hiện thực `vm/gui_template`.

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, RpcError, VM_GUI_TEMPLATE, VM_ORPHANS, VmGuiTemplateParams, VmOrphansParams,
};

use super::{HostContext, parse};
use crate::rpc::Router;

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

async fn gui_template(_ctx: std::sync::Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let _params: VmGuiTemplateParams = parse(params).map_err(RpcError::from_code)?;
    Err(not_implemented(VM_GUI_TEMPLATE))
}
