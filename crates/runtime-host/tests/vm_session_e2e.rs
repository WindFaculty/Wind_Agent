//! E2E WHP thật cho G7 P5 · Proxy phía host cho phiên máy ảo dùng chung
//! (ADR-G7-004, ADR-G7-005, TC-G7-010, TC-G7-011 + Mã ra ChangeSet):
//!
//! - **TC-G7-010**:
//!   - Khởi động AgentVm dùng chung đĩa 4 GiB, nạp phiên mới bằng
//!     `VmSessionManager::create_session` (đóng gói workspace vào `/agents/<sid>/work`,
//!     cài/nâng cấp `windagent-guest-runtime`, cấp lease gateway loopback).
//!   - Chạy một lượt hoàn toàn trong guest với provider giả trên host qua lease
//!     (khóa provider giả chỉ nằm trong `test_credentials` phía host):
//!     - `write_file` tạo tệp mới + sửa tệp cũ
//!     - `run_command` xác nhận `id -u` = 0 và chạy `apt-get --version`/`apk --version`
//!   - Kiểm tra sự kiện về host event log đúng thứ tự `seq`; kiểm tra trong guest
//!     (`/proc/<pid>/environ` và `/agents/<sid>`) KHÔNG có khóa provider giả.
//!   - **Mã ra**: `import_changes` tạo ChangeSet ba chiều trên workspace host có
//!     đúng diff cho tệp mới và tệp sửa.
//! - **TC-G7-011**:
//!   - Bắt đầu lượt 2 (gọi `write_file` + `run_command` kéo dài 4 giây); khi vừa
//!     nhận `TurnStarted`/`ToolCall`, hủy toàn bộ `HostState` 1 (`shutdown` + `drop`).
//!   - Trong lúc host 1 vắng mặt, tiến trình `windagent-guest-runtime` vẫn tiếp tục
//!     chạy trong guest (`write_file` chạy xong và đẩy sự kiện vào journal guest).
//!   - Dựng `HostState` 2 hoàn toàn mới trên cùng dữ liệu → `ensure_session` tự gắn
//!     lại `AgentVm` + `guestd` + exec `guest-runtime` đang chạy, gửi `gateway/rotate`
//!     + `events/since` bù đủ sự kiện, chờ lượt 2 hoàn tất.
//!   - Kiểm tra: `boot_id` của VM KHÔNG đổi; event log host có đúng 1
//!     `TurnCompleted(Completed)` cho lượt 2, không trùng, không có `Interrupted` giả;
//!     tệp tạo trong lúc host đóng được nhập sạch về workspace host qua ChangeSet.
//!
//! Chạy bằng:
//! ```powershell
//! $env:WINDAGENT_GUESTD_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guestd"
//! $env:WINDAGENT_GUEST_RUNTIME_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guest-runtime"
//! $env:CARGO_INCREMENTAL = '0'; $env:CARGO_PROFILE_DEV_DEBUG = '0'
//! cargo test -p windagent-runtime-host --test vm_session_e2e -- --ignored --nocapture --test-threads=1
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
use serde_json::json;
use windagent_gateway::{CatalogModel, Provider};
use windagent_gateway_api::{AuthKind, Protocol};
use windagent_guestd_proto::Stream;
use windagent_runtime_host::base::paths::HostPaths;
use windagent_runtime_host::sessions::SessionActor;
use windagent_runtime_host::{
    base::settings::{WorkspaceRecord, default_settings},
    state::HostState,
};
use windagent_session_api::TurnState;
use windagent_session_api::log::StoredEvent;
use windagent_session_store::read_log;
use windagent_types::Profile;
use windagent_types::{ModelId, ModelRef, ProviderId, SafeU64, TurnId, WorkspaceId};
use windagent_vm::{VmManager, VmRoot};
use windagent_vm_api::{AgentVmSettings, VmNetworkPreset, VmSettings};
use windagent_vm_core::guestd::ExecEvent;
use windagent_vm_core::shared::AgentVmService;
use windagent_workspace_api::StorageMode;

