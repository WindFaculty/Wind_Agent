mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use common::{TempDir, collect};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    CredentialSource, FinishReason, Gateway, GatewayConfig, GatewayError, ImageSource, Message,
    ModelEvent, ModelRequest, NoopUsageSink, Part, ReasoningEffort, Role, ToolChoice, ToolKindIr,
    ToolSpec, Usage,
};
use windagent_protocol::v3::{CallId, ModelId, ModelRef, ProviderId};

/// Credential source that panics if ever called for `"ollama"` — proves Ollama
/// never touches Credential Manager.
struct PanickingOllamaCredentials;

impl CredentialSource for PanickingOllamaCredentials {
    fn read(
        &self,
        provider: &ProviderId,
    ) -> Result<Option<zeroize::Zeroizing<String>>, GatewayError> {
        assert_ne!(
            provider.as_str(),
            "ollama",
            "Ollama must never read credentials"
        );
        Ok(None)
    }

    fn exists(&self, provider: &ProviderId) -> bool {
        assert_ne!(
            provider.as_str(),
            "ollama",
            "Ollama must never check credentials"
        );
        false
    }
}

#[derive(Clone, Default)]
struct MockOllamaState {
    chat_requests: Arc<Mutex<Vec<Value>>>,
    generate_requests: Arc<Mutex<Vec<Value>>>,
    tags_calls: Arc<AtomicUsize>,
    show_calls: Arc<AtomicUsize>,
    ps_models: Arc<Mutex<Vec<Value>>>,
    chat_mode: Arc<Mutex<String>>,
    pull_error: Arc<Mutex<Option<String>>>,
    pull_delay_ms: Arc<Mutex<u64>>,
}

struct MockOllamaServer {
    base_url: String,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockOllamaServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_ollama_mock(state: MockOllamaState) -> MockOllamaServer {
    let app = Router::new()
        .route("/api/chat", post(handle_chat))
        .route("/api/tags", get(handle_tags))
        .route("/api/show", post(handle_show))
        .route("/api/ps", get(handle_ps))
        .route("/api/version", get(handle_version))
        .route("/api/generate", post(handle_generate))
        .route("/api/pull", post(handle_pull))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    MockOllamaServer {
        base_url: format!("http://{addr}"),
        task,
    }
}

async fn handle_chat(State(state): State<MockOllamaState>, body: Bytes) -> Response {
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    state.chat_requests.lock().unwrap().push(payload);
    let mode = state.chat_mode.lock().unwrap().clone();
    match mode.as_str() {
        "loading_500" => Response::builder()
            .status(StatusCode::INTERNAL_SERVER_ERROR)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                r#"{"error":"llama runner process: loading model"}"#,
            ))
            .unwrap(),
        "queue_503" => Response::builder()
            .status(StatusCode::SERVICE_UNAVAILABLE)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(r#"{"error":"server busy, queue full"}"#))
            .unwrap(),
        "stream_all" => {
            let lines = vec![
                json!({
                    "model": "qwen3:8b",
                    "message": { "role": "assistant", "content": "", "thinking": "suy nghĩ 1 " },
                    "done": false
                }),
                json!({
                    "model": "qwen3:8b",
                    "message": { "role": "assistant", "content": "Xin chào " },
                    "done": false
                }),
                json!({
                    "model": "qwen3:8b",
                    "message": {
                        "role": "assistant",
                        "content": "",
                        "tool_calls": [{
                            "id": "call_ollama_1",
                            "function": {
                                "name": "read_file",
                                "arguments": { "path": "README.md" }
                            }
                        }]
                    },
                    "done": false
                }),
                json!({
                    "model": "qwen3:8b",
                    "message": { "role": "assistant", "content": "" },
                    "done": true,
                    "done_reason": "stop",
                    "prompt_eval_count": 42,
                    "eval_count": 17
                }),
            ];
            let body = lines
                .into_iter()
                .map(|line| format!("{line}\n"))
                .collect::<String>();
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/x-ndjson")
                .body(Body::from(body))
                .unwrap()
        }
        _ => {
            let body = format!(
                "{}\n{}\n",
                json!({"model": "qwen3:8b", "message": {"role": "assistant", "content": "ok"}, "done": false}),
                json!({"model": "qwen3:8b", "message": {"role": "assistant", "content": ""}, "done": true, "done_reason": "stop", "prompt_eval_count": 5, "eval_count": 2})
            );
            Response::builder()
                .status(StatusCode::OK)
                .header(header::CONTENT_TYPE, "application/x-ndjson")
                .body(Body::from(body))
                .unwrap()
        }
    }
}

