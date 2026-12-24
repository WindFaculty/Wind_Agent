//! Integration tests for the loopback gateway (DES-G4-022, DES-G4-051,
//! ADR-G4-001, NFR-M2-001, NFR-M2-006).
//!
//! All tests are offline and windowless: local mock axum upstreams and a mock
//! Exa search backend only.

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::post;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use windagent_agent_api::WebSearchSettings;
use windagent_gateway::search::{SearchClient, SearchClientConfig, UNTRUSTED_HEADER};
use windagent_gateway::{
    Gateway, GatewayConfig, GatewayPolicy, LoopbackGateway, LoopbackRun, MemoryBudgetLedger,
    MemoryCredentials, UsageRecord, UsageSink, UsageSource,
};
use windagent_gateway_api::{AutoModelSettings, Budget, BudgetPeriod, BudgetScope, ModelTiers};
use windagent_session_api::SearchBackend;
use windagent_types::Profile;
use windagent_types::{ModelId, ModelRef, ProviderId, SafeU64, SessionId, TurnId};

// ---------------------------------------------------------------------------
// Test harness & mock upstream / search servers
// ---------------------------------------------------------------------------

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let path = std::env::temp_dir().join(format!(
            "windagent-loopback-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).expect("temp dir");
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Default)]
struct RecordingSink {
    records: Mutex<Vec<UsageRecord>>,
}

