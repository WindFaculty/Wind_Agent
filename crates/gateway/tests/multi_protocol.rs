mod common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::extract::ws::{Message as WsMessage, WebSocket, WebSocketUpgrade};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use common::{RecordingSink, TempDir, collect};
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    AutoResolveInput, FinishReason, Gateway, GatewayConfig, GatewayError, MemoryCredentials,
    Message, ModelEvent, ModelRequest, NoopUsageSink, Part, Provider, ReasoningEffort, Role,
    ToolChoice, ToolKindIr, ToolSpec,
};
use windagent_protocol::v3::{
    AuthKind, CallId, ModelId, ModelRef, Protocol, ProviderId, RateLimitSource, SafeU64,
};

#[derive(Clone, Default)]
struct Capture {
    paths: Arc<Mutex<Vec<String>>>,
    gemini_key: Arc<Mutex<Option<String>>>,
    gemini_body: Arc<Mutex<Option<Value>>>,
}

fn sse_response(chunks: &[String]) -> Response {
    let mut payload = String::new();
    for chunk in chunks {
        payload.push_str("data: ");
        payload.push_str(chunk);
        payload.push_str("\n\n");
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .unwrap()
}

#[tokio::test]
async fn gemini_native_adapter_streams_reasoning_text_tools_and_usage_and_refreshes_catalog() {
    let capture = Capture::default();
    let app = Router::new()
        .route(
            "/v1beta/models",
            get(|State(cap): State<Capture>, headers: HeaderMap| async move {
                cap.paths.lock().unwrap().push("GET /v1beta/models".into());
                *cap.gemini_key.lock().unwrap() = headers
                    .get("x-goog-api-key")
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_string);
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "models": [
                                {
                                    "name": "models/gemini-2.5-flash",
                                    "displayName": "Gemini 2.5 Flash",
                                    "inputTokenLimit": 1_048_576,
                                    "outputTokenLimit": 65_536,
                                    "supportedGenerationMethods": ["generateContent", "countTokens"]
                                },
                                {
                                    "name": "models/text-embedding-004",
                                    "displayName": "Text Embedding",
                                    "supportedGenerationMethods": ["embedContent"]
                                }
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/v1beta/models/{spec}",
            post(
                |State(cap): State<Capture>,
                 axum::extract::Path(spec): axum::extract::Path<String>,
                 headers: HeaderMap,
                 body: Bytes| async move {
                    cap.paths
                        .lock()
                        .unwrap()
                        .push(format!("POST /v1beta/models/{spec}"));
                    *cap.gemini_key.lock().unwrap() = headers
                        .get("x-goog-api-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    *cap.gemini_body.lock().unwrap() = serde_json::from_slice(&body).ok();
                    sse_response(&[
                        json!({
                            "responseId": "gem-resp-1",
                            "modelVersion": "gemini-2.5-flash-001",
                            "candidates": [{
                                "content": {
                                    "role": "model",
                                    "parts": [
                                        { "thought": true, "text": "Checking files", "thoughtSignature": "sig-1" },
                                        { "text": "Opening file." }
                                    ]
                                }
                            }]
                        })
                        .to_string(),
                        json!({
                            "candidates": [{
                                "content": {
                                    "role": "model",
                                    "parts": [
                                        { "functionCall": { "name": "read_file", "args": { "path": "README.md" } } }
                                    ]
                                },
                                "finishReason": "STOP"
                            }],
                            "usageMetadata": {
                                "promptTokenCount": 120,
                                "candidatesTokenCount": 45,
                                "thoughtsTokenCount": 18,
                                "cachedContentTokenCount": 10
                            }
                        })
                        .to_string(),
                    ])
                },
            ),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("custom-gemini");
    keys.insert(&provider_id, "AIza-test-gemini-key");

    let usage = Arc::new(RecordingSink::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        keys,
        usage.clone(),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "Custom Gemini".into(),
            protocol: Protocol::GeminiGenerateContent,
            protocols: vec![Protocol::GeminiGenerateContent],
            base_url: format!("http://{addr}"),
            auth: AuthKind::XGoogApiKey,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    // 1. Refresh parses Google's `models` array and skips embed-only entries.
    let count = gateway.refresh(&provider_id).await.expect("gemini refresh");
    assert_eq!(count, 1);
    let entries = gateway.list();
    let model = entries
        .iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "gemini-2.5-flash")
        .expect("gemini-2.5-flash in catalog");
    assert_eq!(model.display_name, "Gemini 2.5 Flash");
    assert_eq!(model.context_window, Some(1_048_576));
    assert_eq!(model.max_output_tokens, Some(65_536));
    assert!(model.supports_tools);
    assert!(
        entries
            .iter()
            .all(|e| e.model_id.as_str() != "text-embedding-004")
    );

    // 2. Streaming call sends sanitized tool schema & x-goog-api-key and parses SSE events.
    let request = ModelRequest {
        call_id: CallId::new("gemini-call-1"),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("gemini-2.5-flash"),
        },
        system: "Be concise.".into(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Read README.md".into())],
        }],
        tools: vec![ToolSpec {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "additionalProperties": false,
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
            kind: ToolKindIr::Function,
        }],
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(1024),
        temperature: Some(0.2),
        reasoning_effort: Some(ReasoningEffort::Medium),
        stop: vec!["END".into()],
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    let (events, err) = collect(gateway.stream(request, CancellationToken::new())).await;
    assert!(err.is_none(), "unexpected error: {err:?}");
    assert_eq!(
        capture.gemini_key.lock().unwrap().as_deref(),
        Some("AIza-test-gemini-key")
    );

    let sent_body = capture.gemini_body.lock().unwrap().clone().unwrap();
    let params_schema = &sent_body["tools"][0]["functionDeclarations"][0]["parameters"];
    assert!(params_schema.get("additionalProperties").is_none());
    assert!(params_schema.get("$schema").is_none());
    assert_eq!(
        sent_body["generationConfig"]["thinkingConfig"]["includeThoughts"],
        true
    );

    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::ReasoningDelta { text, signature }
            if text == "Checking files" && signature.as_deref() == Some("sig-1")
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "Opening file."))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::ToolCallStart { name, .. } if name == "read_file"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::Finish {
            reason: FinishReason::ToolCalls
        }
    )));

    let records = usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].protocol, Some(Protocol::GeminiGenerateContent));
    assert_eq!(records[0].input_tokens, Some(120));
    assert_eq!(records[0].output_tokens, Some(45));
    assert_eq!(records[0].reasoning_tokens, Some(18));
    assert_eq!(records[0].cache_read_tokens, Some(10));

    task.abort();
}

