//! End-to-end runtime-host tests for M3a F7 Memory (TASK-G5-008):
//! `memory/list`, `memory/update`, `memory/delete`, `memory/undo`,
//! post-turn background two-phase extraction timing, secret filtering,
//! fallback resilience, and batch undo.

use crate::common;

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
use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, scan_tree_for, wait_until};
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

fn update_memory_settings(
    client: &mut Client,
    default_model: Value,
    model_ref: Value,
    idle_after_ms: u64,
) {
    let current = client.call("setting.get", json!({}));
    let mut agent = current["setting"]["agent"].clone();
    agent["default_model"] = default_model;
    let mut memory = current["setting"]["memory"].clone();
    memory["enabled"] = json!(true);
    memory["model_ref"] = model_ref;
    memory["idle_after_ms"] = json!(idle_after_ms);
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "agent": agent,
            "memory": memory,
        }),
    );
}

fn memory_activity_count(client: &Client, topic: &str) -> usize {
    client
        .topic_events(topic)
        .into_iter()
        .filter(|event| {
            event["type"] == "item.added"
                && event["data"]["body"]["type"] == "activity"
                && event["data"]["body"]["kind"] == "memory"
        })
        .count()
}

fn latest_batch_id(workspace_root: &std::path::Path) -> String {
    let dir = workspace_root
        .join(".windagent")
        .join("memory")
        .join("batches");
    let mut ids: Vec<String> = std::fs::read_dir(&dir)
        .expect("read batches dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
        .filter_map(|entry| {
            let raw = std::fs::read_to_string(entry.path()).ok()?;
            let doc: Value = serde_json::from_str(&raw).ok()?;
            doc["batch_id"].as_str().map(str::to_string)
        })
        .collect();
    ids.sort();
    ids.pop().expect("extraction batch_id on disk")
}

#[test]
fn session_delete_cancels_running_extraction_before_any_write() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let chat_mock = MockProvider::start(vec![MockStep::Text("Okay.".to_string())]);
    let extract_mock = ExtractionMockServer::start(None, "sk-proj-extractsecret1234567890abcd");
    let (disconnect, disconnected) = mpsc::channel();
    *extract_mock.phase2_disconnect.lock().expect("phase 2 gate") = Some(disconnect);
    profile.write_catalog_no_auth(&[
        ("chat".to_string(), chat_mock.port),
        ("mem".to_string(), extract_mock.port),
    ]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let chat_model = json!({ "provider_id": "chat", "model_id": "chat" });
    update_memory_settings(
        &mut client,
        chat_model,
        json!({ "provider_id": "mem", "model_id": "mem" }),
        0,
    );

    let session_id = client.new_session(&workspace_id, "chat");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "Always run bun test.");
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");
    assert!(wait_until(Duration::from_secs(10), || {
        extract_mock
            .requests()
            .iter()
            .any(|request| request.to_string().contains("MEMORY.md"))
    }));

    client.call("session.delete", json!({ "session_id": session_id }));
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
    client.close();
}

