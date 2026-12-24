//! G6 D2 + P7 · Màn hình máy ảo trực tiếp: `vm/display_open`,
//! `vm/display_close`, `vm/display_status`, `vm/display_ticket`,
//! `vm/display_lease`.
//!
//! Relay WebSocket và listener reverse VNC nằm ở `windagent_vm_service::display`.
//! `vm/display_open`/`vm/display_close` gọi `VmService::start_service_with_env`/
//! `stop_service` (định tuyến rảnh hoặc exec control, không giết exec đang
//! chạy) rồi mở/đóng relay; thao tác theo phiên được tuần tự hóa bằng khóa của
//! `DisplayHub`. Lỗi có thông điệp tiếng Việt được trả nguyên văn qua `RpcError`.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use windagent_guestd_proto::SHARE_BINARY_REL;
use windagent_protocol::v3::RpcCode;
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
use crate::sessions::SessionActor;
use crate::vm::session::VmSessionProxy;
use windagent_vm_service::display::{
    DISPLAY_DEFAULT_HEIGHT, DISPLAY_DEFAULT_WIDTH, DISPLAY_SERVICE_NAME, DisplayLeaseHolder,
    HUMAN_CONTROLS_REASON, display_guest_script, display_guest_script_shared, display_needs_reopen,
};
use windagent_vm_service::gui::GuiSessionState;
use windagent_vm_service::service::VmOperationError;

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

fn manager(state: &crate::vm::Machines) -> Arc<VmManager> {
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

struct SharedDisplayTarget {
    vm_name: String,
    gui_enabled: bool,
    proxy: Option<Arc<VmSessionProxy>>,
}

async fn shared_display_target(
    state: &crate::vm::Machines,
    actor: &SessionActor,
) -> Option<SharedDisplayTarget> {
    let session_id = actor.session.id();
    if let Some(proxy) = state.vm_sessions.get(session_id).await {
        return Some(SharedDisplayTarget {
            vm_name: proxy.vm_name().to_string(),
            gui_enabled: proxy.gui_enabled(),
            proxy: Some(proxy),
        });
    }
    let meta = crate::vm::session::read_proxy_metadata(actor.session.log_path())
        .ok()
        .flatten()?;
    Some(SharedDisplayTarget {
        vm_name: meta.vm_name,
        gui_enabled: meta.gui_enabled,
        proxy: None,
    })
}

async fn display_open(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmDisplayOpenParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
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
        return Err(RpcError::from_code(ErrorCode::InvalidParams));
    }
    if let Some(shared) = shared_display_target(state, &actor).await {
        return display_open_shared(state, &actor, params, width as u32, height as u32, shared)
            .await;
    }
    if actor.session.vm_exec().is_none() {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Phiên này không chạy trong máy ảo nên không mở được màn hình.",
        ));
    }
    let display = state.vm.display();
    let Some(screen_port) = display.screen_port(&sid) else {
        return Err(rpc_error(
            ErrorCode::InvalidParams,
            "Phiên này không chạy trong máy ảo nên không mở được màn hình.",
        ));
    };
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

