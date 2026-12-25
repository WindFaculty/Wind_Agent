//! Màn hình máy ảo trực tiếp: mở, đóng, trạng thái, vé xem và người điều khiển.
//!
//! Mở và đóng gọi `start_service_with_env`/`stop_service` (định tuyến rảnh hoặc
//! exec control, không giết exec đang chạy) rồi mở/đóng relay; thao tác theo
//! phiên được tuần tự hóa bằng khóa của `DisplayHub`.

use std::sync::Arc;
use std::time::Duration;

use windagent_guestd_proto::SHARE_BINARY_REL;
use windagent_types::{ErrorCode, Failure, SessionId};
use windagent_vm::VmNetworkPreset;
use windagent_vm_api::{
    SharedScreen, VmDisplayLeaseHolder, VmDisplayOpenParams, VmDisplayOpenResult, VmDisplayState,
    VmDisplayStatusResult,
};

use crate::display::{
    DISPLAY_DEFAULT_HEIGHT, DISPLAY_DEFAULT_WIDTH, DISPLAY_SERVICE_NAME, DisplayHub,
    display_guest_script, display_guest_script_shared, display_needs_reopen,
};
use crate::gui::GuiSessionState;
use crate::service::{VmOperationError, VmService};

const DISPLAY_MIN_WIDTH: u64 = 320;
const DISPLAY_MAX_WIDTH: u64 = 7680;
const DISPLAY_MIN_HEIGHT: u64 = 240;
const DISPLAY_MAX_HEIGHT: u64 = 4320;
const DISPLAY_TOKEN_ENV: &str = "WINDAGENT_DISPLAY_TOKEN";
const DISPLAY_REQUIRES_DEFAULT_NETWORK: &str = "Không mở được màn hình máy ảo: preset mạng hiện tại không phải Default nên guest không nối ngược về cổng màn hình được. Hãy đổi sang preset Default (Internet mở, chặn LAN).";
const DISPLAY_GUESTD_MISSING: &str = "Không mở được màn hình máy ảo: thiếu binary windagent-guestd trong thư mục chia sẻ (/work/.windagent/bin/windagent-guestd). Hãy dùng phiên có root và preset Default để host chép binary trước.";

fn rpc_error(code: ErrorCode, message: impl Into<String>) -> Failure {
    Failure::new(code, message.into())
}

fn vm_operation_error(error: VmOperationError) -> Failure {
    eprintln!(
        "windagent-runtime-host: thao tác màn hình VM lỗi ({}): {}",
        error.code.as_str(),
        error.message
    );
    rpc_error(error.code, error.message)
}

/// Màn hình chỉ hoạt động với preset Default (chỉ preset này mở cổng
/// `screen_port` cho guest nối ngược); preset khác trả lỗi rõ thay vì
/// start dịch vụ rồi chờ vô ích.
fn display_network_error(preset: VmNetworkPreset) -> Option<&'static str> {
    (preset != VmNetworkPreset::Default).then_some(DISPLAY_REQUIRES_DEFAULT_NETWORK)
}

pub async fn display_open(
    state: &VmService,
    params: VmDisplayOpenParams,
    shared: Option<SharedScreen>,
) -> Result<VmDisplayOpenResult, Failure> {
    let sid = params.session_id.as_str().to_string();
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
        return Err(Failure::from(ErrorCode::InvalidParams));
    }
    if let Some(shared) = shared {
        return display_open_shared(state, params, width as u32, height as u32, shared).await;
    }
    let display = state.display();
    let Some(screen_port) = display.screen_port(&sid) else {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Phiên này không chạy trong máy ảo nên không mở được màn hình.",
        ));
    };
    let mgr = Arc::clone(state.manager());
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
    .map_err(|_| Failure::from(ErrorCode::Internal))?;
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
    let mut gui_session = state.gui_session_state(&sid);
    if gui_session == GuiSessionState::Starting {
        gui_session = state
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
            .start_service_with_env(&sid, DISPLAY_SERVICE_NAME, &script, &env)
            .await
        {
            let _ = state.stop_service(&sid, DISPLAY_SERVICE_NAME).await;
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
        holder,
    };
    Ok(result)
}