#[tokio::test]
async fn multi_protocol_provider_falls_back_on_404_405_and_persists_all_protocols() {
    let capture = Capture::default();
    let app = Router::new()
        .route(
            "/v1/responses",
            post(|State(cap): State<Capture>| async move {
                cap.paths.lock().unwrap().push("POST /v1/responses".into());
                Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .body(Body::from("not found"))
                    .unwrap()
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|State(cap): State<Capture>| async move {
                cap.paths
                    .lock()
                    .unwrap()
                    .push("POST /v1/chat/completions".into());
                Response::builder()
                    .status(StatusCode::METHOD_NOT_ALLOWED)
                    .body(Body::from("method not allowed"))
                    .unwrap()
            }),
        )
        .route(
            "/v1/messages",
            post(|State(cap): State<Capture>| async move {
                cap.paths.lock().unwrap().push("POST /v1/messages".into());
                let sse = concat!(
                    "event: message_start\n",
                    "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg-1\",\"model\":\"claude-fallback\",\"usage\":{\"input_tokens\":10,\"output_tokens\":0}}}\n\n",
                    "event: content_block_start\n",
                    "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                    "event: content_block_delta\n",
                    "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"fallback-ok\"}}\n\n",
                    "event: message_delta\n",
                    "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                    "event: message_stop\n",
                    "data: {\"type\":\"message_stop\"}\n\n",
                );
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "text/event-stream")
                    .body(Body::from(sse))
                    .unwrap()
            }),
        )
        .route(
            "/v1/models",
            get(|State(cap): State<Capture>| async move {
                cap.paths.lock().unwrap().push("GET /v1/models".into());
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "data": [{ "id": "claude-fallback", "name": "Claude Fallback" }]
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("kiraai");
    keys.insert(&provider_id, "kira-secret");

    let usage = Arc::new(RecordingSink::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path.clone(), windagent_protocol::Profile::Dev),
        keys.clone(),
        usage.clone(),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "kiraai".into(),
            protocol: Protocol::OpenaiResponses,
            protocols: vec![
                Protocol::OpenaiResponses,
                Protocol::OpenaiChat,
                Protocol::AnthropicMessages,
                Protocol::GeminiGenerateContent,
                Protocol::Ollama,
            ],
            base_url: format!("http://{addr}/v1"),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    // Persistence round-trip preserves all 5 protocols in order.
    let reloaded = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let persisted = reloaded
        .providers()
        .into_iter()
        .find(|p| p.id == provider_id)
        .expect("reloaded kiraai");
    assert_eq!(
        persisted.supported_protocols(),
        vec![
            Protocol::OpenaiResponses,
            Protocol::OpenaiChat,
            Protocol::AnthropicMessages,
            Protocol::GeminiGenerateContent,
            Protocol::Ollama,
        ]
    );

    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 1);

    let request = ModelRequest {
        call_id: CallId::new("fallback-call-1"),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("claude-fallback"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Hello".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(128),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let (events, err) = collect(gateway.stream(request, CancellationToken::new())).await;
    assert!(err.is_none(), "expected fallback success, got: {err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "fallback-ok"))
    );

    // Tried primary (responses -> 404), then chat (405), succeeded on messages (/v1/messages).
    let tried = capture.paths.lock().unwrap().clone();
    assert_eq!(
        tried,
        vec![
            "GET /v1/models",
            "POST /v1/responses",
            "POST /v1/chat/completions",
            "POST /v1/messages",
        ]
    );
    let records = usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].protocol, Some(Protocol::AnthropicMessages));

    task.abort();
}

/// (label, then three captured OpenCode header values).
type OpenCodeHit = (String, Option<String>, Option<String>, Option<String>);

#[derive(Clone, Default)]
struct OpenCodeCapture {
    hits: Arc<Mutex<Vec<OpenCodeHit>>>,
}

impl OpenCodeCapture {
    fn record(&self, label: String, headers: &HeaderMap) {
        let auth = headers
            .get(header::AUTHORIZATION)
            .or_else(|| headers.get("x-api-key"))
            .or_else(|| headers.get("x-goog-api-key"))
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let session = headers
            .get("x-opencode-session")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let ua = headers
            .get(header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        self.hits.lock().unwrap().push((label, auth, session, ua));
    }
}

fn chat_sse(text: &str) -> Response {
    let payload = format!(
        "data: {}\n\ndata: {}\n\ndata: [DONE]\n\n",
        json!({
            "id": "chatcmpl-oc",
            "model": "kimi-k3",
            "choices": [{ "index": 0, "delta": { "content": text } }]
        }),
        json!({
            "id": "chatcmpl-oc",
            "choices": [{ "index": 0, "delta": {}, "finish_reason": "stop" }],
            "usage": { "prompt_tokens": 5, "completion_tokens": 2 }
        }),
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .unwrap()
}

fn responses_sse(text: &str) -> Response {
    let payload = format!(
        "event: response.created\ndata: {}\n\nevent: response.output_text.delta\ndata: {}\n\nevent: response.completed\ndata: {}\n\n",
        json!({ "type": "response.created", "response": { "id": "resp-oc", "model": "gpt-6-luna" } }),
        json!({ "type": "response.output_text.delta", "delta": text }),
        json!({
            "type": "response.completed",
            "response": {
                "id": "resp-oc",
                "status": "completed",
                "output": [],
                "usage": { "input_tokens": 6, "output_tokens": 3 }
            }
        }),
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .unwrap()
}

fn messages_sse(text: &str) -> Response {
    let payload = format!(
        "event: message_start\ndata: {}\n\nevent: content_block_delta\ndata: {}\n\nevent: message_delta\ndata: {}\n\nevent: message_stop\ndata: {}\n\n",
        json!({ "type": "message_start", "message": { "id": "msg-oc", "model": "qwen4-max", "usage": { "input_tokens": 7, "output_tokens": 0 } } }),
        json!({ "type": "content_block_delta", "index": 0, "delta": { "type": "text_delta", "text": text } }),
        json!({ "type": "message_delta", "delta": { "stop_reason": "end_turn" }, "usage": { "output_tokens": 4 } }),
        json!({ "type": "message_stop" }),
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(payload))
        .unwrap()
}

fn gemini_sse(text: &str) -> Response {
    sse_response(&[json!({
        "responseId": "gem-oc",
        "modelVersion": "gemini-4-argon",
        "candidates": [{
            "content": { "role": "model", "parts": [{ "text": text }] },
            "finishReason": "STOP"
        }],
        "usageMetadata": { "promptTokenCount": 8, "candidatesTokenCount": 5 }
    })
    .to_string()])
}

#[tokio::test]
async fn opencode_go_routes_each_model_directly_to_native_protocol_with_headers() {
    let capture = OpenCodeCapture::default();
    let app = Router::new()
        .route(
            "/inference/go/v1/models",
            get(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("GET /inference/go/v1/models".into(), &headers);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "data": [
                                    { "id": "kimi-k3", "name": "Kimi K3" },
                                    { "id": "gpt-6-luna", "name": "GPT-6 Luna" },
                                    { "id": "qwen4-max", "name": "Qwen4 Max" },
                                    { "id": "minimax-m3", "name": "MiniMax-M3" },
                                    { "id": "gemini-4-argon", "name": "Gemini 4 Argon" },
                                    { "id": "subq-savant-1.4-free", "name": "SubQ Savant 1.4 Free" }
                                ]
                            })
                            .to_string(),
                        ))
                        .unwrap()
                },
            ),
        )
        .route(
            "/inference/go/openai/v1/chat/completions",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record(
                        "POST /inference/go/openai/v1/chat/completions".into(),
                        &headers,
                    );
                    chat_sse("go-chat-ok")
                },
            ),
        )
        .route(
            "/inference/go/openai/v1/responses",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("POST /inference/go/openai/v1/responses".into(), &headers);
                    responses_sse("go-responses-ok")
                },
            ),
        )
        .route(
            "/inference/go/anthropic/v1/messages",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("POST /inference/go/anthropic/v1/messages".into(), &headers);
                    messages_sse("go-anthropic-ok")
                },
            ),
        )
        .route(
            "/inference/go/google/v1beta/models/{spec}",
            post(
                |State(cap): State<OpenCodeCapture>,
                 axum::extract::Path(spec): axum::extract::Path<String>,
                 headers: HeaderMap| async move {
                    cap.record(
                        format!("POST /inference/go/google/v1beta/models/{spec}"),
                        &headers,
                    );
                    gemini_sse("go-gemini-ok")
                },
            ),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("opencode-go-local");
    keys.insert(&provider_id, "oc_sk_test_go");

    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "OpenCode Go Local".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![
                Protocol::OpenaiChat,
                Protocol::OpenaiResponses,
                Protocol::AnthropicMessages,
                Protocol::GeminiGenerateContent,
            ],
            base_url: format!("http://{addr}/inference/go"),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 6);
    let listed = gateway.list();
    let proto_of = |model_id: &str| {
        listed
            .iter()
            .find(|e| e.provider_id == provider_id && e.model_id.as_str() == model_id)
            .expect(model_id)
            .protocol
    };
    assert_eq!(proto_of("kimi-k3"), Protocol::OpenaiChat);
    assert_eq!(proto_of("gpt-6-luna"), Protocol::OpenaiResponses);
    assert_eq!(proto_of("qwen4-max"), Protocol::AnthropicMessages);
    assert_eq!(proto_of("minimax-m3"), Protocol::AnthropicMessages);
    assert_eq!(proto_of("gemini-4-argon"), Protocol::GeminiGenerateContent);
    assert_eq!(proto_of("subq-savant-1.4-free"), Protocol::OpenaiResponses);

    let meta = windagent_gateway::CallMeta {
        source: windagent_gateway::UsageSource::Internal,
        session_id: Some(windagent_protocol::v3::SessionId::new("sess-oc-1")),
        turn_id: None,
    };

    for (model_id, expected_text) in [
        ("kimi-k3", "go-chat-ok"),
        ("gpt-6-luna", "go-responses-ok"),
        ("qwen4-max", "go-anthropic-ok"),
        ("gemini-4-argon", "go-gemini-ok"),
    ] {
        let req = ModelRequest {
            call_id: CallId::new(format!("call-{model_id}")),
            model: ModelRef {
                provider_id: provider_id.clone(),
                model_id: ModelId::new(model_id),
            },
            system: String::new(),
            messages: vec![Message {
                role: Role::User,
                parts: vec![Part::Text("hi".into())],
            }],
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            max_output_tokens: Some(64),
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        let (events, err) =
            collect(gateway.stream_with_meta(req, meta.clone(), CancellationToken::new())).await;
        assert!(err.is_none(), "{model_id}: {err:?}");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == expected_text)),
            "{model_id}: {events:?}"
        );
    }

    let hits = capture.hits.lock().unwrap().clone();
    assert_eq!(
        hits.len(),
        5,
        "refresh + 4 direct calls with zero fallback retries: {hits:?}"
    );
    assert_eq!(hits[0].0, "GET /inference/go/v1/models");
    assert_eq!(hits[0].1.as_deref(), Some("Bearer oc_sk_test_go"));

    assert_eq!(hits[1].0, "POST /inference/go/openai/v1/chat/completions");
    assert_eq!(hits[1].1.as_deref(), Some("Bearer oc_sk_test_go"));
    assert_eq!(hits[1].2.as_deref(), Some("wa-sess-oc-1"));
    assert!(
        hits[1]
            .3
            .as_deref()
            .unwrap_or_default()
            .starts_with("windagent/")
    );

    assert_eq!(hits[2].0, "POST /inference/go/openai/v1/responses");
    assert_eq!(hits[2].1.as_deref(), Some("Bearer oc_sk_test_go"));
    assert_eq!(hits[2].2.as_deref(), Some("wa-sess-oc-1"));

    assert_eq!(hits[3].0, "POST /inference/go/anthropic/v1/messages");
    assert_eq!(hits[3].1.as_deref(), Some("oc_sk_test_go"));
    assert_eq!(hits[3].2.as_deref(), Some("wa-sess-oc-1"));

    assert_eq!(
        hits[4].0,
        "POST /inference/go/google/v1beta/models/gemini-4-argon:streamGenerateContent"
    );
    assert_eq!(hits[4].1.as_deref(), Some("oc_sk_test_go"));
    assert_eq!(hits[4].2.as_deref(), Some("wa-sess-oc-1"));

    task.abort();
}

