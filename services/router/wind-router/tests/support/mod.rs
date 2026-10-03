//! Shared process harness for the P02 acceptance tests.
//!
//! The router binary is started against a local fault HTTP server that speaks
//! the OpenAI-compatible SSE contract, so a real `wind-router` process exercises
//! the real `wind-model` gateway and `OpenRouterAdapter` without a live key.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::Router;
use futures_util::StreamExt;
use serde_json::json;

/// The deterministic behaviours the fault server can serve.
#[derive(Clone, Debug)]
pub enum FaultMode {
    /// A normal streaming completion; `cost` is reported in the usage chunk.
    Success { text: String, cost: Option<f64> },
    /// A completion that answers after `delay_ms` (keeps a reservation live).
    DelayedSuccess {
        text: String,
        cost: Option<f64>,
        delay_ms: u64,
    },
    /// 429 on the first physical attempt, success afterwards.
    RateLimitThenSuccess { text: String },
    /// Always 429 with a provider retry hint.
    AlwaysRateLimit { retry_after_seconds: u64 },
    /// Always 401.
    Unauthorized,
    /// Always 403.
    Forbidden,
    /// Always 400.
    BadRequest,
    /// `[DONE]` without content or a finish reason.
    EmptyCompletion,
    /// One content delta, then the stream stays open (cancel window).
    SlowStream { text: String },
    /// Replay a captured, redacted SSE fixture byte for byte.
    ReplayFile { path: PathBuf },
    /// 429 only for the request carrying `rate_limited_key`; success otherwise.
    RateLimitOneKey {
        rate_limited_key: String,
        text: String,
    },

    // -- Fault surface added for the failure-matrix work ---------------------
    //
    // Every variant below produces a fault that no variant above can, and each
    // one reaches the router through the real `OpenRouterAdapter` over real
    // TCP. The pre-existing set only ever returned 200-with-SSE, 401, 403, 400
    // or 429, so a 5xx, a stalled socket, a torn stream or a malformed frame
    // had no way to be observed end to end.
    /// Any status with an explicit body and optional `Retry-After` header.
    ///
    /// Covers the codes no other variant emits (402, 408, 413, 500, 502, 503,
    /// 504, 529) and the 429 shapes that carry an HTTP-date instead of
    /// delta-seconds — a header the router is supposed to reject, not honour.
    HttpStatus {
        status: u16,
        body: String,
        retry_after: Option<String>,
    },
    /// Reject SSE once; optionally reject buffered mode once too before recovery.
    BufferedRecovery { fail_buffered_once: bool },
    /// 3xx with a `Location` header. The adapter is built with
    /// `redirect::Policy::none()`, so this must surface as a status, never be
    /// followed.
    Redirect { location: String },
    /// Accept the request, then never write a single response byte.
    ///
    /// The TCP connect succeeds, so this is a *read* stall: it is what the
    /// first-visible-output and overall timeouts exist to bound.
    NeverRespond,
    /// 200 + `text/event-stream`, one content delta, then the body stream
    /// fails — the connection is torn down part-way through a response that had
    /// already begun.
    DropMidStream { text: String },
    /// 200 with a body that is not an HTTP response at all.
    GarbageBody { bytes: Vec<u8> },
    /// One oversized content delta.
    HugeChunk { bytes: usize },
    /// Well-formed chunks, then a clean EOF with no `[DONE]`.
    MissingDone { text: String },
    /// A `data:` line carrying invalid JSON.
    MalformedData { text: String },
    /// A provider `error` event part-way through the stream.
    StreamErrorEvent { text: String },
    /// A `data:` payload that is not valid UTF-8.
    NonUtf8Data { text: String },
    /// Only SSE comment lines and a `retry:` field, then `[DONE]`.
    CommentsOnly,
    /// Terminates with `finish_reason: "length"` instead of `"stop"`.
    FinishLength { text: String },
}

struct FaultState {
    hits: AtomicUsize,
    mode: Mutex<FaultMode>,
    /// Bearer values observed, in order (test keys only, never real secrets).
    keys_seen: Mutex<Vec<String>>,
}

/// A local provider double speaking the real wire contract.
#[derive(Clone)]
pub struct FaultServer {
    state: Arc<FaultState>,
    addr: SocketAddr,
}