async fn display_open_shared(
    state: &VmService,
    params: VmDisplayOpenParams,
    width: u32,
    height: u32,
    shared: SharedScreen,
) -> Result<VmDisplayOpenResult, Failure> {
    let sid = params.session_id.as_str().to_string();
    let vm_name = shared.vm;
    let agent_vm = state.agent_vm();
    let display = agent_vm.display();
    if display.screen_port(&sid).is_none() {
        display
            .bind_session(&sid, None, true)
            .await
            .map_err(|error| {
                rpc_error(
                    ErrorCode::Internal,
                    format!("Không cấp được cổng màn hình cho phiên: {error}"),
                )
            })?;
    }
    let inlet_port = agent_vm.screen_inlet_port(&vm_name).ok_or_else(|| {
        rpc_error(
            ErrorCode::InvalidParams,
            "Máy ảo dùng chung chưa có cổng nhận màn hình; hãy khởi động lại máy ảo dùng chung",
        )
    })?;
    let display_number = agent_vm
        .ensure_display(&vm_name, &sid)
        .map_err(|message| rpc_error(ErrorCode::Internal, message))?;
    let mut gui_session = agent_vm.gui_session_state(&sid);
    if shared.gui && gui_session == GuiSessionState::Starting {
        gui_session = agent_vm
            .wait_gui_session_ready(&sid, Duration::from_secs(300))
            .await;
    }
    let existing_x = gui_session == GuiSessionState::Ready;
    let vnc_port = 5900u32.saturating_add(display_number);
    if vnc_port > u32::from(u16::MAX) {
        return Err(rpc_error(
            ErrorCode::Internal,
            "Số hiển thị X vượt giới hạn cổng VNC".to_string(),
        ));
    }
    let script = display_guest_script_shared(
        width,
        height,
        &format!(":{display_number}"),
        vnc_port as u16,
        inlet_port,
        &sid,
        existing_x,
    );
    let _ops = display.lock_ops(&sid).await;
    let mut was_open = display.is_open(&sid);
    let guest_connected = display.status(&sid).guest_connected;
    if was_open && !guest_connected {
        let service_running = agent_vm
            .service_running(&vm_name, &sid, DISPLAY_SERVICE_NAME)
            .await
            .map_err(|message| rpc_error(ErrorCode::Internal, message))?;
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
        let _ = agent_vm
            .stop_service(&vm_name, &sid, DISPLAY_SERVICE_NAME)
            .await;
        let env = [(DISPLAY_TOKEN_ENV.to_string(), opened.guest_token.clone())];
        if let Err(error) = agent_vm
            .start_service_with_env(&vm_name, &sid, DISPLAY_SERVICE_NAME, &script, &env)
            .await
        {
            let _ = agent_vm
                .stop_service(&vm_name, &sid, DISPLAY_SERVICE_NAME)
                .await;
            display.close_locked(&sid).await;
            return Err(rpc_error(ErrorCode::Internal, error));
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
        holder,
    };
    Ok(result)
}

/// Why no screen of this shared machine can be opened now, if so.
pub async fn check_shared(state: &VmService, vm_name: &str) -> Result<(), Failure> {
    let agent_vm = state.agent_vm();
    let status = agent_vm.status(vm_name).await.map_err(|message| {
        rpc_error(
            ErrorCode::Internal,
            format!("Không đọc được máy ảo dùng chung: {message}"),
        )
    })?;
    if status.state != windagent_vm::VmState::Running {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Máy ảo dùng chung chưa chạy nên chưa mở được màn hình.",
        ));
    }
    if !agent_vm.guestd_connected(vm_name) {
        return Err(rpc_error(
            ErrorCode::Internal,
            format!("Daemon guest của máy ảo dùng chung {vm_name} chưa kết nối"),
        ));
    }
    Ok(())
}

/// Screens of sessions in a shared machine have a hub of their own.
fn hub<'a>(state: &'a VmService, shared: Option<&str>) -> &'a DisplayHub {
    match shared {
        Some(_) => state.agent_vm().display(),
        None => state.display(),
    }
}

pub async fn display_close(state: &VmService, session: &SessionId, shared: Option<&str>) {
    let sid = session.as_str();
    let display = hub(state, shared);
    let _ops = display.lock_ops(sid).await;
    display.close_locked(sid).await;
    let stopped = match shared {
        Some(vm) => {
            let agent_vm = state.agent_vm();
            agent_vm.stop_service(vm, sid, DISPLAY_SERVICE_NAME).await
        }
        None => state
            .stop_service(sid, DISPLAY_SERVICE_NAME)
            .await
            .map_err(|error| error.message),
    };
    if let Err(error) = stopped {
        eprintln!("windagent-runtime-host: dừng dịch vụ màn hình phiên {sid} lỗi: {error}");
    }
}

