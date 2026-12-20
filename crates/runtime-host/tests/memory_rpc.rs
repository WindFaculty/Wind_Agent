//! End-to-end runtime-host tests for M3a F7 Memory (TASK-G5-008):
//! `memory/list`, `memory/update`, `memory/delete`, `memory/undo`,
//! post-turn background two-phase extraction timing, secret filtering,
//! fallback resilience, and batch undo.

mod common;

use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use common::{
    HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, error_code,
    scan_tree_for, wait_until,
};
use serde_json::{Value, json};

#[derive(Clone)]
struct ExtractionMockConfig {
    fail_status: Option<StatusCode>,
    timestamps: Arc<Mutex<Vec<Instant>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    secret_to_leak: String,
    phase2_disconnect: Arc<Mutex<Option<mpsc::Sender<()>>>>,
}

struct ExtractionMockServer {
    port: u16,
    timestamps: Arc<Mutex<Vec<Instant>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    phase2_disconnect: Arc<Mutex<Option<mpsc::Sender<()>>>>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl ExtractionMockServer {
    fn start(fail_status: Option<StatusCode>, secret_to_leak: &str) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind extraction mock");
        listener
            .set_nonblocking(true)
            .expect("set extraction mock nonblocking");
        let port = listener.local_addr().expect("mock addr").port();
        let timestamps = Arc::new(Mutex::new(Vec::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let phase2_disconnect = Arc::new(Mutex::new(None));
        let cfg = ExtractionMockConfig {
            fail_status,
            timestamps: Arc::clone(&timestamps),
            requests: Arc::clone(&requests),
            secret_to_leak: secret_to_leak.to_string(),
            phase2_disconnect: Arc::clone(&phase2_disconnect),
        };
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("extraction mock runtime");
        let app = Router::new()
            .route("/v1/chat/completions", post(handle_extraction_chat))
            .route(
                "/v1/models",
                axum::routing::get(|| async {
                    axum::Json(json!({
                        "data": [{ "id": "mem", "context_length": 128000, "supports_tools": true }]
                    }))
                }),
            )
            .with_state(cfg);
        let handle = runtime.spawn(async move {
            let listener =
                tokio::net::TcpListener::from_std(listener).expect("adopt extraction listener");
            let _ = axum::serve(listener, app).await;
        });
        Self {
            port,
            timestamps,
            requests,
            phase2_disconnect,
            runtime: Some(runtime),
            handle: Some(handle),
        }
    }

    fn timestamps(&self) -> Vec<Instant> {
        self.timestamps.lock().expect("timestamps").clone()
    }

    fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("requests").clone()
    }
}

impl Drop for ExtractionMockServer {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_millis(200));
        }
    }
}

async fn handle_extraction_chat(State(cfg): State<ExtractionMockConfig>, body: Bytes) -> Response {
    cfg.timestamps.lock().expect("ts").push(Instant::now());
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    cfg.requests.lock().expect("reqs").push(parsed.clone());

    if let Some(status) = cfg.fail_status {
        return (status, "simulated failure").into_response();
    }

    let body_text = parsed.to_string();
    if body_text.contains("MEMORY.md")
        && let Some(disconnect) = cfg.phase2_disconnect.lock().expect("phase 2 gate").take()
    {
        let stalled_body = futures_util::stream::once(async move {
            let _disconnect = disconnect;
            std::future::pending::<Result<Bytes, std::convert::Infallible>>().await
        });
        return Response::builder()
            .header(header::CONTENT_TYPE, "text/event-stream")
            .body(axum::body::Body::from_stream(stalled_body))
            .expect("stalled phase 2 SSE");
    }
    let response_text = if body_text.contains("MEMORY.md") {
        // Phase-2 consolidation response (attempts to sneak a fake key into MEMORY.md).
        format!(
            "- Luôn chạy kiểm thử bằng `bun test`.\n- Key bị chặn: {}",
            cfg.secret_to_leak
        )
    } else {
        // Phase-1 extraction JSON response with matching user quote + secret attempt.
        json!({
            "memories": [
                {
                    "scope": "workspace",
                    "text": format!("Luôn chạy kiểm thử bằng bun test ({})", cfg.secret_to_leak),
                    "evidence": "bun test"
                },
                {
                    "scope": "workspace",
                    "text": cfg.secret_to_leak,
                    "evidence": "bun test"
                }
            ]
        })
        .to_string()
    };

    let mut sse = String::new();
    for chunk in [
        json!({
            "id": "mem-1",
            "model": "mem",
            "choices": [{ "delta": { "content": response_text } }]
        }),
        json!({
            "id": "mem-1",
            "choices": [{ "delta": {}, "finish_reason": "stop" }]
        }),
        json!({
            "id": "mem-1",
            "choices": [],
            "usage": { "prompt_tokens": 10, "completion_tokens": 12, "total_tokens": 22 }
        }),
    ] {
        sse.push_str("data: ");
        sse.push_str(&chunk.to_string());
        sse.push_str("\n\n");
    }
    sse.push_str("data: [DONE]\n\n");
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(axum::body::Body::from(sse))
        .expect("sse")
}

