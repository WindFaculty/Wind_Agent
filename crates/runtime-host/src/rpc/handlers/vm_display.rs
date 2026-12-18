//! G6 D2 + P7 · Màn hình máy ảo trực tiếp: `vm/display_open`,
//! `vm/display_close`, `vm/display_status`, `vm/display_ticket`,
//! `vm/display_lease`.
//!
//! Relay WebSocket và listener reverse VNC nằm ở `crate::vm_display`.
//! `vm/display_open`/`vm/display_close` gọi `VmService::start_service_with_env`/
//! `stop_service` (định tuyến rảnh hoặc exec control, không giết exec đang
//! chạy) rồi mở/đóng relay; thao tác theo phiên được tuần tự hóa bằng khóa của
//! `DisplayHub`. Lỗi có thông điệp tiếng Việt được trả nguyên văn qua `RpcError`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use windagent_guestd_proto::SHARE_BINARY_REL;
use windagent_protocol::v3::{
    ErrorCode, RpcError, VM_DISPLAY_CLOSE, VM_DISPLAY_LEASE, VM_DISPLAY_OPEN, VM_DISPLAY_STATUS,
    VM_DISPLAY_TICKET, VmDisplayCloseParams, VmDisplayCloseResult, VmDisplayLeaseHolder,
    VmDisplayLeaseParams, VmDisplayLeaseResult, VmDisplayOpenParams, VmDisplayOpenResult,
    VmDisplayState, VmDisplayStatusParams, VmDisplayStatusResult, VmDisplayTicketParams,
    VmDisplayTicketResult,
};
use windagent_vm::{VmManager, VmNetworkPreset};

use super::{HostContext, parse, require_session, to_value};
use crate::rpc::Router;
use crate::vm::VmOperationError;
use crate::vm_display::{
    DISPLAY_DEFAULT_HEIGHT, DISPLAY_DEFAULT_WIDTH, DISPLAY_SERVICE_NAME, DisplayLeaseHolder,
    HUMAN_CONTROLS_REASON, display_guest_script, display_needs_reopen,
};
use crate::vm_gui::GuiSessionState;

const DISPLAY_MIN_WIDTH: u64 = 320;
const DISPLAY_MAX_WIDTH: u64 = 7680;
const DISPLAY_MIN_HEIGHT: u64 = 240;
const DISPLAY_MAX_HEIGHT: u64 = 4320;
const DISPLAY_TOKEN_ENV: &str = "WINDAGENT_DISPLAY_TOKEN";
const DISPLAY_REQUIRES_DEFAULT_NETWORK: &str = "Không mở được màn hình máy ảo: preset mạng hiện tại không phải Default nên guest không nối ngược về cổng màn hình được. Hãy đổi sang preset Default (Internet mở, chặn LAN).";
const DISPLAY_GUESTD_MISSING: &str = "Không mở được màn hình máy ảo: thiếu binary windagent-guestd trong thư mục chia sẻ (/work/.windagent/bin/windagent-guestd). Hãy dùng phiên có root và preset Default để host chép binary trước.";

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
    router.register_detailed(VM_DISPLAY_TICKET, "vm", |ctx, params| {
        Box::pin(display_ticket(ctx, params))
    });
    router.register_detailed(VM_DISPLAY_LEASE, "vm", |ctx, params| {
        Box::pin(display_lease(ctx, params))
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

fn map_holder(holder: DisplayLeaseHolder) -> VmDisplayLeaseHolder {
    match holder {
        DisplayLeaseHolder::Agent => VmDisplayLeaseHolder::Agent,
        DisplayLeaseHolder::Human => VmDisplayLeaseHolder::Human,
    }
}

fn unmap_holder(holder: VmDisplayLeaseHolder) -> DisplayLeaseHolder {
    match holder {
        VmDisplayLeaseHolder::Agent => DisplayLeaseHolder::Agent,
        VmDisplayLeaseHolder::Human => DisplayLeaseHolder::Human,
    }
}

/// Màn hình chỉ hoạt động với preset Default (chỉ preset này mở cổng
/// `screen_port` cho guest nối ngược); preset khác trả lỗi rõ thay vì
/// start dịch vụ rồi chờ vô ích.
fn display_network_error(preset: VmNetworkPreset) -> Option<&'static str> {
    (preset != VmNetworkPreset::Default).then_some(DISPLAY_REQUIRES_DEFAULT_NETWORK)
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
    let (record, guestd_present) = tokio::task::spawn_blocking(move || {
        let record = mgr.record(&sid_record).ok().flatten();
        let guestd_present = mgr
            .paths(&sid_record)
            .map(|paths| paths.work_dir().join(SHARE_BINARY_REL).is_file())
            .unwrap_or(false);
        (record, guestd_present)
    })
    .await
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
    let root_workload = record
        .as_ref()
        .map(|record| record.spec.root_workload)
        .or_else(|| display.root_workload(&sid))
        .unwrap_or(false);
    if !root_workload {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Màn hình máy ảo cần phiên chạy root trong guest (bật root_workload khi tạo phiên) để cài xvfb, openbox, x11vnc.",
        ));
    }
    let preset = record
        .as_ref()
        .map(|record| record.spec.network)
        .or_else(|| display.network(&sid))
        .unwrap_or(VmNetworkPreset::Default);
    if let Some(message) = display_network_error(preset) {
        return Err(rpc_error(ErrorCode::InvalidParams, message));
    }
    if !guestd_present {
        return Err(rpc_error(ErrorCode::InvalidParams, DISPLAY_GUESTD_MISSING));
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
    // Tuần tự hóa toàn bộ open/close/lease/ticket theo phiên: khóa giữ từ lúc
    // mở relay tới khi start dịch vụ xong để close không chen giữa.
    let _ops = display.lock_ops(&sid).await;
    let mut was_open = display.is_open(&sid);
    let guest_connected = display.status(&sid).guest_connected;
    if was_open && !guest_connected {
        // Relay cũ còn mở nhưng guest chưa nối: nếu dịch vụ màn hình đã chết
        // thì đóng relay để mở lại từ đầu với token guest mới và start lại.
        let service_running = state
            .vm
            .service_running(&sid, DISPLAY_SERVICE_NAME)
            .await
            .map_err(vm_operation_error)?;
        if display_needs_reopen(was_open, guest_connected, service_running) {
            display.close_locked(&sid).await;
            was_open = false;
        }
    }
    let opened = display
        .open_locked(&sid)
        .await
        .map_err(|message| rpc_error(ErrorCode::Internal, message))?;
    if !was_open {
        let env = [(DISPLAY_TOKEN_ENV.to_string(), opened.guest_token.clone())];
        if let Err(error) = state
            .vm
            .start_service_with_env(&sid, DISPLAY_SERVICE_NAME, &script, &env)
            .await
        {
            let _ = state.vm.stop_service(&sid, DISPLAY_SERVICE_NAME).await;
            display.close_locked(&sid).await;
            return Err(vm_operation_error(error));
        }
    }
    let holder = display.lease(&sid);
    let result = VmDisplayOpenResult {
        session_id: params.session_id,
        ws_url: opened.ws_url,
        state: if opened.guest_connected {
            VmDisplayState::Connected
        } else {
            VmDisplayState::Starting
        },
        holder: map_holder(holder),
    };
    match to_value(result) {
        Ok(value) => Ok(value),
        Err(code) => {
            if !was_open {
                let _ = state.vm.stop_service(&sid, DISPLAY_SERVICE_NAME).await;
                display.close_locked(&sid).await;
            }
            Err(RpcError::from_code(code))
        }
    }
}