impl FaultServer {
    pub fn start(mode: FaultMode) -> Self {
        let state = Arc::new(FaultState {
            hits: AtomicUsize::new(0),
            mode: Mutex::new(mode),
            keys_seen: Mutex::new(Vec::new()),
        });
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fault server");
        let addr = listener.local_addr().expect("fault server addr");
        listener
            .set_nonblocking(true)
            .expect("fault server nonblocking");
        let app = Router::new()
            .route("/v1/chat/completions", post(chat))
            .with_state(Arc::clone(&state));
        std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("fault server runtime");
            runtime.block_on(async move {
                let listener = tokio::net::TcpListener::from_std(listener).expect("tokio listener");
                axum::serve(listener, app).await.expect("fault server");
            });
        });
        Self { state, addr }
    }

    /// The provider endpoint the router config points at.
    pub fn endpoint(&self) -> String {
        format!("http://{}/v1", self.addr)
    }

    /// How many physical HTTP attempts reached the provider.
    pub fn hits(&self) -> usize {
        self.state.hits.load(Ordering::SeqCst)
    }

    /// How many attempts carried the given bearer value.
    pub fn hits_for_key(&self, key: &str) -> usize {
        self.state
            .keys_seen
            .lock()
            .expect("keys lock")
            .iter()
            .filter(|seen| seen.as_str() == key)
            .count()
    }

    pub fn set_mode(&self, mode: FaultMode) {
        *self.state.mode.lock().expect("fault mode lock") = mode;
    }
}

async fn chat(
    State(state): State<Arc<FaultState>>,
    headers: axum::http::HeaderMap,
    axum::Json(body): axum::Json<serde_json::Value>,
) -> Response {
    let hit = state.hits.fetch_add(1, Ordering::SeqCst);
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.strip_prefix("Bearer ").unwrap_or(value).to_string())
        .unwrap_or_default();
    state
        .keys_seen
        .lock()
        .expect("keys lock")
        .push(bearer.clone());
    let mode = state.mode.lock().expect("fault mode lock").clone();
    match mode {
        FaultMode::RateLimitOneKey {
            rate_limited_key,
            text: _,
        } if bearer == rate_limited_key => rate_limited(1),
        FaultMode::RateLimitOneKey { text, .. } => sse(success_stream(&text, None)),
        FaultMode::Success { text, cost } => sse(success_stream(&text, cost)),
        FaultMode::DelayedSuccess {
            text,
            cost,
            delay_ms,
        } => {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            sse(success_stream(&text, cost))
        }
        FaultMode::RateLimitThenSuccess { text: _ } if hit == 0 => rate_limited(1),
        FaultMode::RateLimitThenSuccess { text } => sse(success_stream(&text, None)),
        FaultMode::AlwaysRateLimit {
            retry_after_seconds,
        } => rate_limited(retry_after_seconds),
        FaultMode::Unauthorized => (
            StatusCode::UNAUTHORIZED,
            axum::Json(json!({"error": {"message": "invalid api key", "code": 401}})),
        )
            .into_response(),
        FaultMode::Forbidden => (
            StatusCode::FORBIDDEN,
            axum::Json(
                json!({"error": {"message": "model not permitted for this key", "code": 403}}),
            ),
        )
            .into_response(),
        FaultMode::BadRequest => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({"error": {"message": "invalid request payload", "code": 400}})),
        )
            .into_response(),
        FaultMode::EmptyCompletion => sse(empty_stream()),
        FaultMode::SlowStream { text } => slow_response(text),
        FaultMode::ReplayFile { path } => {
            let bytes = std::fs::read(&path)
                .unwrap_or_else(|error| panic!("read replay fixture {}: {error}", path.display()));
            sse(String::from_utf8_lossy(&bytes).to_string())
        }
        FaultMode::HttpStatus {
            status,
            body,
            retry_after,
        } => {
            let mut response = Response::builder()
                .status(
                    StatusCode::from_u16(status)
                        .unwrap_or_else(|_| panic!("test used a non-HTTP status {status}")),
                )
                .header(header::CONTENT_TYPE, "application/json");
            if let Some(retry_after) = retry_after {
                response = response.header(header::RETRY_AFTER, retry_after);
            }
            response.body(Body::from(body)).expect("status response")
        }
        FaultMode::BufferedRecovery { fail_buffered_once } => {
            let stream = body
                .get("stream")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true);
            if (stream && hit == 0) || (!stream && fail_buffered_once && hit == 1) {
                Response::builder()
                    .status(StatusCode::GATEWAY_TIMEOUT)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        r#"{"error":{"code":504,"message":"gateway timeout"}}"#,
                    ))
                    .unwrap()
            } else if !stream {
                assert!(body.get("stream_options").is_none());
                axum::Json(serde_json::json!({"id":"buffered-recovery", "choices":[{
                    "message":{"role":"assistant","content":"recovered", "tool_calls":[
                        {"id":"tool-a","type":"function","function":{"name":"shell","arguments":"{}"}},
                        {"id":"tool-b","type":"function","function":{"name":"shell","arguments":"{}"}}
                    ]}, "finish_reason":"tool_calls"}], "usage":{"prompt_tokens":20,"completion_tokens":4}})).into_response()
            } else {
                sse(success_stream("recovered", None))
            }
        }
        FaultMode::Redirect { location } => Response::builder()
            .status(StatusCode::FOUND)
            .header(header::LOCATION, location)
            .header(header::CONTENT_TYPE, "text/html")
            .body(Body::from("<html>moved</html>"))
            .expect("redirect response"),
        FaultMode::NeverRespond => std::future::pending::<Response>().await,
        FaultMode::DropMidStream { text } => drop_mid_stream(text),
        FaultMode::GarbageBody { .. } => raw_response(
            StatusCode::OK,
            "text/event-stream",
            b"\x00\x01\x02 not an http response at all \xff\xfe".to_vec(),
        ),
        FaultMode::HugeChunk { bytes } => sse(huge_chunk_stream(bytes)),
        FaultMode::MissingDone { text } => sse(missing_done_stream(&text)),
        FaultMode::MalformedData { text } => sse(malformed_data_stream(&text)),
        FaultMode::StreamErrorEvent { text } => sse(stream_error_event(&text)),
        FaultMode::NonUtf8Data { text } => {
            raw_response(StatusCode::OK, "text/event-stream", non_utf8_stream(&text))
        }
        FaultMode::CommentsOnly => sse(comments_only_stream()),
        FaultMode::FinishLength { text } => sse(finish_length_stream(&text)),
    }
}

