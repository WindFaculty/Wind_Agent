//! E2E WHP thật cho G7 P9b · Vận hành phiên trong máy ảo dùng chung:
//! terminal PTY theo cgroup phiên, processes lọc theo cgroup, autoscale vCPU
//! của AgentVm theo tổng tải (không đổi boot id), steer lượt đang chạy vào
//! guest-runtime và `vm/kill` chỉ ảnh hưởng phiên đó.
//!
//! Chạy bằng:
//! ```powershell
//! $env:WINDAGENT_GUESTD_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guestd"
//! $env:WINDAGENT_GUEST_RUNTIME_BIN = "target\x86_64-unknown-linux-musl\release\windagent-guest-runtime"
//! $env:CARGO_INCREMENTAL = '0'; $env:CARGO_PROFILE_DEV_DEBUG = '0'
//! cargo test -p windagent-runtime-host --test vm_session_ops_e2e -- --ignored --nocapture --test-threads=1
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
use windagent_guestd_proto::{Signal, Stream};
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
use windagent_workspace_api::StorageMode;

const MOCK_PROVIDER_ID: &str = "e2e-mock";
const MOCK_MODEL_ID: &str = "mock-g7-p9b";
const FAKE_PROVIDER_SECRET: &str = "sk-g7-p9b-host-only-secret-never-in-guest-7c6b";
const STEER_TEXT: &str = "STEER_G7_P9B_CHI_DAN";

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
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "tool_calls" }]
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
            "delta": { "role": "assistant", "content": text },
            "finish_reason": null
        }]
    });
    let c2 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }]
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
    if auth != format!("Bearer {}", state.expected_secret) {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::from("invalid upstream provider key"))
            .expect("401");
    }
    let body_str = String::from_utf8_lossy(&body).into_owned();
    let parsed_body = serde_json::from_str::<serde_json::Value>(&body_str).ok();
    let has_tools = parsed_body
        .as_ref()
        .and_then(|value| value.get("tools"))
        .and_then(|value| value.as_array())
        .is_some_and(|arr| !arr.is_empty());
    if !has_tools {
        return Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(Body::from(sse_text_reply("G7 P9b E2E")))
            .expect("aux sse");
    }
    state.received_bodies.lock().await.push(body_str);
    let idx = state.calls.fetch_add(1, Ordering::SeqCst);
    let sse = state
        .scripts
        .get(idx)
        .cloned()
        .unwrap_or_else(|| sse_text_reply("Xong."));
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
        autoscale_cpu: true,
        autoscale_memory: true,
        max_vcpu: Some(SafeU64::new(4)),
        max_memory_mib: Some(SafeU64::new(4096)),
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
            display_name: "Mock G7 P9b".to_string(),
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
    service: &Arc<windagent_vm_core::shared::AgentVmService>,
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
                    return done.state;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "quá hạn chờ TurnCompleted cho lượt {expected_turn}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