impl RecordingSink {
    fn records(&self) -> Vec<UsageRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

impl UsageSink for RecordingSink {
    fn record(&self, record: UsageRecord) {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
    }
}

#[derive(Debug, Clone)]
struct CapturedRequest {
    path: String,
    body: Value,
    auth: String,
}

#[derive(Clone, Default)]
struct UpstreamState {
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
    exa_queries: Arc<Mutex<Vec<Value>>>,
    search_call_counter: Arc<AtomicUsize>,
    gate: Arc<Notify>,
    chunk_sent: Arc<Notify>,
}

impl UpstreamState {
    fn captured(&self) -> Vec<CapturedRequest> {
        self.captured
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn exa_queries(&self) -> Vec<Value> {
        self.exa_queries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
}

struct MockUpstream {
    base_url: String,
    state: UpstreamState,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockUpstream {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn start_upstream() -> MockUpstream {
    let state = UpstreamState::default();
    let app = Router::new()
        .route("/chat/chat/completions", post(upstream_chat))
        .route("/chat-fast/chat/completions", post(upstream_chat_fast))
        .route("/chat-gated/chat/completions", post(upstream_chat_gated))
        .route("/chat-search/chat/completions", post(upstream_chat_search))
        .route("/resp/responses", post(upstream_responses))
        .route("/msg/v1/messages", post(upstream_messages))
        .route("/exa/search", post(mock_exa_search))
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind upstream");
    let address = listener.local_addr().expect("local addr");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    MockUpstream {
        base_url: format!("http://{address}"),
        state,
        task,
    }
}

fn record_request(state: &UpstreamState, path: &str, headers: &HeaderMap, body: &Value) {
    let auth = headers
        .get(header::AUTHORIZATION)
        .or_else(|| headers.get("x-api-key"))
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    state
        .captured
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(CapturedRequest {
            path: path.to_string(),
            body: body.clone(),
            auth,
        });
}

fn sse_frame(value: &Value) -> String {
    format!("data: {value}\n\n")
}

fn sse_event(event: &str, value: &Value) -> String {
    format!("event: {event}\ndata: {value}\n\n")
}

fn sse_response_chunks(chunks: Vec<String>) -> Response {
    let stream = futures_util::stream::iter(
        chunks
            .into_iter()
            .map(|chunk| Ok::<Bytes, Infallible>(Bytes::from(chunk))),
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(stream))
        .unwrap()
}

async fn upstream_chat(
    State(state): State<UpstreamState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    record_request(&state, "/chat/chat/completions", &headers, &parsed);
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("chat-model");
    sse_response_chunks(vec![
        sse_frame(&json!({
            "id": "chatcmpl_up",
            "model": model,
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "hello "}, "finish_reason": null}]
        })),
        sse_frame(&json!({
            "id": "chatcmpl_up",
            "model": model,
            "choices": [{"index": 0, "delta": {"content": "from chat"}, "finish_reason": null}]
        })),
        sse_frame(&json!({
            "id": "chatcmpl_up",
            "model": model,
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        sse_frame(&json!({
            "id": "chatcmpl_up",
            "model": model,
            "choices": [],
            "usage": {"prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18}
        })),
        "data: [DONE]\n\n".to_string(),
    ])
}

async fn upstream_chat_fast(body: Bytes) -> Response {
    let _ = body;
    sse_response_chunks(vec![
        sse_frame(&json!({
            "id": "chatcmpl_fast",
            "model": "fast-model",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "ok"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 4, "completion_tokens": 1, "total_tokens": 5}
        })),
        "data: [DONE]\n\n".to_string(),
    ])
}

async fn upstream_chat_gated(
    State(state): State<UpstreamState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    record_request(&state, "/chat-gated/chat/completions", &headers, &parsed);
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    let gate = Arc::clone(&state.gate);
    let chunk_sent = Arc::clone(&state.chunk_sent);
    tokio::spawn(async move {
        let first = sse_frame(&json!({
            "id": "chatcmpl_gated",
            "model": "gated-model",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "first-chunk"}, "finish_reason": null}]
        }));
        let _ = tx.send(Ok(Bytes::from(first))).await;
        chunk_sent.notify_one();
        // Hold the second chunk until the client confirms it already received chunk 1!
        gate.notified().await;
        let second = sse_frame(&json!({
            "id": "chatcmpl_gated",
            "model": "gated-model",
            "choices": [{"index": 0, "delta": {"content": " second-chunk"}, "finish_reason": null}]
        }));
        let finish = sse_frame(&json!({
            "id": "chatcmpl_gated",
            "model": "gated-model",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 5, "completion_tokens": 4, "total_tokens": 9}
        }));
        let _ = tx.send(Ok(Bytes::from(second))).await;
        let _ = tx.send(Ok(Bytes::from(finish))).await;
        let _ = tx.send(Ok(Bytes::from("data: [DONE]\n\n"))).await;
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(Body::from_stream(futures_util::stream::poll_fn(
            move |cx| rx.poll_recv(cx),
        )))
        .unwrap()
}

/// First call invokes the synthetic `web_search` tool if offered; second call
/// (after receiving the tool result) produces the grounded final answer.
async fn upstream_chat_search(
    State(state): State<UpstreamState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    record_request(&state, "/chat-search/chat/completions", &headers, &parsed);
    let has_tool_result = parsed
        .get("messages")
        .and_then(Value::as_array)
        .is_some_and(|msgs| {
            msgs.iter()
                .any(|m| m.get("role").and_then(Value::as_str) == Some("tool"))
        });
    let offers_web_search = parsed
        .get("tools")
        .and_then(Value::as_array)
        .is_some_and(|tools| {
            tools.iter().any(|t| {
                t.get("function")
                    .and_then(|f| f.get("name"))
                    .and_then(Value::as_str)
                    == Some("web_search")
            })
        });
    let call_num = state.search_call_counter.fetch_add(1, Ordering::SeqCst);
    if !has_tool_result && offers_web_search {
        return sse_response_chunks(vec![
            sse_frame(&json!({
                "id": format!("chatcmpl_search_{call_num}"),
                "model": "search-model",
                "choices": [{
                    "index": 0,
                    "delta": {
                        "role": "assistant",
                        "tool_calls": [{
                            "index": 0,
                            "id": "call_ws_1",
                            "type": "function",
                            "function": {
                                "name": "web_search",
                                "arguments": "{\"query\":\"rust 1.97 edition 2024\"}"
                            }
                        }]
                    },
                    "finish_reason": null
                }]
            })),
            sse_frame(&json!({
                "id": format!("chatcmpl_search_{call_num}"),
                "model": "search-model",
                "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
            })),
            sse_frame(&json!({
                "id": format!("chatcmpl_search_{call_num}"),
                "model": "search-model",
                "choices": [],
                "usage": {"prompt_tokens": 12, "completion_tokens": 6, "total_tokens": 18}
            })),
            "data: [DONE]\n\n".to_string(),
        ]);
    }
    sse_response_chunks(vec![
        sse_frame(&json!({
            "id": format!("chatcmpl_search_final_{call_num}"),
            "model": "search-model",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": "Grounded answer about Rust 1.97."}, "finish_reason": null}]
        })),
        sse_frame(&json!({
            "id": format!("chatcmpl_search_final_{call_num}"),
            "model": "search-model",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        sse_frame(&json!({
            "id": format!("chatcmpl_search_final_{call_num}"),
            "model": "search-model",
            "choices": [],
            "usage": {"prompt_tokens": 30, "completion_tokens": 10, "total_tokens": 40}
        })),
        "data: [DONE]\n\n".to_string(),
    ])
}

async fn upstream_responses(
    State(state): State<UpstreamState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    record_request(&state, "/resp/responses", &headers, &parsed);
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("resp-model");
    sse_response_chunks(vec![
        sse_event(
            "response.created",
            &json!({"type": "response.created", "response": {"id": "resp_up", "model": model, "status": "in_progress"}}),
        ),
        sse_event(
            "response.output_text.delta",
            &json!({"type": "response.output_text.delta", "output_index": 0, "delta": "hello "}),
        ),
        sse_event(
            "response.output_text.delta",
            &json!({"type": "response.output_text.delta", "output_index": 0, "delta": "from responses"}),
        ),
        sse_event(
            "response.completed",
            &json!({
                "type": "response.completed",
                "response": {
                    "id": "resp_up",
                    "status": "completed",
                    "output": [{"type": "message"}],
                    "usage": {"input_tokens": 13, "output_tokens": 9}
                }
            }),
        ),
        "data: [DONE]\n\n".to_string(),
    ])
}

async fn upstream_messages(
    State(state): State<UpstreamState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    record_request(&state, "/msg/v1/messages", &headers, &parsed);
    let model = parsed
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("msg-model");
    sse_response_chunks(vec![
        sse_event(
            "message_start",
            &json!({
                "type": "message_start",
                "message": {"id": "msg_up", "model": model, "usage": {"input_tokens": 15, "output_tokens": 1}}
            }),
        ),
        sse_event(
            "content_block_start",
            &json!({
                "type": "content_block_start",
                "index": 0,
                "content_block": {"type": "text", "text": ""}
            }),
        ),
        sse_event(
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "hello "}
            }),
        ),
        sse_event(
            "content_block_delta",
            &json!({
                "type": "content_block_delta",
                "index": 0,
                "delta": {"type": "text_delta", "text": "from messages"}
            }),
        ),
        sse_event(
            "message_delta",
            &json!({
                "type": "message_delta",
                "delta": {"stop_reason": "end_turn"},
                "usage": {"output_tokens": 8}
            }),
        ),
        sse_event("message_stop", &json!({"type": "message_stop"})),
    ])
}

async fn mock_exa_search(
    State(state): State<UpstreamState>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if headers.get("x-api-key").is_none() {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::from("{}"))
            .unwrap();
    }
    let parsed: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    state
        .exa_queries
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(parsed);
    let payload = json!({
        "results": [
            {
                "title": "Rust 1.97 Release Notes",
                "url": "https://blog.rust-lang.org/rust-1.97",
                "publishedDate": "2026-06-30",
                "highlights": ["Rust 1.97 ships with full edition 2024 support."]
            },
            {
                "title": "Rust Edition 2024 Guide",
                "url": "https://doc.rust-lang.org/edition-guide/rust-2024",
                "publishedDate": "2026-05-01",
                "highlights": ["Edition 2024 introduces ergonomic lifetime capture and async improvements."]
            }
        ]
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(payload.to_string()))
        .unwrap()
}

struct Harness {
    upstream: MockUpstream,
    gateway: Arc<Gateway>,
    loopback: LoopbackGateway,
    usage: Arc<RecordingSink>,
    ledger: Arc<MemoryBudgetLedger>,
    _temp: TempDir,
}

async fn build_harness(with_search_key: bool, budgets: Vec<Budget>) -> Harness {
    build_harness_with_policy(with_search_key, budgets, GatewayPolicy::default()).await
}

async fn build_harness_with_policy(
    with_search_key: bool,
    budgets: Vec<Budget>,
    policy: GatewayPolicy,
) -> Harness {
    let upstream = start_upstream().await;
    let temp = TempDir::new();
    let catalog_path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(catalog_path.parent().unwrap()).unwrap();
    let catalog = json!({
        "providers": [
            {
                "id": "up-chat",
                "name": "Mock Chat",
                "protocol": "openai_chat",
                "base_url": format!("{}/chat", upstream.base_url),
                "auth": "bearer"
            },
            {
                "id": "up-chat-fast",
                "name": "Mock Chat Fast",
                "protocol": "openai_chat",
                "base_url": format!("{}/chat-fast", upstream.base_url),
                "auth": "bearer"
            },
            {
                "id": "up-chat-gated",
                "name": "Mock Chat Gated",
                "protocol": "openai_chat",
                "base_url": format!("{}/chat-gated", upstream.base_url),
                "auth": "bearer"
            },
            {
                "id": "up-chat-search",
                "name": "Mock Chat Search",
                "protocol": "openai_chat",
                "base_url": format!("{}/chat-search", upstream.base_url),
                "auth": "bearer"
            },
            {
                "id": "up-resp",
                "name": "Mock Responses",
                "protocol": "openai_responses",
                "base_url": format!("{}/resp", upstream.base_url),
                "auth": "bearer"
            },
            {
                "id": "up-msg",
                "name": "Mock Messages",
                "protocol": "anthropic_messages",
                "base_url": format!("{}/msg", upstream.base_url),
                "auth": "x-api-key"
            }
        ],
        "models": [
            {
                "provider_id": "up-chat",
                "model_id": "chat-model",
                "display_name": "Chat Model",
                "context_window": 128000,
                "supports_tools": true,
                "supports_reasoning": true,
                "price": { "input_usd_per_mtok": "1.00", "output_usd_per_mtok": "2.00" }
            },
            {
                "provider_id": "up-chat-fast",
                "model_id": "fast-model",
                "display_name": "Fast Model",
                "context_window": 128000,
                "supports_tools": true,
                "supports_reasoning": false
            },
            {
                "provider_id": "up-chat-gated",
                "model_id": "gated-model",
                "display_name": "Gated Model",
                "context_window": 128000,
                "supports_tools": true,
                "supports_reasoning": false
            },
            {
                "provider_id": "up-chat-search",
                "model_id": "search-model",
                "display_name": "Search Model",
                "context_window": 128000,
                "supports_tools": true,
                "supports_reasoning": false
            },
            {
                "provider_id": "up-resp",
                "model_id": "resp-model",
                "display_name": "Responses Model",
                "context_window": 128000,
                "supports_tools": true,
                "supports_reasoning": true
            },
            {
                "provider_id": "up-msg",
                "model_id": "msg-model",
                "display_name": "Messages Model",
                "context_window": 128000,
                "supports_tools": true,
                "supports_reasoning": true
            }
        ]
    });
    std::fs::write(&catalog_path, catalog.to_string()).unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    for provider in [
        "up-chat",
        "up-chat-fast",
        "up-chat-gated",
        "up-chat-search",
        "up-resp",
        "up-msg",
    ] {
        keys.insert(
            &ProviderId::from(provider),
            &format!("provider-secret-{provider}"),
        );
    }
    if with_search_key {
        keys.insert(&ProviderId::from("exa"), "mock-exa-key");
    }

    let usage = Arc::new(RecordingSink::default());
    let ledger = Arc::new(MemoryBudgetLedger::default());
    let auto_settings = AutoModelSettings {
        classifier: None,
        deadline_ms: SafeU64::new(200),
        tiers: ModelTiers {
            light: vec![ModelRef {
                provider_id: ProviderId::from("up-chat"),
                model_id: ModelId::from("chat-model"),
            }],
            standard: vec![ModelRef {
                provider_id: ProviderId::from("up-chat"),
                model_id: ModelId::from("chat-model"),
            }],
            strong: vec![ModelRef {
                provider_id: ProviderId::from("up-chat"),
                model_id: ModelId::from("chat-model"),
            }],
        },
    };
    let config = GatewayConfig::new(catalog_path, Profile::Dev)
        .with_idle_timeout(Duration::from_secs(10))
        .with_ledger(Arc::clone(&ledger) as Arc<dyn windagent_gateway::BudgetLedger>)
        .with_budgets(budgets)
        .with_auto_model(Some(auto_settings))
        .with_policy(policy);
    let gateway =
        Arc::new(Gateway::new(config, keys.clone(), usage.clone()).expect("create gateway"));

    let search_config = SearchClientConfig::default().with_base_urls(
        format!("{}/gemini", upstream.base_url),
        format!("{}/exa", upstream.base_url),
    );
    let search_client = Arc::new(SearchClient::with_config(keys.clone(), search_config));
    let web_search_settings = Some(WebSearchSettings {
        backends: vec![SearchBackend::Exa],
        max_results: SafeU64::new(4),
    });
    let loopback =
        LoopbackGateway::with_search(Arc::clone(&gateway), search_client, web_search_settings);

    Harness {
        upstream,
        gateway,
        loopback,
        usage,
        ledger,
        _temp: temp,
    }
}

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn run_for(session: &str, turn: &str, model: ModelRef) -> LoopbackRun {
    LoopbackRun {
        session_id: SessionId::from(session),
        turn_id: TurnId::from(turn),
        model,
        cancel: CancellationToken::new(),
    }
}

fn client_payload(client_proto: &str, stream: bool) -> (&'static str, Value) {
    match client_proto {
        "chat" => (
            "/v1/chat/completions",
            json!({
                "model": "client-chat-alias",
                "stream": stream,
                "messages": [{"role": "user", "content": "Say hello"}]
            }),
        ),
        "responses" => (
            "/v1/responses",
            json!({
                "model": "client-resp-alias",
                "stream": stream,
                "input": "Say hello"
            }),
        ),
        "messages" => (
            "/v1/messages",
            json!({
                "model": "claude-sonnet-4-5",
                "max_tokens": 128,
                "stream": stream,
                "messages": [{"role": "user", "content": "Say hello"}]
            }),
        ),
        other => panic!("unknown client protocol {other}"),
    }
}

// ---------------------------------------------------------------------------
// 3x3 Protocol Matrix (Streaming and Non-Streaming)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn matrix_3x3_streaming_and_non_streaming() {
    let harness = build_harness(false, Vec::new()).await;
    let http = reqwest::Client::new();

    let upstreams = [
        ("chat", model_ref("up-chat", "chat-model"), "from chat"),
        (
            "responses",
            model_ref("up-resp", "resp-model"),
            "from responses",
        ),
        (
            "messages",
            model_ref("up-msg", "msg-model"),
            "from messages",
        ),
    ];
    let clients = ["chat", "responses", "messages"];

    for (up_name, up_model, expected_text) in &upstreams {
        let lease = harness
            .loopback
            .acquire(run_for("sess-matrix", "turn-matrix", up_model.clone()))
            .await
            .expect("acquire lease");

        for client_proto in clients {
            // 1. Streaming
            let (path, payload) = client_payload(client_proto, true);
            let url = format!("{}{path}", lease.base_url());
            let mut req = http.post(&url).json(&payload);
            if client_proto == "messages" {
                req = req.header("x-api-key", lease.token());
            } else {
                req = req.bearer_auth(lease.token());
            }
            let resp = req.send().await.expect("stream request");
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "stream {client_proto} -> {up_name}"
            );
            assert!(
                resp.headers()
                    .get(header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .is_some_and(|v| v.contains("text/event-stream")),
                "SSE content-type missing for {client_proto} -> {up_name}"
            );
            assert!(resp.headers().get("access-control-allow-origin").is_none());
            let text = resp.text().await.expect("sse body");
            assert!(
                text.contains(expected_text),
                "stream {client_proto} -> {up_name} missing expected text: {text}"
            );
            match client_proto {
                "chat" => {
                    assert!(text.contains("data: [DONE]"), "{text}");
                    assert!(text.contains("client-chat-alias"), "{text}");
                }
                "responses" => {
                    assert!(text.contains("event: response.completed"), "{text}");
                    assert!(text.contains("client-resp-alias"), "{text}");
                }
                "messages" => {
                    assert!(text.contains("event: message_delta"), "{text}");
                    assert!(text.contains("event: message_stop"), "{text}");
                    assert!(text.contains("claude-sonnet-4-5"), "{text}");
                }
                _ => unreachable!(),
            }

            // 2. Non-streaming
            let (path, payload) = client_payload(client_proto, false);
            let url = format!("{}{path}", lease.base_url());
            let resp = http
                .post(&url)
                .bearer_auth(lease.token())
                .json(&payload)
                .send()
                .await
                .expect("non-stream request");
            assert_eq!(
                resp.status(),
                StatusCode::OK,
                "non-stream {client_proto} -> {up_name}"
            );
            let json_body: Value = resp.json().await.expect("json response");
            match client_proto {
                "chat" => {
                    assert_eq!(json_body["object"], "chat.completion");
                    assert_eq!(json_body["model"], "client-chat-alias");
                    let content = json_body["choices"][0]["message"]["content"]
                        .as_str()
                        .unwrap_or_default();
                    assert!(content.contains(expected_text), "{json_body}");
                }
                "responses" => {
                    assert_eq!(json_body["object"], "response");
                    assert_eq!(json_body["model"], "client-resp-alias");
                    let content = json_body["output_text"].as_str().unwrap_or_default();
                    assert!(content.contains(expected_text), "{json_body}");
                }
                "messages" => {
                    assert_eq!(json_body["type"], "message");
                    assert_eq!(json_body["model"], "claude-sonnet-4-5");
                    let content = json_body["content"][0]["text"].as_str().unwrap_or_default();
                    assert!(content.contains(expected_text), "{json_body}");
                }
                _ => unreachable!(),
            }
        }

        lease.release().await;
    }

    // All 18 calls (9 stream + 9 non-stream) must be recorded as external_agent.
    let records = harness.usage.records();
    assert_eq!(records.len(), 18);
    for record in &records {
        assert_eq!(record.source, UsageSource::ExternalAgent);
        assert_eq!(
            record.session_id.as_ref().map(|s| s.as_str()),
            Some("sess-matrix")
        );
        assert_eq!(
            record.turn_id.as_ref().map(|t| t.as_str()),
            Some("turn-matrix")
        );
        assert!(record.input_tokens.unwrap_or(0) > 0);
        assert!(record.output_tokens.unwrap_or(0) > 0);
    }
}

// ---------------------------------------------------------------------------
// True chunk-by-chunk streaming (no full-response buffering; NFR-M2-001)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stream_forwards_chunks_without_buffering_whole_response() {
    let harness = build_harness(false, Vec::new()).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "sess-stream",
            "turn-stream",
            model_ref("up-chat-gated", "gated-model"),
        ))
        .await
        .expect("acquire");

    let http = reqwest::Client::new();
    let response = http
        .post(format!("{}/v1/messages", lease.base_url()))
        .header("x-api-key", lease.token())
        .json(&json!({
            "model": "sonnet",
            "max_tokens": 64,
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("send gated stream");
    assert_eq!(response.status(), StatusCode::OK);

    let mut bytes_stream = response.bytes_stream();
    let mut accumulated = String::new();
    // Wait for the first chunk BEFORE releasing the upstream gate. If loopback
    // buffered the whole response, this timeout would fire!
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(chunk) = bytes_stream.next().await {
            let chunk = chunk.expect("chunk");
            accumulated.push_str(&String::from_utf8_lossy(&chunk));
            if accumulated.contains("first-chunk") {
                break;
            }
        }
    })
    .await
    .expect("first chunk must arrive while upstream is still blocked on chunk 2");
    assert!(accumulated.contains("first-chunk"));
    assert!(!accumulated.contains("second-chunk"));

    // Now release the upstream gate and verify the tail arrives.
    harness.upstream.state.gate.notify_one();
    while let Some(chunk) = bytes_stream.next().await {
        accumulated.push_str(&String::from_utf8_lossy(&chunk.expect("chunk")));
    }
    assert!(accumulated.contains("second-chunk"), "{accumulated}");
    assert!(accumulated.contains("message_stop"), "{accumulated}");

    lease.release().await;
}