async fn display_open_shared(
    state: &crate::vm::Machines,
    actor: &Arc<SessionActor>,
    params: VmDisplayOpenParams,
    width: u32,
    height: u32,
    shared: SharedDisplayTarget,
) -> Result<Value, RpcError> {
    let sid = params.session_id.as_str().to_string();
    let vm_name = shared.vm_name;
    let agent_vm = state.vm.agent_vm();
    let status = agent_vm.status(&vm_name).await.map_err(|message| {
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
    if !agent_vm.guestd_connected(&vm_name) {
        return Err(rpc_error(
            ErrorCode::Internal,
            format!("Daemon guest của máy ảo dùng chung {vm_name} chưa kết nối"),
        ));
    }
    if shared.gui_enabled {
        // Máy vừa bật lại: nối lại phiên thì màn hình của nó mới được dựng.
        state
            .vm_sessions
            .connected(state, actor)
            .await
            .map_err(|message| rpc_error(ErrorCode::Internal, message))?;
    }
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
    if shared.gui_enabled && gui_session == GuiSessionState::Starting {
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
        holder: map_holder(holder),
    };
    match to_value(result) {
        Ok(value) => Ok(value),
        Err(code) => {
            if !was_open {
                let _ = agent_vm
                    .stop_service(&vm_name, &sid, DISPLAY_SERVICE_NAME)
                    .await;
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
    if let Some(shared) = shared_display_target(state, &actor).await {
        let display = state.vm.agent_vm().display();
        let _ops = display.lock_ops(&sid).await;
        display.close_locked(&sid).await;
        actor.session.set_gui_input_blocked(None);
        if let Some(proxy) = shared.proxy {
            let _ = proxy.set_gui_lease(DisplayLeaseHolder::Agent).await;
        }
        if let Err(error) = state
            .vm
            .agent_vm()
            .stop_service(&shared.vm_name, &sid, DISPLAY_SERVICE_NAME)
            .await
        {
            eprintln!("windagent-runtime-host: dừng dịch vụ màn hình phiên {sid} lỗi: {error}");
        }
        return to_value(VmDisplayCloseResult {
            session_id: params.session_id,
        })
        .map_err(RpcError::from_code);
    }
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
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    if let Some(_shared) = shared_display_target(state, &actor).await {
        let display = state.vm.agent_vm().display();
        let status = display.status(params.session_id.as_str());
        return to_value(VmDisplayStatusResult {
            session_id: params.session_id.clone(),
            guest_connected: status.guest_connected,
            viewer_connected: status.viewer_connected,
            holder: map_holder(display.lease(params.session_id.as_str())),
        })
        .map_err(RpcError::from_code);
    }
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
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let ws_url = if shared_display_target(state, &actor).await.is_some() {
        state
            .vm
            .agent_vm()
            .display()
            .ticket(params.session_id.as_str())
            .await
    } else {
        state.vm.display().ticket(params.session_id.as_str()).await
    }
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
    let shared = shared_display_target(state, &actor).await;
    let updated = if let Some(shared) = &shared {
        let display = state.vm.agent_vm().display();
        let _ops = display.lock_ops(params.session_id.as_str()).await;
        let _ = shared;
        display
            .set_lease_locked(params.session_id.as_str(), requested)
            .map_err(|message| rpc_error(ErrorCode::InvalidParams, message))?
    } else {
        let display = state.vm.display();
        let _ops = display.lock_ops(params.session_id.as_str()).await;
        display
            .set_lease_locked(params.session_id.as_str(), requested)
            .map_err(|message| rpc_error(ErrorCode::InvalidParams, message))?
    };
    actor.session.set_gui_input_blocked(
        (updated == DisplayLeaseHolder::Human).then(|| HUMAN_CONTROLS_REASON.to_string()),
    );
    if let Some(proxy) = shared.and_then(|shared| shared.proxy) {
        proxy.set_gui_lease(updated).await.map_err(|error| {
            eprintln!(
                "windagent-runtime-host: báo lease GUI cho phiên {} lỗi: {error}",
                params.session_id.as_str()
            );
            rpc_error(ErrorCode::Internal, error)
        })?;
    }
    to_value(VmDisplayLeaseResult {
        session_id: params.session_id,
        holder: map_holder(updated),
    })
    .map_err(RpcError::from_code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::memory::HostPaths;
    use crate::sessions::WorkspaceActor;
    use crate::state::HostState;

    async fn test_host_and_actor() -> (std::path::PathBuf, Arc<HostState>, Arc<SessionActor>) {
        let dir = std::env::temp_dir().join(format!(
            "wa-vm-display-route-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        let ws_dir = dir.join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("workspace dir");
        let profile_dir = dir.join("profile");
        let paths =
            HostPaths::from_root(windagent_types::Profile::Dev, &profile_dir).expect("paths");
        let state = HostState::new(paths).expect("HostState");
        let workspace = state.registry.open(&ws_dir).expect("open workspace");
        let ws_actor = WorkspaceActor::open(
            Arc::clone(&state),
            workspace,
            windagent_protocol::v3::StorageMode::AppData,
        )
        .await
        .expect("WorkspaceActor");
        let actor = SessionActor::create(
            Arc::clone(&state),
            Arc::clone(&ws_actor),
            windagent_protocol::v3::ModelRef {
                provider_id: windagent_protocol::v3::ProviderId::from("mock"),
                model_id: windagent_protocol::v3::ModelId::from("mock-model"),
            },
            Some("Route test".to_string()),
            None,
        )
        .await
        .expect("SessionActor");
        (dir, state, actor)
    }

    #[tokio::test]
    async fn dinh_tuyen_man_hinh_theo_loai_phien_shared_va_legacy() {
        let (dir, state, actor) = test_host_and_actor().await;
        let sid = actor.session.id().clone();
        assert!(
            shared_display_target(&state, &actor).await.is_none(),
            "phiên không có metadata proxy là phiên cũ (dùng VmService::display)"
        );
        let meta = crate::vm::session::VmProxyMetadata {
            version: 1,
            session_id: sid.as_str().to_string(),
            vm_name: "default".to_string(),
            workspace_root: "C:/ws".to_string(),
            model_ref: windagent_protocol::v3::ModelRef::auto(),
            last_acked_seq: 0,
            exec_id: None,
            pack_manifest: crate::guest_io::PackManifest::default(),
            closed: false,
            gui_enabled: true,
            worker: false,
        };
        let meta_path = crate::vm::session::metadata_path_for(actor.session.log_path());
        std::fs::write(&meta_path, serde_json::to_vec(&meta).expect("json")).expect("ghi meta");
        let target = shared_display_target(&state, &actor)
            .await
            .expect("phiên dùng chung định tuyến sang AgentVm");
        assert_eq!(target.vm_name, "default");
        assert!(target.gui_enabled);
        assert!(target.proxy.is_none());
        state.shutdown().await;
        let _ = std::fs::remove_dir_all(&dir);
    }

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
