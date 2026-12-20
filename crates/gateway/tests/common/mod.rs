//! Local axum mock providers and a gateway fixture for integration tests.

#![allow(dead_code)]

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use futures_util::StreamExt;
use serde_json::json;
use tokio::sync::mpsc;
use windagent_gateway::{
    Gateway, GatewayConfig, GatewayError, MemoryCredentials, Message, ModelEvent, ModelRequest,
    Part, Role, ToolChoice, UsageRecord, UsageSink,
};
use windagent_protocol::v3::{CallId, ModelId, ModelRef, ProviderId};

pub const TEST_MODEL: &str = "test-model";

#[derive(Clone, Default)]
pub struct Mock {
    pub requests: Arc<AtomicUsize>,
    pub disconnects: Arc<AtomicUsize>,
    pub auth: Arc<Mutex<Vec<String>>>,
    /// `model` field of each chat-completions request body.
    pub models: Arc<Mutex<Vec<String>>>,
    pub request_times: Arc<Mutex<Vec<tokio::time::Instant>>>,
}

impl Mock {
    pub fn request_count(&self) -> usize {
        self.requests.load(Ordering::SeqCst)
    }

    pub fn disconnect_count(&self) -> usize {
        self.disconnects.load(Ordering::SeqCst)
    }

    pub fn request_times(&self) -> Vec<tokio::time::Instant> {
        self.request_times
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn capture(&self, headers: &HeaderMap) {
        let value = headers
            .get(header::AUTHORIZATION)
            .or_else(|| headers.get("x-api-key"))
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        self.auth
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(value);
    }
}

pub struct MockServer {
    pub base_url: String,
    pub mock: Mock,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn start_mock() -> MockServer {
    let mock = Mock::default();
    let app = Router::new()
        .route("/chat/{scenario}/chat/completions", post(chat))
        .route("/resp/{scenario}/responses", post(responses))
        .route("/msg/{scenario}/v1/messages", post(messages))
        .route("/models/base/models", get(models_openai))
        .route("/models-anthropic/v1/models", get(models_anthropic))
        .route("/gemini/v1beta/models", get(gemini_models))
        .route("/exa/search", post(exa_search))
        .with_state(mock.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    MockServer {
        base_url: format!("http://{address}"),
        mock,
        task,
    }
}

async fn chat(
    Path(scenario): Path<String>,
    State(mock): State<Mock>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let count = mock.requests.fetch_add(1, Ordering::SeqCst);
    mock.request_times
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(tokio::time::Instant::now());
    mock.capture(&headers);
    if let Some(model) = serde_json::from_slice::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| {
            value
                .get("model")
                .and_then(|m| m.as_str())
                .map(str::to_string)
        })
    {
        mock.models.lock().unwrap().push(model);
    }
    match scenario.as_str() {
        "text" => chat_text(),
        "text-fast" => chat_text_fast(),
        "alt" => {
            if count % 2 == 0 {
                status(status_code(503))
            } else {
                chat_text_fast()
            }
        }
        "tools" => chat_tools(),
        "reasoning" => chat_reasoning(),
        "double-finish" => chat_double_finish(),
        "stall" => chat_stall(),
        "reasoning-stall" => chat_reasoning_stall(),
        "tools-stall" => chat_tools_stall(),
        "stall-first" => {
            if count == 0 {
                chat_stall_before_first_byte()
            } else {
                chat_text()
            }
        }
        "forever" => chat_forever(mock),
        "retry7" => {
            if count == 0 {
                rate_limited(7)
            } else {
                chat_text()
            }
        }
        "retry1" => {
            if count == 0 {
                rate_limited(1)
            } else {
                chat_text()
            }
        }
        "429" => rate_limited(60),
        "503" => status(status_code(503)),
        "flaky" => {
            if count == 0 {
                status(status_code(503))
            } else {
                chat_text()
            }
        }
        "503-six" => {
            if count < 6 {
                status(status_code(503))
            } else {
                chat_text()
            }
        }
        "slow-first-byte" => chat_slow_first_byte(Duration::from_millis(160)),
        "slow-first-then-stall" => chat_slow_first_then_stall(Duration::from_millis(160)),
        "401" => status(status_code(401)),
        "401-then-text" => {
            if count == 0 {
                status(status_code(401))
            } else {
                chat_text()
            }
        }
        "400" => status(status_code(400)),
        "403-expired" => error_response(
            403,
            r#"{"error":{"message":"This API key has expired.","type":"invalid_request_error","code":"api_key_expired"}}"#,
        ),
        "403-quota" => error_response(
            403,
            r#"{"error":{"message":"Insufficient balance.","code":"insufficient_user_quota"}}"#,
        ),
        "402" => error_response(402, r#"{"error":{"message":"Payment required"}}"#),
        "404-model" => error_response(404, r#"{"error":{"message":"Model does not exist"}}"#),
        "400-provider-wrapped" => error_response(
            400,
            r#"{"error":{"message":"Provider returned error","code":400,"metadata":{"raw":"{\"status\":400,\"title\":\"Bad Request\",\"detail\":\"Function id 'x': DEGRADED function cannot be invoked\"}","provider_name":"NVIDIA"}}}"#,
        ),
        "400-needs-tools" => error_response(
            400,
            r#"{"error":{"message":"The toolcall model requires a non-empty 'tools' array"}}"#,
        ),
        "400-context" => error_response(
            400,
            r#"{"error":{"message":"This model's maximum context length is 131072 tokens"}}"#,
        ),
        "429-wrapped" => error_response(
            429,
            r#"{"error":{"message":"Provider returned error","code":429,"metadata":{"raw":"prime-intellect/intellect-4:free is temporarily rate-limited upstream. Please retry shortly.","provider_name":"OpenRouter"}}}"#,
        ),
        "200-error-json" => chat_error_json(),
        "200-empty" => chat_empty(),
        "200-finish-no-content" => chat_finish_no_content(),
        "200-html" => html_200(),
        "200-tools-only" => chat_tools(),
        _ => status(status_code(404)),
    }
}

fn error_response(status: u16, body: &'static str) -> Response {
    Response::builder()
        .status(status_code(status))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body))
        .unwrap()
}

fn chat_error_json() -> Response {
    let chunks = vec![
        sse(&json!({
            "error": {"code": 502, "message": "Provider returned error"}
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(1), None))
}

fn chat_empty() -> Response {
    sse_response(sse_body(
        vec!["data: [DONE]\r\n\r\n".to_string()],
        Duration::from_millis(1),
        None,
    ))
}

fn chat_finish_no_content() -> Response {
    let chunks = vec![
        sse(&json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(1), None))
}

fn html_200() -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/html")
        .body(Body::from("<html><body>upstream error</body></html>"))
        .unwrap()
}

async fn responses(
    Path(scenario): Path<String>,
    State(mock): State<Mock>,
    headers: HeaderMap,
) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    mock.capture(&headers);
    match scenario.as_str() {
        "text" => responses_text(),
        "tools" => responses_tools(),
        "tools-done" => responses_tools_done(),
        "reasoning" => responses_reasoning(),
        "failed" => responses_failed(),
        "401" => status(status_code(401)),
        _ => status(status_code(404)),
    }
}

async fn messages(
    Path(scenario): Path<String>,
    State(mock): State<Mock>,
    headers: HeaderMap,
) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    mock.capture(&headers);
    match scenario.as_str() {
        "text" => messages_text(),
        "tools" => messages_tools(),
        "thinking" => messages_thinking(),
        "error" => messages_error(),
        "401" => status(status_code(401)),
        _ => status(status_code(404)),
    }
}

fn chat_text_chunks() -> Vec<String> {
    let mut chunks = Vec::new();
    for index in 0..5 {
        chunks.push(sse(&json!({
            "id": "chatcmpl-mock",
            "model": "test-model",
            "choices": [{"index": 0, "delta": {"content": format!("tok{index} ")}, "finish_reason": null}]
        })));
    }
    chunks.push(sse(&json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
    })));
    chunks.push(sse(&json!({
        "choices": [],
        "usage": {"prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8}
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    chunks
}

fn chat_text() -> Response {
    sse_response(sse_body(
        chat_text_chunks(),
        Duration::from_millis(40),
        None,
    ))
}

fn chat_text_fast() -> Response {
    sse_response(Body::from(chat_text_chunks().concat()))
}

fn chat_tools() -> Response {
    const FRAGMENTS: [&str; 5] = [
        r#"{"city":"Shang"#,
        r#"hai","unit":"#,
        r##""c","note":""##,
        r#"split acro"#,
        r#"ss chunks"}"#,
    ];
    let mut chunks = vec![sse(&json!({
        "choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0, "id": "call_abc", "type": "function",
            "function": {"name": "get_weather", "arguments": FRAGMENTS[0]}
        }]}, "finish_reason": null}]
    }))];
    for fragment in &FRAGMENTS[1..] {
        chunks.push(sse(&json!({
            "choices": [{"index": 0, "delta": {"tool_calls": [{
                "index": 0, "function": {"arguments": fragment}
            }]}, "finish_reason": null}]
        })));
    }
    chunks.push(sse(&json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    sse_response(sse_body(chunks, Duration::from_millis(10), None))
}

fn chat_reasoning() -> Response {
    let chunks = vec![
        sse(&json!({
            "choices": [{"index": 0, "delta": {"reasoning": "think-1 "}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {"reasoning_content": "think-2"}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {"content": "answer"}, "finish_reason": null}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn chat_double_finish() -> Response {
    let chunks = vec![
        sse(&json!({
            "choices": [{"index": 0, "delta": {"content": "one"}, "finish_reason": "stop"}]
        })),
        sse(&json!({
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn chat_stall() -> Response {
    stall_after(sse(&json!({
        "choices": [{"index": 0, "delta": {"content": "first "}, "finish_reason": null}]
    })))
}

fn chat_reasoning_stall() -> Response {
    stall_after(sse(&json!({
        "id": "chatcmpl-mock",
        "model": "test-model",
        "choices": [{"index": 0, "delta": {"reasoning": "think "}, "finish_reason": null}]
    })))
}

fn chat_tools_stall() -> Response {
    stall_after(sse(&json!({
        "id": "chatcmpl-mock",
        "model": "test-model",
        "choices": [{"index": 0, "delta": {"tool_calls": [{
            "index": 0, "id": "call_abc", "type": "function",
            "function": {"name": "read_file", "arguments": "{\"path\":"}
        }]}, "finish_reason": null}]
    })))
}

fn stall_after(first: String) -> Response {
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(1);
    tokio::spawn(async move {
        let _ = tx.send(Ok(Bytes::from(first))).await;
        // Keep the sender alive without a timer so a paused test runtime cannot
        // skip ahead to EOF.
        let _tx = tx;
        futures_util::future::pending::<()>().await;
    });
    sse_response(Body::from_stream(futures_util::stream::poll_fn(
        move |cx| rx.poll_recv(cx),
    )))
}

fn chat_stall_before_first_byte() -> Response {
    // Headers arrive but the body never yields a byte, so the idle timeout
    // fires before the first emitted event.
    sse_response(Body::from_stream(futures_util::stream::pending::<
        Result<Bytes, Infallible>,
    >()))
}

fn chat_slow_first_byte(initial_delay: Duration) -> Response {
    let mut chunks = Vec::new();
    for index in 0..3 {
        chunks.push(sse(&json!({
            "id": "chatcmpl-slow-first",
            "model": "test-model",
            "choices": [{"index": 0, "delta": {"content": format!("tok{index} ")}, "finish_reason": null}]
        })));
    }
    chunks.push(sse(&json!({
        "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        tokio::time::sleep(initial_delay).await;
        for chunk in chunks {
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    sse_response(Body::from_stream(futures_util::stream::poll_fn(
        move |cx| rx.poll_recv(cx),
    )))
}

fn chat_slow_first_then_stall(initial_delay: Duration) -> Response {
    let first = sse(&json!({
        "choices": [{"index": 0, "delta": {"content": "first "}, "finish_reason": null}]
    }));
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(1);
    tokio::spawn(async move {
        tokio::time::sleep(initial_delay).await;
        let _ = tx.send(Ok(Bytes::from(first))).await;
        let _tx = tx;
        futures_util::future::pending::<()>().await;
    });
    sse_response(Body::from_stream(futures_util::stream::poll_fn(
        move |cx| rx.poll_recv(cx),
    )))
}

fn chat_forever(mock: Mock) -> Response {
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        for tick in 0.. {
            let chunk = sse(&json!({
                "choices": [{"index": 0, "delta": {"content": format!("tick{tick} ")}, "finish_reason": null}]
            }));
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                mock.disconnects.fetch_add(1, Ordering::SeqCst);
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });
    sse_response(Body::from_stream(futures_util::stream::poll_fn(
        move |cx| rx.poll_recv(cx),
    )))
}

fn responses_text() -> Response {
    let mut chunks = vec![sse(&json!({
        "type": "response.created",
        "response": {"id": "resp_mock", "model": "test-model", "status": "in_progress"}
    }))];
    for index in 0..5 {
        chunks.push(sse(&json!({
            "type": "response.output_text.delta",
            "output_index": 0,
            "delta": format!("tok{index} ")
        })));
    }
    chunks.push(sse(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_mock",
            "status": "completed",
            "output": [{"type": "message"}],
            "usage": {
                "input_tokens": 3,
                "output_tokens": 5,
                "output_tokens_details": {"reasoning_tokens": 2},
                "input_tokens_details": {"cached_tokens": 1}
            }
        }
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    sse_response(sse_body(chunks, Duration::from_millis(30), None))
}

fn responses_tools() -> Response {
    const FRAGMENTS: [&str; 5] = [
        r#"{"city":"Shang"#,
        r#"hai","unit":"#,
        r##""c","note":""##,
        r#"split acro"#,
        r#"ss chunks"}"#,
    ];
    let mut chunks = vec![
        sse(&json!({
            "type": "response.created",
            "response": {"id": "resp_mock", "model": "test-model"}
        })),
        sse(&json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {"type": "function_call", "id": "fc_1", "call_id": "call_resp", "name": "get_weather", "arguments": ""}
        })),
    ];
    for fragment in FRAGMENTS {
        chunks.push(sse(&json!({
            "type": "response.function_call_arguments.delta",
            "output_index": 0,
            "delta": fragment
        })));
    }
    chunks.push(sse(&json!({
        "type": "response.completed",
        "response": {
            "id": "resp_mock",
            "status": "completed",
            "output": [{"type": "function_call"}],
            "usage": {"input_tokens": 7, "output_tokens": 9}
        }
    })));
    chunks.push("data: [DONE]\r\n\r\n".to_string());
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn responses_tools_done() -> Response {
    let chunks = vec![
        sse(&json!({
            "type": "response.created",
            "response": {"id": "resp_mock", "model": "test-model"}
        })),
        sse(&json!({
            "type": "response.output_item.added",
            "output_index": 0,
            "item": {"type": "function_call", "id": "fc_2", "call_id": "call_done", "name": "get_weather", "arguments": ""}
        })),
        sse(&json!({
            "type": "response.output_item.done",
            "output_index": 0,
            "item": {"type": "function_call", "id": "fc_2", "call_id": "call_done", "name": "get_weather", "arguments": "{\"city\":\"Done\"}"}
        })),
        sse(&json!({
            "type": "response.completed",
            "response": {
                "id": "resp_mock",
                "status": "completed",
                "output": [{"type": "function_call"}],
                "usage": {"input_tokens": 1, "output_tokens": 2}
            }
        })),
        "data: [DONE]

"
        .to_string(),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn responses_reasoning() -> Response {
    let chunks = vec![
        sse(&json!({
            "type": "response.created",
            "response": {"id": "resp_mock", "model": "test-model"}
        })),
        sse(&json!({
            "type": "response.reasoning_summary_text.delta",
            "output_index": 0,
            "delta": "think-1 "
        })),
        sse(&json!({
            "type": "response.reasoning_summary_text.delta",
            "output_index": 0,
            "delta": "think-2"
        })),
        sse(&json!({
            "type": "response.output_text.delta",
            "output_index": 1,
            "delta": "answer"
        })),
        sse(&json!({
            "type": "response.completed",
            "response": {
                "id": "resp_mock",
                "status": "completed",
                "output": [{"type": "message"}],
                "usage": {"input_tokens": 2, "output_tokens": 4}
            }
        })),
        "data: [DONE]\r\n\r\n".to_string(),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn responses_failed() -> Response {
    let chunks = vec![
        sse(&json!({
            "type": "response.created",
            "response": {"id": "resp_mock", "model": "test-model"}
        })),
        sse(&json!({
            "type": "response.failed",
            "response": {
                "id": "resp_mock",
                "status": "failed",
                "error": {"type": "server_error", "message": "boom"}
            }
        })),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn messages_text() -> Response {
    let mut chunks = vec![
        sse(&json!({
            "type": "message_start",
            "message": {
                "id": "msg_mock",
                "model": "test-model",
                "usage": {"input_tokens": 3, "output_tokens": 1}
            }
        })),
        sse(&json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "text", "text": ""}
        })),
    ];
    for index in 0..5 {
        chunks.push(sse(&json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "text_delta", "text": format!("tok{index} ")}
        })));
    }
    chunks.push(sse(&json!({"type": "ping"})));
    chunks.push(sse(&json!({
        "type": "message_delta",
        "delta": {"stop_reason": "end_turn"},
        "usage": {"output_tokens": 5}
    })));
    chunks.push(sse(&json!({"type": "message_stop"})));
    sse_response(sse_body(chunks, Duration::from_millis(30), None))
}

fn messages_tools() -> Response {
    const FRAGMENTS: [&str; 5] = [
        r#"{"city":"Shang"#,
        r#"hai","unit":"#,
        r##""c","note":""##,
        r#"split acro"#,
        r#"ss chunks"}"#,
    ];
    let mut chunks = vec![
        sse(&json!({
            "type": "message_start",
            "message": {"id": "msg_mock", "model": "test-model", "usage": {"input_tokens": 4}}
        })),
        sse(&json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "tool_use", "id": "toolu_1", "name": "get_weather", "input": {}}
        })),
    ];
    for fragment in FRAGMENTS {
        chunks.push(sse(&json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "input_json_delta", "partial_json": fragment}
        })));
    }
    chunks.push(sse(&json!({
        "type": "message_delta",
        "delta": {"stop_reason": "tool_use"},
        "usage": {"output_tokens": 6}
    })));
    chunks.push(sse(&json!({"type": "message_stop"})));
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn messages_thinking() -> Response {
    let chunks = vec![
        sse(&json!({
            "type": "message_start",
            "message": {"id": "msg_mock", "model": "test-model", "usage": {"input_tokens": 4}}
        })),
        sse(&json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": {"type": "thinking", "thinking": ""}
        })),
        sse(&json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "think-1 "}
        })),
        sse(&json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "thinking_delta", "thinking": "think-2"}
        })),
        sse(&json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": {"type": "signature_delta", "signature": "sig-abc"}
        })),
        sse(&json!({
            "type": "message_delta",
            "delta": {"stop_reason": "end_turn"},
            "usage": {"output_tokens": 4}
        })),
        sse(&json!({"type": "message_stop"})),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

fn messages_error() -> Response {
    let chunks = vec![
        sse(&json!({
            "type": "message_start",
            "message": {"id": "msg_mock", "model": "test-model", "usage": {"input_tokens": 1}}
        })),
        sse(&json!({
            "type": "error",
            "error": {"type": "overloaded_error", "message": "try later"}
        })),
    ];
    sse_response(sse_body(chunks, Duration::from_millis(5), None))
}

async fn models_openai(State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    json_response(json!({
        "data": [
            {"id": "test-model", "name": "Test Model", "context_length": 999999},
            {"id": "new-model", "name": "New Model", "context_length": 200000,
             "top_provider": {"context_length": 210000, "max_completion_tokens": 8000}}
        ]
    }))
}

async fn models_anthropic(State(mock): State<Mock>) -> Response {
    mock.requests.fetch_add(1, Ordering::SeqCst);
    json_response(json!({
        "data": [{"id": "claude-mock", "display_name": "Claude Mock"}],
        "has_more": false
    }))
}

async fn gemini_models(headers: HeaderMap) -> Response {
    if headers
        .get("x-goog-api-key")
        .and_then(|value| value.to_str().ok())
        .is_none()
    {
        return status(status_code(401));
    }
    json_response(json!({ "models": [{ "name": "models/test" }] }))
}

async fn exa_search(headers: HeaderMap) -> Response {
    if headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
        .is_none()
    {
        return status(status_code(401));
    }
    json_response(json!({ "results": [] }))
}

fn status(status: StatusCode) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(format!(
            "{{\"error\":{{\"message\":\"mock {}\"}}}}",
            status.as_u16()
        )))
        .unwrap()
}

fn rate_limited(seconds: u32) -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::RETRY_AFTER, seconds.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{\"error\":{\"message\":\"slow down\"}}"))
        .unwrap()
}