const MOCK_PROVIDER_ID: &str = "e2e-mock";
const MOCK_MODEL_ID: &str = "mock-g7-p5";
const FAKE_PROVIDER_SECRET: &str = "sk-g7-p5-host-only-secret-never-in-guest-9f8e7d";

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
    expected_secret: String,
    calls: AtomicUsize,
    auth_ok: AtomicUsize,
    auth_fail: AtomicUsize,
    scripts: Vec<String>,
    received_bodies: tokio::sync::Mutex<Vec<String>>,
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
            "delta": {
                "role": "assistant",
                "content": text
            },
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
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {}", state.expected_secret) {
        state.auth_fail.fetch_add(1, Ordering::SeqCst);
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::from("invalid upstream provider key"))
            .expect("401");
    }
    state.auth_ok.fetch_add(1, Ordering::SeqCst);
    let body_str = String::from_utf8_lossy(&body).into_owned();
    let parsed_body = serde_json::from_str::<serde_json::Value>(&body_str).ok();
    let has_tools = parsed_body
        .as_ref()
        .and_then(|v| v.get("tools"))
        .and_then(|v| v.as_array())
        .is_some_and(|arr| !arr.is_empty());
    let is_stream = parsed_body
        .as_ref()
        .and_then(|v| v.get("stream"))
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    if !has_tools {
        if !is_stream {
            let payload = json!({
                "id": "cmpl-aux",
                "object": "chat.completion",
                "choices": [{
                    "index": 0,
                    "message": { "role": "assistant", "content": "G7 P5 E2E" },
                    "finish_reason": "stop"
                }]
            });
            return Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(payload.to_string()))
                .expect("aux json");
        }
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse_text_reply("G7 P5 E2E")))
            .expect("aux sse");
    }
    state.received_bodies.lock().await.push(body_str);
    let idx = state.calls.fetch_add(1, Ordering::SeqCst);
    let sse = state
        .scripts
        .get(idx)
        .cloned()
        .unwrap_or_else(|| sse_text_reply("Hoan tat mac dinh."));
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
        expected_secret: FAKE_PROVIDER_SECRET.to_string(),
        calls: AtomicUsize::new(0),
        auth_ok: AtomicUsize::new(0),
        auth_fail: AtomicUsize::new(0),
        scripts,
        received_bodies: tokio::sync::Mutex::new(Vec::new()),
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
        ram_mib: SafeU64::new(2048),
        scratch_gib: SafeU64::new(4),
        root_workload: true,
        network: VmNetworkPreset::Default,
        data_root: Some(data_root.to_string_lossy().into_owned()),
        runtime_root: Some(pkg.to_string_lossy().into_owned()),
        ..VmSettings::default()
    });
    settings.agent_vm = Some(AgentVmSettings {
        processors: SafeU64::new(2),
        memory_mib: SafeU64::new(2048),
        disk_gib: SafeU64::new(4),
        vm_name: Some(vm_name.to_string()),
        shared_sessions: true,
        ..AgentVmSettings::default()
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

    // Đăng ký provider giả + khóa bí mật CHỈ trong bộ nhớ host.
    let provider_id = ProviderId::from(MOCK_PROVIDER_ID);
    let model_id = ModelId::from(MOCK_MODEL_ID);
    state
        .gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "E2E Mock Provider".to_string(),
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
            display_name: "Mock G7 P5".to_string(),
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
    let mut handle = tokio::time::timeout(
        Duration::from_secs(30),
        service.spawn_in_session(vm, sid, &argv, &[]),
    )
    .await
    .expect("timeout spawn_in_session")
    .expect("spawn_in_session");
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let exit = tokio::time::timeout(Duration::from_secs(60), async {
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

async fn wait_turn_completed_in_log(
    log_path: &Path,
    expected_turn: &TurnId,
    timeout: Duration,
) -> TurnState {
    let deadline = Instant::now() + timeout;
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

async fn wait_turn_started_in_log(log_path: &Path, expected_turn: &TurnId, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(read) = read_log(log_path)
            && read.events.iter().any(|rec| {
                matches!(
                    &rec.event,
                    StoredEvent::TurnStarted(started) if &started.turn_id == expected_turn
                )
            })
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "quá hạn chờ TurnStarted cho lượt {expected_turn}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật (TC-G7-010, TC-G7-011): cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
async fn vm_session_proxy_tc_g7_010_va_011_va_export_changeset() {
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
        "windagent-g7-p5-e2e-{}-{nanos}",
        std::process::id()
    ));
    let root = VmRoot::with_runtime_root(base.join("data"), pkg.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) =
        VmManager::new(root.clone()).probe()
    {
        eprintln!("bỏ qua vm_session_e2e (WHP không sẵn sàng): {reason}");
        return;
    }

    let vm_name = format!("g7p5-{:x}", nanos % 0xffff_ffffu128);
    let guard = Guard {
        base: base.clone(),
        root: root.clone(),
        vm_name: vm_name.clone(),
    };

    // Chuẩn bị workspace host có sẵn 1 tệp để kiểm chứng sửa tệp + tạo tệp mới.
    let ws_dir = base.join("workspace");
    std::fs::create_dir_all(ws_dir.join("src")).expect("mkdir workspace");
    std::fs::write(ws_dir.join("notes.txt"), "dong goc 1\ndong goc 2\n").expect("write notes.txt");

    // Kịch bản provider giả cho cả TC-G7-010 (lượt 1) và TC-G7-011 (lượt 2).
    let t1_read_existing = serde_json::to_string(&json!({
        "path": "notes.txt",
    }))
    .expect("args");
    let t1_write_new = serde_json::to_string(&json!({
        "path": "src/guest_created.txt",
        "content": "hello from shared vm guest-runtime\n",
    }))
    .expect("args");
    let t1_edit_existing = serde_json::to_string(&json!({
        "path": "notes.txt",
        "content": "dong goc 1\ndong sua trong guest\n",
    }))
    .expect("args");
    let t1_run_cmd = serde_json::to_string(&json!({
        "command": "printf 'GUEST_UID=%s\\n' \"$(id -u)\" && (apt-get --version | head -n 1 || apk --version | head -n 1) && cat src/guest_created.txt",
    }))
    .expect("args");

    let t2_write_during_drop = serde_json::to_string(&json!({
        "path": "during_drop.txt",
        "content": "ghi xong trong luc host dong\n",
    }))
    .expect("args");
    let t2_slow_cmd = serde_json::to_string(&json!({
        "command": "sleep 4 && printf 'SURVIVED_REATTACH=ok\\n' > survived.txt && cat survived.txt",
    }))
    .expect("args");

    let (upstream_url, mock_upstream, upstream_task) = start_mock_upstream(vec![
        // Lượt 1 (TC-G7-010):
        sse_tool_calls(&[
            ("call_t1_r1", "read_file", t1_read_existing),
            ("call_t1_w1", "write_file", t1_write_new),
        ]),
        sse_tool_calls(&[
            ("call_t1_w2", "write_file", t1_edit_existing),
            ("call_t1_cmd", "run_command", t1_run_cmd),
        ]),
        sse_text_reply("TC-G7-010 hoan tat: da ghi tep va chay root thanh cong."),
        // Lượt 2 (TC-G7-011):
        sse_tool_calls(&[
            ("call_t2_w", "write_file", t2_write_during_drop),
            ("call_t2_cmd", "run_command", t2_slow_cmd),
        ]),
        sse_text_reply("TC-G7-011 hoan tat: luot song qua host restart thanh cong."),
    ])
    .await;

    // -----------------------------------------------------------------------
    // Giai đoạn 1: Host 1 — TC-G7-010 + Mã ra ChangeSet
    // -----------------------------------------------------------------------
    let state1 = open_host(&base, &pkg, &vm_name, &upstream_url).await;
    let initial_ws_id = WorkspaceId::from("ws-g7-p5-e2e");
    state1
        .upsert_workspace_record(WorkspaceRecord {
            workspace_id: initial_ws_id.clone(),
            root: ws_dir.to_string_lossy().into_owned(),
            name: "ws-g7-p5-e2e".to_string(),
            storage_mode: StorageMode::AppData,
            last_opened: 0,
        })
        .await
        .expect("upsert ws");
    let ws1 = state1
        .ensure_workspace(&initial_ws_id)
        .await
        .expect("ensure ws");
    let real_ws_id = ws1.workspace.id().clone();
    let ws1 = if real_ws_id == initial_ws_id {
        ws1
    } else {
        state1
            .upsert_workspace_record(WorkspaceRecord {
                workspace_id: real_ws_id.clone(),
                root: ws_dir.to_string_lossy().into_owned(),
                name: "ws-g7-p5-e2e".to_string(),
                storage_mode: StorageMode::AppData,
                last_opened: 0,
            })
            .await
            .expect("upsert real ws");
        state1
            .ensure_workspace(&real_ws_id)
            .await
            .expect("ensure real ws")
    };

    let model = ModelRef {
        provider_id: ProviderId::from(MOCK_PROVIDER_ID),
        model_id: ModelId::from(MOCK_MODEL_ID),
    };
    let actor1 = SessionActor::create(
        Arc::clone(&state1),
        Arc::clone(&ws1),
        model.clone(),
        Some("G7 P5 E2E".to_string()),
        None,
    )
    .await
    .expect("create session actor");
    let session_id = actor1.session.id().clone();
    let log_path = actor1.session.log_path().to_path_buf();
    state1.register_session(Arc::clone(&actor1));

    let create_started = Instant::now();
    let proxy1 = state1
        .vm_sessions
        .create_session(&state1, &actor1, &model, None)
        .await
        .expect("create shared VM session");
    let create_ms = create_started.elapsed().as_millis();
    eprintln!("[E2E] create_session (boot+attach+upgrade+unpack+init) = {create_ms} ms");

    let status_before = state1
        .vm_core()
        .agent_vm()
        .status(&vm_name)
        .await
        .expect("agent_vm status");
    let boot_id_before = status_before
        .boot_id
        .clone()
        .expect("AgentVm phải có boot_id");
    eprintln!("[E2E] boot_id trước khi ngắt = {boot_id_before}");

    // Chạy lượt 1 (TC-G7-010)
    let t1_started = Instant::now();
    let turn1 = proxy1
        .turn_start(
            "Tạo src/guest_created.txt, sửa notes.txt và chạy lệnh kiểm tra root + apt-get."
                .to_string(),
            Vec::new(),
        )
        .await
        .expect("turn1 start");
    let t1_state = wait_turn_completed_in_log(&log_path, &turn1, Duration::from_secs(60)).await;
    let t1_ms = t1_started.elapsed().as_millis();
    assert_eq!(
        t1_state,
        TurnState::Completed,
        "TC-G7-010 lượt 1 phải đạt Completed"
    );
    eprintln!(
        "[E2E] TC-G7-010 lượt 1 xong trong {t1_ms} ms, last_acked_seq={}",
        proxy1.last_acked_seq()
    );

    // Kiểm tra sự kiện host log tăng nghiêm ngặt & có đủ tool + kết quả.
    let log1 = read_log(&log_path).expect("read log1");
    let mut prev_seq = 0u64;
    let mut saw_write = false;
    let mut saw_run_cmd = false;
    let mut saw_root_and_pkg = false;
    for rec in &log1.events {
        assert!(
            rec.seq > prev_seq,
            "seq host log không tăng nghiêm ngặt: {prev_seq} -> {}",
            rec.seq
        );
        prev_seq = rec.seq;
        match &rec.event {
            StoredEvent::ToolCall(tc) if tc.tool == "write_file" => saw_write = true,
            StoredEvent::ToolCall(tc) if tc.tool == "run_command" => saw_run_cmd = true,
            StoredEvent::ToolCallUpdate(upd) => {
                if let Some(preview) = &upd.output_preview
                    && preview.contains("GUEST_UID=0")
                    && (preview.contains("apt ") || preview.contains("apk "))
                {
                    saw_root_and_pkg = true;
                }
            }
            _ => {}
        }
    }
    assert!(saw_write, "host log thiếu ToolCall write_file");
    if !saw_run_cmd {
        for rec in &log1.events {
            eprintln!("[E2E] log1 seq={} event={:?}", rec.seq, rec.event);
        }
        eprintln!(
            "[E2E] mock_upstream calls={}",
            mock_upstream.calls.load(Ordering::SeqCst)
        );
    }
    assert!(saw_run_cmd, "host log thiếu ToolCall run_command");
    assert!(
        saw_root_and_pkg,
        "không thấy GUEST_UID=0 và apt/apk version trong ToolCallUpdate"
    );

    // Kiểm tra khóa provider giả ĐÃ được gửi từ host lên upstream nhưng KHÔNG hề có trong guest.
    assert!(
        mock_upstream.auth_ok.load(Ordering::SeqCst) >= 3,
        "upstream phải nhận đủ cuộc gọi có khóa provider thật từ host"
    );
    assert_eq!(
        mock_upstream.auth_fail.load(Ordering::SeqCst),
        0,
        "không được có cuộc gọi upstream sai khóa"
    );
    let secret_check_cmd = format!(
        "found=0; \
         for p in /proc/[0-9]*/environ; do \
           if tr '\\0' '\\n' < \"$p\" 2>/dev/null | grep -Fq '{FAKE_PROVIDER_SECRET}'; then \
             echo \"LEAK_ENV:$p\"; found=1; \
           fi; \
         done; \
         if grep -rn --binary-files=text -F '{FAKE_PROVIDER_SECRET}' /agents/{} 2>/dev/null; then \
           echo 'LEAK_FILE'; found=1; \
         fi; \
         echo \"SECRET_CHECK_FOUND=$found\"",
        session_id.as_str()
    );
    let (code, stdout, stderr) = run_in_session(
        state1.vm_core().agent_vm(),
        &vm_name,
        session_id.as_str(),
        &secret_check_cmd,
    )
    .await;
    assert_eq!(code, Some(0), "kiểm tra bí mật trong guest lỗi: {stderr}");
    assert!(
        stdout.contains("SECRET_CHECK_FOUND=0"),
        "PHÁT HIỆN RÒ RỈ KHÓA PROVIDER VÀO GUEST:\n{stdout}"
    );
    eprintln!("[E2E] TC-G7-010 kiểm tra rò rỉ khóa trong /proc/*/environ và /agents/<sid>: SẠCH");

    // Kiểm tra Mã ra (ChangeSet ba chiều trên workspace host) — tự động cuối lượt hoặc gọi tường minh.
    let deadline_cs = Instant::now() + Duration::from_secs(10);
    while ws1.workspace.changesets().is_empty() && Instant::now() < deadline_cs {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    if ws1.workspace.changesets().is_empty() {
        let rep = proxy1
            .import_changes(Some(turn1.clone()))
            .await
            .expect("import_changes");
        assert!(
            rep.changeset_id.is_some(),
            "phải tạo ChangeSet từ guest export"
        );
    }
    let changesets = ws1.workspace.changesets();
    assert!(
        !changesets.is_empty(),
        "workspace host phải có ít nhất 1 ChangeSet chờ duyệt"
    );
    assert_eq!(
        std::fs::read_to_string(ws_dir.join("src").join("guest_created.txt"))
            .expect("read created"),
        "hello from shared vm guest-runtime\n"
    );
    assert_eq!(
        std::fs::read_to_string(ws_dir.join("notes.txt")).expect("read edited"),
        "dong goc 1\ndong sua trong guest\n"
    );
    let cs = &changesets[0];
    assert!(
        cs.files
            .iter()
            .all(|f| f.state == windagent_workspace::review::ReviewState::Unreviewed),
        "ChangeSet phải ở trạng thái chờ duyệt (Unreviewed)"
    );
    eprintln!(
        "[E2E] Mã ra ChangeSet {} OK: {} tệp (Unreviewed)",
        cs.changeset.id,
        cs.files.len()
    );

    // -----------------------------------------------------------------------
    // Giai đoạn 2: TC-G7-011 — Hủy toàn bộ Host 1 giữa lượt 2 → Host 2 gắn lại
    // -----------------------------------------------------------------------
    actor1.index_now().await;
    let acked_before_drop = proxy1.last_acked_seq();
    let turn2 = proxy1
        .turn_start(
            "Ghi during_drop.txt và chạy lệnh sleep 4 ghi survived.txt.".to_string(),
            Vec::new(),
        )
        .await
        .expect("turn2 start");
    wait_turn_started_in_log(&log_path, &turn2, Duration::from_secs(20)).await;
    actor1.index_now().await;

    // Hủy toàn bộ Host 1 giữa lượt! (KHÔNG dừng OpenVMM hay guest-runtime).
    eprintln!(
        "[E2E] TC-G7-011: hủy toàn bộ HostState 1 giữa lượt {turn2} (acked={acked_before_drop})..."
    );
    let drop_started = Instant::now();
    drop(proxy1);
    drop(actor1);
    drop(ws1);
    state1.shutdown().await;
    drop(state1);

    // Chờ 1.5 s trong khi host hoàn toàn biến mất: `write_file` hoàn tất và ghi
    // sự kiện vào journal guest, `sleep 4` vẫn đang chạy trong guest.
    tokio::time::sleep(Duration::from_millis(1500)).await;

    // Dựng Host 2 hoàn toàn mới từ cùng thư mục dữ liệu.
    let reattach_started = Instant::now();
    let state2 = open_host(&base, &pkg, &vm_name, &upstream_url).await;
    let actor2 = state2
        .ensure_session(&session_id)
        .await
        .expect("Host 2 ensure_session phải gắn lại phiên máy ảo dùng chung");
    let reattach_ms = reattach_started.elapsed().as_millis();
    let proxy2 = state2
        .vm_sessions
        .get(&session_id)
        .await
        .expect("Host 2 phải có VmSessionProxy sau reattach");
    eprintln!(
        "[E2E] TC-G7-011: Host 2 gắn lại xong sau {reattach_ms} ms (tổng vắng {} ms), acked={}",
        drop_started.elapsed().as_millis(),
        proxy2.last_acked_seq()
    );

    // Chờ lượt 2 hoàn tất trên Host 2 (đi qua lease mới sau gateway/rotate).
    let t2_state = wait_turn_completed_in_log(&log_path, &turn2, Duration::from_secs(60)).await;
    assert_eq!(
        t2_state,
        TurnState::Completed,
        "TC-G7-011 lượt 2 phải hoàn tất sau khi Host 2 gắn lại"
    );

    let status_after = state2
        .vm_core()
        .agent_vm()
        .status(&vm_name)
        .await
        .expect("agent_vm status after reattach");
    let boot_id_after = status_after.boot_id.clone().expect("boot_id sau reattach");
    assert_eq!(
        boot_id_after, boot_id_before,
        "TC-G7-011: boot_id của AgentVm KHÔNG được đổi qua host restart"
    );

    // Kiểm tra event log sau reattach: seq tăng nghiêm ngặt, không trùng, không Interrupted giả.
    let log2 = read_log(&log_path).expect("read log2");
    let mut prev_seq = 0u64;
    let mut turn2_completed = 0usize;
    let mut turn2_interrupted = 0usize;
    let mut saw_t2_reply = false;
    for rec in &log2.events {
        assert!(
            rec.seq > prev_seq,
            "seq host log sau reattach không tăng nghiêm ngặt: {prev_seq} -> {}",
            rec.seq
        );
        prev_seq = rec.seq;
        match &rec.event {
            StoredEvent::TurnCompleted(done) if done.turn_id == turn2 => {
                if done.state == TurnState::Completed {
                    turn2_completed += 1;
                } else if done.state == TurnState::Interrupted {
                    turn2_interrupted += 1;
                }
            }
            StoredEvent::ItemDelta(delta) if delta.text.contains("TC-G7-011 hoan tat") => {
                saw_t2_reply = true;
            }
            _ => {}
        }
    }
    assert_eq!(
        turn2_completed, 1,
        "lượt 2 phải có đúng 1 TurnCompleted(Completed)"
    );
    assert_eq!(
        turn2_interrupted, 0,
        "không được chèn TurnCompleted(Interrupted) giả khi reload"
    );
    assert!(
        saw_t2_reply,
        "phải nhận đủ nội dung trả lời cuối của lượt 2"
    );

    // Lấy thay đổi lượt 2 về workspace host.
    let import2 = proxy2
        .import_changes(Some(turn2.clone()))
        .await
        .expect("import_changes lượt 2");
    eprintln!(
        "[E2E] TC-G7-011 import lượt 2: applied={:?}, conflicts={:?}",
        import2.applied, import2.conflicts
    );
    assert_eq!(
        std::fs::read_to_string(ws_dir.join("during_drop.txt")).expect("during_drop.txt"),
        "ghi xong trong luc host dong\n"
    );
    assert!(
        std::fs::read_to_string(ws_dir.join("survived.txt"))
            .expect("survived.txt")
            .contains("SURVIVED_REATTACH=ok")
    );

    // Đóng phiên + dọn VM test sạch sẽ.
    state2.vm_sessions.close_session(&session_id, true).await;
    drop(proxy2);
    drop(actor2);
    state2
        .vm_core()
        .agent_vm()
        .stop(&vm_name, false)
        .await
        .expect("dừng VM test");
    state2.shutdown().await;
    drop(state2);
    upstream_task.abort();

    let manager = VmManager::for_agent_vms(root.clone());
    manager.delete(&vm_name, true).expect("xóa dữ liệu VM test");
    drop(guard);
    eprintln!(
        "[E2E] PASS toàn bộ P5 (create={create_ms}ms, turn1={t1_ms}ms, reattach={reattach_ms}ms, boot_id={boot_id_after})"
    );
}