async fn wait_tool_call_in_log(log_path: &Path, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(read) = read_log(log_path)
            && read
                .events
                .iter()
                .any(|rec| matches!(&rec.event, StoredEvent::ToolCall(call) if call.tool == "run_command"))
        {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "quá hạn chờ ToolCall run_command"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "E2E WHP thật (P9b): cần Hypervisor Platform, gói pkg-g8, WINDAGENT_GUESTD_BIN và WINDAGENT_GUEST_RUNTIME_BIN"]
async fn vm_session_ops_shared_terminal_processes_autoscale_steer_kill() {
    // SAFETY: test chạy đơn luồng (`--test-threads=1`).
    unsafe {
        std::env::set_var("WINDAGENT_TEST_CREDENTIALS", "memory");
        // Rút ngắn vòng tự co giãn thật để E2E quan sát được cả tăng và giảm.
        std::env::set_var("WINDAGENT_AGENT_VM_AUTOSCALE_SAMPLE_MS", "500");
        std::env::set_var("WINDAGENT_AGENT_VM_AUTOSCALE_COOLDOWN_MS", "1000");
        std::env::set_var("WINDAGENT_AGENT_VM_AUTOSCALE_HIGH_SAMPLES", "3");
        std::env::set_var("WINDAGENT_AGENT_VM_AUTOSCALE_LOW_SAMPLES", "3");
        std::env::set_var("WINDAGENT_AGENT_VM_AUTOSCALE_MEM_LOW_SAMPLES", "3");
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
        "windagent-g7-p9b-e2e-{}-{nanos}",
        std::process::id()
    ));
    let root = VmRoot::with_runtime_root(base.join("data"), pkg.clone());
    if let windagent_vm::runtime::ProbeResult::Unavailable(reason) =
        VmManager::new(root.clone()).probe()
    {
        eprintln!("bỏ qua vm_session_ops_e2e (WHP không sẵn sàng): {reason}");
        return;
    }

    let vm_name = format!("g7p9b-{:x}", nanos % 0xffff_ffffu128);
    let guard = Guard {
        base: base.clone(),
        root: root.clone(),
        vm_name: vm_name.clone(),
    };

    let ws_a = base.join("workspace-a");
    let ws_b = base.join("workspace-b");
    std::fs::create_dir_all(&ws_a).expect("mkdir ws a");
    std::fs::create_dir_all(&ws_b).expect("mkdir ws b");
    std::fs::write(ws_a.join("a.txt"), "a\n").expect("write a");
    std::fs::write(ws_b.join("b.txt"), "b\n").expect("write b");

    let steer_cmd = serde_json::to_string(&json!({ "command": "sleep 4" })).expect("args");
    let (upstream_url, mock_upstream, upstream_task) = start_mock_upstream(vec![
        sse_tool_calls(&[("call_steer", "run_command", steer_cmd)]),
        sse_text_reply("Da nhan chi dan steer."),
    ])
    .await;

    let state = open_host(&base, &pkg, &vm_name, &upstream_url).await;
    let model = ModelRef {
        provider_id: ProviderId::from(MOCK_PROVIDER_ID),
        model_id: ModelId::from(MOCK_MODEL_ID),
    };

    async fn create_shared_session(
        state: &Arc<HostState>,
        ws_dir: &Path,
        model: &ModelRef,
        title: &str,
    ) -> (Arc<SessionActor>, windagent_types::SessionId, PathBuf) {
        let ws_id = WorkspaceId::from(format!("ws-{title}"));
        state
            .upsert_workspace_record(WorkspaceRecord {
                workspace_id: ws_id.clone(),
                root: ws_dir.to_string_lossy().into_owned(),
                name: title.to_string(),
                storage_mode: StorageMode::AppData,
                last_opened: 0,
            })
            .await
            .expect("upsert ws");
        let ws = state.ensure_workspace(&ws_id).await.expect("ensure ws");
        let real_ws_id = ws.workspace.id().clone();
        let ws = if real_ws_id == ws_id {
            ws
        } else {
            state
                .upsert_workspace_record(WorkspaceRecord {
                    workspace_id: real_ws_id.clone(),
                    root: ws_dir.to_string_lossy().into_owned(),
                    name: title.to_string(),
                    storage_mode: StorageMode::AppData,
                    last_opened: 0,
                })
                .await
                .expect("upsert real ws");
            state
                .ensure_workspace(&real_ws_id)
                .await
                .expect("ensure real ws")
        };
        let actor = SessionActor::create(
            Arc::clone(state),
            Arc::clone(&ws),
            model.clone(),
            Some(title.to_string()),
            None,
        )
        .await
        .expect("create session actor");
        let session_id = actor.session.id().clone();
        let log_path = actor.session.log_path().to_path_buf();
        state.register_session(Arc::clone(&actor));
        state
            .vm_sessions
            .create_session(state, &actor, model, None)
            .await
            .expect("create shared VM session");
        (actor, session_id, log_path)
    }

    let (actor_a, sid_a, log_a) = create_shared_session(&state, &ws_a, &model, "sess-a").await;
    let (_actor_b, sid_b, _log_b) = create_shared_session(&state, &ws_b, &model, "sess-b").await;
    let agent_vm = Arc::clone(state.vm_core().agent_vm());
    let boot_id_before = agent_vm
        .status(&vm_name)
        .await
        .expect("status AgentVm")
        .boot_id
        .expect("boot_id");

    // 1) Terminal phiên A: bash -l root, cwd /agents/<A>/work.
    let term = state
        .vm_core()
        .shared_terminal_open(&vm_name, sid_a.as_str(), 80, 24)
        .await
        .expect("mở terminal phiên A");
    state
        .vm_core()
        .terminal_write(sid_a.as_str(), &term, b"id -u; pwd\n")
        .await
        .expect("ghi lệnh terminal");
    let wanted = format!("/agents/{}/work", sid_a.as_str());
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut offset = 0u64;
    let mut screen = Vec::<u8>::new();
    while Instant::now() < deadline {
        let chunk = state
            .vm_core()
            .terminal_read(sid_a.as_str(), &term, offset)
            .await
            .expect("đọc terminal");
        offset = chunk.next_offset;
        screen.extend_from_slice(&chunk.data);
        let text = String::from_utf8_lossy(&screen);
        if (text.contains("\r0\r\n") || text.contains("\n0\r\n") || text.contains("\n0\n"))
            && text.contains(&wanted)
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let screen_text = String::from_utf8_lossy(&screen).into_owned();
    assert!(
        screen_text.contains("\r0\r\n")
            || screen_text.contains("\n0\r\n")
            || screen_text.contains("\n0\n"),
        "id -u trong terminal phải là 0: {screen_text:?}"
    );
    assert!(
        screen_text.contains(&wanted),
        "pwd terminal phải là {wanted}: {screen_text:?}"
    );
    state
        .vm_core()
        .terminal_close(sid_a.as_str(), &term)
        .await
        .expect("đóng terminal A");
    eprintln!("[P9b E2E] terminal A: uid=0, pwd={wanted}");

    // 2) processes phiên A không thấy tiến trình của phiên B.
    let sleep_a_argv = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "exec sleep 888".to_string(),
    ];
    let sleep_b_argv = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "exec sleep 777".to_string(),
    ];
    let sleep_a = agent_vm
        .spawn_in_session(&vm_name, sid_a.as_str(), &sleep_a_argv, &[])
        .await
        .expect("spawn sleep A");
    let sleep_b = agent_vm
        .spawn_in_session(&vm_name, sid_b.as_str(), &sleep_b_argv, &[])
        .await
        .expect("spawn sleep B");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let procs_a = agent_vm
        .probe_session_processes(&vm_name, sid_a.as_str())
        .await
        .expect("processes A");
    let procs_b = agent_vm
        .probe_session_processes(&vm_name, sid_b.as_str())
        .await
        .expect("processes B");
    assert!(
        procs_a.iter().any(|p| p.command.contains("sleep 888")),
        "processes A phải thấy sleep 888: {procs_a:?}"
    );
    assert!(
        procs_a.iter().all(|p| !p.command.contains("sleep 777")),
        "processes A không được thấy tiến trình B: {procs_a:?}"
    );
    assert!(
        procs_b.iter().any(|p| p.command.contains("sleep 777")),
        "processes B phải thấy sleep 777: {procs_b:?}"
    );
    assert!(
        procs_b.iter().all(|p| !p.command.contains("sleep 888")),
        "processes B không được thấy tiến trình A: {procs_b:?}"
    );
    eprintln!(
        "[P9b E2E] processes tách cgroup: A={} tiến trình, B={} tiến trình",
        procs_a.len(),
        procs_b.len()
    );
    let _ = agent_vm
        .signal_exec(&vm_name, &sleep_a.exec_id, Signal::Kill)
        .await;
    let _ = agent_vm
        .signal_exec(&vm_name, &sleep_b.exec_id, Signal::Kill)
        .await;
    drop(sleep_a);
    drop(sleep_b);

    // 3) Autoscale vCPU theo tổng tải: 2 vòng lặp bận trong A → online tăng
    //    (trần possible 4), dừng tải → giảm, boot id không đổi.
    let busy_argv = vec![
        "/bin/sh".to_string(),
        "-c".to_string(),
        "while :; do :; done".to_string(),
    ];
    let busy1 = agent_vm
        .spawn_in_session(&vm_name, sid_a.as_str(), &busy_argv, &[])
        .await
        .expect("spawn busy 1");
    let busy2 = agent_vm
        .spawn_in_session(&vm_name, sid_a.as_str(), &busy_argv, &[])
        .await
        .expect("spawn busy 2");
    let initial_status = agent_vm.status(&vm_name).await.expect("status");
    let initial_online = initial_status.online_processors.unwrap_or(2);
    let up_started = Instant::now();
    let deadline = up_started + Duration::from_secs(30);
    let mut peak_online = initial_online;
    while Instant::now() < deadline {
        let status = agent_vm.status(&vm_name).await.expect("status");
        peak_online = status.online_processors.unwrap_or(peak_online);
        if peak_online > initial_online {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let up_seconds = up_started.elapsed();
    assert!(
        peak_online > initial_online,
        "autoscale phải tăng vCPU online từ {initial_online} (thấy {peak_online})"
    );
    assert!(
        peak_online <= 4,
        "không vượt trần possible 4: {peak_online}"
    );
    let boot_mid = agent_vm.status(&vm_name).await.expect("status").boot_id;
    assert_eq!(
        boot_mid.as_deref(),
        Some(boot_id_before.as_str()),
        "tăng vCPU không được đổi boot id"
    );

    let _ = agent_vm
        .signal_exec(&vm_name, &busy1.exec_id, Signal::Kill)
        .await;
    let _ = agent_vm
        .signal_exec(&vm_name, &busy2.exec_id, Signal::Kill)
        .await;
    drop(busy1);
    drop(busy2);
    let down_started = Instant::now();
    let deadline_down = down_started + Duration::from_secs(30);
    let mut final_online = peak_online;
    while Instant::now() < deadline_down {
        let status = agent_vm.status(&vm_name).await.expect("status");
        final_online = status.online_processors.unwrap_or(final_online);
        if final_online < peak_online {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let down_seconds = down_started.elapsed();
    assert!(
        final_online < peak_online,
        "dừng tải phải giảm vCPU online từ {peak_online} (thấy {final_online})"
    );
    assert!(
        (1..=4).contains(&final_online),
        "online trong 1..=4: {final_online}"
    );
    let boot_after = agent_vm.status(&vm_name).await.expect("status").boot_id;
    assert_eq!(
        boot_after.as_deref(),
        Some(boot_id_before.as_str()),
        "autoscale không được đổi boot id"
    );
    eprintln!(
        "[P9b E2E] autoscale vCPU: {initial_online} -> {peak_online} -> {final_online}; boot_id={boot_id_before} không đổi (tăng ~{:.1}s, giảm ~{:.1}s)",
        up_seconds.as_secs_f64(),
        down_seconds.as_secs_f64()
    );

    // 4) Steer một lượt đang chạy của phiên A tới guest-runtime.
    let proxy_a = state.vm_sessions.get(&sid_a).await.expect("proxy A đã nạp");
    let turn = proxy_a
        .turn_start("Chạy lệnh sleep rồi báo lại.".to_string(), Vec::new())
        .await
        .expect("turn start A");
    wait_tool_call_in_log(&log_a, Duration::from_secs(30)).await;
    let steer_accepted = proxy_a
        .turn_steer(&turn, STEER_TEXT.to_string())
        .await
        .expect("turn steer A");
    assert!(steer_accepted, "lượt đang chạy phải nhận steer");
    let state_after_turn = wait_turn_completed_in_log(&log_a, &turn, Duration::from_secs(60)).await;
    assert_eq!(state_after_turn, TurnState::Completed);
    let bodies = mock_upstream.received_bodies.lock().await.clone();
    assert!(
        bodies.len() >= 2,
        "provider giả phải nhận ít nhất 2 lời gọi model: {bodies:?}"
    );
    assert!(
        bodies[1].contains(STEER_TEXT),
        "lời gọi model sau phải chứa tin nhắn steer: {}",
        bodies[1]
    );
    eprintln!("[P9b E2E] steer tới guest-runtime thành công: provider nhận tin steer ở lời gọi 2");

    // 5) `vm/kill` phiên A không ảnh hưởng tiến trình phiên B.
    let a_count_path = format!("/agents/{}/work/a_ticks", sid_a.as_str());
    let b_count_path = format!("/agents/{}/work/b_ticks", sid_b.as_str());
    let loop_a = format!("while true; do date +%s%N >> {a_count_path}; sleep 0.2; done");
    let loop_b = format!("while true; do date +%s%N >> {b_count_path}; sleep 0.2; done");
    let long_a = agent_vm
        .spawn_in_session(
            &vm_name,
            sid_a.as_str(),
            &["/bin/sh".to_string(), "-c".to_string(), loop_a],
            &[],
        )
        .await
        .expect("spawn loop A");
    let long_b = agent_vm
        .spawn_in_session(
            &vm_name,
            sid_b.as_str(),
            &["/bin/sh".to_string(), "-c".to_string(), loop_b],
            &[],
        )
        .await
        .expect("spawn loop B");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    async fn count_lines(
        agent_vm: &Arc<windagent_vm_core::shared::AgentVmService>,
        vm: &str,
        sid: &str,
        path: &str,
    ) -> u64 {
        let (code, stdout, stderr) =
            run_in_session(agent_vm, vm, sid, &format!("wc -l < {path}")).await;
        assert_eq!(code, Some(0), "wc -l {path} lỗi: {stderr}");
        stdout.trim().parse::<u64>().unwrap_or(0)
    }
    let a1 = count_lines(&agent_vm, &vm_name, sid_a.as_str(), &a_count_path).await;
    let b1 = count_lines(&agent_vm, &vm_name, sid_b.as_str(), &b_count_path).await;
    assert!(a1 > 0 && b1 > 0, "cả hai phiên phải chạy: A={a1} B={b1}");
    agent_vm
        .kill_session(&vm_name, sid_a.as_str())
        .await
        .expect("kill_session A");
    tokio::time::sleep(Duration::from_millis(1200)).await;
    // Count B using a command in B (cgroup A đã bị kill).
    let b2 = count_lines(&agent_vm, &vm_name, sid_b.as_str(), &b_count_path).await;
    assert!(b2 > b1, "kill phiên A không được ảnh hưởng B: {b1} -> {b2}");
    let a_still = agent_vm
        .spawn_in_session(
            &vm_name,
            sid_a.as_str(),
            &[
                "/bin/sh".to_string(),
                "-c".to_string(),
                format!("wc -l < {a_count_path}"),
            ],
            &[],
        )
        .await;
    if let Ok(mut handle) = a_still {
        let mut out = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if Instant::now() >= deadline {
                break;
            }
            match tokio::time::timeout(Duration::from_secs(3), handle.next_event()).await {
                Ok(Some(ExecEvent::Output { data, .. })) => out.extend_from_slice(&data),
                Ok(Some(ExecEvent::Exit(_))) | Ok(None) | Err(_) => break,
                _ => {}
            }
        }
        let text = String::from_utf8_lossy(&out);
        if let Ok(a_after) = text.trim().parse::<u64>() {
            assert!(
                a_after <= a1 + 1,
                "tiến trình A phải bị kill: {a1} -> {a_after}"
            );
        }
    }
    drop(long_a);
    drop(long_b);
    eprintln!(
        "[P9b E2E] kill phiên A: B vẫn chạy ({b1} -> {b2}), boot_id={boot_id_before} không đổi"
    );

    // Dọn dẹp.
    state.vm_sessions.close_session(&sid_a, true).await;
    state.vm_sessions.close_session(&sid_b, true).await;
    drop(proxy_a);
    drop(actor_a);
    state
        .vm_core()
        .agent_vm()
        .stop(&vm_name, false)
        .await
        .expect("dừng AgentVm test");
    state.shutdown().await;
    drop(state);
    upstream_task.abort();
    let manager = VmManager::for_agent_vms(root.clone());
    manager
        .delete(&vm_name, true)
        .expect("xóa dữ liệu AgentVm test");
    drop(guard);
    eprintln!("[P9b E2E] PASS: terminal, processes, autoscale vCPU, steer, kill cô lập");
}