fn status_code(code: u16) -> StatusCode {
    StatusCode::from_u16(code).unwrap_or(StatusCode::BAD_REQUEST)
}

fn sse(value: &serde_json::Value) -> String {
    format!("data: {value}\r\n\r\n")
}

fn sse_response(body: Body) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body)
        .unwrap()
}

fn json_response(value: serde_json::Value) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(value.to_string()))
        .unwrap()
}

fn sse_body(chunks: Vec<String>, delay: Duration, mock: Option<Mock>) -> Body {
    let (tx, mut rx) = mpsc::channel::<Result<Bytes, Infallible>>(8);
    tokio::spawn(async move {
        for chunk in chunks {
            if tx.send(Ok(Bytes::from(chunk))).await.is_err() {
                if let Some(mock) = &mock {
                    mock.disconnects.fetch_add(1, Ordering::SeqCst);
                }
                return;
            }
            tokio::time::sleep(delay).await;
        }
    });
    Body::from_stream(futures_util::stream::poll_fn(move |cx| rx.poll_recv(cx)))
}

#[derive(Debug, Clone, Copy)]
pub enum Adapter {
    Chat,
    Responses,
    Messages,
}

pub struct Fixture {
    pub gateway: Gateway,
    pub server: MockServer,
    pub keys: Arc<MemoryCredentials>,
    pub usage: Arc<RecordingSink>,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub base_url: String,
    pub catalog_path: PathBuf,
    _temp: TempDir,
}