#[tokio::test]
async fn opencode_zen_infers_protocols_and_caches_runtime_fallback() {
    let capture = OpenCodeCapture::default();
    let app = Router::new()
        .route(
            "/zen/v1/models",
            get(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("GET /zen/v1/models".into(), &headers);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "data": [
                                    { "id": "claude-haiku-5-5", "name": "Claude Haiku 5.5" },
                                    { "id": "gemini-4-argon", "name": "Gemini 4 Argon" },
                                    { "id": "mystery-zen-model", "name": "Mystery Zen" }
                                ]
                            })
                            .to_string(),
                        ))
                        .unwrap()
                },
            ),
        )
        .route(
            "/zen/v1/chat/completions",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("POST /zen/v1/chat/completions".into(), &headers);
                    Response::builder()
                        .status(StatusCode::BAD_REQUEST)
                        .body(Body::from("model not supported on this endpoint"))
                        .unwrap()
                },
            ),
        )
        .route(
            "/zen/v1/responses",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("POST /zen/v1/responses".into(), &headers);
                    Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Body::from("not found"))
                        .unwrap()
                },
            ),
        )
        .route(
            "/zen/v1/messages",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("POST /zen/v1/messages".into(), &headers);
                    messages_sse("zen-messages-ok")
                },
            ),
        )
        .route(
            "/zen/v1/models/{spec}",
            post(
                |State(cap): State<OpenCodeCapture>,
                 axum::extract::Path(spec): axum::extract::Path<String>,
                 headers: HeaderMap| async move {
                    cap.record(format!("POST /zen/v1/models/{spec}"), &headers);
                    gemini_sse("zen-gemini-ok")
                },
            ),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("opencode-zen-local");
    keys.insert(&provider_id, "oc_sk_test_zen");

    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "OpenCode Zen Local".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![
                Protocol::OpenaiChat,
                Protocol::OpenaiResponses,
                Protocol::AnthropicMessages,
                Protocol::GeminiGenerateContent,
            ],
            base_url: format!("http://{addr}/zen/v1"),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 3);

    let make_req = |call_id: &str, model_id: &str| ModelRequest {
        call_id: CallId::new(call_id),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new(model_id),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("ping".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(64),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    // Known Zen families route directly.
    let (events, err) =
        collect(gateway.stream(make_req("z1", "gemini-4-argon"), CancellationToken::new())).await;
    assert!(err.is_none(), "{err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "zen-gemini-ok"))
    );

    // Unknown model falls back chat (400) -> responses (404) -> messages (200) and gets cached.
    let (events, err) = collect(gateway.stream(
        make_req("z2", "mystery-zen-model"),
        CancellationToken::new(),
    ))
    .await;
    assert!(err.is_none(), "{err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "zen-messages-ok"))
    );

    // Second call to mystery-zen-model skips chat & responses and hits /zen/v1/messages directly.
    let (events, err) = collect(gateway.stream(
        make_req("z3", "mystery-zen-model"),
        CancellationToken::new(),
    ))
    .await;
    assert!(err.is_none(), "{err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "zen-messages-ok"))
    );

    let paths: Vec<String> = capture
        .hits
        .lock()
        .unwrap()
        .iter()
        .map(|h| h.0.clone())
        .collect();
    assert_eq!(
        paths,
        vec![
            "GET /zen/v1/models",
            "POST /zen/v1/models/gemini-4-argon:streamGenerateContent",
            "POST /zen/v1/chat/completions",
            "POST /zen/v1/responses",
            "POST /zen/v1/messages",
            "POST /zen/v1/messages",
        ]
    );

    task.abort();
}

#[test]
fn static_catalog_ships_all_opencode_go_models_with_native_protocols() {
    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        Arc::new(MemoryCredentials::new()),
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let entries = gateway.list();
    let go_models: Vec<_> = entries
        .iter()
        .filter(|e| e.provider_id.as_str() == "opencode-go")
        .collect();
    assert_eq!(go_models.len(), 30);
    let find = |id: &str| {
        go_models
            .iter()
            .find(|e| e.model_id.as_str() == id)
            .unwrap_or_else(|| panic!("missing opencode-go/{id}"))
    };
    assert_eq!(find("kimi-k3").protocol, Protocol::OpenaiChat);
    assert_eq!(
        find("gemini-4-argon").protocol,
        Protocol::GeminiGenerateContent
    );
    assert_eq!(find("qwen3.8-max").protocol, Protocol::AnthropicMessages);
    assert_eq!(find("qwen4-max").protocol, Protocol::AnthropicMessages);
    assert_eq!(find("minimax-m3").protocol, Protocol::AnthropicMessages);
    assert_eq!(
        find("claude-haiku-5-5").protocol,
        Protocol::AnthropicMessages
    );
    assert_eq!(find("qwen3.7-plus").protocol, Protocol::AnthropicMessages);
    assert_eq!(find("qwen3.8-flash").protocol, Protocol::AnthropicMessages);
    assert_eq!(find("grok-4.7").protocol, Protocol::OpenaiResponses);
    assert_eq!(find("gpt-5.6-luna").protocol, Protocol::OpenaiResponses);
    assert_eq!(find("gpt-6-luna").protocol, Protocol::OpenaiResponses);
    assert_eq!(find("muse-ember-1.1").protocol, Protocol::OpenaiResponses);
    assert_eq!(
        find("subq-savant-1.4-free").protocol,
        Protocol::OpenaiResponses
    );
    assert!(find("subq-savant-1.4-free").free);
    assert!(find("iceman-contributor-free").free);
}

#[tokio::test]
async fn google_provider_falls_back_between_native_gemini_and_openai_compat_with_native_auth() {
    let capture = OpenCodeCapture::default();
    let app = Router::new()
        .route(
            "/v1beta/models",
            get(
                |State(cap): State<OpenCodeCapture>,
                 headers: HeaderMap,
                 axum::extract::Query(params): axum::extract::Query<
                    std::collections::HashMap<String, String>,
                >| async move {
                    let page = params.get("pageSize").cloned().unwrap_or_default();
                    cap.record(format!("GET /v1beta/models?pageSize={page}"), &headers);
                    Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Body::from("not found"))
                        .unwrap()
                },
            ),
        )
        .route(
            "/v1beta/openai/models",
            get(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("GET /v1beta/openai/models".into(), &headers);
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "data": [
                                    {
                                        "id": "models/gemini-2.5-flash",
                                        "displayName": "Gemini 2.5 Flash",
                                        "thinking": true
                                    }
                                ]
                            })
                            .to_string(),
                        ))
                        .unwrap()
                },
            ),
        )
        .route(
            "/v1beta/models/{spec}",
            post(
                |State(cap): State<OpenCodeCapture>,
                 axum::extract::Path(spec): axum::extract::Path<String>,
                 headers: HeaderMap| async move {
                    cap.record(format!("POST /v1beta/models/{spec}"), &headers);
                    Response::builder()
                        .status(StatusCode::NOT_FOUND)
                        .body(Body::from("native route unavailable"))
                        .unwrap()
                },
            ),
        )
        .route(
            "/v1beta/openai/chat/completions",
            post(
                |State(cap): State<OpenCodeCapture>, headers: HeaderMap| async move {
                    cap.record("POST /v1beta/openai/chat/completions".into(), &headers);
                    chat_sse("google-openai-compat-ok")
                },
            ),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("gemini-multi");
    keys.insert(&provider_id, "AIza-test-google-multi");

    let usage = Arc::new(RecordingSink::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        keys,
        usage.clone(),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "Google Multi".into(),
            protocol: Protocol::GeminiGenerateContent,
            protocols: vec![Protocol::GeminiGenerateContent, Protocol::OpenaiChat],
            base_url: format!("http://{addr}/v1beta/openai"),
            auth: AuthKind::XGoogApiKey,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    // Refresh tries /v1beta/models?pageSize=1000 (x-goog-api-key) -> 404 -> falls back to
    // /v1beta/openai/models (Bearer), strips `models/` prefix and detects `thinking: true`.
    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 1);
    let listed = gateway.list();
    let entry = listed
        .iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "gemini-2.5-flash")
        .expect("stripped gemini-2.5-flash model id");
    assert!(entry.supports_reasoning);

    let make_req = |call_id: &str| ModelRequest {
        call_id: CallId::new(call_id),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("gemini-2.5-flash"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Hello Gemini".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(64),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    // Call 1 falls back from native Gemini (x-goog-api-key) to OpenAI-compat (Bearer).
    let (events, err) = collect(gateway.stream(make_req("g1"), CancellationToken::new())).await;
    assert!(err.is_none(), "{err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "google-openai-compat-ok"))
    );

    // Call 2 uses the learned OpenAI-compat route directly with zero wasted calls.
    let (events, err) = collect(gateway.stream(make_req("g2"), CancellationToken::new())).await;
    assert!(err.is_none(), "{err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "google-openai-compat-ok"))
    );

    let hits = capture.hits.lock().unwrap().clone();
    assert_eq!(hits.len(), 5, "{hits:?}");
    assert_eq!(hits[0].0, "GET /v1beta/models?pageSize=1000");
    assert_eq!(hits[0].1.as_deref(), Some("AIza-test-google-multi"));
    assert_eq!(hits[1].0, "GET /v1beta/openai/models");
    assert_eq!(hits[1].1.as_deref(), Some("Bearer AIza-test-google-multi"));
    assert_eq!(
        hits[2].0,
        "POST /v1beta/models/gemini-2.5-flash:streamGenerateContent"
    );
    assert_eq!(hits[2].1.as_deref(), Some("AIza-test-google-multi"));
    assert_eq!(hits[3].0, "POST /v1beta/openai/chat/completions");
    assert_eq!(hits[3].1.as_deref(), Some("Bearer AIza-test-google-multi"));
    assert_eq!(hits[4].0, "POST /v1beta/openai/chat/completions");
    assert_eq!(hits[4].1.as_deref(), Some("Bearer AIza-test-google-multi"));

    let records = usage.records();
    assert_eq!(records.len(), 2);
    assert_eq!(records[0].protocol, Some(Protocol::OpenaiChat));
    assert_eq!(records[1].protocol, Some(Protocol::OpenaiChat));

    task.abort();
}

#[derive(Clone, Default)]
struct LiveCapture {
    upgrade_key: Arc<Mutex<Option<String>>>,
    frames: Arc<Mutex<Vec<Value>>>,
}

async fn handle_live_ws(mut socket: WebSocket, cap: LiveCapture) {
    // Expect setup frame first.
    if let Some(Ok(WsMessage::Text(setup_raw))) = socket.next().await {
        if let Ok(parsed) = serde_json::from_str::<Value>(&setup_raw) {
            cap.frames.lock().unwrap().push(parsed);
        }
        let _ = socket
            .send(WsMessage::Text(
                json!({ "setupComplete": {} }).to_string().into(),
            ))
            .await;
    } else {
        return;
    }

    // Expect clientContent frame next.
    if let Some(Ok(WsMessage::Text(client_raw))) = socket.next().await {
        if let Ok(parsed) = serde_json::from_str::<Value>(&client_raw) {
            cap.frames.lock().unwrap().push(parsed);
        }
        let _ = socket
            .send(WsMessage::Text(
                json!({
                    "serverContent": {
                        "modelTurn": {
                            "parts": [
                                { "thought": true, "text": "Inspecting live state", "thoughtSignature": "live-sig-1" },
                                { "text": "Running live tool." }
                            ]
                        }
                    }
                })
                .to_string()
                .into(),
            ))
            .await;
        let _ = socket
            .send(WsMessage::Text(
                json!({
                    "toolCall": {
                        "functionCalls": [
                            { "id": "live-fc-1", "name": "read_file", "args": { "path": "Cargo.toml" } }
                        ]
                    },
                    "usageMetadata": {
                        "promptTokenCount": 40,
                        "responseTokenCount": 15,
                        "thoughtsTokenCount": 7
                    }
                })
                .to_string()
                .into(),
            ))
            .await;
        let _ = socket
            .send(WsMessage::Text(
                json!({ "serverContent": { "turnComplete": true } })
                    .to_string()
                    .into(),
            ))
            .await;
    }
}

#[tokio::test]
async fn gemini_live_websocket_adapter_handles_setup_streaming_reasoning_tools_and_usage() {
    let capture = LiveCapture::default();
    let app = Router::new()
        .route(
            "/v1beta/models",
            get(|| async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "models": [{
                                "name": "models/gemini-2.5-flash-live-preview",
                                "displayName": "Gemini 2.5 Flash Live",
                                "inputTokenLimit": 128_000,
                                "supportedGenerationMethods": ["bidiGenerateContent"]
                            }]
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent",
            get(
                |State(cap): State<LiveCapture>,
                 headers: HeaderMap,
                 ws: WebSocketUpgrade| async move {
                    *cap.upgrade_key.lock().unwrap() = headers
                        .get("x-goog-api-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    ws.on_upgrade(move |socket| handle_live_ws(socket, cap))
                },
            ),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("gemini-live-local");
    keys.insert(&provider_id, "AIza-live-secret");

    let usage = Arc::new(RecordingSink::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev),
        keys,
        usage.clone(),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "Gemini Live Local".into(),
            protocol: Protocol::GeminiGenerateContent,
            protocols: vec![
                Protocol::GeminiGenerateContent,
                Protocol::GeminiLive,
                Protocol::GeminiDecisions,
            ],
            base_url: format!("http://{addr}"),
            auth: AuthKind::XGoogApiKey,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 1);
    let listed = gateway.list();
    let live_entry = listed
        .iter()
        .find(|e| {
            e.provider_id == provider_id && e.model_id.as_str() == "gemini-2.5-flash-live-preview"
        })
        .expect("live model discovered");
    assert_eq!(live_entry.protocol, Protocol::GeminiLive);

    let request = ModelRequest {
        call_id: CallId::new("live-call-1"),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("gemini-2.5-flash-live-preview"),
        },
        system: "Be brief.".into(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Check Cargo.toml".into())],
        }],
        tools: vec![ToolSpec {
            name: "read_file".into(),
            description: "Read a file".into(),
            parameters: json!({
                "$schema": "https://json-schema.org/draft/2020-12/schema",
                "type": "object",
                "additionalProperties": false,
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
            kind: ToolKindIr::Function,
        }],
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(512),
        temperature: Some(0.1),
        reasoning_effort: Some(ReasoningEffort::Low),
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    let (events, err) = collect(gateway.stream(request, CancellationToken::new())).await;
    assert!(err.is_none(), "unexpected live error: {err:?}");
    assert_eq!(
        capture.upgrade_key.lock().unwrap().as_deref(),
        Some("AIza-live-secret")
    );

    let frames = capture.frames.lock().unwrap().clone();
    assert_eq!(frames.len(), 2, "expected setup + clientContent frames");
    assert_eq!(
        frames[0]["setup"]["model"],
        "models/gemini-2.5-flash-live-preview"
    );
    assert_eq!(
        frames[0]["setup"]["generationConfig"]["responseModalities"],
        json!(["TEXT"])
    );
    assert!(
        frames[0]["setup"]["tools"][0]["functionDeclarations"][0]["parameters"]
            .get("additionalProperties")
            .is_none()
    );
    assert_eq!(frames[1]["clientContent"]["turnComplete"], true);

    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::ReasoningDelta { text, signature }
            if text == "Inspecting live state" && signature.as_deref() == Some("live-sig-1")
    )));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "Running live tool."))
    );
    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::ToolCallStart { id, name, .. } if id == "live-fc-1" && name == "read_file"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        ModelEvent::Finish {
            reason: FinishReason::ToolCalls
        }
    )));

    let records = usage.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].protocol, Some(Protocol::GeminiLive));
    assert_eq!(records[0].input_tokens, Some(40));
    assert_eq!(records[0].output_tokens, Some(15));
    assert_eq!(records[0].reasoning_tokens, Some(7));

    task.abort();
}