async fn handle_tags(State(state): State<MockOllamaState>) -> Response {
    state.tags_calls.fetch_add(1, Ordering::SeqCst);
    let body = json!({
        "models": [
            {
                "name": "qwen3:8b",
                "model": "qwen3:8b",
                "size": 5_242_880_000u64
            },
            {
                "name": "tev1:4b-q4_K_M",
                "model": "tev1:4b-q4_K_M",
                "size": 3_879_731_200u64
            }
        ]
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))
        .unwrap()
}

async fn handle_show(State(state): State<MockOllamaState>, body: Bytes) -> Response {
    state.show_calls.fetch_add(1, Ordering::SeqCst);
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let model = payload
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let reply = if model == "qwen3:8b" {
        json!({
            "capabilities": ["completion", "tools", "vision", "thinking"],
            "model_info": {
                "general.architecture": "qwen3",
                "qwen3.context_length": 40960
            }
        })
    } else {
        json!({
            "capabilities": ["completion"],
            "model_info": {
                "llama.context_length": 8192
            }
        })
    };
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(reply.to_string()))
        .unwrap()
}

async fn handle_ps(State(state): State<MockOllamaState>) -> Response {
    let models = state.ps_models.lock().unwrap().clone();
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "models": models }).to_string()))
        .unwrap()
}

async fn handle_version() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "version": "0.40.21" }).to_string()))
        .unwrap()
}

async fn handle_generate(State(state): State<MockOllamaState>, body: Bytes) -> Response {
    let payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    state
        .generate_requests
        .lock()
        .unwrap()
        .push(payload.clone());
    // If keep_alive == 0, remove the unloaded model from ps_models.
    if payload.get("keep_alive") == Some(&json!(0))
        && let Some(model) = payload.get("model").and_then(Value::as_str)
    {
        state
            .ps_models
            .lock()
            .unwrap()
            .retain(|entry| entry.get("model").and_then(Value::as_str) != Some(model));
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "done": true }).to_string()))
        .unwrap()
}

async fn handle_pull(State(state): State<MockOllamaState>, body: Bytes) -> Response {
    let _payload: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let err = state.pull_error.lock().unwrap().clone();
    let delay = *state.pull_delay_ms.lock().unwrap();
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, std::convert::Infallible>>(8);
    tokio::spawn(async move {
        let frames = if let Some(message) = err {
            vec![
                json!({ "status": "pulling manifest" }),
                json!({ "error": message }),
            ]
        } else {
            vec![
                json!({ "status": "pulling manifest" }),
                json!({ "status": "pulling abc", "completed": 500, "total": 1000 }),
                json!({ "status": "pulling abc", "completed": 1000, "total": 1000 }),
                json!({ "status": "success" }),
            ]
        };
        for frame in frames {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if tx
                .send(Ok(Bytes::from(format!("{frame}\n"))))
                .await
                .is_err()
            {
                return;
            }
        }
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/x-ndjson")
        .body(Body::from_stream(futures_util::stream::poll_fn(
            move |cx| rx.poll_recv(cx),
        )))
        .unwrap()
}

fn build_ollama_gateway(base_url: &str, user_catalog: Option<Value>) -> (Gateway, TempDir) {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    if let Some(catalog) = user_catalog {
        std::fs::write(&path, catalog.to_string()).unwrap();
    }
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev)
            .with_ollama_base_url(base_url)
            .with_gpu_probe(false)
            .with_idle_timeout(Duration::from_secs(5)),
        Arc::new(PanickingOllamaCredentials),
        Arc::new(NoopUsageSink),
    )
    .expect("gateway");
    (gateway, temp)
}