// ---------------------------------------------------------------------------
// Auth, Origin rejection, no CORS, and lifecycle shutdown
// ---------------------------------------------------------------------------

#[tokio::test]
async fn auth_origin_rejection_and_lifecycle_shutdown() {
    let harness = build_harness(false, Vec::new()).await;
    assert!(!harness.loopback.is_running());
    assert_eq!(harness.loopback.active_runs(), 0);

    let lease1 = harness
        .loopback
        .acquire(run_for("s1", "t1", model_ref("up-chat", "chat-model")))
        .await
        .expect("lease1");
    let lease2 = harness
        .loopback
        .acquire(run_for("s2", "t2", model_ref("up-resp", "resp-model")))
        .await
        .expect("lease2");

    assert!(harness.loopback.is_running());
    assert_eq!(harness.loopback.active_runs(), 2);
    assert_eq!(lease1.port(), lease2.port());
    assert_ne!(lease1.token(), lease2.token());
    let port = lease1.port();
    let base = lease1.base_url();
    let token1 = lease1.token().to_string();

    let http = reqwest::Client::new();

    // Missing token -> 401
    let resp = http
        .get(format!("{base}/v1/models"))
        .send()
        .await
        .expect("missing auth");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    assert!(resp.headers().get("access-control-allow-origin").is_none());

    // Invalid token -> 401
    let resp = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth("wrong-token-value")
        .json(&json!({"model": "x", "messages": []}))
        .send()
        .await
        .expect("invalid auth");
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

    // Origin header -> 403 (even with a valid token!) and no CORS headers
    for origin in ["https://evil.example", "http://127.0.0.1:5173"] {
        let resp = http
            .get(format!("{base}/v1/models"))
            .bearer_auth(&token1)
            .header(header::ORIGIN, origin)
            .send()
            .await
            .expect("origin check");
        assert_eq!(resp.status(), StatusCode::FORBIDDEN, "origin={origin}");
        for (name, _) in resp.headers() {
            assert!(
                !name.as_str().starts_with("access-control-"),
                "unexpected CORS header: {name}"
            );
        }
    }

    // GET /v1/models lists only the run's allowed model
    let models_resp = http
        .get(format!("{base}/v1/models"))
        .bearer_auth(&token1)
        .send()
        .await
        .expect("models list");
    assert_eq!(models_resp.status(), StatusCode::OK);
    let models_json: Value = models_resp.json().await.expect("models json");
    assert_eq!(models_json["data"].as_array().map(Vec::len), Some(1));
    assert_eq!(models_json["data"][0]["id"], "chat-model");

    // Revoke lease1 while lease2 is still active -> server stays up, token1 -> 401
    lease1.release().await;
    assert!(harness.loopback.is_running());
    assert_eq!(harness.loopback.active_runs(), 1);

    let revoked = http
        .get(format!("{base}/v1/models"))
        .bearer_auth(&token1)
        .send()
        .await
        .expect("revoked token");
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);

    // lease2 still works
    let ok2 = http
        .get(format!("{base}/v1/models"))
        .header("x-api-key", lease2.token())
        .send()
        .await
        .expect("lease2 models");
    assert_eq!(ok2.status(), StatusCode::OK);
    let ok2_json: Value = ok2.json().await.expect("json");
    assert_eq!(ok2_json["data"][0]["id"], "resp-model");

    // Release last lease -> server stops and port refuses new connections
    lease2.release().await;
    assert!(!harness.loopback.is_running());
    assert_eq!(harness.loopback.active_runs(), 0);
    assert!(harness.loopback.port().is_none());
    let connect = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
    assert!(
        connect.is_err(),
        "loopback port {port} should be closed after last run exits"
    );

    // Can cleanly start again for a subsequent external run
    let lease3 = harness
        .loopback
        .acquire(run_for("s3", "t3", model_ref("up-chat", "chat-model")))
        .await
        .expect("lease3");
    assert!(harness.loopback.is_running());
    lease3.release().await;
    assert!(!harness.loopback.is_running());
}

