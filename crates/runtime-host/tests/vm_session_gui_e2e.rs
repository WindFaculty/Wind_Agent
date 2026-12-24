//! E2E WHP thật cho P9a · GUI desktop của phiên trong máy ảo dùng chung
//! (ADR-G7-004, ADR-G7-005):
//!
//! - Hai phiên A, B cùng bật GUI trong một AgentVm → hai màn hình X `:N` khác
//!   nhau, dịch vụ GUI chạy trong cgroup của từng phiên.
//! - Mở relay màn hình của A: WebSocket với vé hợp lệ nhận bắt tay RFB
//!   (`RFB 003.00x`); vé sai bị 403.
//! - Một lượt agent (provider giả) gọi `gui_observe` rồi `gui_act` thành công.
//! - Đặt lease human → `gui_act` bị từ chối với `HUMAN_CONTROLS_REASON`.
//! - Tắt GUI của A không làm B mất GUI; boot id của AgentVm không đổi.
//!
//! Chạy bằng:
//! ```powershell
//! $env:WINDAGENT_GUESTD_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guestd"
//! $env:WINDAGENT_GUEST_RUNTIME_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guest-runtime"
//! $env:CARGO_INCREMENTAL = '0'; $env:CARGO_PROFILE_DEV_DEBUG = '0'
//! cargo test -p windagent-runtime-host --test vm_session_gui_e2e -- --ignored --nocapture --test-threads=1
//! ```

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::time::timeout;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use windagent_agent_api::guest::HUMAN_CONTROLS_REASON;
use windagent_gateway::{CatalogModel, Provider};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_guestd_proto::Stream;
use windagent_protocol::Profile;
use windagent_runtime_host::memory::HostPaths;
use windagent_runtime_host::sessions::SessionActor;
use windagent_runtime_host::vm::agent::AgentVmService;
use windagent_runtime_host::vm::display::{DisplayLeaseHolder, display_guest_script_shared};
use windagent_runtime_host::vm::guestd::ExecEvent;
use windagent_runtime_host::{
    base::settings::{WorkspaceRecord, default_settings},
    state::HostState,
};
use windagent_session_api::TurnState;
use windagent_store::eventlog::{StoredEvent, read_log};
use windagent_types::{ModelId, ModelRef, ProviderId, SafeU64, TurnId, WorkspaceId};
use windagent_vm::{VmManager, VmRoot};
use windagent_vm_api::{AgentVmSettings, VmNetworkPreset, VmSettings};
use windagent_workspace_api::StorageMode;

const MOCK_PROVIDER_ID: &str = "e2e-gui";
const MOCK_MODEL_ID: &str = "mock-g7-p9a";
const FAKE_PROVIDER_SECRET: &str = "sk-g7-p9a-host-only-secret-9f8e7d6c";

struct Guard {
    base: PathBuf,
    root: VmRoot,
    vm_name: String,
}

impl Drop for Guard {
    fn drop(&mut self) {
        let manager = VmManager::for_agent_vms(self.root.clone());
        let _ = manager.kill(&self.vm_name);
        let _ = manager.delete(&self.vm_name, true);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn pkg_dir() -> PathBuf {
    PathBuf::from(
        std::env::var("WINDAGENT_VM_G6_PKG")
            .unwrap_or_else(|_| r"D:\data\agent-research\runtime-test\pkg-g8".to_string()),
    )
}

struct MockUpstreamState {
    calls: AtomicUsize,
    scripts: Vec<String>,
}

fn sse_tool_calls(calls: &[(&str, &str, String)]) -> String {
    let mut out = String::new();
    for (idx, (call_id, tool, args_json)) in calls.iter().enumerate() {
        let chunk = json!({
            "id": format!("cmpl-tool-{idx}"),
            "object": "chat.completion.chunk",
            "choices": [{
                "index": 0,
                "delta": {
                    "role": "assistant",
                    "tool_calls": [{
                        "index": idx,
                        "id": call_id,
                        "type": "function",
                        "function": {
                            "name": tool,
                            "arguments": args_json
                        }
                    }]
                },
                "finish_reason": null
            }]
        });
        out.push_str(&format!("data: {chunk}\n\n"));
    }
    let finish = json!({
        "id": "cmpl-tool-done",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "tool_calls"
        }]
    });
    out.push_str(&format!("data: {finish}\n\ndata: [DONE]\n\n"));
    out
}

