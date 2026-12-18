mod common;

use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use common::{RecordingSink, TempDir, collect};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windagent_gateway::{
    FinishReason, Gateway, GatewayConfig, MemoryCredentials, Message, ModelEvent, ModelRequest,
    NoopUsageSink, Part, Provider, ReasoningEffort, Role, ToolChoice, ToolKindIr, ToolSpec,
};
use windagent_protocol::v3::{AuthKind, CallId, ModelId, ModelRef, Protocol, ProviderId};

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