fn rate_limited(retry_after_seconds: u64) -> Response {
    Response::builder()
        .status(StatusCode::TOO_MANY_REQUESTS)
        .header(header::RETRY_AFTER, retry_after_seconds.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({"error": {"message": "rate limit exceeded", "code": 429}}).to_string(),
        ))
        .expect("rate limit response")
}

fn sse(body: String) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from(body))
        .expect("sse response")
}

fn success_stream(text: &str, cost: Option<f64>) -> String {
    let mut body = String::new();
    body.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": "gen-p02-fault",
            "object": "chat.completion.chunk",
            "created": 1758500000,
            "model": "openai/gpt-5.1",
            "choices": [{"index": 0, "delta": {"role": "assistant", "content": text}, "finish_reason": null}]
        })
    ));
    body.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": "gen-p02-fault",
            "object": "chat.completion.chunk",
            "created": 1758500000,
            "model": "openai/gpt-5.1",
            "choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]
        })
    ));
    let usage = match cost {
        Some(cost) => json!({
            "prompt_tokens": 12,
            "completion_tokens": 4,
            "total_tokens": 16,
            "cost": cost,
            "cost_details": {"upstream_inference_cost": cost}
        }),
        None => json!({"prompt_tokens": 12, "completion_tokens": 4, "total_tokens": 16}),
    };
    body.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": "gen-p02-fault",
            "object": "chat.completion.chunk",
            "created": 1758500000,
            "model": "openai/gpt-5.1",
            "choices": [],
            "usage": usage
        })
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