/// Closes every open display relay across own and shared machines, resets
/// input leases to `Agent`, and best-effort stops guest display services.
pub async fn close_all_displays(state: &VmService) {
    const STOP_TIMEOUT: Duration = Duration::from_secs(5);
    let own = state.display().active_sessions();
    let shared = state.agent_vm().display().active_sessions();
    if own.is_empty() && shared.is_empty() {
        return;
    }
    let own_tasks = own.into_iter().map(|sid| async move {
        let display = state.display();
        let _ops = display.lock_ops(&sid).await;
        display.close_locked(&sid).await;
        let _ = tokio::time::timeout(STOP_TIMEOUT, state.stop_service(&sid, DISPLAY_SERVICE_NAME))
            .await;
    });
    let shared_tasks = shared.into_iter().map(|sid| async move {
        let agent_vm = state.agent_vm();
        let display = agent_vm.display();
        let _ops = display.lock_ops(&sid).await;
        display.close_locked(&sid).await;
        if let Some(vm) = agent_vm.display_vm_for_session(&sid) {
            let _ = tokio::time::timeout(
                STOP_TIMEOUT,
                agent_vm.stop_service(&vm, &sid, DISPLAY_SERVICE_NAME),
            )
            .await;
        }
    });
    futures_util::future::join(
        futures_util::future::join_all(own_tasks),
        futures_util::future::join_all(shared_tasks),
    )
    .await;
}

pub fn display_status(
    state: &VmService,
    session: SessionId,
    shared: Option<&str>,
) -> VmDisplayStatusResult {
    let display = hub(state, shared);
    let status = display.status(session.as_str());
    VmDisplayStatusResult {
        guest_connected: status.guest_connected,
        viewer_connected: status.viewer_connected,
        holder: display.lease(session.as_str()),
        session_id: session,
    }
}

pub async fn display_ticket(
    state: &VmService,
    session: &SessionId,
    shared: Option<&str>,
) -> Result<String, Failure> {
    let ticket = hub(state, shared).ticket(session.as_str()).await;
    ticket.map_err(|message| rpc_error(ErrorCode::InvalidParams, message))
}

pub async fn set_holder(
    state: &VmService,
    session: &SessionId,
    shared: Option<&str>,
    holder: VmDisplayLeaseHolder,
) -> Result<VmDisplayLeaseHolder, Failure> {
    let display = hub(state, shared);
    let _ops = display.lock_ops(session.as_str()).await;
    display
        .set_lease_locked(session.as_str(), holder)
        .map_err(|message| rpc_error(ErrorCode::InvalidParams, message))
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
        assert_eq!(error.code, ErrorCode::Internal);
        assert_eq!(
            &*error.message,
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

    #[tokio::test]
    async fn close_all_displays_closes_open_relays_and_resets_human_leases() {
        let tmp = tempfile::tempdir().expect("tmp");
        let service = VmService::new(windagent_vm::VmRoot::new(tmp.path().join("vm-root")));
        // Empty service: cheap no-op.
        close_all_displays(&service).await;

        service
            .display()
            .bind_session("own-1", None, true)
            .await
            .expect("bind own");
        service.display().open("own-1").await.expect("open own");
        service
            .display()
            .set_lease("own-1", VmDisplayLeaseHolder::Human)
            .await
            .expect("lease own");

        service
            .agent_vm()
            .display()
            .bind_session("shared-1", None, true)
            .await
            .expect("bind shared");
        service
            .agent_vm()
            .display()
            .open("shared-1")
            .await
            .expect("open shared");
        service
            .agent_vm()
            .display()
            .set_lease("shared-1", VmDisplayLeaseHolder::Human)
            .await
            .expect("lease shared");

        close_all_displays(&service).await;

        assert!(!service.display().is_open("own-1"));
        assert_eq!(
            service.display().lease("own-1"),
            VmDisplayLeaseHolder::Agent
        );
        assert!(!service.agent_vm().display().is_open("shared-1"));
        assert_eq!(
            service.agent_vm().display().lease("shared-1"),
            VmDisplayLeaseHolder::Agent
        );
    }
}