fn set_credential(host: &mut HostProcess, provider_id: &str) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": provider_id, "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

fn initialize_host(host: &mut HostProcess) {
    let response = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "e2e", "version": "0.1.0" },
            "requested_capabilities": [
                "workspace", "fs", "session", "permission", "changeset",
                "models", "credentials", "usage", "settings", "agents", "blob",
                "memory"
            ],
        }),
    );
    assert!(
        response.get("error").is_none(),
        "initialize failed: {response}"
    );
}

fn update_memory_settings(host: &mut HostProcess, default_model: Value, memory: Value) {
    let current = host.request("settings/get", json!({}));
    assert!(current.get("error").is_none(), "{current}");
    let mut settings = current["result"]["settings"].clone();
    // Explicitly enable the two unpriced loopback fixtures for this test profile.
    settings["enabled_paid_models"] = json!([default_model, memory["model"]]);
    settings["default_model"] = default_model;
    settings["memory"] = memory;
    let res = host.request("settings/update", json!({ "settings": settings }));
    assert!(res.get("error").is_none(), "{res}");
}

#[test]
fn session_delete_cancels_running_extraction_before_any_write() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let chat_mock = MockProvider::start(vec![MockStep::Text("Okay.".to_string())]);
    let extract_mock = ExtractionMockServer::start(None, "sk-proj-extractsecret1234567890abcd");
    let (disconnect, disconnected) = mpsc::channel();
    *extract_mock.phase2_disconnect.lock().expect("phase 2 gate") = Some(disconnect);
    profile.write_catalog(&[
        ("chat".to_string(), chat_mock.port),
        ("mem".to_string(), extract_mock.port),
    ]);
    let mut host = HostProcess::spawn(&profile);
    initialize_host(&mut host);
    let workspace_id = host.open_workspace(workspace.path());
    set_credential(&mut host, "chat");
    set_credential(&mut host, "mem");
    let chat_model = json!({ "provider_id": "chat", "model_id": "chat" });
    update_memory_settings(
        &mut host,
        chat_model.clone(),
        json!({
            "enabled": true,
            "model": { "provider_id": "mem", "model_id": "mem" },
            "idle_after_s": 0
        }),
    );

    let session = host.request(
        "session/new",
        json!({ "workspace_id": workspace_id, "model_ref": chat_model }),
    );
    let session_id = session["result"]["session_id"]
        .as_str()
        .expect("session ID");
    host.prompt(session_id, "Always run bun test.");
    let completed = host.wait_for_turn_completed(session_id, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "completed");
    assert!(wait_until(Duration::from_secs(10), || {
        extract_mock
            .requests()
            .iter()
            .any(|request| request.to_string().contains("MEMORY.md"))
    }));

    let removed = host.request("session/delete", json!({ "session_id": session_id }));
    assert!(removed.get("error").is_none(), "{removed}");
    assert_eq!(
        disconnected.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected),
        "the host must drop the running phase 2 HTTP response"
    );
    let memory_dir = workspace.path().join(".windagent").join("memory");
    for path in ["entries.json", "MEMORY.md", "batches"] {
        assert!(
            !memory_dir.join(path).exists(),
            "cancelled extraction wrote {path}"
        );
    }
    assert!(host.shutdown().success());
}