fn sse_text_reply(text: &str) -> String {
    let c1 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {"role": "assistant", "content": text},
            "finish_reason": null
        }]
    });
    let c2 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {c1}\n\ndata: {c2}\n\ndata: [DONE]\n\n")
}

async fn handle_mock_chat(
    State(state): State<Arc<MockUpstreamState>>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {FAKE_PROVIDER_SECRET}") {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::from("invalid upstream provider key"))
            .expect("401");
    }
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let has_tools = parsed
        .as_ref()
        .and_then(|value| value.get("tools"))
        .and_then(Value::as_array)
        .is_some_and(|tools| !tools.is_empty());
    if !has_tools {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse_text_reply("G7 P9a E2E")))
            .expect("aux sse");
    }
    let idx = state.calls.fetch_add(1, Ordering::SeqCst);
    let sse = state
        .scripts
        .get(idx)
        .cloned()
        .unwrap_or_else(|| sse_text_reply("Hoàn tất mặc định."));
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(sse))
        .expect("sse")
}

async fn start_mock_upstream(
    scripts: Vec<String>,
) -> (String, Arc<MockUpstreamState>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(MockUpstreamState {
        calls: AtomicUsize::new(0),
        scripts,
    });
    let app = Router::new()
        .route("/v1/chat/completions", post(handle_mock_chat))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock upstream");
    let addr = listener.local_addr().expect("addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), state, task)
}

async fn open_host(
    base: &Path,
    pkg: &Path,
    vm_name: &str,
    upstream_base_url: &str,
) -> Arc<HostState> {
    let data_root = base.join("data");
    let profile_dir = base.join("profile");
    let config_dir = profile_dir.join("config");
    let profile_data = profile_dir.join("data");
    let profile_logs = profile_dir.join("logs");
    for dir in [&config_dir, &profile_data, &profile_logs, &data_root] {
        std::fs::create_dir_all(dir).expect("tạo thư mục test");
    }
    let mut settings = default_settings();
    settings.enabled_paid_models.push(ModelRef {
        provider_id: ProviderId::from(MOCK_PROVIDER_ID),
        model_id: ModelId::from(MOCK_MODEL_ID),
    });
    settings.vm = Some(VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(4096),
        scratch_gib: SafeU64::new(8),
        root_workload: true,
        network: VmNetworkPreset::Default,
        data_root: Some(data_root.to_string_lossy().into_owned()),
        runtime_root: Some(pkg.to_string_lossy().into_owned()),
        ..VmSettings::default()
    });
    settings.agent_vm = Some(AgentVmSettings {
        processors: SafeU64::new(2),
        memory_mib: SafeU64::new(4096),
        disk_gib: SafeU64::new(8),
        vm_name: Some(vm_name.to_string()),
        shared_sessions: true,
        autoscale_cpu: false,
        autoscale_memory: false,
        max_vcpu: None,
        max_memory_mib: None,
    });
    std::fs::write(
        config_dir.join("settings.json"),
        serde_json::to_vec_pretty(&settings).expect("serialize settings"),
    )
    .expect("ghi settings.json");

    let host_paths =
        HostPaths::new(Profile::Dev, config_dir, profile_data, profile_logs).expect("HostPaths");
    let state = HostState::new(host_paths).expect("HostState");
    state.start_recovery();
    state.wait_journals().await;
    let _ = state.index.access().await.expect("index ready");

    let provider_id = ProviderId::from(MOCK_PROVIDER_ID);
    let model_id = ModelId::from(MOCK_MODEL_ID);
    state
        .gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "E2E GUI Mock Provider".to_string(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat],
            base_url: upstream_base_url.to_string(),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        })
        .expect("upsert_provider");
    state
        .gateway
        .upsert_model(CatalogModel {
            kind: None,
            provider_id: provider_id.clone(),
            model_id,
            display_name: "Mock G7 P9a".to_string(),
            context_window: Some(64_000),
            max_output_tokens: Some(4096),
            supports_tools: true,
            supports_reasoning: false,
            protocol: Some(Protocol::OpenaiChat),
            price: None,
        })
        .expect("upsert_model");
    state
        .test_credentials
        .as_ref()
        .expect("WINDAGENT_TEST_CREDENTIALS=memory phải được bật")
        .insert(&provider_id, FAKE_PROVIDER_SECRET);
    state
}