async fn display_close(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayCloseParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let sid = params.session_id.as_str().to_string();
    let display = state.vm.display();
    let _ops = display.lock_ops(&sid).await;
    display.close_locked(&sid).await;
    actor.session.set_gui_input_blocked(None);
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
    let display = state.vm.display();
    let status = display.status(params.session_id.as_str());
    to_value(VmDisplayStatusResult {
        session_id: params.session_id.clone(),
        guest_connected: status.guest_connected,
        viewer_connected: status.viewer_connected,
        holder: map_holder(display.lease(params.session_id.as_str())),
    })
    .map_err(RpcError::from_code)
}

async fn display_ticket(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayTicketParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let ws_url = state
        .vm
        .display()
        .ticket(params.session_id.as_str())
        .await
        .map_err(|message| rpc_error(ErrorCode::InvalidParams, message))?;
    to_value(VmDisplayTicketResult { ws_url }).map_err(RpcError::from_code)
}

async fn display_lease(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayLeaseParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let requested = unmap_holder(params.holder);
    let display = state.vm.display();
    let _ops = display.lock_ops(params.session_id.as_str()).await;
    let updated = display
        .set_lease_locked(params.session_id.as_str(), requested)
        .map_err(|message| rpc_error(ErrorCode::InvalidParams, message))?;
    actor.session.set_gui_input_blocked(
        (updated == DisplayLeaseHolder::Human).then(|| HUMAN_CONTROLS_REASON.to_string()),
    );
    to_value(VmDisplayLeaseResult {
        session_id: params.session_id,
        holder: map_holder(updated),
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

    #[test]
    fn preset_khong_phai_default_bao_loi_ro_con_default_thi_khong() {
        assert!(display_network_error(VmNetworkPreset::Default).is_none());
        let offline = display_network_error(VmNetworkPreset::Offline).expect("offline");
        assert!(
            offline.contains("preset") && offline.contains("Default"),
            "{offline}"
        );
        let proxy = display_network_error(VmNetworkPreset::ProxyOnly).expect("proxy");
        assert!(proxy.contains("Default"), "{proxy}");
    }
}