#[tokio::test]
async fn ollama_ndjson_stream_maps_thinking_text_tool_calls_usage_and_caps_num_ctx() {
    let state = MockOllamaState {
        chat_mode: Arc::new(Mutex::new("stream_all".to_string())),
        ..MockOllamaState::default()
    };
    let server = start_ollama_mock(state.clone()).await;
    let (gateway, _temp) = build_ollama_gateway(&server.base_url, None);

    // Discover qwen3:8b (context_length = 40960 -> num_ctx should cap at 32768).
    let discovered = gateway.discover_ollama(true).await;
    assert_eq!(discovered.len(), 2);

    let req = ModelRequest {
        call_id: CallId::new("ollama-1"),
        model: ModelRef {
            provider_id: ProviderId::from("ollama"),
            model_id: ModelId::from("qwen3:8b"),
        },
        system: "Bạn là trợ lý.".to_string(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![
                Part::Text("Mô tả ảnh này".to_string()),
                Part::Image {
                    media_type: "image/png".to_string(),
                    source: ImageSource::Base64("iVBORw0KGgo=".to_string()),
                },
            ],
        }],
        tools: vec![ToolSpec {
            name: "read_file".to_string(),
            description: "Read file".to_string(),
            parameters: json!({"type": "object"}),
            kind: ToolKindIr::Function,
        }],
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(256),
        temperature: Some(0.2),
        reasoning_effort: Some(ReasoningEffort::Medium),
        stop: vec!["END".to_string()],
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    let (events, error) = collect(gateway.stream(req, CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ReasoningDelta { text, .. } if text == "suy nghĩ 1 "
    )));
    assert!(
        events
            .iter()
            .any(|event| matches!(event, ModelEvent::TextDelta(text) if text == "Xin chào "))
    );
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallStart { id, name, .. } if id == "call_ollama_1" && name == "read_file"
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::ToolCallArgsDelta { delta, .. } if delta.contains("README.md")
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::Usage(Usage {
            input: 42,
            output: 17,
            ..
        })
    )));
    assert!(events.iter().any(|event| matches!(
        event,
        ModelEvent::Finish {
            reason: FinishReason::ToolCalls
        }
    )));

    let sent = state.chat_requests.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["model"], "qwen3:8b");
    assert_eq!(sent[0]["stream"], true);
    assert_eq!(sent[0]["keep_alive"], "10m");
    assert_eq!(sent[0]["options"]["num_ctx"], 32_768);
    assert_eq!(sent[0]["think"], true);
    assert_eq!(sent[0]["messages"][1]["images"], json!(["iVBORw0KGgo="]));
}