#[derive(Default)]
pub struct RecordingSink {
    records: Mutex<Vec<UsageRecord>>,
    attempts: Mutex<Vec<UsageRecord>>,
}

impl RecordingSink {
    pub fn records(&self) -> Vec<UsageRecord> {
        self.records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub fn attempts(&self) -> Vec<UsageRecord> {
        self.attempts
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

    fn record_attempt(&self, record: UsageRecord) {
        self.attempts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(record);
    }
}

pub struct TempDir {
    pub path: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "windagent-gateway-test-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self { path }
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub async fn fixture(adapter: Adapter, scenario: &str, idle_timeout: Duration) -> Fixture {
    fixture_with_config(adapter, scenario, |config| {
        config.with_idle_timeout(idle_timeout)
    })
    .await
}

pub async fn fixture_with_config(
    adapter: Adapter,
    scenario: &str,
    configure: impl FnOnce(GatewayConfig) -> GatewayConfig,
) -> Fixture {
    let server = start_mock().await;
    let (protocol, auth, base_url) = match adapter {
        Adapter::Chat => (
            "openai_chat",
            "bearer",
            format!("{}/chat/{scenario}", server.base_url),
        ),
        Adapter::Responses => (
            "openai_responses",
            "bearer",
            format!("{}/resp/{scenario}", server.base_url),
        ),
        Adapter::Messages => (
            "anthropic_messages",
            "x-api-key",
            format!("{}/msg/{scenario}", server.base_url),
        ),
    };
    let provider_id = ProviderId::new(format!(
        "mock-{}",
        provider_counter().fetch_add(1, Ordering::SeqCst)
    ));
    let model_id = ModelId::new(TEST_MODEL);
    let temp = TempDir::new();
    let catalog_path = temp.path.join("catalog").join("models.user.json");
    std::fs::create_dir_all(catalog_path.parent().unwrap()).unwrap();
    let user = json!({
        "providers": [{
            "id": provider_id.as_str(),
            "name": "Mock",
            "protocol": protocol,
            "base_url": base_url,
            "auth": auth,
        }],
        "models": [{
            "provider_id": provider_id.as_str(),
            "model_id": TEST_MODEL,
            "display_name": "Mock Model",
            "context_window": 262144,
            "supports_tools": true,
            "supports_reasoning": true,
        }]
    });
    std::fs::write(&catalog_path, user.to_string()).unwrap();

    let keys = Arc::new(MemoryCredentials::new());
    keys.insert(&provider_id, "test-key");
    let usage = Arc::new(RecordingSink::default());
    let config = configure(GatewayConfig::new(
        catalog_path.clone(),
        windagent_protocol::Profile::Dev,
    ));
    let gateway = Gateway::new(config, keys.clone(), usage.clone()).unwrap();
    Fixture {
        gateway,
        server,
        keys,
        usage,
        provider_id,
        model_id,
        base_url,
        catalog_path,
        _temp: temp,
    }
}

fn provider_counter() -> &'static AtomicU64 {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    &COUNTER
}

pub fn request(fixture: &Fixture) -> ModelRequest {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    ModelRequest {
        call_id: CallId::new(format!(
            "call-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::SeqCst)
        )),
        model: ModelRef {
            provider_id: fixture.provider_id.clone(),
            model_id: fixture.model_id.clone(),
        },
        system: "You are terse.".into(),
        messages: vec![Message {
            role: Role::User,
            parts: vec![Part::Text("hello".into())],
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
    }
}

pub async fn collect(
    stream: impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>>,
) -> (Vec<ModelEvent>, Option<GatewayError>) {
    let mut stream = Box::pin(stream);
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(error) => return (events, Some(error)),
        }
    }
    (events, None)
}

pub fn text_of(events: &[ModelEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::TextDelta(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

pub fn reasoning_of(events: &[ModelEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ReasoningDelta { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

pub fn arguments_of(events: &[ModelEvent]) -> String {
    events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::ToolCallArgsDelta { delta, .. } => Some(delta.as_str()),
            _ => None,
        })
        .collect()
}

pub fn finishes(events: &[ModelEvent]) -> Vec<windagent_gateway::FinishReason> {
    events
        .iter()
        .filter_map(|event| match event {
            ModelEvent::Finish { reason } => Some(*reason),
            _ => None,
        })
        .collect()
}

pub fn last_usage(events: &[ModelEvent]) -> Option<windagent_gateway::Usage> {
    events.iter().rev().find_map(|event| match event {
        ModelEvent::Usage(usage) => Some(*usage),
        _ => None,
    })
}