#[test]
fn memory_rpcs_list_update_delete_undo_and_workspace_validation() {
    let profile = ProfileFixture::new();
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_string())]);
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    initialize_host(&mut host);
    let workspace_id = host.open_workspace(workspace.path());
    set_credential(&mut host, "mock");

    // Create an open session so we observe MemoryUpdated notifications from RPCs.
    let session_res = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" }
        }),
    );
    let session_id = session_res["result"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_string();

    // `workspace_id` required when `scope = "workspace"`.
    for (method, params) in [
        (
            "memory/update",
            json!({ "scope": "workspace", "text": "missing ws" }),
        ),
        (
            "memory/delete",
            json!({ "scope": "workspace", "memory_id": "m-1" }),
        ),
        (
            "memory/undo",
            json!({ "scope": "workspace", "batch_id": "b-1" }),
        ),
    ] {
        let res = host.request(method, params);
        assert_eq!(error_code(&res), "invalid_params", "{method}: {res}");
    }

    // Pure secret rejected by memory/update and never reaches disk.
    let secret = "AKIAIOSFODNN7EXAMPLE";
    let secret_res = host.request("memory/update", json!({ "scope": "user", "text": secret }));
    assert_eq!(error_code(&secret_res), "invalid_params", "{secret_res}");
    assert!(scan_tree_for(profile.root(), secret).is_empty());

    // Create workspace and user memories via memory/update.
    let ws_create = host.request(
        "memory/update",
        json!({
            "scope": "workspace",
            "workspace_id": workspace_id,
            "text": "Prefer PowerShell commands"
        }),
    );
    assert!(ws_create.get("error").is_none(), "{ws_create}");
    let ws_id = ws_create["result"]["entry"]["id"]
        .as_str()
        .expect("ws memory id")
        .to_string();

    let user_create = host.request(
        "memory/update",
        json!({ "scope": "user", "text": "Reply concisely" }),
    );
    assert!(user_create.get("error").is_none(), "{user_create}");
    let user_id = user_create["result"]["entry"]["id"]
        .as_str()
        .expect("user memory id")
        .to_string();

    // List both scopes.
    let list_res = host.request("memory/list", json!({ "workspace_id": workspace_id }));
    let entries = list_res["result"]["entries"]
        .as_array()
        .expect("entries array");
    assert_eq!(entries.len(), 2, "{list_res}");

    // Edit existing entry by memory_id.
    let edit_res = host.request(
        "memory/update",
        json!({
            "scope": "workspace",
            "workspace_id": workspace_id,
            "memory_id": ws_id,
            "text": "Always prefer PowerShell 5.1 syntax"
        }),
    );
    assert_eq!(
        edit_res["result"]["entry"]["text"],
        "Always prefer PowerShell 5.1 syntax"
    );

    // Delete user entry.
    let del_res = host.request(
        "memory/delete",
        json!({ "scope": "user", "memory_id": user_id }),
    );
    assert!(del_res.get("error").is_none(), "{del_res}");

    let list_after_del = host.request("memory/list", json!({ "workspace_id": workspace_id }));
    let remaining = list_after_del["result"]["entries"]
        .as_array()
        .expect("remaining");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["id"], ws_id);

    // Verify notifications fired on open session.
    assert!(wait_until(Duration::from_secs(5), || {
        host.session_updates(&session_id)
            .iter()
            .filter(|n| n["update"]["type"] == "memory_updated")
            .count()
            >= 4
    }));
}