#[tokio::test]
async fn ollama_respects_owner_raised_context_window() {
    let state = MockOllamaState::default();
    let server = start_ollama_mock(state.clone()).await;
    let (gateway, _temp) = build_ollama_gateway(
        &server.base_url,
        Some(json!({
            "providers": [],
            "models": [{
                "provider_id": "ollama",
                "model_id": "qwen3:8b",
                "display_name": "Qwen3 8B",
                "context_window": 65536,
                "supports_tools": true
            }]
        })),
    );
    let req = ModelRequest {
        call_id: CallId::new("ollama-raised"),
        model: ModelRef {
            provider_id: ProviderId::from("ollama"),
            model_id: ModelId::from("qwen3:8b"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hi".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let (_, error) = collect(gateway.stream(req, CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");
    let sent = state.chat_requests.lock().unwrap();
    assert_eq!(sent[0]["options"]["num_ctx"], 65_536);
}

#[tokio::test(start_paused = true)]
async fn ollama_loading_500_maps_to_overloaded_without_opening_breaker() {
    let state = MockOllamaState {
        chat_mode: Arc::new(Mutex::new("loading_500".to_string())),
        ..MockOllamaState::default()
    };
    let server = start_ollama_mock(state).await;
    let (gateway, _temp) = build_ollama_gateway(
        &server.base_url,
        Some(json!({
            "providers": [],
            "models": [{
                "provider_id": "ollama",
                "model_id": "qwen3:8b",
                "display_name": "Qwen3 8B",
                "supports_tools": true
            }]
        })),
    );
    for idx in 0..2 {
        let req = ModelRequest {
            call_id: CallId::new(format!("loading-{idx}")),
            model: ModelRef {
                provider_id: ProviderId::from("ollama"),
                model_id: ModelId::from("qwen3:8b"),
            },
            system: String::new(),
            messages: Vec::new(),
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let (_, error) = collect(gateway.stream(req, CancellationToken::new())).await;
        assert_eq!(error, Some(GatewayError::Overloaded { retry_after: None }));
    }
    let entries = gateway.list();
    let entry = entries
        .iter()
        .find(|entry| {
            entry.provider_id.as_str() == "ollama" && entry.model_id.as_str() == "qwen3:8b"
        })
        .expect("ollama model");
    assert_ne!(
        entry.health.as_ref().map(|health| health.state),
        Some(windagent_protocol::v3::HealthState::Open),
        "loading 500 must not trip the circuit breaker"
    );
}

#[tokio::test]
async fn ollama_connection_refused_returns_vietnamese_hint() {
    // Bind and immediately drop a port so connection is refused quickly.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let (gateway, _temp) = build_ollama_gateway(
        &format!("http://127.0.0.1:{port}"),
        Some(json!({
            "providers": [],
            "models": [{
                "provider_id": "ollama",
                "model_id": "qwen3:8b",
                "display_name": "Qwen3 8B",
                "supports_tools": true
            }]
        })),
    );
    let req = ModelRequest {
        call_id: CallId::new("refused"),
        model: ModelRef {
            provider_id: ProviderId::from("ollama"),
            model_id: ModelId::from("qwen3:8b"),
        },
        system: String::new(),
        messages: Vec::new(),
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let started = std::time::Instant::now();
    let (_, error) = collect(gateway.stream(req, CancellationToken::new())).await;
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "Ollama down phải fast-fail, không retry/backoff: {:?}",
        started.elapsed()
    );
    match error {
        Some(GatewayError::Network(message)) => {
            assert!(
                message.contains("Ollama chưa chạy"),
                "expected Vietnamese hint, got: {message}"
            );
        }
        other => panic!("expected Network error with hint, got {other:?}"),
    }
}

#[tokio::test]
async fn ollama_discovery_populates_catalog_caches_30s_and_ignores_unreachable() {
    let state = MockOllamaState::default();
    let server = start_ollama_mock(state.clone()).await;
    let (gateway, _temp) = build_ollama_gateway(&server.base_url, None);

    let entries = gateway.list_async().await;
    let qwen = entries
        .iter()
        .find(|entry| {
            entry.provider_id.as_str() == "ollama" && entry.model_id.as_str() == "qwen3:8b"
        })
        .expect("discovered qwen3:8b");
    assert!(qwen.local);
    assert!(qwen.free);
    assert!(qwen.price.is_none());
    assert_eq!(qwen.context_window, Some(40_960));
    assert!(qwen.supports_tools);
    assert!(qwen.supports_reasoning);
    assert_eq!(qwen.vram_mib, Some(5_000));
    assert_eq!(state.tags_calls.load(Ordering::SeqCst), 1);
    assert_eq!(state.show_calls.load(Ordering::SeqCst), 2);

    // Second call within 30 s must hit cache, not server.
    let _ = gateway.list_async().await;
    assert_eq!(state.tags_calls.load(Ordering::SeqCst), 1);

    // Unreachable Ollama -> no entries, no error.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_port = listener.local_addr().unwrap().port();
    drop(listener);
    let (dead_gw, _temp2) = build_ollama_gateway(&format!("http://127.0.0.1:{dead_port}"), None);
    let entries = dead_gw.list_async().await;
    assert!(
        entries
            .iter()
            .all(|entry| entry.provider_id.as_str() != "ollama")
    );
}

#[tokio::test]
async fn ollama_unloads_resident_decision_model_before_chat_model() {
    let state = MockOllamaState {
        ps_models: Arc::new(Mutex::new(vec![json!({
            "name": "tev1:4b-q4_K_M",
            "model": "tev1:4b-q4_K_M",
            "size_vram": 3_879_731_200u64,
            "expires_at": "2026-12-08T17:40:00Z"
        })])),
        ..MockOllamaState::default()
    };
    let server = start_ollama_mock(state.clone()).await;
    let (gateway, _temp) = build_ollama_gateway(&server.base_url, None);
    let _ = gateway.discover_ollama(true).await;

    let req = ModelRequest {
        call_id: CallId::new("vram-test"),
        model: ModelRef {
            provider_id: ProviderId::from("ollama"),
            model_id: ModelId::from("qwen3:8b"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hello".to_string())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let (_, error) = collect(gateway.stream(req, CancellationToken::new())).await;
    assert!(error.is_none(), "{error:?}");

    let generates = state.generate_requests.lock().unwrap();
    assert_eq!(generates.len(), 1, "must unload resident decision model");
    assert_eq!(generates[0]["model"], "tev1:4b-q4_K_M");
    assert_eq!(generates[0]["keep_alive"], 0);
}

#[tokio::test]
async fn ollama_status_reads_version_and_ps() {
    let state = MockOllamaState {
        ps_models: Arc::new(Mutex::new(vec![json!({
            "name": "tev1:4b-q4_K_M",
            "model": "tev1:4b-q4_K_M",
            "size_vram": 3_879_731_200u64,
            "expires_at": "2026-12-08T10:00:00Z"
        })])),
        ..MockOllamaState::default()
    };
    let server = start_ollama_mock(state).await;
    let (gateway, _temp) = build_ollama_gateway(&server.base_url, None);

    let status = gateway.ollama_status().await;
    assert!(status.running);
    assert_eq!(status.version.as_deref(), Some("0.40.21"));
    assert_eq!(status.loaded.len(), 1);
    assert_eq!(status.loaded[0].model, "tev1:4b-q4_K_M");
    assert_eq!(status.loaded[0].size_vram_mib.get(), 3_700);
    assert_eq!(
        status.loaded[0].until_ms.map(|ms| ms.get()),
        Some(1_796_724_000_000)
    );
}

#[tokio::test]
async fn ollama_pull_streams_progress_rejects_concurrent_duplicate_and_surfaces_stream_error() {
    let state = MockOllamaState {
        pull_delay_ms: Arc::new(Mutex::new(20)),
        ..MockOllamaState::default()
    };
    let server = start_ollama_mock(state.clone()).await;
    let (gateway, _temp) = build_ollama_gateway(&server.base_url, None);
    let gateway = Arc::new(gateway);

    let progress = Arc::new(Mutex::new(Vec::new()));
    let progress_clone = Arc::clone(&progress);
    let gw1 = Arc::clone(&gateway);
    let first = tokio::spawn(async move {
        gw1.ollama_pull("qwen3:8b", CancellationToken::new(), |event| {
            let progress = Arc::clone(&progress_clone);
            async move {
                progress.lock().unwrap().push(event);
            }
        })
        .await
    });

    // Wait briefly so first pull holds the lock, then attempt a duplicate pull.
    tokio::time::sleep(Duration::from_millis(15)).await;
    let duplicate = gateway
        .ollama_pull("qwen3:8b", CancellationToken::new(), |_| async {})
        .await;
    assert!(
        matches!(duplicate, Err(GatewayError::Client { status: 409, .. })),
        "duplicate pull must be rejected: {duplicate:?}"
    );

    first.await.unwrap().expect("first pull succeeds");
    {
        let seen = progress.lock().unwrap();
        assert_eq!(seen.len(), 4);
        assert_eq!(seen[0].status, "pulling manifest");
        assert_eq!(seen[1].completed, 500);
        assert_eq!(seen[1].total, 1000);
        assert_eq!(seen[3].status, "success");
    }

    // HTTP 200 with {"error": "..."} must be reported as an error.
    *state.pull_error.lock().unwrap() = Some("model not found".to_string());
    *state.pull_delay_ms.lock().unwrap() = 0;
    let err = gateway
        .ollama_pull("missing:latest", CancellationToken::new(), |_| async {})
        .await;
    assert!(
        matches!(&err, Err(GatewayError::Client { body, .. }) if body.contains("model not found")),
        "stream error must fail pull: {err:?}"
    );
}