async fn run_in_session(
    service: &Arc<AgentVmService>,
    vm: &str,
    sid: &str,
    cmd: &str,
) -> (Option<i32>, String, String) {
    let argv = vec!["/bin/sh".to_string(), "-c".to_string(), cmd.to_string()];
    let mut handle = timeout(
        Duration::from_secs(30),
        service.spawn_in_session(vm, sid, &argv, &[]),
    )
    .await
    .expect("timeout spawn_in_session")
    .expect("spawn_in_session");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = timeout(Duration::from_secs(60), async {
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Output { stream, data, .. }) => {
                    if stream == Stream::Stderr {
                        stderr.extend_from_slice(&data);
                    } else {
                        stdout.extend_from_slice(&data);
                    }
                }
                Some(ExecEvent::Exit(info)) => break info,
                Some(ExecEvent::Lost { reason }) => panic!("mất kết nối guestd: {reason}"),
                None => panic!("handle guestd đóng bất ngờ"),
            }
        }
    })
    .await
    .expect("timeout chờ lệnh guest");
    (
        exit.code,
        String::from_utf8_lossy(&stdout).into_owned(),
        String::from_utf8_lossy(&stderr).into_owned(),
    )
}

async fn wait_gui_ready(service: &Arc<AgentVmService>, vm: &str, sid: &str, timeout_dur: Duration) {
    let deadline = Instant::now() + timeout_dur;
    loop {
        let state = service.gui_session_state(sid);
        if state == windagent_runtime_host::vm::gui::GuiSessionState::Ready {
            return;
        }
        if let windagent_runtime_host::vm::gui::GuiSessionState::Failed { message } = &state {
            let (_, _, log) = run_in_session(
                service,
                vm,
                sid,
                &format!("tail -c 4096 /agents/{sid}/run/gui.log 2>/dev/null || true"),
            )
            .await;
            panic!("phiên GUI {sid} lỗi: {message}\n--- log ---\n{log}");
        }
        assert!(
            Instant::now() < deadline,
            "quá hạn chờ phiên GUI {sid} Ready (trạng thái {state:?})"
        );
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn wait_turn_completed_in_log(
    log_path: &Path,
    expected_turn: &TurnId,
    timeout_dur: Duration,
) -> TurnState {
    let deadline = Instant::now() + timeout_dur;
    loop {
        if let Ok(read) = read_log(log_path) {
            for rec in &read.events {
                if let StoredEvent::TurnCompleted(done) = &rec.event
                    && &done.turn_id == expected_turn
                {
                    if done.state != TurnState::Completed {
                        eprintln!(
                            "[E2E] TurnCompleted state={:?} stop_reason={:?} error={:?}",
                            done.state, done.stop_reason, done.error
                        );
                    }
                    return done.state;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "quá hạn chờ TurnCompleted cho lượt {expected_turn} trong {}",
            log_path.display()
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_tool_call_status(
    log_path: &Path,
    tool_call_id: &str,
    timeout_dur: Duration,
) -> Option<(String, Option<String>)> {
    let deadline = Instant::now() + timeout_dur;
    loop {
        if let Ok(read) = read_log(log_path) {
            for rec in &read.events {
                if let StoredEvent::ToolCallUpdate(update) = &rec.event
                    && update.tool_call_id.as_str() == tool_call_id
                    && matches!(
                        update.status,
                        windagent_session_api::ToolStatus::Completed
                            | windagent_session_api::ToolStatus::Failed
                    )
                {
                    return Some((
                        format!("{:?}", update.status),
                        update.output_preview.clone(),
                    ));
                }
            }
        }
        if Instant::now() >= deadline {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_ws_rfb(url: &str) -> Vec<u8> {
    let (mut ws, _) = connect_async(url)
        .await
        .expect("kết nối WebSocket vé hợp lệ");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(180);
    let mut banner = Vec::new();
    while tokio::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        match timeout(remaining, ws.next()).await {
            Ok(Some(Ok(WsMessage::Binary(bytes)))) => {
                banner.extend_from_slice(&bytes);
                if banner
                    .windows(b"RFB 003.00".len())
                    .any(|w| w == b"RFB 003.00")
                {
                    break;
                }
            }
            Ok(Some(Ok(WsMessage::Close(frame)))) => {
                panic!("relay đóng trước khi nhận RFB: {frame:?}");
            }
            Ok(Some(Ok(_))) => {}
            Ok(Some(Err(error))) => panic!("WebSocket lỗi: {error}"),
            Ok(None) => panic!("WebSocket đóng trước khi nhận RFB"),
            Err(_) => break,
        }
    }
    banner
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật: cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
async fn vm_session_gui_p9a_hai_man_hinh_lease_va_tat_phien_khong_anh_huong() {
    // SAFETY: test chạy đơn luồng (`--test-threads=1`), thiết lập credential bộ nhớ cho HostState.
    unsafe {
        std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory");
    }

    let guestd_bin = std::env::var("WINDAGENT_GUESTD_BIN")
        .map(PathBuf::from)
        .expect("cần đặt WINDAGENT_GUESTD_BIN trỏ binary windagent-guestd musl release");
    assert!(
        guestd_bin.is_file(),
        "WINDAGENT_GUESTD_BIN không tồn tại: {}",
        guestd_bin.display()
    );
    let runtime_bin = std::env::var("WINDAGENT_GUEST_RUNTIME_BIN")
        .map(PathBuf::from)
        .expect(
            "cần đặt WINDAGENT_GUEST_RUNTIME_BIN trỏ binary windagent-guest-runtime musl release",
        );
    assert!(
        runtime_bin.is_file(),
        "WINDAGENT_GUEST_RUNTIME_BIN không tồn tại: {}",
        runtime_bin.display()
    );

    let pkg = pkg_dir();
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!(
        "windagent-g7-p9a-gui-e2e-{}-{nanos}",
        std::process::id()
    ));
    let root = VmRoot::with_runtime_root(base.join("data"), pkg.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) =
        VmManager::new(root.clone()).probe()
    {
        eprintln!("bỏ qua vm_session_gui_e2e (WHP không sẵn sàng): {reason}");
        return;
    }

    let vm_name = format!("g7p9a-{:x}", nanos % 0xffff_ffffu128);
    let guard = Guard {
        base: base.clone(),
        root: root.clone(),
        vm_name: vm_name.clone(),
    };

    let ws_dir = base.join("workspace");
    std::fs::create_dir_all(&ws_dir).expect("mkdir workspace");
    std::fs::write(ws_dir.join("README.txt"), "workspace cho E2E GUI P9a\n").expect("write README");

    let observe_args = "{}".to_string();
    let launch_args = serde_json::to_string(&json!({
        "action": "launch_app",
        "app": "zenity",
        "args": ["--entry", "--text=E2E P9a"],
    }))
    .expect("args launch");
    let click_args = serde_json::to_string(&json!({
        "action": "click",
        "pid": 123,
        "window_id": 1,
        "x": 10,
        "y": 10,
    }))
    .expect("args click");

    let (upstream_url, mock_upstream, upstream_task) = start_mock_upstream(vec![
        sse_tool_calls(&[("call_obs", "gui_observe", observe_args)]),
        sse_tool_calls(&[("call_act", "gui_act", launch_args)]),
        sse_text_reply("Lượt 1 xong: đã quan sát và điều khiển GUI."),
        sse_tool_calls(&[("call_click_blocked", "gui_act", click_args)]),
        sse_text_reply("Lượt 2 xong: gui_act bị từ chối do lease human."),
    ])
    .await;

    let state = open_host(&base, &pkg, &vm_name, &upstream_url).await;
    let ws_id = WorkspaceId::from("ws-g7-p9a-e2e");
    state
        .upsert_workspace_record(WorkspaceRecord {
            workspace_id: ws_id.clone(),
            root: ws_dir.to_string_lossy().into_owned(),
            name: "ws-g7-p9a-e2e".to_string(),
            storage_mode: StorageMode::AppData,
            last_opened: 0,
        })
        .await
        .expect("upsert ws");
    let ws = state.ensure_workspace(&ws_id).await.expect("ensure ws");
    let model = ModelRef {
        provider_id: ProviderId::from(MOCK_PROVIDER_ID),
        model_id: ModelId::from(MOCK_MODEL_ID),
    };
    let gui_vm = VmSettings {
        processors: SafeU64::new(2),
        ram_mib: SafeU64::new(4096),
        scratch_gib: SafeU64::new(8),
        root_workload: true,
        network: VmNetworkPreset::Default,
        gui: true,
        ..VmSettings::default()
    };

    let actor_a = SessionActor::create(
        Arc::clone(&state),
        Arc::clone(&ws),
        model.clone(),
        Some("P9a GUI A".to_string()),
        None,
    )
    .await
    .expect("create actor A");
    let sid_a = actor_a.session.id().clone();
    let log_a = actor_a.session.log_path().to_path_buf();
    state.register_session(Arc::clone(&actor_a));
    let proxy_a = state
        .vm_sessions
        .create_session(&state, &actor_a, &model, Some(&gui_vm))
        .await
        .expect("create session A");

    let actor_b = SessionActor::create(
        Arc::clone(&state),
        Arc::clone(&ws),
        model.clone(),
        Some("P9a GUI B".to_string()),
        None,
    )
    .await
    .expect("create actor B");
    let sid_b = actor_b.session.id().clone();
    let _log_b = actor_b.session.log_path().to_path_buf();
    state.register_session(Arc::clone(&actor_b));
    let _proxy_b = state
        .vm_sessions
        .create_session(&state, &actor_b, &model, Some(&gui_vm))
        .await
        .expect("create session B");

    let agent_vm = Arc::clone(state.vm.agent_vm());
    let boot_id_before = agent_vm
        .status(&vm_name)
        .await
        .expect("agent_vm status")
        .boot_id
        .expect("boot_id");

    let display_a = agent_vm
        .ensure_display(&vm_name, sid_a.as_str())
        .expect("display A");
    let display_b = agent_vm
        .ensure_display(&vm_name, sid_b.as_str())
        .expect("display B");
    assert_ne!(
        display_a, display_b,
        "hai phiên phải có hai màn hình X khác nhau"
    );
    eprintln!("[E2E] display A=:{display_a} B=:{display_b}");

    // Chờ cả hai phiên GUI sẵn sàng (lần đầu cài gói GUI + cua-driver).
    wait_gui_ready(
        &agent_vm,
        &vm_name,
        sid_a.as_str(),
        Duration::from_secs(900),
    )
    .await;
    wait_gui_ready(
        &agent_vm,
        &vm_name,
        sid_b.as_str(),
        Duration::from_secs(900),
    )
    .await;
    let template = agent_vm.shared_gui_template(&vm_name, false).await;
    assert_eq!(
        template.state,
        windagent_runtime_host::vm::service::GuiTemplateState::Ready,
        "vm/gui_template phải báo Ready cho máy ảo dùng chung sau khi cài GUI"
    );
    eprintln!("[E2E] cả hai phiên GUI đã Ready");

    let check_displays = format!(
        "found_a=0; found_b=0; \
         for p in /proc/[0-9]*; do \
           c=$(tr '\\0' ' ' < \"$p/cmdline\" 2>/dev/null || true); \
           case \"$c\" in *\"Xvfb :{display_a} \"*) found_a=1;; esac; \
           case \"$c\" in *\"Xvfb :{display_b} \"*) found_b=1;; esac; \
         done; \
         echo \"XA=$found_a XB=$found_b\""
    );
    let (code, stdout, stderr) =
        run_in_session(&agent_vm, &vm_name, sid_a.as_str(), &check_displays).await;
    assert_eq!(code, Some(0), "kiểm tra Xvfb lỗi: {stderr}");
    assert!(
        stdout.contains("XA=1 XB=1"),
        "guest phải có hai Xvfb :{display_a} và :{display_b}: {stdout}"
    );

    // Mở màn hình trực tiếp của phiên A qua relay WebSocket + inlet dùng chung.
    let hub = agent_vm.display();
    let opened = hub.open(sid_a.as_str()).await.expect("mở relay màn hình A");
    let vnc_port = (5900u32 + display_a) as u16;
    let inlet_port = agent_vm
        .screen_inlet_port(&vm_name)
        .expect("AgentVm phải có inlet màn hình");
    let script = display_guest_script_shared(
        1280,
        720,
        &format!(":{display_a}"),
        vnc_port,
        inlet_port,
        sid_a.as_str(),
        true,
    );
    agent_vm
        .start_service_with_env(
            &vm_name,
            sid_a.as_str(),
            "display",
            &script,
            &[(
                "WINDAGENT_DISPLAY_TOKEN".to_string(),
                opened.guest_token.clone(),
            )],
        )
        .await
        .expect("start dịch vụ display A");

    let banner = wait_ws_rfb(&opened.ws_url).await;
    assert!(
        banner.windows(12).any(|w| w.starts_with(b"RFB 003.00")),
        "không nhận được bắt tay RFB từ màn hình A: {:?}",
        String::from_utf8_lossy(&banner)
    );
    eprintln!(
        "[E2E] nhận RFB màn hình A: {:?}",
        String::from_utf8_lossy(&banner).trim_end()
    );

    let bad_url = opened.ws_url.replace(
        opened.ws_url.split("token=").nth(1).unwrap_or(""),
        &"0".repeat(64),
    );
    let rejected = connect_async(&bad_url)
        .await
        .expect_err("vé sai phải bị 403");
    match rejected {
        WsError::Http(response) => assert_eq!(response.status().as_u16(), 403),
        other => panic!("mong đợi HTTP 403, nhận {other:?}"),
    }

    // Lượt 1: agent gọi gui_observe rồi gui_act (launch_app) thành công.
    let turn1 = proxy_a
        .turn_start("Quan sát và mở ứng dụng thử GUI.".to_string(), Vec::new())
        .await
        .expect("turn1 start");
    assert_eq!(
        wait_turn_completed_in_log(&log_a, &turn1, Duration::from_secs(180)).await,
        TurnState::Completed
    );
    let obs = wait_tool_call_status(&log_a, "call_obs", Duration::from_secs(30))
        .await
        .expect("phải có kết quả gui_observe");
    assert_eq!(obs.0, "Completed", "gui_observe phải thành công: {obs:?}");
    let act = wait_tool_call_status(&log_a, "call_act", Duration::from_secs(30))
        .await
        .expect("phải có kết quả gui_act");
    assert_eq!(act.0, "Completed", "gui_act phải thành công: {act:?}");
    eprintln!(
        "[E2E] lượt 1 gui_observe + gui_act thành công (provider calls={})",
        mock_upstream.calls.load(Ordering::SeqCst)
    );

    // Đặt lease human → gui_act bị từ chối đúng lý do.
    hub.set_lease(sid_a.as_str(), DisplayLeaseHolder::Human)
        .await
        .expect("đặt lease human");
    proxy_a
        .set_gui_lease(DisplayLeaseHolder::Human)
        .await
        .expect("báo lease human cho guest-runtime");
    let turn2 = proxy_a
        .turn_start(
            "Thử gui_act khi người dùng giữ quyền.".to_string(),
            Vec::new(),
        )
        .await
        .expect("turn2 start");
    assert_eq!(
        wait_turn_completed_in_log(&log_a, &turn2, Duration::from_secs(60)).await,
        TurnState::Completed
    );
    let blocked = wait_tool_call_status(&log_a, "call_click_blocked", Duration::from_secs(30))
        .await
        .expect("phải có kết quả gui_act bị chặn");
    assert_eq!(blocked.0, "Failed", "gui_act phải bị từ chối: {blocked:?}");
    assert!(
        blocked
            .1
            .as_deref()
            .is_some_and(|preview| preview.contains(HUMAN_CONTROLS_REASON)),
        "lý do từ chối phải chứa HUMAN_CONTROLS_REASON: {blocked:?}"
    );
    eprintln!("[E2E] gui_act bị từ chối đúng lý do khi lease human");

    // Tắt GUI của phiên A: phiên B vẫn còn Xvfb và dịch vụ GUI.
    assert!(
        agent_vm
            .service_running(&vm_name, sid_a.as_str(), "gui")
            .await
            .expect("kiểm tra dịch vụ gui A")
    );
    agent_vm
        .stop_service(&vm_name, sid_a.as_str(), "gui")
        .await
        .expect("tắt dịch vụ gui A");
    assert!(
        !agent_vm
            .service_running(&vm_name, sid_a.as_str(), "gui")
            .await
            .expect("kiểm tra dịch vụ gui A sau tắt")
    );
    assert!(
        agent_vm
            .service_running(&vm_name, sid_b.as_str(), "gui")
            .await
            .expect("kiểm tra dịch vụ gui B"),
        "tắt GUI phiên A không được làm phiên B mất GUI"
    );
    let check_b = format!(
        "found_b=0; for p in /proc/[0-9]*; do c=$(tr '\\0' ' ' < \"$p/cmdline\" 2>/dev/null || true); case \"$c\" in *\"Xvfb :{display_b} \"*) found_b=1;; esac; done; echo \"XB=$found_b\""
    );
    let (code, stdout, stderr) =
        run_in_session(&agent_vm, &vm_name, sid_b.as_str(), &check_b).await;
    assert_eq!(code, Some(0), "kiểm tra Xvfb B lỗi: {stderr}");
    assert!(
        stdout.contains("XB=1"),
        "Xvfb :{display_b} của phiên B vẫn phải sống: {stdout}"
    );

    let boot_id_after = agent_vm
        .status(&vm_name)
        .await
        .expect("agent_vm status after")
        .boot_id
        .expect("boot_id after");
    assert_eq!(
        boot_id_after, boot_id_before,
        "boot_id của AgentVm không được đổi trong suốt ca"
    );

    // Dọn dẹp.
    hub.close(sid_a.as_str()).await;
    let _ = agent_vm
        .stop_service(&vm_name, sid_a.as_str(), "display")
        .await;
    state.vm_sessions.close_session(&sid_a, true).await;
    state.vm_sessions.close_session(&sid_b, true).await;
    let _ = agent_vm.stop(&vm_name, false).await;
    state.shutdown().await;
    drop(state);
    upstream_task.abort();
    drop(guard);
}