#[test]
fn background_extraction_runs_after_turn_completed_supports_undo_and_resists_failures() {
    let fake_sk = "sk-proj-extractsecret1234567890abcd";
    let chat_mock = MockProvider::start(vec![
        MockStep::Text("Đã ghi nhận.".to_string()),
        MockStep::Text("Vẫn hoạt động bình thường.".to_string()),
    ]);
    let extract_mock = ExtractionMockServer::start(None, fake_sk);
    let broken_mock = ExtractionMockServer::start(Some(StatusCode::TOO_MANY_REQUESTS), fake_sk);

    let profile = ProfileFixture::new();
    profile.write_catalog(&[
        ("chat".to_string(), chat_mock.port),
        ("mem".to_string(), extract_mock.port),
        ("broken".to_string(), broken_mock.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    initialize_host(&mut host);
    let workspace_id = host.open_workspace(workspace.path());
    set_credential(&mut host, "chat");
    set_credential(&mut host, "mem");
    set_credential(&mut host, "broken");

    // Configure memory settings with idle_after_s = 1 and extraction model = "mem"
    // so turn_completed_at strictly precedes first extraction start with zero pipe-jitter flakiness.
    update_memory_settings(
        &mut host,
        json!({ "provider_id": "chat", "model_id": "chat" }),
        json!({
            "enabled": true,
            "model": { "provider_id": "mem", "model_id": "mem" },
            "idle_after_s": 1
        }),
    );

    let session_res = host.request(
        "session/new",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "chat", "model_id": "chat" }
        }),
    );
    let session_id = session_res["result"]["session_id"]
        .as_str()
        .expect("session_id")
        .to_string();

    host.prompt(
        &session_id,
        "Từ giờ luôn chạy kiểm thử bằng `bun test` giúp tôi.",
    );
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    let turn_completed_at = Instant::now();
    assert_eq!(completed["params"]["update"]["state"], "completed");

    // Wait for background extraction MemoryUpdated notification.
    assert!(
        wait_until(Duration::from_secs(15), || {
            host.session_updates(&session_id).iter().any(|n| {
                n["update"]["type"] == "memory_updated" && n["update"]["is_new"] == json!(true)
            })
        }),
        "expected MemoryUpdated(is_new=true) after turn completion"
    );

    let extract_ts = extract_mock.timestamps();
    assert!(
        extract_ts.len() >= 2,
        "expected 2 extraction phases (phase 1 + phase 2), got {}",
        extract_ts.len()
    );
    assert!(
        turn_completed_at < extract_ts[0],
        "expected turn completion ({turn_completed_at:?}) to strictly precede first extraction call ({:?})",
        extract_ts[0]
    );

    // Ensure chat mock ran BEFORE extraction mock ran!
    assert_eq!(chat_mock.requests().len(), 1);
    assert!(
        extract_mock.requests()[0].to_string().contains("bun test"),
        "expected transcript sent to phase 1"
    );

    // Verify secret never landed anywhere in profile or workspace (entries.json, MEMORY.md, logs, audit).
    assert!(
        scan_tree_for(profile.root(), fake_sk).is_empty(),
        "secret leaked under profile root"
    );
    assert!(
        scan_tree_for(workspace.path(), fake_sk).is_empty(),
        "secret leaked under workspace root"
    );

    // Check mark_seen behavior on memory/list.
    let list_first = host.request(
        "memory/list",
        json!({ "workspace_id": workspace_id, "mark_seen": true }),
    );
    let first_entries = list_first["result"]["entries"].as_array().expect("entries");
    assert_eq!(first_entries.len(), 1, "{list_first}");
    assert_eq!(first_entries[0]["is_new"], json!(true));

    let list_second = host.request("memory/list", json!({ "workspace_id": workspace_id }));
    assert_eq!(list_second["result"]["entries"][0]["is_new"], json!(false));

    // Undo the batch via memory/undo RPC and verify state restored.
    let batch_id = host
        .session_updates(&session_id)
        .into_iter()
        .find_map(|n| {
            (n["update"]["type"] == "memory_updated")
                .then(|| n["update"]["batch_id"].as_str().map(str::to_string))
                .flatten()
        })
        .expect("batch_id in MemoryUpdated");

    let undo_res = host.request(
        "memory/undo",
        json!({
            "scope": "workspace",
            "workspace_id": workspace_id,
            "batch_id": batch_id
        }),
    );
    assert_eq!(undo_res["result"]["undone"], json!(true), "{undo_res}");
    assert_eq!(undo_res["result"]["conflicts"], json!([]));

    let list_after_undo = host.request("memory/list", json!({ "workspace_id": workspace_id }));
    assert_eq!(list_after_undo["result"]["entries"], json!([]));

    // Switch extraction model to a failing 429 provider without fallback: turn still succeeds cleanly.
    update_memory_settings(
        &mut host,
        json!({ "provider_id": "chat", "model_id": "chat" }),
        json!({
            "enabled": true,
            "model": { "provider_id": "broken", "model_id": "broken" },
            "idle_after_s": 0
        }),
    );

    host.prompt(&session_id, "Kiểm tra session khi extraction lỗi 429.");
    let completed2 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(completed2["params"]["update"]["state"], "completed");
    assert!(wait_until(Duration::from_secs(10), || {
        !broken_mock.requests().is_empty()
    }));
}
