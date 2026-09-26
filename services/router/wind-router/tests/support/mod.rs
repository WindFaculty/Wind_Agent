//! Shared process harness for the P02 acceptance tests.
//!
//! The router binary is started against a local fault HTTP server that speaks
//! the OpenAI-compatible SSE contract, so a real `wind-router` process exercises
//! the real `wind-model` gateway and `OpenRouterAdapter` without a live key.

#![allow(dead_code)]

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

async fn chat(State(state): State<Arc<FaultState>>, headers: axum::http::HeaderMap) -> Response {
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
    let config = json!({
        "service": {
            "timeouts": {
                "attempt_timeout_ms": 15000,
                "first_meaningful_event_timeout_ms": 8000,
                "stream_idle_timeout_ms": 8000,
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
            "connect_timeout_ms": 5000,
            "first_token_timeout_ms": 8000,
            "idle_timeout_ms": 8000,
            "overall_timeout_ms": 15000,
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