#[tokio::test]
async fn gemini_refresh_classifies_live_and_decisions_models_and_decisions_adapter_executes_structured_json()
 {
    let capture = Capture::default();
    let app = Router::new()
        .route(
            "/v1beta/models",
            get(|State(cap): State<Capture>| async move {
                cap.paths.lock().unwrap().push("GET /v1beta/models".into());
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "models": [
                                {
                                    "name": "models/gemini-2.5-flash",
                                    "displayName": "Gemini 2.5 Flash",
                                    "supportedGenerationMethods": ["generateContent"]
                                },
                                {
                                    "name": "models/gemini-2.5-flash-native-audio-preview",
                                    "displayName": "Gemini 2.5 Flash Native Audio",
                                    "supportedGenerationMethods": ["bidiGenerateContent"]
                                },
                                {
                                    "name": "models/gemini-decision-2",
                                    "displayName": "Gemini Decision 2",
                                    "supportedGenerationMethods": ["decide"]
                                },
                                {
                                    "name": "models/text-embedding-004",
                                    "displayName": "Text Embedding",
                                    "supportedGenerationMethods": ["embedContent"]
                                }
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/v1beta/decisions",
            post(
                |State(cap): State<Capture>, headers: HeaderMap, body: Bytes| async move {
                    cap.paths
                        .lock()
                        .unwrap()
                        .push("POST /v1beta/decisions".into());
                    *cap.gemini_key.lock().unwrap() = headers
                        .get("x-goog-api-key")
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_string);
                    *cap.gemini_body.lock().unwrap() = serde_json::from_slice(&body).ok();
                    Response::builder()
                        .status(StatusCode::OK)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "results": {
                                    "tier": { "choice": "light", "confidence": 0.97 }
                                }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                },
            ),
        )
        .with_state(capture.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let path = temp.path.join("catalog").join("models.user.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("google-all-apis");
    keys.insert(&provider_id, "AIza-decisions-key");

    let usage = Arc::new(RecordingSink::default());
    let gateway = Gateway::new(
        GatewayConfig::new(path, windagent_protocol::Profile::Dev).with_gpu_probe(false),
        keys,
        usage.clone(),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "Google All APIs".into(),
            protocol: Protocol::GeminiGenerateContent,
            protocols: vec![
                Protocol::GeminiGenerateContent,
                Protocol::OpenaiChat,
                Protocol::GeminiLive,
                Protocol::GeminiDecisions,
            ],
            base_url: format!("http://{addr}"),
            auth: AuthKind::XGoogApiKey,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();

    // Built-in catalog ships gemini-decision-1 & gemini-decision-2 with gemini_decisions protocol.
    let initial = gateway.list();
    for builtin_id in ["gemini-decision-1", "gemini-decision-2"] {
        let entry = initial
            .iter()
            .find(|e| e.provider_id.as_str() == "gemini" && e.model_id.as_str() == builtin_id)
            .expect("builtin gemini decision model");
        assert_eq!(entry.protocol, Protocol::GeminiDecisions);
        assert!(!entry.supports_tools);
    }

    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 3);
    let listed = gateway.list();
    let find = |id: &str| {
        listed
            .iter()
            .find(|e| e.provider_id == provider_id && e.model_id.as_str() == id)
            .expect(id)
    };
    assert_eq!(
        find("gemini-2.5-flash").protocol,
        Protocol::GeminiGenerateContent
    );
    assert!(find("gemini-2.5-flash").supports_tools);
    assert_eq!(
        find("gemini-2.5-flash-native-audio-preview").protocol,
        Protocol::GeminiLive
    );
    assert_eq!(
        find("gemini-decision-2").protocol,
        Protocol::GeminiDecisions
    );
    assert!(!find("gemini-decision-2").supports_tools);

    // 1. Direct structured JSON request executes against POST /v1beta/decisions.
    let structured_req = ModelRequest {
        call_id: CallId::new("decision-ok-1"),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("gemini-decision-2"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text(
                json!({
                    "state": "say hello",
                    "questions": {
                        "tier": {
                            "type": "choice",
                            "criteria": { "light": "greeting", "strong": "architecture" }
                        }
                    }
                })
                .to_string(),
            )],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let (events, err) = collect(gateway.stream(structured_req, CancellationToken::new())).await;
    assert!(err.is_none(), "unexpected decisions error: {err:?}");
    assert_eq!(
        capture.gemini_key.lock().unwrap().as_deref(),
        Some("AIza-decisions-key")
    );
    let sent = capture.gemini_body.lock().unwrap().clone().unwrap();
    assert_eq!(sent["model"], "gemini-decision-2");
    assert_eq!(sent["input"], "say hello");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t.contains("\"choice\": \"light\"")))
    );

    // 2. Plain unstructured chat prompt fails fast with actionable 400 error (no HTTP call).
    let plain_req = ModelRequest {
        call_id: CallId::new("decision-bad-1"),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("gemini-decision-2"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("Xin chào, giải thích Rust".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::None,
        max_output_tokens: None,
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };
    let (_events, err) = collect(gateway.stream(plain_req, CancellationToken::new())).await;
    assert!(matches!(
        err,
        Some(GatewayError::Client { status: 400, ref body }) if body.contains("questions")
    ));
    assert_eq!(
        capture.paths.lock().unwrap().clone(),
        vec!["GET /v1beta/models", "POST /v1beta/decisions"]
    );

    // 3. Auto Model excludes gemini_decisions models from chat pools.
    let resolved = gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "hello".into(),
            context_summary: String::new(),
            has_tools: false,
            estimated_tokens: 100,
        })
        .await
        .expect("auto model resolves non-decision chat model");
    assert_ne!(resolved.chosen.model_id.as_str(), "gemini-decision-2");

    let records = usage.records();
    assert_eq!(records[0].protocol, Some(Protocol::GeminiDecisions));

    task.abort();
}

#[tokio::test]
async fn google_429_quota_failure_learns_exact_limits_retries_minute_and_fails_fast_on_daily_exhaustion()
 {
    let flash_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let pro_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fc = Arc::clone(&flash_calls);
    let pc = Arc::clone(&pro_calls);

    let app = Router::new()
        .route(
            "/v1beta/models",
            get(|| async move {
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "models": [
                                {
                                    "name": "models/gemini-2.5-flash",
                                    "displayName": "Gemini 2.5 Flash",
                                    "supportedGenerationMethods": ["generateContent"]
                                },
                                {
                                    "name": "models/gemini-2.5-pro",
                                    "displayName": "Gemini 2.5 Pro",
                                    "supportedGenerationMethods": ["generateContent"]
                                }
                            ]
                        })
                        .to_string(),
                    ))
                    .unwrap()
            }),
        )
        .route(
            "/v1beta/models/{spec}",
            post(move |axum::extract::Path(spec): axum::extract::Path<String>| {
                let fc = Arc::clone(&fc);
                let pc = Arc::clone(&pc);
                async move {
                    if spec.starts_with("gemini-2.5-flash") {
                        let n = fc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        if n == 0 {
                            return Response::builder()
                                .status(StatusCode::TOO_MANY_REQUESTS)
                                .header(header::CONTENT_TYPE, "application/json")
                                .body(Body::from(
                                    json!({
                                        "error": {
                                            "code": 429,
                                            "message": "Quota exceeded. Please retry in 1s.",
                                            "status": "RESOURCE_EXHAUSTED",
                                            "details": [
                                                {
                                                    "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                                                    "violations": [{
                                                        "quotaMetric": "generativelanguage.googleapis.com/generate_content_free_tier_requests",
                                                        "quotaId": "GenerateRequestsPerMinutePerProjectPerModel-FreeTier",
                                                        "quotaDimensions": { "model": "gemini-2.5-flash" },
                                                        "quotaValue": "5"
                                                    }]
                                                },
                                                {
                                                    "@type": "type.googleapis.com/google.rpc.RetryInfo",
                                                    "retryDelay": "1s"
                                                }
                                            ]
                                        }
                                    })
                                    .to_string(),
                                ))
                                .unwrap();
                        }
                        return sse_response(&[
                            json!({
                                "responseId": "flash-retry-ok",
                                "candidates": [{
                                    "content": { "role": "model", "parts": [{ "text": "flash-recovered" }] },
                                    "finishReason": "STOP"
                                }],
                                "usageMetadata": {
                                    "promptTokenCount": 100,
                                    "candidatesTokenCount": 50
                                }
                            })
                            .to_string(),
                        ]);
                    }
                    pc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Response::builder()
                        .status(StatusCode::TOO_MANY_REQUESTS)
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(
                            json!({
                                "error": {
                                    "code": 429,
                                    "message": "Daily quota exceeded",
                                    "status": "RESOURCE_EXHAUSTED",
                                    "details": [{
                                        "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                                        "violations": [{
                                            "quotaMetric": "generativelanguage.googleapis.com/generate_content_free_tier_requests",
                                            "quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier",
                                            "quotaDimensions": { "model": "gemini-2.5-pro" },
                                            "quotaValue": "20"
                                        }]
                                    }]
                                }
                            })
                            .to_string(),
                        ))
                        .unwrap()
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let catalog_path = temp.path.join("catalog").join("models.user.json");
    let rate_limits_path = temp.path.join("usage").join("rate_limits.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("gemini-rl");
    keys.insert(&provider_id, "AIza-rl-test");

    let gateway = Gateway::new(
        GatewayConfig::new(catalog_path.clone(), windagent_protocol::Profile::Dev)
            .with_rate_limits_path(rate_limits_path.clone())
            .with_gpu_probe(false),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "Gemini RL".into(),
            protocol: Protocol::GeminiGenerateContent,
            protocols: vec![Protocol::GeminiGenerateContent],
            base_url: format!("http://{addr}"),
            auth: AuthKind::XGoogApiKey,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();
    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 2);

    let make_req = |call_id: &str, model_id: &str| ModelRequest {
        call_id: CallId::new(call_id),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new(model_id),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("ping".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(64),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    // 1. Per-minute 429 retries after Google's exact 1s retryDelay and succeeds.
    let (events, err) = collect(gateway.stream(
        make_req("rl-flash-1", "gemini-2.5-flash"),
        CancellationToken::new(),
    ))
    .await;
    assert!(err.is_none(), "expected retry recovery, got {err:?}");
    assert!(
        events
            .iter()
            .any(|e| matches!(e, ModelEvent::TextDelta(t) if t == "flash-recovered"))
    );
    assert_eq!(flash_calls.load(std::sync::atomic::Ordering::SeqCst), 2);

    // 2. Per-day 429 fails fast on attempt 1 (does NOT waste 3 retries!).
    let (_events, err) = collect(gateway.stream(
        make_req("rl-pro-1", "gemini-2.5-pro"),
        CancellationToken::new(),
    ))
    .await;
    assert!(matches!(err, Some(GatewayError::QuotaExceeded { .. })));
    assert_eq!(pro_calls.load(std::sync::atomic::Ordering::SeqCst), 1);

    // 3. Catalog exposes exact learned RPM/RPD, tier, usage, and daily exhaustion.
    let listed = gateway.list();
    let flash_rl = listed
        .iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "gemini-2.5-flash")
        .and_then(|e| e.rate_limit.as_ref())
        .expect("flash rate_limit");
    assert_eq!(flash_rl.rpm_limit.map(SafeU64::get), Some(5));
    assert_eq!(flash_rl.rpm_used.get(), 1);
    assert_eq!(flash_rl.tpm_used.get(), 150);
    assert_eq!(flash_rl.rpd_used.get(), 1);
    assert_eq!(flash_rl.tier.as_deref(), Some("Free Tier"));
    assert_eq!(flash_rl.source, Some(RateLimitSource::Api));
    assert!(!flash_rl.daily_exhausted);

    let pro_rl = listed
        .iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "gemini-2.5-pro")
        .and_then(|e| e.rate_limit.as_ref())
        .expect("pro rate_limit");
    assert_eq!(pro_rl.rpd_limit.map(SafeU64::get), Some(20));
    assert!(pro_rl.daily_exhausted);

    // 4. Auto Model skips the daily-exhausted model.
    let auto = gateway
        .resolve_auto(AutoResolveInput {
            caller: windagent_gateway::AutoCaller::Main,
            user_prompt: "hello".into(),
            context_summary: String::new(),
            has_tools: false,
            estimated_tokens: 100,
        })
        .await
        .expect("auto chooses non-exhausted model");
    assert_ne!(auto.chosen.model_id.as_str(), "gemini-2.5-pro");

    // 5. Learned limits and daily exhaustion persist across Gateway restarts.
    let restarted = Gateway::new(
        GatewayConfig::new(catalog_path, windagent_protocol::Profile::Dev)
            .with_rate_limits_path(rate_limits_path)
            .with_gpu_probe(false),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let persisted_pro = restarted
        .list()
        .into_iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "gemini-2.5-pro")
        .and_then(|e| e.rate_limit)
        .expect("persisted pro rate_limit");
    assert_eq!(persisted_pro.rpd_limit.map(SafeU64::get), Some(20));
    assert!(persisted_pro.daily_exhausted);

    task.abort();
}

