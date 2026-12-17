//! G6 D2 · Màn hình máy ảo trực tiếp: `vm/display_open`,
//! `vm/display_close`, `vm/display_status`.
//!
//! Relay WebSocket và listener reverse VNC nằm ở `crate::vm_display`.
//! `vm/display_open`/`vm/display_close` gọi `VmService::start_service`/
//! `stop_service` (định tuyến rảnh hoặc exec control, không giết exec đang
//! chạy) rồi mở/đóng relay; lỗi có thông điệp tiếng Việt được trả nguyên văn
//! qua `RpcError`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, RpcError, VM_DISPLAY_CLOSE, VM_DISPLAY_OPEN, VM_DISPLAY_STATUS,
    VmDisplayCloseParams, VmDisplayCloseResult, VmDisplayOpenParams, VmDisplayOpenResult,
    VmDisplayState, VmDisplayStatusParams, VmDisplayStatusResult,
};
use windagent_vm::VmManager;

use super::{HostContext, parse, require_session, to_value};
use crate::rpc::Router;
use crate::vm::VmOperationError;
use crate::vm_display::{
    DISPLAY_DEFAULT_HEIGHT, DISPLAY_DEFAULT_WIDTH, DISPLAY_SERVICE_NAME, display_guest_script,
};
use crate::vm_gui::GuiSessionState;

const DISPLAY_MIN_WIDTH: u64 = 320;
const DISPLAY_MAX_WIDTH: u64 = 7680;
const DISPLAY_MIN_HEIGHT: u64 = 240;
const DISPLAY_MAX_HEIGHT: u64 = 4320;

pub(crate) fn register(router: &mut Router) {
    router.register_detailed(VM_DISPLAY_OPEN, "vm", |ctx, params| {
        Box::pin(display_open(ctx, params))
    });
    router.register_detailed(VM_DISPLAY_CLOSE, "vm", |ctx, params| {
        Box::pin(display_close(ctx, params))
    });
    router.register_detailed(VM_DISPLAY_STATUS, "vm", |ctx, params| {
        Box::pin(display_status(ctx, params))
    });
}

fn manager(state: &crate::state::HostState) -> Arc<VmManager> {
    Arc::clone(state.vm.manager())
}

fn rpc_error(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.rpc_code(),
        message: message.into(),
        data: code,
    }
}

fn vm_operation_error(error: VmOperationError) -> RpcError {
    eprintln!(
        "windagent-runtime-host: thao tác màn hình VM lỗi ({}): {}",
        error.code.as_str(),
        error.message
    );
    rpc_error(error.code, error.message)
}

async fn display_open(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayOpenParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    if actor.session.vm_exec().is_none() {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Phiên này không chạy trong máy ảo nên không mở được màn hình.",
        ));
    }
    let sid = params.session_id.as_str().to_string();
    let display = state.vm.display();
    let Some(screen_port) = display.screen_port(&sid) else {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Phiên này không chạy trong máy ảo nên không mở được màn hình.",
        ));
    };
    let width = params
        .width
        .map(|value| value.get())
        .unwrap_or(u64::from(DISPLAY_DEFAULT_WIDTH));
    let height = params
        .height
        .map(|value| value.get())
        .unwrap_or(u64::from(DISPLAY_DEFAULT_HEIGHT));
    if !(DISPLAY_MIN_WIDTH..=DISPLAY_MAX_WIDTH).contains(&width)
        || !(DISPLAY_MIN_HEIGHT..=DISPLAY_MAX_HEIGHT).contains(&height)
    {
        return Err(RpcError::from_code(ErrorCode::InvalidParams));
    }
    let mgr = manager(state);
    let sid_record = sid.clone();
    let record_root = tokio::task::spawn_blocking(move || {
        mgr.record(&sid_record)
            .ok()
            .flatten()
            .map(|record| record.spec.root_workload)
    })
    .await
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
    let root_workload = record_root
        .or_else(|| display.root_workload(&sid))
        .unwrap_or(false);
    if !root_workload {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Màn hình máy ảo cần phiên chạy root trong guest (bật root_workload khi tạo phiên) để cài xvfb, openbox, x11vnc.",
        ));
    }
    // Phiên GUI đã dựng sẵn Xvfb `:1` + openbox: dùng chung màn hình X đó,
    // không cài gói/dựng Xvfb thứ hai. Nếu phiên GUI đang khởi động, chờ ngắn
    // để tránh dựng X cạnh tranh.
    let mut gui_session = state.vm.gui_session_state(&sid);
    if gui_session == GuiSessionState::Starting {
        gui_session = state
            .vm
            .wait_gui_session_ready(&sid, Duration::from_secs(5))
            .await;
    }
    let existing_x = gui_session == GuiSessionState::Ready;
    let script = display_guest_script(width as u32, height as u32, screen_port, existing_x);
    state
        .vm
        .start_service(&sid, DISPLAY_SERVICE_NAME, &script)
        .await
        .map_err(vm_operation_error)?;
    let opened = display
        .open(&sid)
        .await
        .map_err(|message| rpc_error(ErrorCode::Internal, message))?;
    to_value(VmDisplayOpenResult {
        session_id: params.session_id,
        ws_url: opened.ws_url,
        state: if opened.guest_connected {
            VmDisplayState::Connected
        } else {
            VmDisplayState::Starting
        },
    })
    .map_err(RpcError::from_code)
}

async fn display_close(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayCloseParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let sid = params.session_id.as_str().to_string();
    state.vm.display().close(&sid).await;
    if let Err(error) = state.vm.stop_service(&sid, DISPLAY_SERVICE_NAME).await {
        eprintln!(
            "windagent-runtime-host: dừng dịch vụ màn hình VM lỗi ({}): {}",
            error.code.as_str(),
            error.message
        );
    }
    to_value(VmDisplayCloseResult {
        session_id: params.session_id,
    })
    .map_err(RpcError::from_code)
}

async fn display_status(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayStatusParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let status = state.vm.display().status(params.session_id.as_str());
    to_value(VmDisplayStatusResult {
        session_id: params.session_id,
        guest_connected: status.guest_connected,
        viewer_connected: status.viewer_connected,
    })
    .map_err(RpcError::from_code)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loi_guest_service_di_ra_thanh_rpc_message_tieng_viet() {
        let error = vm_operation_error(VmOperationError::from_vm(
            windagent_vm::VmError::unavailable(
                "máy ảo chưa hỗ trợ chạy dịch vụ nền (guest service)",
            ),
        ));
        assert_eq!(error.data, ErrorCode::Internal);
        assert_eq!(
            error.message,
            "máy ảo không khả dụng: máy ảo chưa hỗ trợ chạy dịch vụ nền (guest service)"
        );
    }
}