fn empty_stream() -> String {
    let mut body = String::new();
    body.push_str(&format!(
        "data: {}\n\n",
        json!({
            "id": "gen-p02-empty",
            "object": "chat.completion.chunk",
            "created": 1758500000,
            "model": "openai/gpt-5.1",
            "choices": [{"index": 0, "delta": {"role": "assistant"}, "finish_reason": null}]
        })
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

fn slow_response(text: String) -> Response {
    let chunk = format!(
        "data: {}\n\n",
        json!({
            "id": "gen-p02-slow",
            "object": "chat.completion.chunk",
            "created": 1758500000,
            "model": "openai/gpt-5.1",
            "choices": [{"index": 0, "delta": {"content": text}, "finish_reason": null}]
        })
    );
    let first = futures_util::stream::once(async move {
        Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk))
    });
    let hang = futures_util::stream::once(async move {
        tokio::time::sleep(Duration::from_secs(600)).await;
        Ok::<_, std::io::Error>(axum::body::Bytes::from_static(b""))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(first.chain(hang)))
        .expect("slow stream response")
}

// ---------------------------------------------------------------------------
// Fault responses added for the failure matrix
// ---------------------------------------------------------------------------

/// One `chat.completion.chunk` SSE frame.
fn chunk_frame(id: &str, delta: serde_json::Value, finish: Option<&str>) -> String {
    format!(
        "data: {}\n\n",
        json!({
            "id": id,
            "object": "chat.completion.chunk",
            "created": 1758500000,
            "model": "openai/gpt-5.1",
            "choices": [{"index": 0, "delta": delta, "finish_reason": finish}]
        })
    )
}

/// A response whose body is opaque bytes rather than a `String`, so a fault
/// can carry byte sequences a Rust `String` could never hold.
fn raw_response(status: StatusCode, content_type: &str, bytes: Vec<u8>) -> Response {
    Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, content_type)
        .body(Body::from(bytes))
        .expect("raw response")
}

/// Content delta, then the body stream errors out — the connection dies after
/// the response has already started flowing.
fn drop_mid_stream(text: String) -> Response {
    let chunk = chunk_frame(
        "gen-drop",
        json!({"role": "assistant", "content": text}),
        None,
    );
    let first = futures_util::stream::once(async move {
        Ok::<_, std::io::Error>(axum::body::Bytes::from(chunk))
    });
    let torn = futures_util::stream::once(async move {
        Err::<axum::body::Bytes, std::io::Error>(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "fault: connection dropped mid-stream",
        ))
    });
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .body(Body::from_stream(first.chain(torn)))
        .expect("dropped stream response")
}

/// A single content delta far larger than any sane `max_output_tokens`.
fn huge_chunk_stream(bytes: usize) -> String {
    let mut body = chunk_frame(
        "gen-huge",
        json!({"role": "assistant", "content": "x".repeat(bytes)}),
        None,
    );
    body.push_str(&chunk_frame("gen-huge", json!({}), Some("stop")));
    body.push_str("data: [DONE]\n\n");
    body
}

/// Valid frames, then an orderly EOF with no `[DONE]`: the peer hung up
/// politely, which is a different failure from a torn connection.
fn missing_done_stream(text: &str) -> String {
    let mut body = chunk_frame(
        "gen-nodone",
        json!({"role": "assistant", "content": text}),
        None,
    );
    body.push_str(&chunk_frame("gen-nodone", json!({}), Some("stop")));
    body
}

/// A `data:` line that is not JSON at all.
fn malformed_data_stream(text: &str) -> String {
    let mut body = chunk_frame(
        "gen-badjson",
        json!({"role": "assistant", "content": text}),
        None,
    );
    body.push_str("data: {this is not json,,,\n\n");
    body.push_str("data: [DONE]\n\n");
    body
}

/// A provider `error` event delivered in-band, after content has started.
fn stream_error_event(text: &str) -> String {
    let mut body = chunk_frame(
        "gen-streameerr",
        json!({"role": "assistant", "content": text}),
        None,
    );
    body.push_str(&format!(
        "data: {}\n\n",
        json!({"error": {"message": "upstream exploded", "type": "server_error", "code": 500}})
    ));
    body.push_str("data: [DONE]\n\n");
    body
}

/// A `data:` payload holding a byte sequence that is not valid UTF-8.
fn non_utf8_stream(text: &str) -> Vec<u8> {
    let mut bytes = chunk_frame(
        "gen-nonutf8",
        json!({"role": "assistant", "content": text}),
        None,
    )
    .into_bytes();
    bytes.extend_from_slice(
        b"data: {\"id\":\"gen-nonutf8\",\"choices\":[{\"delta\":{\"content\":\"",
    );
    // 0xff/0xfe/0x80 can never appear in well-formed UTF-8.
    bytes.extend_from_slice(&[0xff, 0xfe, 0x80]);
    bytes.extend_from_slice(b"\"}}]}\n\n");
    bytes.extend_from_slice(b"data: [DONE]\n\n");
    bytes
}