#[test]
fn memory_rpcs_list_update_delete_undo_and_workspace_validation() {
    let profile = ProfileFixture::new();
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_string())]);
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    // Create an open session so we observe memory activity events from RPCs.
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);

    // `workspace_id` required when `scope = "workspace"`.
    for (method, params) in [
        (
            "memory.update",
            json!({ "scope": "workspace", "text": "missing ws" }),
        ),
        (
            "memory.delete",
            json!({ "scope": "workspace", "memory_id": "m-1" }),
        ),
        (
            "memory.undo",
            json!({ "scope": "workspace", "batch_id": "b-1" }),
        ),
    ] {
        let err = client.error(method, params);
        assert_eq!(err["code"], "invalid_params", "{method}: {err}");
    }

    // Pure secret rejected by memory.update and never reaches disk.
    let secret = "AKIAIOSFODNN7EXAMPLE";
    let secret_err = client.error("memory.update", json!({ "scope": "user", "text": secret }));
    assert_eq!(secret_err["code"], "invalid_params", "{secret_err}");
    assert!(scan_tree_for(profile.root(), secret).is_empty());

    // Create workspace and user memories via memory.update.
    let ws_create = client.call(
        "memory.update",
        json!({
            "scope": "workspace",
            "workspace_id": workspace_id,
            "text": "Prefer PowerShell commands"
        }),
    );
    let ws_id = ws_create["memory_id"]
        .as_str()
        .expect("ws memory id")
        .to_string();
    let ws_rev = ws_create["revision"].clone();

    let user_create = client.call(
        "memory.update",
        json!({ "scope": "user", "text": "Reply concisely" }),
    );
    let user_id = user_create["memory_id"]
        .as_str()
        .expect("user memory id")
        .to_string();

    // List both scopes.
    let list_res = client.call("memory.list", json!({ "workspace_id": workspace_id }));
    let entries = list_res["items"].as_array().expect("items array");
    assert_eq!(entries.len(), 2, "{list_res}");

    // Edit existing entry by memory_id.
    let edit_res = client.call(
        "memory.update",
        json!({
            "scope": "workspace",
            "workspace_id": workspace_id,
            "memory_id": ws_id,
            "expected_revision": ws_rev,
            "text": "Always prefer PowerShell 5.1 syntax"
        }),
    );
    assert_eq!(edit_res["text"], "Always prefer PowerShell 5.1 syntax");

    // Delete user entry.
    client.call(
        "memory.delete",
        json!({ "scope": "user", "memory_id": user_id }),
    );

    let list_after_del = client.call("memory.list", json!({ "workspace_id": workspace_id }));
    let remaining = list_after_del["items"].as_array().expect("remaining");
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["memory_id"], ws_id);

    // Verify notifications fired on open session.
    assert!(wait_until(Duration::from_secs(5), || {
        memory_activity_count(&client, &session_topic) >= 4
    }));
    client.close();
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
    profile.write_catalog_no_auth(&[
        ("chat".to_string(), chat_mock.port),
        ("mem".to_string(), extract_mock.port),
        ("broken".to_string(), broken_mock.port),
    ]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    // Configure memory settings with idle_after_ms = 1000 (1s) and extraction model = "mem"
    // so turn_completed_at strictly precedes first extraction start with zero pipe-jitter flakiness.
    update_memory_settings(
        &mut client,
        json!({ "provider_id": "chat", "model_id": "chat" }),
        json!({ "provider_id": "mem", "model_id": "mem" }),
        1_000,
    );

    let session_id = client.new_session(&workspace_id, "chat");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);

    let turn_id = client.prompt(
        &session_id,
        "Từ giờ luôn chạy kiểm thử bằng `bun test` giúp tôi.",
    );
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    let turn_completed_at = Instant::now();
    assert_eq!(completed["state"], "completed", "{completed}");

    // Wait for background extraction memory activity event on the session topic.
    assert!(
        wait_until(Duration::from_secs(15), || {
            memory_activity_count(&client, &session_topic) >= 1
        }),
        "expected memory activity event after turn completion"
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

    // Check mark_seen behavior on memory.list.
    let list_first = client.call(
        "memory.list",
        json!({ "workspace_id": workspace_id, "mark_seen": true }),
    );
    let first_entries = list_first["items"].as_array().expect("items");
    assert_eq!(first_entries.len(), 1, "{list_first}");
    assert_eq!(first_entries[0]["is_new"], json!(true));

    let list_second = client.call("memory.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(list_second["items"][0]["is_new"], json!(false));

    // Undo the batch via memory.undo RPC and verify state restored.
    let batch_id = latest_batch_id(workspace.path());

    let undo_res = client.call(
        "memory.undo",
        json!({
            "scope": "workspace",
            "workspace_id": workspace_id,
            "batch_id": batch_id
        }),
    );
    assert_eq!(undo_res["undone"], json!(true), "{undo_res}");
    assert_eq!(undo_res["conflicts"], json!([]));

    let list_after_undo = client.call("memory.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(list_after_undo["items"], json!([]));

    // Switch extraction model to a failing 429 provider without fallback: turn still succeeds cleanly.
    update_memory_settings(
        &mut client,
        json!({ "provider_id": "chat", "model_id": "chat" }),
        json!({ "provider_id": "broken", "model_id": "broken" }),
        0,
    );

    let turn2 = client.prompt(&session_id, "Kiểm tra session khi extraction lỗi 429.");
    let completed2 = client.wait_for_turn_end(&session_id, &turn2, Duration::from_secs(30));
    assert_eq!(completed2["state"], "completed", "{completed2}");
    assert!(wait_until(Duration::from_secs(10), || {
        !broken_mock.requests().is_empty()
    }));
    client.close();
}
