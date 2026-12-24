use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use futures_util::StreamExt;
use serde_json::{Value, json};
use tokio::sync::Mutex as AsyncMutex;

// ---------------------------------------------------------------------------
// OpenAI-chat mock provider (scripted by assistant turn)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct ToolCallSpec {
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone)]
pub enum MockStep {
    ToolCalls(Vec<ToolCallSpec>),
    ToolCallsWithUsage(Vec<ToolCallSpec>),
    Text(String),
    /// Sends one text delta and then never finishes the stream.
    Stall,
    /// Wait for a test to release the mock reply.
    WaitFor(Arc<AtomicBool>, String),
    /// Wait until the test publishes a tool-call list, then return it.
    ToolCallsWhen(Arc<std::sync::Mutex<Option<Vec<ToolCallSpec>>>>),
    /// Returns HTTP 500 with an error body.
    Error(String),
}

#[derive(Clone)]
struct MockState {
    steps: Arc<Mutex<Vec<MockStep>>>,
    authorization: Arc<Mutex<Option<String>>>,
    requests: Arc<Mutex<Vec<Value>>>,
}

pub struct MockProvider {
    pub port: u16,
    steps: Arc<Mutex<Vec<MockStep>>>,
    authorization: Arc<Mutex<Option<String>>>,
    requests: Arc<Mutex<Vec<Value>>>,
    shutdown: Arc<AtomicBool>,
    runtime: Option<tokio::runtime::Runtime>,
    handle: Option<tokio::task::JoinHandle<()>>,
}

impl MockProvider {
    pub fn start(steps: Vec<MockStep>) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock provider");
        listener
            .set_nonblocking(true)
            .expect("set mock listener non-blocking");
        let port = listener.local_addr().expect("mock address").port();
        let state = MockState {
            steps: Arc::new(Mutex::new(steps)),
            authorization: Arc::new(Mutex::new(None)),
            requests: Arc::new(Mutex::new(Vec::new())),
        };
        let steps = Arc::clone(&state.steps);
        let authorization = Arc::clone(&state.authorization);
        let requests = Arc::clone(&state.requests);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("mock runtime");
        let shutdown = Arc::new(AtomicBool::new(false));
        let shutdown_flag = Arc::clone(&shutdown);
        let app = Router::new()
            .route("/v1/chat/completions", post(chat_handler))
            .route("/v1/models", axum::routing::get(models_handler))
            .with_state(state);
        let handle = runtime.spawn(async move {
            let listener =
                tokio::net::TcpListener::from_std(listener).expect("adopt mock listener");
            let server = axum::serve(listener, app);
            tokio::spawn(async move {
                while !shutdown_flag.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            });
            let _ = server.await;
        });
        Self {
            port,
            steps,
            authorization,
            requests,
            shutdown,
            runtime: Some(runtime),
            handle: Some(handle),
        }
    }

    pub fn set_steps(&self, steps: Vec<MockStep>) {
        *self.steps.lock().expect("mock steps") = steps;
    }

    pub fn authorization_header(&self) -> Option<String> {
        self.authorization
            .lock()
            .expect("mock authorization")
            .clone()
    }

    pub fn requests(&self) -> Vec<Value> {
        self.requests.lock().expect("mock requests").clone()
    }
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            handle.abort();
        }
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_millis(200));
        }
    }
}

async fn models_handler(headers: HeaderMap) -> Response {
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.contains("bad-key"))
    {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    axum::Json(json!({
        "data": [{ "id": "mock", "context_length": 128000, "supports_tools": true }]
    }))
    .into_response()
}