/// Only SSE comment lines and a `retry:` field, then `[DONE]` — a well-formed
/// stream that carries no content whatsoever.
fn comments_only_stream() -> String {
    let mut body = String::from(": keepalive\n\n");
    body.push_str("retry: 1000\n\n");
    body.push_str(": keepalive\n\n");
    body.push_str("data: [DONE]\n\n");
    body
}

/// Terminates on `finish_reason: "length"` — truncated by the provider, not by
/// the transport.
fn finish_length_stream(text: &str) -> String {
    let mut body = chunk_frame(
        "gen-length",
        json!({"role": "assistant", "content": text}),
        None,
    );
    body.push_str(&chunk_frame("gen-length", json!({}), Some("length")));
    body.push_str("data: [DONE]\n\n");
    body
}

// ---------------------------------------------------------------------------
// Raw transport fault server
// ---------------------------------------------------------------------------

/// Transport failures that no axum handler can express, because they happen
/// below HTTP: the socket is accepted, read, and then misbehaves.
#[derive(Clone, Debug)]
pub enum RawMode {
    /// Accept, then close immediately without reading the request.
    CloseOnAccept,
    /// Accept, read the request, then close without ever writing a response.
    ///
    /// An orderly FIN, not a RST: forcing `SO_LINGER 0` needs `libc`, and the
    /// router's error classification cannot tell the two apart anyway — both
    /// surface as a connection failure. What this variant does pin down is
    /// that the exchange was already underway, which `CloseOnAccept` is not.
    CloseAfterRequest,
    /// Accept, read, then hold the socket open forever without writing a
    /// response. The client has to give up on its own timeout.
    StallAfterRequest,
    /// Accept, read, then write bytes that are not an HTTP response.
    GarbageResponse,
}

/// A raw TCP provider double, one connection at a time.
pub struct RawFaultServer {
    addr: SocketAddr,
}

impl RawFaultServer {
    pub fn start(mode: RawMode) -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind raw fault server");
        let addr = listener.local_addr().expect("raw fault server addr");
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut scratch = [0u8; 4096];
                match mode {
                    RawMode::CloseOnAccept => {
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                    }
                    RawMode::CloseAfterRequest => {
                        // Drain the request first, so this is a close *after*
                        // the peer committed to the exchange — not merely a
                        // connect that was refused.
                        let _ = stream.read(&mut scratch);
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                    }
                    RawMode::StallAfterRequest => {
                        let _ = stream.read(&mut scratch);
                        std::thread::sleep(Duration::from_secs(600));
                    }
                    RawMode::GarbageResponse => {
                        let _ = stream.read(&mut scratch);
                        let _ = stream.write_all(b"\x00\x01\x02 definitely not http \xff\xfe");
                        let _ = stream.flush();
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            }
        });
        Self { addr }
    }

    /// The provider endpoint a router config can point at.
    pub fn endpoint(&self) -> String {
        format!("http://{}/v1", self.addr)
    }
}

// ---------------------------------------------------------------------------
// Router process harness
// ---------------------------------------------------------------------------

pub fn router_binary() -> PathBuf {
    if let Some(path) = option_env!("CARGO_BIN_EXE_wind-router") {
        return PathBuf::from(path);
    }
    if let Some(path) = option_env!("CARGO_BIN_EXE_wind_router") {
        return PathBuf::from(path);
    }
    let mut dir = std::env::current_exe().expect("test executable path");
    dir.pop();
    if dir.ends_with("deps") {
        dir.pop();
    }
    dir.join(format!("wind-router{}", std::env::consts::EXE_SUFFIX))
}

pub fn free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

/// One real `wind-router` process plus the info needed to restart it.
pub struct ChildRouter {
    pub child: Option<Child>,
    pub base_url: String,
    pub token: String,
    pub port: u16,
    pub db: PathBuf,
    pub config: PathBuf,
}

impl ChildRouter {
    /// Start a router and wait until it is healthy, retrying bind failures on
    /// fresh ports.
    pub fn spawn(db: &Path, config: &Path, envs: &[(&str, String)]) -> Self {
        let mut last = String::from("never attempted");
        for _ in 0..5 {
            let port = free_port();
            let mut router = Self::spawn_at(db, config, port, envs);
            match router.wait_healthy() {
                Ok(()) => return router,
                Err(error) => {
                    last = error;
                    router.kill();
                }
            }
        }
        panic!("wind-router never became healthy: {last}");
    }