// ---------------------------------------------------------------------------
// Model aliases, x-* headers ignored for routing, and Auto model support
// ---------------------------------------------------------------------------

#[tokio::test]
async fn model_aliases_and_client_hints_ignored_for_routing() {
    let harness = build_harness(false, Vec::new()).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "real-session",
            "real-turn",
            model_ref("up-chat", "chat-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    for alias in ["sonnet", "opus", "haiku", "claude-sonnet-4-5"] {
        let resp = http
            .post(format!("{}/v1/messages", lease.base_url()))
            .header("x-api-key", lease.token())
            .header("x-session-id", "spoofed-session")
            .header("x-route-model", "up-msg/msg-model")
            .json(&json!({
                "model": alias,
                "max_tokens": 64,
                "stream": false,
                "messages": [{"role": "user", "content": "ping"}]
            }))
            .send()
            .await
            .expect("alias request");
        assert_eq!(resp.status(), StatusCode::OK);
        let body: Value = resp.json().await.expect("json");
        // Echoes client's requested alias in response
        assert_eq!(body["model"], alias);
        assert!(
            body["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .contains("from chat")
        );
    }

    // Verify every upstream call hit up-chat/chat-model with the provider key
    let captured = harness.upstream.state.captured();
    assert_eq!(captured.len(), 4);
    for req in &captured {
        assert_eq!(req.path, "/chat/chat/completions");
        assert_eq!(req.body["model"], "chat-model");
        assert_eq!(req.auth, "Bearer provider-secret-up-chat");
    }

    // Usage attributed to the token's real session/turn, NOT spoofed headers
    let records = harness.usage.records();
    assert_eq!(records.len(), 4);
    for rec in &records {
        assert_eq!(rec.source, UsageSource::ExternalAgent);
        assert_eq!(
            rec.session_id.as_ref().map(|s| s.as_str()),
            Some("real-session")
        );
        assert_eq!(rec.turn_id.as_ref().map(|t| t.as_str()), Some("real-turn"));
    }

    lease.release().await;

    // Auto model routing through loopback
    let auto_lease = harness
        .loopback
        .acquire(run_for("auto-sess", "auto-turn", ModelRef::auto()))
        .await
        .expect("auto lease");
    let models_json: Value = http
        .get(format!("{}/v1/models", auto_lease.base_url()))
        .bearer_auth(auto_lease.token())
        .send()
        .await
        .expect("auto models")
        .json()
        .await
        .expect("json");
    assert_eq!(models_json["data"][0]["id"], "auto");

    let auto_resp = http
        .post(format!("{}/v1/responses", auto_lease.base_url()))
        .bearer_auth(auto_lease.token())
        .json(&json!({
            "model": "o3",
            "stream": false,
            "input": "What is 2+2?"
        }))
        .send()
        .await
        .expect("auto call");
    assert_eq!(auto_resp.status(), StatusCode::OK);
    let auto_body: Value = auto_resp.json().await.expect("auto body");
    assert_eq!(auto_body["model"], "o3");
    assert!(
        auto_body["output_text"]
            .as_str()
            .unwrap_or_default()
            .contains("from chat")
    );
    auto_lease.release().await;
}

// ---------------------------------------------------------------------------
// Hosted Search Interception & Stripping (DES-G4-051)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn hosted_search_stripped_when_no_backend_configured() {
    let harness = build_harness(false, Vec::new()).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-strip",
            "t-strip",
            model_ref("up-chat-search", "search-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    // 1. OpenAI Responses with web_search_preview + forced tool_choice
    let resp = http
        .post(format!("{}/v1/responses", lease.base_url()))
        .bearer_auth(lease.token())
        .json(&json!({
            "model": "gpt-5",
            "stream": false,
            "input": "Latest Rust news",
            "tools": [{"type": "web_search_preview"}],
            "tool_choice": {"type": "web_search_preview"}
        }))
        .send()
        .await
        .expect("responses strip");
    assert_eq!(resp.status(), StatusCode::OK);

    // 2. Anthropic Messages with web_search_20250305 + forced tool_choice
    let resp = http
        .post(format!("{}/v1/messages", lease.base_url()))
        .header("x-api-key", lease.token())
        .json(&json!({
            "model": "sonnet",
            "max_tokens": 128,
            "stream": false,
            "messages": [{"role": "user", "content": "Latest Rust news"}],
            "tools": [{"type": "web_search_20250305", "name": "web_search"}],
            "tool_choice": {"type": "tool", "name": "web_search"}
        }))
        .send()
        .await
        .expect("messages strip");
    assert_eq!(resp.status(), StatusCode::OK);

    // Verify neither upstream request included a web_search tool or forced tool_choice
    let captured = harness.upstream.state.captured();
    assert_eq!(captured.len(), 2);
    for req in &captured {
        assert!(
            req.body.get("tools").is_none(),
            "hosted search tool must be stripped: {}",
            req.body
        );
        assert!(
            req.body.get("tool_choice").is_none(),
            "tool_choice targeting stripped search must reset to auto: {}",
            req.body
        );
    }
    assert!(harness.upstream.state.exa_queries().is_empty());

    lease.release().await;
}

#[tokio::test]
async fn hosted_search_intercepted_for_responses_and_messages_non_stream_and_stream() {
    let harness = build_harness(true, Vec::new()).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-search",
            "t-search",
            model_ref("up-chat-search", "search-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    // 1. Responses non-stream interception
    let resp = http
        .post(format!("{}/v1/responses", lease.base_url()))
        .bearer_auth(lease.token())
        .json(&json!({
            "model": "gpt-5",
            "stream": false,
            "input": "Tell me about Rust 1.97",
            "tools": [{"type": "web_search", "filters": {"allowed_domains": ["rust-lang.org"]}}]
        }))
        .send()
        .await
        .expect("responses search");
    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.expect("responses search json");
    let output = body["output"].as_array().expect("output array");
    let ws = output
        .iter()
        .find(|item| item["type"] == "web_search_call")
        .expect("web_search_call item synthesized");
    assert_eq!(ws["status"], "completed");
    assert_eq!(ws["action"]["type"], "search");
    assert_eq!(ws["action"]["query"], "rust 1.97 edition 2024");
    assert_eq!(
        ws["action"]["sources"][0]["url"],
        "https://blog.rust-lang.org/rust-1.97"
    );
    assert!(
        body["output_text"]
            .as_str()
            .unwrap_or_default()
            .contains("Grounded answer about Rust 1.97")
    );

    // Verify untrusted header was injected in tool message (never system!)
    let captured = harness.upstream.state.captured();
    assert_eq!(captured.len(), 2);
    let second_msgs = captured[1].body["messages"].as_array().unwrap();
    let tool_msg = second_msgs
        .iter()
        .find(|m| m["role"] == "tool")
        .expect("tool result message");
    assert!(
        tool_msg["content"]
            .as_str()
            .unwrap_or_default()
            .contains(UNTRUSTED_HEADER)
    );
    assert!(
        !second_msgs.iter().any(|m| {
            m["role"] == "system"
                && m["content"]
                    .as_str()
                    .unwrap_or_default()
                    .contains(UNTRUSTED_HEADER)
        }),
        "untrusted web content must never enter system prompt"
    );

    // 2. Responses streaming interception
    let resp = http
        .post(format!("{}/v1/responses", lease.base_url()))
        .bearer_auth(lease.token())
        .json(&json!({
            "model": "gpt-5",
            "stream": true,
            "input": "Tell me about Rust 1.97",
            "tools": [{"type": "web_search_preview"}]
        }))
        .send()
        .await
        .expect("responses stream search");
    assert_eq!(resp.status(), StatusCode::OK);
    let sse = resp.text().await.expect("sse");
    assert!(
        sse.contains("event: response.web_search_call.completed"),
        "{sse}"
    );
    assert!(sse.contains("\"type\":\"web_search_call\""), "{sse}");
    assert!(sse.contains("Grounded answer about Rust 1.97"), "{sse}");
    assert!(sse.contains("event: response.completed"), "{sse}");

    // 3. Messages non-stream interception
    let resp = http
        .post(format!("{}/v1/messages", lease.base_url()))
        .header("x-api-key", lease.token())
        .json(&json!({
            "model": "sonnet",
            "max_tokens": 256,
            "stream": false,
            "messages": [{"role": "user", "content": "Tell me about Rust 1.97"}],
            "tools": [{"type": "web_search_20250305", "name": "web_search", "max_uses": 2}]
        }))
        .send()
        .await
        .expect("messages search");
    assert_eq!(resp.status(), StatusCode::OK);
    let msg_body: Value = resp.json().await.expect("msg json");
    let content = msg_body["content"].as_array().expect("content array");
    let srv_use = content
        .iter()
        .find(|block| block["type"] == "server_tool_use")
        .expect("server_tool_use synthesized");
    assert_eq!(srv_use["name"], "web_search");
    assert_eq!(srv_use["input"]["query"], "rust 1.97 edition 2024");
    let srv_res = content
        .iter()
        .find(|block| block["type"] == "web_search_tool_result")
        .expect("web_search_tool_result synthesized");
    assert_eq!(srv_res["tool_use_id"], srv_use["id"]);
    assert_eq!(
        srv_res["content"][0]["url"],
        "https://blog.rust-lang.org/rust-1.97"
    );
    assert!(
        srv_res["content"][0]["encrypted_content"]
            .as_str()
            .unwrap_or_default()
            .contains(UNTRUSTED_HEADER)
    );
    assert!(content.iter().any(|block| {
        block["type"] == "text"
            && block["text"]
                .as_str()
                .unwrap_or_default()
                .contains("Grounded answer about Rust 1.97")
    }));

    // 4. Messages streaming interception
    let resp = http
        .post(format!("{}/v1/messages", lease.base_url()))
        .header("x-api-key", lease.token())
        .json(&json!({
            "model": "sonnet",
            "max_tokens": 256,
            "stream": true,
            "messages": [{"role": "user", "content": "Tell me about Rust 1.97"}],
            "tools": [{"type": "web_search_20250305", "name": "web_search"}]
        }))
        .send()
        .await
        .expect("messages stream search");
    assert_eq!(resp.status(), StatusCode::OK);
    let msg_sse = resp.text().await.expect("msg sse");
    assert!(
        msg_sse.contains("\"type\":\"server_tool_use\""),
        "{msg_sse}"
    );
    assert!(
        msg_sse.contains("\"type\":\"web_search_tool_result\""),
        "{msg_sse}"
    );
    assert!(
        msg_sse.contains("Grounded answer about Rust 1.97"),
        "{msg_sse}"
    );
    assert!(msg_sse.contains("event: message_stop"), "{msg_sse}");

    // Mock Exa backend was actually called 4 times (once per test request)
    let exa_queries = harness.upstream.state.exa_queries();
    assert_eq!(exa_queries.len(), 4);
    assert_eq!(exa_queries[0]["query"], "rust 1.97 edition 2024");
    assert_eq!(exa_queries[0]["includeDomains"], json!(["rust-lang.org"]));

    // Usage records for every upstream round carry source = external_agent
    let records = harness.usage.records();
    assert_eq!(records.len(), 8);
    assert!(
        records
            .iter()
            .all(|r| r.source == UsageSource::ExternalAgent)
    );

    lease.release().await;
}

// ---------------------------------------------------------------------------
// OpenAI Chat upstream 4 stop sequences cap
// ---------------------------------------------------------------------------

#[tokio::test]
async fn openai_chat_upstream_caps_stop_sequences_at_four() {
    let harness = build_harness(false, Vec::new()).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-stop",
            "t-stop",
            model_ref("up-chat", "chat-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    let resp = http
        .post(format!("{}/v1/messages", lease.base_url()))
        .header("x-api-key", lease.token())
        .json(&json!({
            "model": "sonnet",
            "max_tokens": 64,
            "stream": false,
            "stop_sequences": ["s1", "s2", "s3", "s4", "s5", "s6"],
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("stop sequences request");
    assert_eq!(resp.status(), StatusCode::OK);

    let captured = harness.upstream.state.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].body["stop"], json!(["s1", "s2", "s3", "s4"]));

    lease.release().await;
}

// ---------------------------------------------------------------------------
// Budget accounting for loopback calls
// ---------------------------------------------------------------------------

#[tokio::test]
async fn loopback_calls_charge_budgets_and_record_external_agent_source() {
    let budgets = vec![Budget {
        id: "total-daily".to_string(),
        scope: BudgetScope::Total,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Day,
        limit_usd: "10.00".to_string(),
    }];
    let harness = build_harness(false, budgets).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-budget",
            "t-budget",
            model_ref("up-chat", "chat-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    let resp = http
        .post(format!("{}/v1/chat/completions", lease.base_url()))
        .bearer_auth(lease.token())
        .json(&json!({
            "model": "gpt-4o",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("budget call");
    assert_eq!(resp.status(), StatusCode::OK);

    let records = harness.usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].source, UsageSource::ExternalAgent);
    assert_eq!(records[0].input_tokens, Some(11));
    assert_eq!(records[0].output_tokens, Some(7));

    // Verify budget ledger was settled with non-zero spend (11 * $1/M + 7 * $2/M > 0)
    let statuses = harness.gateway.budget_status();
    assert_eq!(statuses.len(), 1);
    assert_ne!(statuses[0].spent_usd, "0");
    assert_eq!(statuses[0].reserved_usd, "0");
    let _ = &harness.ledger;

    lease.release().await;
}

#[tokio::test]
async fn loopback_guest_lease_over_budget_never_charges_paid_model() {
    // G6 T3: lease kiểu guest VM (token loopback gắn session thật) không
    // bypass ngân sách. Với hạn tổng bằng 0, cuộc gọi tới model paid không
    // được phát sinh chi phí: hoặc bị chặn 402, hoặc hạ xuống model free —
    // và mọi usage record đều gắn đúng session của lease.
    let budgets = vec![Budget {
        id: "total-zero".to_string(),
        scope: BudgetScope::Total,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Day,
        limit_usd: "0".to_string(),
    }];
    let harness = build_harness(false, budgets).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-vm-guest",
            "vm-gateway-s-vm-guest",
            model_ref("up-chat", "chat-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();
    let resp = http
        .post(format!("{}/v1/chat/completions", lease.base_url()))
        .bearer_auth(lease.token())
        .json(&json!({
            "model": "gpt-4o",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("over-budget call");
    let statuses = harness.gateway.budget_status();
    assert_eq!(statuses.len(), 1);
    assert_eq!(
        statuses[0].spent_usd,
        "0",
        "guest không được phát sinh chi phí paid khi vượt ngân sách (HTTP {})",
        resp.status()
    );
    let records = harness.usage.records();
    assert!(
        records.iter().all(|r| r
            .session_id
            .as_ref()
            .is_some_and(|s| s.as_str() == "s-vm-guest")),
        "mọi usage record phải gắn với session của lease: {records:?}"
    );
    lease.release().await;
}

// ---------------------------------------------------------------------------
// Overhead measurement excluding upstream (NFR-M2-001)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn translation_streams_each_client_protocol_to_a_fast_upstream() {
    let harness = build_harness_with_policy(
        false,
        Vec::new(),
        GatewayPolicy {
            adaptive_pacing: false,
            ..GatewayPolicy::default()
        },
    )
    .await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-translate",
            "t-translate",
            model_ref("up-chat-fast", "fast-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    for client_proto in ["chat", "responses", "messages"] {
        let (path, payload) = client_payload(client_proto, true);
        let resp = http
            .post(format!("{}{path}", lease.base_url()))
            .bearer_auth(lease.token())
            .json(&payload)
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK, "{client_proto}");
        let body = String::from_utf8_lossy(&resp.bytes().await.unwrap()).into_owned();
        assert!(body.contains("ok"), "{client_proto}: {body}");
    }

    lease.release().await;
}

#[tokio::test]
#[ignore = "measurement: p95 translation overhead; run with --ignored on an idle machine"]
async fn translation_overhead_p50_p95_within_budget() {
    // Đo overhead dịch giao thức (NFR-M2-001), không đo pacing có chủ đích
    // 50 ms/lần gọi của policy mặc định P1.
    let harness = build_harness_with_policy(
        false,
        Vec::new(),
        GatewayPolicy {
            adaptive_pacing: false,
            ..GatewayPolicy::default()
        },
    )
    .await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-bench",
            "t-bench",
            model_ref("up-chat-fast", "fast-model"),
        ))
        .await
        .expect("lease");
    let http = reqwest::Client::new();

    // Measure baseline direct upstream round-trip on the same machine so we
    // can subtract upstream + HTTP loopback transport cost cleanly.
    let direct_url = format!("{}/chat-fast/chat/completions", harness.upstream.base_url);
    let direct_body = json!({
        "model": "fast-model",
        "stream": true,
        "messages": [{"role": "user", "content": "hi"}]
    });
    // Warm up connection pools.
    for _ in 0..5 {
        let _ = http
            .post(&direct_url)
            .json(&direct_body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
    }
    let mut direct_us = Vec::with_capacity(40);
    for _ in 0..40 {
        let start = Instant::now();
        let _ = http
            .post(&direct_url)
            .json(&direct_body)
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap();
        direct_us.push(start.elapsed().as_secs_f64() * 1_000.0);
    }
    direct_us.sort_by(|a, b| a.total_cmp(b));
    let baseline_p50_ms = percentile(&direct_us, 50);

    for client_proto in ["chat", "responses", "messages"] {
        let (path, payload) = client_payload(client_proto, true);
        let url = format!("{}{path}", lease.base_url());
        // Warm up.
        for _ in 0..5 {
            let resp = http
                .post(&url)
                .bearer_auth(lease.token())
                .json(&payload)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = resp.bytes().await.unwrap();
        }
        let mut overhead_ms = Vec::with_capacity(40);
        for _ in 0..40 {
            let start = Instant::now();
            let resp = http
                .post(&url)
                .bearer_auth(lease.token())
                .json(&payload)
                .send()
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = resp.bytes().await.unwrap();
            let total_ms = start.elapsed().as_secs_f64() * 1_000.0;
            overhead_ms.push((total_ms - baseline_p50_ms).max(0.0));
        }
        overhead_ms.sort_by(|a, b| a.total_cmp(b));
        let p50 = percentile(&overhead_ms, 50);
        let p95 = percentile(&overhead_ms, 95);
        eprintln!(
            "loopback overhead [{client_proto} -> chat, stream]: baseline_p50={baseline_p50_ms:.3}ms p50={p50:.3}ms p95={p95:.3}ms"
        );
        // NFR-M2-001 target is < 5 ms p95; generous 25 ms CI assertion avoids
        // scheduler-jitter flakes while real numbers are printed above.
        assert!(
            p95 < 25.0,
            "{client_proto} loopback overhead p95 {p95:.3}ms exceeded 25 ms CI cap"
        );
    }

    lease.release().await;
}

// ---------------------------------------------------------------------------
// Adversarial auth, body handling and disconnect cancellation (P5)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn auth_query_token_invalid_bodies_and_wrong_routes_fail_cleanly() {
    let harness = build_harness(false, Vec::new()).await;
    let lease = harness
        .loopback
        .acquire(run_for(
            "s-sec",
            "t-sec",
            model_ref("up-chat", "chat-model"),
        ))
        .await
        .expect("lease");
    let lease2 = harness
        .loopback
        .acquire(run_for(
            "s-keep",
            "t-keep",
            model_ref("up-chat", "chat-model"),
        ))
        .await
        .expect("lease2");
    let token = lease.token().to_string();
    let provider_key = "provider-secret-up-chat";
    let base = lease.base_url();
    let http = reqwest::Client::new();

    // A token in the query string is never accepted.
    for url in [
        format!("{base}/v1/models?token={token}"),
        format!("{base}/v1/models?api_key={token}"),
    ] {
        let resp = http.get(&url).send().await.expect("query token");
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
        let text = resp.text().await.unwrap_or_default();
        assert!(!text.contains(&token), "{text}");
        assert!(!text.contains(provider_key), "{text}");
    }

    // Missing, empty and malformed Authorization headers are rejected.
    for header_value in ["", "Bearer", "Bearer   ", "Basic abc"] {
        let resp = http
            .get(format!("{base}/v1/models"))
            .header(header::AUTHORIZATION, header_value)
            .send()
            .await
            .expect("header check");
        assert_eq!(
            resp.status(),
            StatusCode::UNAUTHORIZED,
            "value={header_value:?}"
        );
        let text = resp.text().await.unwrap_or_default();
        assert!(!text.contains(&token), "{text}");
    }

    // Valid token but unknown path or wrong method.
    let resp = http
        .get(format!("{base}/v1/unknown"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("unknown path");
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    let resp = http
        .get(format!("{base}/v1/chat/completions"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("wrong method get");
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);
    let resp = http
        .post(format!("{base}/v1/models"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("wrong method post");
    assert_eq!(resp.status(), StatusCode::METHOD_NOT_ALLOWED);

    // Invalid JSON is a clean 400 that leaks neither the token nor keys.
    let resp = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(&token)
        .header(header::CONTENT_TYPE, "application/json")
        .body("{not-json")
        .send()
        .await
        .expect("invalid json");
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    let text = resp.text().await.unwrap_or_default();
    assert!(!text.contains(&token), "{text}");
    assert!(!text.contains(provider_key), "{text}");

    // Oversized bodies are rejected with a 4xx without panicking or leaking.
    let oversized = vec![b'x'; windagent_gateway::MAX_REQUEST_BODY_BYTES + 16];
    let resp = http
        .post(format!("{base}/v1/chat/completions"))
        .bearer_auth(&token)
        .body(oversized)
        .send()
        .await
        .expect("oversized body");
    assert!(
        resp.status().is_client_error(),
        "unexpected status {}",
        resp.status()
    );
    let text = resp.text().await.unwrap_or_default();
    assert!(!text.contains(&token), "{text}");
    assert!(!text.contains(provider_key), "{text}");

    // The server is still healthy after the bad inputs.
    let resp = http
        .get(format!("{base}/v1/models"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("models after bad inputs");
    assert_eq!(resp.status(), StatusCode::OK);

    // Dropping a lease revokes its token without affecting another lease.
    drop(lease);
    let revoked = http
        .get(format!("{base}/v1/models"))
        .bearer_auth(&token)
        .send()
        .await
        .expect("dropped lease token");
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);
    let text = revoked.text().await.unwrap_or_default();
    assert!(!text.contains(&token), "{text}");
    let still_ok = http
        .get(format!("{base}/v1/models"))
        .bearer_auth(lease2.token())
        .send()
        .await
        .expect("other lease");
    assert_eq!(still_ok.status(), StatusCode::OK);
    lease2.release().await;
}

#[tokio::test]
async fn concurrent_leases_are_isolated_and_client_model_is_ignored() {
    let harness = build_harness(false, Vec::new()).await;
    let lease_a = harness
        .loopback
        .acquire(run_for("s-a", "t-a", model_ref("up-chat", "chat-model")))
        .await
        .expect("lease a");
    let lease_b = harness
        .loopback
        .acquire(run_for("s-b", "t-b", model_ref("up-resp", "resp-model")))
        .await
        .expect("lease b");
    let http = reqwest::Client::new();

    // Client sends a spoofed model and routing headers through lease A.
    let resp = http
        .post(format!("{}/v1/chat/completions", lease_a.base_url()))
        .bearer_auth(lease_a.token())
        .header("x-route-model", "up-resp/resp-model")
        .json(&json!({
            "model": "up-resp/resp-model",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("lease a call");
    assert_eq!(resp.status(), StatusCode::OK);

    // Client sends a spoofed model through lease B.
    let resp = http
        .post(format!("{}/v1/responses", lease_b.base_url()))
        .bearer_auth(lease_b.token())
        .json(&json!({
            "model": "chat-model",
            "stream": false,
            "input": "hi"
        }))
        .send()
        .await
        .expect("lease b call");
    assert_eq!(resp.status(), StatusCode::OK);

    let captured = harness.upstream.state.captured();
    assert_eq!(captured.len(), 2);
    assert_eq!(captured[0].path, "/chat/chat/completions");
    assert_eq!(captured[0].body["model"], "chat-model");
    assert_eq!(captured[0].auth, "Bearer provider-secret-up-chat");
    assert_eq!(captured[1].path, "/resp/responses");
    assert_eq!(captured[1].body["model"], "resp-model");
    assert_eq!(captured[1].auth, "Bearer provider-secret-up-resp");

    let records = harness.usage.records();
    assert_eq!(records.len(), 2);
    let sessions: Vec<Option<&str>> = records
        .iter()
        .map(|record| record.session_id.as_ref().map(|id| id.as_str()))
        .collect();
    assert!(sessions.contains(&Some("s-a")), "{sessions:?}");
    assert!(sessions.contains(&Some("s-b")), "{sessions:?}");

    // Revoking lease A must not make lease B usable with A's token or affect B.
    let token_a = lease_a.token().to_string();
    lease_a.release().await;
    let rejected = http
        .post(format!("{}/v1/chat/completions", lease_b.base_url()))
        .bearer_auth(&token_a)
        .json(&json!({
            "model": "chat-model",
            "stream": false,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("revoked token on other lease");
    assert_eq!(rejected.status(), StatusCode::UNAUTHORIZED);
    let text = rejected.text().await.unwrap_or_default();
    assert!(!text.contains(&token_a), "{text}");
    let ok_b = http
        .get(format!("{}/v1/models", lease_b.base_url()))
        .bearer_auth(lease_b.token())
        .send()
        .await
        .expect("lease b models");
    assert_eq!(ok_b.status(), StatusCode::OK);
    let body: Value = ok_b.json().await.expect("json");
    assert_eq!(body["data"][0]["id"], "resp-model");
    lease_b.release().await;
}

#[tokio::test]
async fn client_disconnect_cancels_upstream_stream_and_finishes_cleanly() {
    let disconnects = Arc::new(AtomicUsize::new(0));
    let starts = Arc::new(AtomicUsize::new(0));
    let state = (Arc::clone(&disconnects), Arc::clone(&starts));
    let app = Router::new()
        .route(
            "/chat/chat/completions",
            post(
                |State(state): State<(Arc<AtomicUsize>, Arc<AtomicUsize>)>| async move {
                    let (disconnects, starts) = state;
                    starts.fetch_add(1, Ordering::SeqCst);
                    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
                    tokio::spawn(async move {
                        for tick in 0.. {
                            let chunk = sse_frame(&json!({
                                "choices": [{"index": 0, "delta": {"content": format!("tick{tick} ")}, "finish_reason": null}]
                            }));
                            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                                disconnects.fetch_add(1, Ordering::SeqCst);
                                return;
                            }
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                    });
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .header(header::CACHE_CONTROL, "no-cache")
                        .body(Body::from_stream(futures_util::stream::poll_fn(
                            move |cx| rx.poll_recv(cx),
                        )))
                        .unwrap()
                },
            ),
        )
        .with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind forever upstream");
    let address = listener.local_addr().expect("local addr");
    let upstream_task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let temp = TempDir::new();
    let catalog_path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(catalog_path.parent().unwrap()).unwrap();
    std::fs::write(
        &catalog_path,
        json!({
            "providers": [{
                "id": "up-forever",
                "name": "Forever",
                "protocol": "openai_chat",
                "base_url": format!("http://{address}/chat"),
                "auth": "bearer"
            }],
            "models": [{
                "provider_id": "up-forever",
                "model_id": "forever-model",
                "display_name": "Forever",
                "context_window": 100000,
                "supports_tools": true
            }]
        })
        .to_string(),
    )
    .unwrap();
    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&ProviderId::from("up-forever"), "provider-secret-forever");
    let usage = Arc::new(RecordingSink::default());
    let policy = GatewayPolicy {
        adaptive_pacing: false,
        ..GatewayPolicy::default()
    };
    let gateway = Arc::new(
        Gateway::new(
            GatewayConfig::new(catalog_path, Profile::Dev)
                .with_idle_timeout(Duration::from_secs(5))
                .with_max_attempts(1)
                .with_policy(policy),
            keys,
            Arc::clone(&usage) as Arc<dyn UsageSink>,
        )
        .expect("gateway"),
    );
    let loopback = LoopbackGateway::new(Arc::clone(&gateway));
    let lease = loopback
        .acquire(run_for(
            "s-disc",
            "t-disc",
            model_ref("up-forever", "forever-model"),
        ))
        .await
        .expect("lease");

    let http = reqwest::Client::new();
    let response = http
        .post(format!("{}/v1/chat/completions", lease.base_url()))
        .bearer_auth(lease.token())
        .json(&json!({
            "model": "forever-model",
            "stream": true,
            "messages": [{"role": "user", "content": "hi"}]
        }))
        .send()
        .await
        .expect("stream request");
    assert_eq!(response.status(), StatusCode::OK);
    let mut bytes = response.bytes_stream();
    let mut accumulated = String::new();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Some(chunk) = bytes.next().await {
            let chunk = chunk.expect("chunk error");
            accumulated.push_str(&String::from_utf8_lossy(&chunk));
            if accumulated.contains("tick") {
                break;
            }
        }
    })
    .await
    .expect("first content chunk timed out");
    assert!(
        accumulated.contains("tick"),
        "unexpected stream: {accumulated}"
    );
    drop(bytes);

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if disconnects.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("upstream stream was not cancelled after client disconnect");

    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let records = usage.records();
            if records
                .iter()
                .any(|record| record.error == Some(windagent_gateway_api::CallFailure::Cancelled))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("gateway task did not finish with a Cancelled usage record");

    lease.release().await;
    upstream_task.abort();
}

fn percentile(sorted: &[f64], pct: usize) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() * pct).div_ceil(100)).saturating_sub(1);
    sorted[idx.min(sorted.len() - 1)]
}