#[tokio::test]
async fn opaque_429_learns_rpm_limit_from_live_sliding_window_and_persists() {
    use std::time::Duration;

    use axum::Json;
    use axum::http::StatusCode;
    use axum::response::IntoResponse;

    let call_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let call_count_handler = Arc::clone(&call_count);

    let app = Router::new()
        .route(
            "/v1/models",
            get(|| async {
                Json(json!({
                    "data": [
                        { "id": "window-model", "object": "model" }
                    ]
                }))
            }),
        )
        .route(
            "/v1/chat/completions",
            post(move || {
                let count = Arc::clone(&call_count_handler);
                async move {
                    let n = count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                    if n <= 2 {
                        let body = concat!(
                            "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":40,\"total_tokens\":100}}\n\n",
                            "data: [DONE]\n\n"
                        );
                        (
                            StatusCode::OK,
                            [("content-type", "text/event-stream")],
                            body,
                        )
                            .into_response()
                    } else {
                        // Opaque 429: no x-ratelimit-* headers, no QuotaFailure body.
                        (
                            StatusCode::TOO_MANY_REQUESTS,
                            [("retry-after", "1"), ("content-type", "application/json")],
                            r#"{"error":{"message":"Too many requests"}}"#,
                        )
                            .into_response()
                    }
                }
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });

    let temp = TempDir::new();
    let catalog_path = temp.path.join("catalog").join("models.user.json");
    let rate_limits_path = temp.path.join("usage").join("rate_limits.json");
    let keys = Arc::new(MemoryCredentials::new());
    let provider_id = ProviderId::new("custom-window");
    keys.insert(&provider_id, "sk-window-test");

    let gateway = Gateway::new(
        GatewayConfig::new(catalog_path.clone(), windagent_protocol::Profile::Dev)
            .with_rate_limits_path(rate_limits_path.clone())
            .with_retry_budget(Duration::from_millis(50))
            .with_gpu_probe(false),
        keys.clone(),
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    gateway
        .upsert_provider(Provider {
            id: provider_id.clone(),
            name: "Custom Window".into(),
            protocol: Protocol::OpenaiChat,
            protocols: vec![Protocol::OpenaiChat],
            base_url: format!("http://{addr}/v1"),
            auth: AuthKind::Bearer,
            include_usage: true,
            reasoning_replay: None,
        })
        .unwrap();
    assert_eq!(gateway.refresh(&provider_id).await.unwrap(), 1);

    let make_req = |call_id: &str| ModelRequest {
        call_id: CallId::new(call_id),
        model: ModelRef {
            provider_id: provider_id.clone(),
            model_id: ModelId::new("window-model"),
        },
        system: String::new(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("ping".into())],
        }],
        tools: Vec::new(),
        tool_choice: ToolChoice::Auto,
        max_output_tokens: Some(64),
        temperature: None,
        reasoning_effort: None,
        stop: Vec::new(),
        background: false,
        spend_scope: None,
        budget_exemptions: Vec::new(),
    };

    // 2 calls succeed -> tracked in live sliding window without any ceiling yet.
    for id in ["win-1", "win-2"] {
        let (_events, err) = collect(gateway.stream(make_req(id), CancellationToken::new())).await;
        assert!(err.is_none(), "expected success for {id}, got {err:?}");
    }
    let before = gateway
        .list()
        .into_iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "window-model")
        .and_then(|e| e.rate_limit)
        .expect("live sliding window snapshot");
    assert_eq!(before.rpm_used.get(), 2);
    assert_eq!(before.tpm_used.get(), 200);
    assert_eq!(before.rpm_limit, None);
    assert_eq!(before.source, None);
    assert_eq!(before.rpd_reset_at_ms, None);

    // 3rd call hits opaque 429 -> gateway infers rpm_limit = 2 from sliding window.
    let (_events, err) = collect(gateway.stream(make_req("win-3"), CancellationToken::new())).await;
    assert!(matches!(err, Some(GatewayError::RateLimited { .. })));

    let after = gateway
        .list()
        .into_iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "window-model")
        .and_then(|e| e.rate_limit)
        .expect("observed rate_limit after 429");
    assert_eq!(after.rpm_used.get(), 2);
    assert_eq!(after.rpm_limit.map(SafeU64::get), Some(2));
    assert_eq!(after.source, Some(RateLimitSource::Observed));

    // Observed ceiling persists across restarts.
    let restarted = Gateway::new(
        GatewayConfig::new(catalog_path, windagent_protocol::Profile::Dev)
            .with_rate_limits_path(rate_limits_path)
            .with_gpu_probe(false),
        keys,
        Arc::new(NoopUsageSink),
    )
    .unwrap();
    let persisted = restarted
        .list()
        .into_iter()
        .find(|e| e.provider_id == provider_id && e.model_id.as_str() == "window-model")
        .and_then(|e| e.rate_limit)
        .expect("persisted observed rate_limit");
    assert_eq!(persisted.rpm_limit.map(SafeU64::get), Some(2));
    assert_eq!(persisted.source, Some(RateLimitSource::Observed));

    task.abort();
}