    /// Start a router without waiting for health (crash-window tests).
    pub fn spawn_raw(db: &Path, config: &Path, envs: &[(&str, String)]) -> Self {
        let port = free_port();
        Self::spawn_at(db, config, port, envs)
    }

    fn spawn_at(db: &Path, config: &Path, port: u16, envs: &[(&str, String)]) -> Self {
        let token = format!("p02-{}", std::process::id());
        let mut command = Command::new(router_binary());
        command
            .env("WIND_ROUTER_ADDR", format!("127.0.0.1:{port}"))
            .env("WIND_ROUTER_TOKEN", &token)
            .env("WIND_ROUTER_DB", db)
            .env("WIND_ROUTER_CONFIG", config)
            .env("P02_TEST_KEY", "test-key-not-a-secret")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        for (name, value) in envs {
            command.env(name, value);
        }
        let child = command.spawn().expect("spawn wind-router process");
        Self {
            child: Some(child),
            base_url: format!("http://127.0.0.1:{port}"),
            token,
            port,
            db: db.to_path_buf(),
            config: config.to_path_buf(),
        }
    }

    pub fn admin(&self) -> wind_router::RouterAdmin {
        wind_router::RouterAdmin::new(self.base_url.clone(), Some(self.token.clone()))
            .expect("admin client")
    }

    pub fn health_live(&self) -> bool {
        self.admin().health_live().unwrap_or(false)
    }

    pub fn wait_healthy(&self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if self.health_live() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(format!("router on {} never became healthy", self.base_url))
    }

    pub fn kill(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.child = None;
    }

    /// Wait for the process to exit and return its status.
    pub fn wait_for_exit(&mut self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if let Some(child) = &mut self.child {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        self.child = None;
                        return Some(status);
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(50)),
                    Err(_) => return None,
                }
            } else {
                return None;
            }
        }
        None
    }
}

impl Drop for ChildRouter {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Poll until `check` returns `Some`, or fail after the timeout.
pub fn wait_until<T>(
    timeout: Duration,
    mut check: impl FnMut() -> Option<T>,
    what: &str,
) -> Result<T, String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(value) = check() {
            return Ok(value);
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Err(format!("timed out waiting for {what}"))
}

// ---------------------------------------------------------------------------
// Shared request/config builders
// ---------------------------------------------------------------------------

use wind_kernel::{SessionId, TurnId};
use wind_model::domain::TokenBudget;
use wind_model::domain::{ChatMessage, ChatRole, ContentBlock, GenerationOptions};
use wind_router::{CreateRequest, RequestBudget};

/// One synthetic logical request with its canonical payload hash.
pub fn create_request(
    id: &str,
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    time_budget_ms: Option<u64>,
) -> CreateRequest {
    CreateRequest {
        request_id: id.to_string(),
        session_id: SessionId::new(format!("ses_{id}")).unwrap(),
        turn_id: TurnId::new(format!("trn_{id}")).unwrap(),
        idempotency_key: format!("idem_{id}"),
        payload_hash: String::new(),
        model_id: model.to_string(),
        provider_id: None,
        messages: vec![ChatMessage {
            role: ChatRole::User,
            blocks: vec![ContentBlock::Text {
                text: "hello".to_string(),
            }],
        }],
        tools: Vec::new(),
        settings: GenerationOptions::default(),
        provider_options: None,
        timeouts: Default::default(),
        budget: RequestBudget {
            time_budget_ms,
            task_deadline_ms: None,
            attempt_budget: None,
            token_budget: TokenBudget {
                max_input_tokens: Some(input_tokens),
                max_output_tokens: Some(output_tokens),
                max_total_tokens: None,
            },
        },
        routing_profile: None,
        correlation_id: format!("corr_{id}"),
    }
    .with_computed_hash()
}

/// Timeout overrides for [`write_router_config_with`].
///
/// The defaults are generous enough for a well-behaved provider but would make
/// a "provider never answers" test sit idle for eight seconds. Fault tests
/// that are *about* a timeout shorten it; everything else leaves it alone.
#[derive(Clone, Copy, Debug)]
pub struct Timeouts {
    pub attempt_ms: u64,
    pub first_visible_output_ms: u64,
    pub stream_idle_ms: u64,
    pub provider_overall_ms: u64,
    pub provider_first_token_ms: u64,
    pub provider_idle_ms: u64,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            attempt_ms: 15000,
            first_visible_output_ms: 8000,
            stream_idle_ms: 8000,
            provider_overall_ms: 15000,
            provider_first_token_ms: 8000,
            provider_idle_ms: 8000,
        }
    }
}