async fn chat_handler(State(state): State<MockState>, headers: HeaderMap, body: Bytes) -> Response {
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if let Some(authorization) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        *state.authorization.lock().expect("store authorization") = Some(authorization.to_string());
    }
    state
        .requests
        .lock()
        .expect("store request")
        .push(body.clone());
    let assistant_turns = body
        .get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .filter(|message| message.get("role").and_then(Value::as_str) == Some("assistant"))
                .count()
        })
        .unwrap_or(0);
    let step = {
        let steps = state.steps.lock().expect("mock steps");
        if steps.is_empty() {
            MockStep::Text("ok".to_string())
        } else {
            steps[assistant_turns.min(steps.len() - 1)].clone()
        }
    };
    match step {
        MockStep::Text(text) => sse_response(text_events(&text)),
        MockStep::ToolCalls(calls) => sse_response(tool_events(&calls)),
        MockStep::ToolCallsWhen(calls) => loop {
            let calls = calls.lock().expect("dynamic tool calls").clone();
            if let Some(calls) = calls {
                return sse_response(tool_events(&calls));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        },
        MockStep::ToolCallsWithUsage(calls) => {
            let mut events = tool_events(&calls);
            events.push(json!({
                "id": "mock-tools", "choices": [],
                "usage": { "prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8 },
            }));
            sse_response(events)
        }
        MockStep::Error(message) => (StatusCode::INTERNAL_SERVER_ERROR, message).into_response(),
        MockStep::WaitFor(released, text) => {
            while !released.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            sse_response(text_events(&text))
        }
        MockStep::Stall => {
            let body = format!(
                "data: {}\n\n",
                json!({
                    "id": "mock-stall",
                    "model": "mock",
                    "choices": [{ "delta": { "content": "dang chay" } }],
                })
            );
            let first = Ok::<_, std::convert::Infallible>(body.into_bytes());
            let stream = futures_util::stream::iter([first]).chain(futures_util::stream::pending());
            Response::builder()
                .header(header::CONTENT_TYPE, "text/event-stream")
                .body(axum::body::Body::from_stream(stream))
                .expect("stall response")
        }
    }
}

fn sse_response(events: Vec<Value>) -> Response {
    Response::builder()
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(axum::body::Body::from(sse_body(&events)))
        .expect("sse response")
}

fn sse_body(events: &[Value]) -> String {
    let mut body = String::new();
    for event in events {
        body.push_str("data: ");
        body.push_str(&event.to_string());
        body.push_str("\n\n");
    }
    body.push_str("data: [DONE]\n\n");
    body
}

fn text_events(text: &str) -> Vec<Value> {
    vec![
        json!({
            "id": "mock-text",
            "model": "mock",
            "choices": [{ "delta": { "content": text } }],
        }),
        json!({
            "id": "mock-text",
            "choices": [{ "delta": {}, "finish_reason": "stop" }],
        }),
        json!({
            "id": "mock-text",
            "choices": [],
            "usage": { "prompt_tokens": 3, "completion_tokens": 5, "total_tokens": 8 },
        }),
    ]
}

fn tool_events(calls: &[ToolCallSpec]) -> Vec<Value> {
    let tool_calls: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, call)| {
            json!({
                "index": index,
                "id": format!("call-{index}"),
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": call.arguments.to_string(),
                },
            })
        })
        .collect();
    vec![
        json!({
            "id": "mock-tools",
            "model": "mock",
            "choices": [{ "delta": { "tool_calls": tool_calls } }],
        }),
        json!({
            "id": "mock-tools",
            "choices": [{ "delta": {}, "finish_reason": "tool_calls" }],
        }),
    ]
}

pub fn tool(name: &str, arguments: Value) -> ToolCallSpec {
    ToolCallSpec {
        name: name.to_string(),
        arguments,
    }
}

// ---------------------------------------------------------------------------
// Bearer-checked, scripted OpenAI-chat provider (raw SSE bodies, optional delay)
// ---------------------------------------------------------------------------

pub struct ScriptedProviderState {
    pub expected_token: AsyncMutex<String>,
    pub calls: AtomicUsize,
    pub script: Vec<(Duration, String)>,
    pub received_bodies: AsyncMutex<Vec<Value>>,
}

async fn handle_scripted_chat(
    State(state): State<Arc<ScriptedProviderState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let expected = state.expected_token.lock().await.clone();
    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if auth != format!("Bearer {expected}") {
        return Response::builder()
            .status(StatusCode::UNAUTHORIZED)
            .body(Body::from("invalid token"))
            .expect("401 response");
    }
    if let Ok(parsed) = serde_json::from_slice::<Value>(&body) {
        state.received_bodies.lock().await.push(parsed);
    }
    let idx = state.calls.fetch_add(1, Ordering::SeqCst);
    let (delay, sse) = state
        .script
        .get(idx)
        .cloned()
        .unwrap_or_else(|| (Duration::ZERO, scripted_text_reply("Hoàn tất mặc định.")));
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(sse))
        .expect("sse response")
}

fn scripted_text_reply(text: &str) -> String {
    let chunk1 = json!({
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
    let chunk2 = json!({
        "id": "cmpl-text",
        "object": "chat.completion.chunk",
        "choices": [{
            "index": 0,
            "delta": {},
            "finish_reason": "stop"
        }]
    });
    format!("data: {chunk1}\n\ndata: {chunk2}\n\ndata: [DONE]\n\n")
}

/// Starts an authenticated mock `/v1/chat/completions` server and returns
/// `(base_url_with_/v1, state, join_handle)`.
pub async fn start_scripted_provider(
    token: &str,
    script: Vec<(Duration, String)>,
) -> (
    String,
    Arc<ScriptedProviderState>,
    tokio::task::JoinHandle<()>,
) {
    let state = Arc::new(ScriptedProviderState {
        expected_token: AsyncMutex::new(token.to_string()),
        calls: AtomicUsize::new(0),
        script,
        received_bodies: AsyncMutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/v1/chat/completions", post(handle_scripted_chat))
        .with_state(Arc::clone(&state));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock provider");
    let addr = listener.local_addr().expect("local addr");
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}/v1"), state, handle)
}