/// Write a router config that points at the fault server.
///
/// The paid model is authorized on `openrouter` so the budget path with
/// verified catalog pricing can be exercised without a live key.
#[allow(clippy::too_many_arguments)]
pub fn write_router_config(
    dir: &Path,
    endpoint: &str,
    model: &str,
    cooldown_ms: u64,
    ledger: &Path,
    cap_usd: f64,
    max_inflight: usize,
    max_total_attempts: u32,
) -> PathBuf {
    write_router_config_with(
        dir,
        endpoint,
        model,
        cooldown_ms,
        ledger,
        cap_usd,
        max_inflight,
        max_total_attempts,
        Timeouts::default(),
    )
}

/// The same config with caller-chosen timeouts.
#[allow(clippy::too_many_arguments)]
pub fn write_router_config_with(
    dir: &Path,
    endpoint: &str,
    model: &str,
    cooldown_ms: u64,
    ledger: &Path,
    cap_usd: f64,
    max_inflight: usize,
    max_total_attempts: u32,
    timeouts: Timeouts,
) -> PathBuf {
    let config = json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": timeouts.attempt_ms,
                "first_meaningful_event_timeout_ms": timeouts.first_visible_output_ms,
                "stream_idle_timeout_ms": timeouts.stream_idle_ms,
                "transport_cleanup_grace_ms": 1000,
                "min_viable_attempt_budget_ms": 100
            },
            "dispatch": {
                "max_total_attempts": max_total_attempts,
                "max_attempts_per_key": max_total_attempts.max(1),
                "max_transport_slots": 2,
                "max_pending_requests": 16,
                "retry_max_attempts": 2,
                "retry_base_backoff_ms": 50,
                "retry_max_backoff_ms": 250
            }
        },
        "providers": [{
            "id": "openrouter-main",
            "provider": "openrouter",
            "protocol": "openrouter",
            "endpoint": endpoint,
            "credential_ref": "env://P02_TEST_KEY",
            "model": model,
            "connect_timeout_ms": timeouts.provider_overall_ms.min(5000),
            "first_token_timeout_ms": timeouts.provider_first_token_ms,
            "idle_timeout_ms": timeouts.provider_idle_ms,
            "overall_timeout_ms": timeouts.provider_overall_ms,
            "max_output_tokens": 128
        }],
        "credentials": [{
            "credential_id": "cred-p02",
            "secret_ref": "env://P02_TEST_KEY",
            "provider_id": "openrouter",
            "quota_group": "p02:test",
            "concurrency_limit": 4
        }],
        "quota": {
            "default_rate_limit_cooldown_ms": cooldown_ms,
            "max_rate_limit_cooldown_ms": cooldown_ms,
            "auth_quarantine_ms": 60000,
            "probe_lease_ms": 5000
        },
        "access": {
            "mode": "authorized_paid_fallback",
            "unknown_model_policy": "deny",
            // No `pricing_ttl_ms` override: the fixtures inherit the production
            // default (7 days) so a fixture can never pass by disabling the very
            // check that caught the 2026-09-18 outage. A 1-year TTL used to live
            // here and hid the recurrence. Pricing-evidence freshness is a
            // catalog concern and is gated by
            // `wind-model/tests/catalog_tests::test_every_compiled_in_cost_evidence_is_fresh_at_run_time`.
            "authorized_paid_models": [
                {"provider": "openrouter", "model": "openai/gpt-5.1", "enabled": true}
            ]
        },
        "budget": {
            "cap_usd": cap_usd,
            "max_inflight": max_inflight,
            "shared_ledger_path": ledger
        }
    });
    let path = dir.join("router.json");
    std::fs::write(&path, serde_json::to_string_pretty(&config).unwrap()).unwrap();
    path
}
