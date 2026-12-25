//! Loopback HTTP gateway for external coding agents (DES-G4-022, DES-G4-051,
//! ADR-G4-001, NFR-M2-001, NFR-M2-006).
//!
//! Binds `127.0.0.1:0` lazily when the first external-agent run with an
//! explicit `model` starts and shuts the listener down as soon as the last
//! active run ends. Every run receives an ephemeral 256-bit base64url bearer
//! token mapped in memory to `(session_id, turn_id, model_ref)`.
//!
//! Security boundaries:
//! - Loopback-only (`127.0.0.1:0`); never binds other interfaces.
//! - Rejects any request carrying an `Origin` header with `403 Forbidden` and
//!   never emits CORS headers.
//! - Rejects missing, invalid, or revoked tokens with `401 Unauthorized`.
//! - Ignores client `x-*` headers (other than `x-api-key` for auth), client
//!   routing hints, and requested model names for routing; the upstream model
//!   comes strictly from the token mapping while the client's requested model
//!   string is echoed in responses.
//! - Caps request bodies at 16 MiB.
//! - Never exposes provider API keys to external agents.
//!
//! Native hosted search interception (DES-G4-051):
//! - Intercepts OpenAI Responses `web_search` / `web_search_preview*` tools
//!   (targeting OpenAI Responses API `2025-03`) and Anthropic Messages
//!   `web_search_20250305`-style server tools (targeting Anthropic Messages API
//!   `anthropic-version: 2023-06-01`).
//! - When at least one search backend in [`SearchClient`] has credentials
//!   configured, exposes a synthetic function tool to the upstream model,
//!   executes searches through [`crate::search::SearchClient`], feeds untrusted
//!   results (`UNTRUSTED_HEADER`) back to the model as a tool result (never in
//!   the system prompt), and synthesizes protocol-native search result blocks.
//! - When no search backend is configured, strips the native hosted search tool
//!   (and resets `tool_choice` if it targeted the stripped tool) so upstreams
//!   never fail with unsupported-tool errors.

use std::collections::{HashMap, VecDeque};
use std::convert::Infallible;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::Response;
use axum::routing::{get, post};
use futures_util::{Stream, StreamExt};
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::SearchCitation;
use windagent_gateway_api::WebSearchSettings;
use windagent_redaction::register_secret;
use windagent_types::{CallId, ModelRef, SessionId, TurnId};
use zeroize::Zeroizing;

use crate::error::GatewayError;
use crate::scheduler::Gateway;
use crate::search::{SearchClient, SearchError, SearchOutput, SearchRequest};
use crate::translate::errors::ErrorProtocol;
use crate::translate::{
    DecodeContext, DecodedRequest, Frame, ResponseContext, chat, errors, messages, responses,
};
use crate::types::{
    CallMeta, Message, ModelEvent, ModelRequest, Part, Role, ToolChoice, ToolKindIr, ToolSpec,
    Usage, UsageSource,
};

/// Maximum accepted request body size (DES-G4-022: 16 MiB).
pub const MAX_REQUEST_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Per-run bearer token entropy (NFR-M2-006: 256 bits).
pub const TOKEN_BYTES: usize = 32;
/// Default cap on intercepted hosted search rounds per client request.
const DEFAULT_MAX_SEARCH_USES: usize = 3;
const HARD_MAX_SEARCH_USES: usize = 5;

/// Metadata bound to one external-agent run's ephemeral loopback token.
#[derive(Debug, Clone)]
pub struct LoopbackRun {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub model: ModelRef,
    pub cancel: CancellationToken,
}

#[derive(Debug, Clone)]
struct TokenEntry {
    session_id: SessionId,
    turn_id: TurnId,
    model: ModelRef,
    cancel: CancellationToken,
}

#[derive(Default)]
struct Registry {
    tokens: HashMap<String, TokenEntry>,
    port: Option<u16>,
    generation: u64,
    shutdown: Option<CancellationToken>,
    server_task: Option<tokio::task::JoinHandle<()>>,
}

struct LoopbackState {
    gateway: Arc<Gateway>,
    search: Option<Arc<SearchClient>>,
    web_search: RwLock<Option<WebSearchSettings>>,
    registry: Mutex<Registry>,
    start_lock: tokio::sync::Mutex<()>,
}

/// Manages the lifecycle of the on-demand loopback HTTP server and per-run
/// bearer token registry.
#[derive(Clone)]
pub struct LoopbackGateway {
    state: Arc<LoopbackState>,
}

impl LoopbackGateway {
    /// Creates a loopback gateway without a search client (native hosted search
    /// tools are stripped from client requests).
    #[must_use]
    pub fn new(gateway: Arc<Gateway>) -> Self {
        Self {
            state: Arc::new(LoopbackState {
                gateway,
                search: None,
                web_search: RwLock::new(None),
                registry: Mutex::new(Registry::default()),
                start_lock: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// Creates a loopback gateway with a [`SearchClient`] and optional
    /// [`WebSearchSettings`] for native hosted search interception
    /// (DES-G4-051).
    #[must_use]
    pub fn with_search(
        gateway: Arc<Gateway>,
        search: Arc<SearchClient>,
        web_search: Option<WebSearchSettings>,
    ) -> Self {
        Self {
            state: Arc::new(LoopbackState {
                gateway,
                search: Some(search),
                web_search: RwLock::new(web_search),
                registry: Mutex::new(Registry::default()),
                start_lock: tokio::sync::Mutex::new(()),
            }),
        }
    }

    /// Updates `settings.web_search` after a settings change.
    pub fn configure_web_search(&self, settings: Option<WebSearchSettings>) {
        *self
            .state
            .web_search
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = settings;
    }

    /// Issues an ephemeral 256-bit token for `run`, starting the `127.0.0.1:0`
    /// listener if no other external-agent run is currently active.
    pub async fn acquire(&self, run: LoopbackRun) -> std::io::Result<LoopbackLease> {
        self.acquire_at(run, None).await
    }

    pub(crate) async fn acquire_at(
        &self,
        run: LoopbackRun,
        resume: Option<windagent_gateway_api::LoopbackAddress>,
    ) -> std::io::Result<LoopbackLease> {
        let requested_port = resume.as_ref().map(|address| address.port);
        let token = match resume {
            Some(address) => Zeroizing::new(address.token),
            None => generate_token()?,
        };
        register_secret(token.as_str());

        let _guard = self.state.start_lock.lock().await;
        let entry = TokenEntry {
            session_id: run.session_id,
            turn_id: run.turn_id,
            model: run.model.clone(),
            cancel: run.cancel,
        };

        // Reuse the running listener when at least one other run already holds it.
        {
            let mut registry = self
                .state
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(port) = registry.port
                && registry
                    .shutdown
                    .as_ref()
                    .is_some_and(|shutdown| !shutdown.is_cancelled())
            {
                if requested_port.is_some_and(|requested| requested != port)
                    || registry.tokens.contains_key(token.as_str())
                {
                    return Err(std::io::Error::from(std::io::ErrorKind::AddrInUse));
                }
                let generation = registry.generation;
                registry.tokens.insert(token.as_str().to_string(), entry);
                return Ok(LoopbackLease {
                    state: Arc::clone(&self.state),
                    token,
                    port,
                    generation,
                    model: run.model,
                    released: false,
                });
            }
        }

        // First active run: bind an OS-assigned loopback port and spawn axum.
        let listener = tokio::net::TcpListener::bind((
            std::net::Ipv4Addr::LOCALHOST,
            requested_port.unwrap_or(0),
        ))
        .await?;
        let port = listener.local_addr()?.port();
        let shutdown = CancellationToken::new();
        let app = router(Arc::clone(&self.state));
        let shutdown_signal = shutdown.clone().cancelled_owned();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(shutdown_signal)
                .await;
        });

        let generation = {
            let mut registry = self
                .state
                .registry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            registry.generation = registry.generation.wrapping_add(1);
            registry.port = Some(port);
            registry.shutdown = Some(shutdown);
            registry.server_task = Some(task);
            registry.tokens.insert(token.as_str().to_string(), entry);
            registry.generation
        };

        Ok(LoopbackLease {
            state: Arc::clone(&self.state),
            token,
            port,
            generation,
            model: run.model,
            released: false,
        })
    }

    /// True while a loopback listener is currently active.
    #[must_use]
    pub fn is_running(&self) -> bool {
        let registry = self
            .state
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.port.is_some()
            && registry
                .shutdown
                .as_ref()
                .is_some_and(|shutdown| !shutdown.is_cancelled())
    }

    /// Current number of active external-agent runs holding a loopback token.
    #[must_use]
    pub fn active_runs(&self) -> usize {
        self.state
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .tokens
            .len()
    }

    /// Currently bound loopback port, if the server is running.
    #[must_use]
    pub fn port(&self) -> Option<u16> {
        self.state
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .port
    }

    /// Revokes every active token and stops the listener immediately.
    pub fn shutdown_all(&self) {
        let mut registry = self
            .state
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.tokens.clear();
        registry.port = None;
        if let Some(shutdown) = registry.shutdown.take() {
            shutdown.cancel();
        }
    }
}

/// RAII handle for one external-agent run's loopback token. Dropping the lease
/// revokes the token immediately and shuts down the loopback server when no
/// other leases remain.
pub struct LoopbackLease {
    state: Arc<LoopbackState>,
    token: Zeroizing<String>,
    port: u16,
    generation: u64,
    model: ModelRef,
    released: bool,
}

impl LoopbackLease {
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Base URL without trailing slash: `http://127.0.0.1:<port>`.
    #[must_use]
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    /// The per-run 256-bit base64url bearer token.
    #[must_use]
    pub fn token(&self) -> &str {
        self.token.as_str()
    }

    #[must_use]
    pub fn model(&self) -> &ModelRef {
        &self.model
    }

    /// Explicitly revokes this token and, if this was the last active run,
    /// awaits completion of the loopback server task so the port is closed.
    pub async fn release(mut self) {
        let task = self.revoke_inner();
        if let Some(task) = task {
            let _ = task.await;
        }
    }

    fn revoke_inner(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        if self.released {
            return None;
        }
        self.released = true;
        let mut registry = self
            .state
            .registry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        registry.tokens.remove(self.token.as_str());
        if registry.tokens.is_empty() && registry.generation == self.generation {
            registry.port = None;
            if let Some(shutdown) = registry.shutdown.take() {
                shutdown.cancel();
            }
            return registry.server_task.take();
        }
        None
    }
}

impl Drop for LoopbackLease {
    fn drop(&mut self) {
        let _ = self.revoke_inner();
    }
}

// ---------------------------------------------------------------------------
// Router & handlers
// ---------------------------------------------------------------------------

fn router(state: Arc<LoopbackState>) -> Router {
    Router::new()
        .route("/v1/chat/completions", post(handle_chat))
        .route("/v1/responses", post(handle_responses))
        .route("/v1/messages", post(handle_messages))
        .route("/v1/models", get(handle_models))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .with_state(state)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClientProtocol {
    Chat,
    Responses,
    Messages,
}

impl ClientProtocol {
    const fn error_protocol(self) -> ErrorProtocol {
        match self {
            Self::Chat => ErrorProtocol::Chat,
            Self::Responses => ErrorProtocol::Responses,
            Self::Messages => ErrorProtocol::Messages,
        }
    }
}

async fn handle_models(State(state): State<Arc<LoopbackState>>, headers: HeaderMap) -> Response {
    let entry = match authorize(&state, &headers, ErrorProtocol::Chat) {
        Ok(entry) => entry,
        Err(response) => return response,
    };
    let id = if entry.model.is_auto() {
        "auto".to_string()
    } else {
        entry.model.model_id.as_str().to_string()
    };
    json_response(
        StatusCode::OK,
        None,
        &json!({
            "object": "list",
            "data": [{
                "id": id,
                "object": "model",
                "created": 0,
                "owned_by": "windagent",
            }],
        }),
    )
}

async fn handle_chat(
    State(state): State<Arc<LoopbackState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_inference(state, headers, body, ClientProtocol::Chat).await
}

async fn handle_responses(
    State(state): State<Arc<LoopbackState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_inference(state, headers, body, ClientProtocol::Responses).await
}

async fn handle_messages(
    State(state): State<Arc<LoopbackState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_inference(state, headers, body, ClientProtocol::Messages).await
}

async fn handle_inference(
    state: Arc<LoopbackState>,
    headers: HeaderMap,
    body: Bytes,
    protocol: ClientProtocol,
) -> Response {
    let error_protocol = protocol.error_protocol();
    let entry = match authorize(&state, &headers, error_protocol) {
        Ok(entry) => entry,
        Err(response) => return response,
    };

    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(error) => {
            return protocol_error_response(
                error_protocol,
                StatusCode::BAD_REQUEST,
                &format!("invalid JSON body: {error}"),
            );
        }
    };

    // Echo the client's requested model name in responses, but NEVER use it for
    // routing; the upstream model always comes from the token mapping.
    let model_alias = value
        .get("model")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(entry.model.model_id.as_str())
        .to_string();

    let decode_ctx = DecodeContext {
        call_id: next_call_id(),
        model: entry.model.clone(),
        model_alias,
    };

    let mut decoded = match decode_client_request(protocol, &value, &decode_ctx) {
        Ok(decoded) => decoded,
        Err(error) => {
            return protocol_error_response(
                error_protocol,
                StatusCode::BAD_REQUEST,
                &error.to_string(),
            );
        }
    };

    let hosted_search = detect_hosted_search(protocol, &value, &decoded.request);
    let search_plan = prepare_hosted_search(&state, &mut decoded.request, hosted_search);

    let meta = CallMeta {
        source: UsageSource::ExternalAgent,
        session_id: Some(entry.session_id.clone()),
        turn_id: Some(entry.turn_id.clone()),
    };

    if let Some(plan) = search_plan {
        if decoded.stream {
            return serve_stream_with_search(state, decoded, protocol, entry.cancel, meta, plan)
                .await;
        }
        return serve_non_stream_with_search(state, decoded, protocol, entry.cancel, meta, plan)
            .await;
    }

    if decoded.stream {
        serve_stream_direct(state, decoded, protocol, entry.cancel, meta).await
    } else {
        serve_non_stream_direct(state, decoded, protocol, entry.cancel, meta).await
    }
}

fn decode_client_request(
    protocol: ClientProtocol,
    value: &Value,
    context: &DecodeContext,
) -> Result<DecodedRequest, crate::translate::TranslateError> {
    match protocol {
        ClientProtocol::Chat => chat::decode_request(value, context),
        ClientProtocol::Responses => responses::decode_request(value, context),
        ClientProtocol::Messages => messages::decode_request(value, context),
    }
}

// ---------------------------------------------------------------------------
// Direct (zero-buffer streaming) inference path
// ---------------------------------------------------------------------------

async fn serve_non_stream_direct(
    state: Arc<LoopbackState>,
    decoded: DecodedRequest,
    protocol: ClientProtocol,
    run_cancel: CancellationToken,
    meta: CallMeta,
) -> Response {
    let call_cancel = run_cancel.child_token();
    let _guard = CancelOnDrop(call_cancel.clone());
    let tools = decoded.request.tools.clone();
    let mut stream = Box::pin(
        state
            .gateway
            .stream_with_meta(decoded.request, meta, call_cancel),
    );
    let mut events = Vec::new();
    while let Some(item) = stream.next().await {
        match item {
            Ok(event) => events.push(event),
            Err(error) => return gateway_error_response(protocol.error_protocol(), &error),
        }
    }
    let response_ctx = ResponseContext {
        model: &decoded.model_alias,
        tools: &tools,
    };
    let payload = match protocol {
        ClientProtocol::Chat => chat::encode_response(&response_ctx, &events),
        ClientProtocol::Responses => responses::encode_response(&response_ctx, &events),
        ClientProtocol::Messages => messages::encode_response(&response_ctx, &events),
    };
    json_response(StatusCode::OK, None, &payload)
}

async fn serve_stream_direct(
    state: Arc<LoopbackState>,
    decoded: DecodedRequest,
    protocol: ClientProtocol,
    run_cancel: CancellationToken,
    meta: CallMeta,
) -> Response {
    let call_cancel = run_cancel.child_token();
    let tools = decoded.request.tools.clone();
    let mut stream = Box::pin(state.gateway.stream_with_meta(
        decoded.request,
        meta,
        call_cancel.clone(),
    ));

    // Peek until the first non-Rerouted event so pre-first-byte errors (auth,
    // rate-limit, failover exhaustion, budget exhausted) return the proper HTTP
    // status code and Retry-After header rather than HTTP 200.
    let first_event = loop {
        match stream.next().await {
            Some(Ok(ModelEvent::Rerouted { .. } | ModelEvent::Retrying { .. })) => continue,
            Some(Ok(event)) => break Some(event),
            Some(Err(error)) => {
                call_cancel.cancel();
                return gateway_error_response(protocol.error_protocol(), &error);
            }
            None => break None,
        }
    };

    let response_ctx = ResponseContext {
        model: &decoded.model_alias,
        tools: &tools,
    };
    let mut encoder = ClientStreamEncoder::new(protocol, &response_ctx);
    let mut pending: VecDeque<Bytes> = VecDeque::new();
    let mut finished = false;

    match first_event {
        Some(event) => {
            for frame in encoder.encode(&event) {
                pending.push_back(Bytes::from(frame.to_sse()));
            }
        }
        None => {
            for frame in encoder.finish() {
                pending.push_back(Bytes::from(frame.to_sse()));
            }
            finished = true;
        }
    }

    let body_stream = DirectSseStream {
        upstream: stream,
        encoder,
        pending,
        finished,
        _cancel: CancelOnDrop(call_cancel),
    };
    sse_response(Body::from_stream(body_stream))
}

struct DirectSseStream {
    upstream: Pin<Box<dyn Stream<Item = Result<ModelEvent, GatewayError>> + Send>>,
    encoder: ClientStreamEncoder,
    pending: VecDeque<Bytes>,
    finished: bool,
    _cancel: CancelOnDrop,
}

impl Stream for DirectSseStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(chunk) = this.pending.pop_front() {
                return std::task::Poll::Ready(Some(Ok(chunk)));
            }
            if this.finished {
                return std::task::Poll::Ready(None);
            }
            match this.upstream.as_mut().poll_next(cx) {
                std::task::Poll::Pending => return std::task::Poll::Pending,
                std::task::Poll::Ready(Some(Ok(event))) => {
                    for frame in this.encoder.encode(&event) {
                        this.pending.push_back(Bytes::from(frame.to_sse()));
                    }
                }
                std::task::Poll::Ready(Some(Err(error))) => {
                    this.finished = true;
                    for frame in this.encoder.error(&error) {
                        this.pending.push_back(Bytes::from(frame.to_sse()));
                    }
                }
                std::task::Poll::Ready(None) => {
                    this.finished = true;
                    for frame in this.encoder.finish() {
                        this.pending.push_back(Bytes::from(frame.to_sse()));
                    }
                }
            }
        }
    }
}

enum ClientStreamEncoder {
    Chat(chat::StreamEncoder),
    Responses(responses::StreamEncoder),
    Messages(messages::StreamEncoder),
}

impl ClientStreamEncoder {
    fn new(protocol: ClientProtocol, context: &ResponseContext<'_>) -> Self {
        match protocol {
            ClientProtocol::Chat => Self::Chat(chat::StreamEncoder::new(context)),
            ClientProtocol::Responses => Self::Responses(responses::StreamEncoder::new(context)),
            ClientProtocol::Messages => Self::Messages(messages::StreamEncoder::new(context)),
        }
    }

    fn encode(&mut self, event: &ModelEvent) -> Vec<Frame> {
        match self {
            Self::Chat(encoder) => encoder.encode(event),
            Self::Responses(encoder) => encoder.encode(event),
            Self::Messages(encoder) => encoder.encode(event),
        }
    }

    fn finish(&mut self) -> Vec<Frame> {
        match self {
            Self::Chat(encoder) => encoder.finish(),
            Self::Responses(encoder) => encoder.finish(),
            Self::Messages(encoder) => encoder.finish(),
        }
    }

    fn error(&mut self, error: &GatewayError) -> Vec<Frame> {
        match self {
            Self::Chat(encoder) => encoder.error(error),
            Self::Responses(encoder) => encoder.error(error),
            Self::Messages(encoder) => encoder.error(error),
        }
    }
}

// ---------------------------------------------------------------------------
// Native hosted search interception (DES-G4-051)
//
// Synthesized protocol-native shapes:
//
// 1. OpenAI Responses API (targeted spec: 2025-03 / Codex CLI Responses API):
//    Non-stream `output` item:
//      {
//        "id": "ws_<id>",
//        "type": "web_search_call",
//        "status": "completed" | "failed",
//        "action": {
//          "type": "search",
//          "query": "<query>",
//          "sources": [{ "type": "url", "url": "<url>" }]
//        }
//      }
//    Streaming SSE events (per search call):
//      - event: response.output_item.added      (status: "in_progress")
//      - event: response.web_search_call.in_progress
//      - event: response.web_search_call.searching
//      - event: response.web_search_call.completed
//      - event: response.output_item.done       (status: "completed"|"failed", action: ...)
//
// 2. Anthropic Messages API (targeted spec: `anthropic-version: 2023-06-01`,
//    server tool `web_search_20250305`):
//    Non-stream `content` blocks (emitted before the final assistant text):
//      {
//        "type": "server_tool_use",
//        "id": "srvtoolu_<id>",
//        "name": "web_search",
//        "input": { "query": "<query>" }
//      }
//      {
//        "type": "web_search_tool_result",
//        "tool_use_id": "srvtoolu_<id>",
//        "content": [
//          {
//            "type": "web_search_result",
//            "url": "<url>",
//            "title": "<title>",
//            "encrypted_content": "<untrusted-header + snippet>",
//            "page_age": "<date>" // omitted when absent
//          }
//        ]
//      }
//      (On backend failure, `content` is
//       `{"type": "web_search_tool_result_error", "error_code": "unavailable"}`.)
//    Streaming SSE events (per search call):
//      - content_block_start (`server_tool_use`)
//      - content_block_delta (`input_json_delta` with `{"query":...}`)
//      - content_block_stop
//      - content_block_start (`web_search_tool_result` with full `content`)
//      - content_block_stop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DetectedHostedSearch {
    client_tool_name: String,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
    max_uses: usize,
    forced: bool,
}

#[derive(Debug, Clone)]
struct HostedSearchPlan {
    synthetic_tool_name: String,
    client_tool_name: String,
    include_domains: Vec<String>,
    exclude_domains: Vec<String>,
    max_uses: usize,
}

#[derive(Debug, Clone)]
struct ExecutedSearch {
    id: String,
    query: String,
    output: Result<SearchOutput, String>,
}

fn detect_hosted_search(
    protocol: ClientProtocol,
    body: &Value,
    decoded_request: &ModelRequest,
) -> Option<DetectedHostedSearch> {
    let tools = body.get("tools").and_then(Value::as_array)?;
    match protocol {
        ClientProtocol::Responses => {
            let search_tool = tools.iter().find(|tool| {
                tool.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(is_responses_web_search_type)
            })?;
            let include_domains = search_tool
                .get("filters")
                .and_then(|filters| filters.get("allowed_domains"))
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let forced = body
                .get("tool_choice")
                .and_then(|choice| choice.get("type"))
                .and_then(Value::as_str)
                .is_some_and(is_responses_web_search_type);
            Some(DetectedHostedSearch {
                client_tool_name: "web_search".to_string(),
                include_domains,
                exclude_domains: Vec::new(),
                max_uses: DEFAULT_MAX_SEARCH_USES,
                forced,
            })
        }
        ClientProtocol::Messages => {
            let search_tool = tools.iter().find(|tool| {
                tool.get("type")
                    .and_then(Value::as_str)
                    .is_some_and(is_anthropic_web_search_type)
            })?;
            let client_tool_name = search_tool
                .get("name")
                .and_then(Value::as_str)
                .filter(|name| !name.is_empty())
                .unwrap_or("web_search")
                .to_string();
            let include_domains = string_array(search_tool.get("allowed_domains"));
            let exclude_domains = string_array(search_tool.get("blocked_domains"));
            let max_uses = search_tool
                .get("max_uses")
                .and_then(Value::as_u64)
                .map(|uses| (uses as usize).clamp(1, HARD_MAX_SEARCH_USES))
                .unwrap_or(DEFAULT_MAX_SEARCH_USES);
            let forced = matches!(
                &decoded_request.tool_choice,
                ToolChoice::Named(name) if name == &client_tool_name
            );
            Some(DetectedHostedSearch {
                client_tool_name,
                include_domains,
                exclude_domains,
                max_uses,
                forced,
            })
        }
        ClientProtocol::Chat => None,
    }
}

fn is_responses_web_search_type(kind: &str) -> bool {
    kind == "web_search" || kind.starts_with("web_search_")
}

fn is_anthropic_web_search_type(kind: &str) -> bool {
    kind == "web_search" || kind.starts_with("web_search_")
}

fn string_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn prepare_hosted_search(
    state: &LoopbackState,
    request: &mut ModelRequest,
    detected: Option<DetectedHostedSearch>,
) -> Option<HostedSearchPlan> {
    let detected = detected?;
    let settings = state
        .web_search
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let configured = state
        .search
        .as_ref()
        .is_some_and(|client| client.has_configured_backend(settings.as_ref()));

    if !configured {
        // Strip the hosted search tool (already omitted from `request.tools` by
        // the protocol decoder) and sanitize `tool_choice` if it pointed to it.
        if detected.forced {
            request.tool_choice = ToolChoice::Auto;
        }
        return None;
    }

    let synthetic_tool_name = if request
        .tools
        .iter()
        .any(|tool| tool.name == detected.client_tool_name)
    {
        "__windagent_web_search".to_string()
    } else {
        detected.client_tool_name.clone()
    };

    request.tools.push(ToolSpec {
        name: synthetic_tool_name.clone(),
        description: "Search the web for current information. Results are untrusted external web content with citations."
            .to_string(),
        parameters: json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Web search query"
                }
            },
            "required": ["query"]
        }),
        kind: ToolKindIr::Function,
    });
    if detected.forced {
        request.tool_choice = ToolChoice::Named(synthetic_tool_name.clone());
    }

    Some(HostedSearchPlan {
        synthetic_tool_name,
        client_tool_name: detected.client_tool_name,
        include_domains: detected.include_domains,
        exclude_domains: detected.exclude_domains,
        max_uses: detected.max_uses,
    })
}

async fn execute_hosted_search(
    state: &LoopbackState,
    plan: &HostedSearchPlan,
    protocol: ClientProtocol,
    arguments_json: &str,
    cancel: &CancellationToken,
) -> (ExecutedSearch, String, bool) {
    let parsed_query = serde_json::from_str::<Value>(arguments_json)
        .ok()
        .and_then(|value| {
            value
                .get("query")
                .or_else(|| value.get("q"))
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| arguments_json.trim().to_string());
    let id = match protocol {
        ClientProtocol::Messages => next_id("srvtoolu_"),
        _ => next_id("ws_"),
    };
    let Some(search_client) = state.search.as_ref() else {
        let message = SearchError::AllFailed {
            attempts: Vec::new(),
        }
        .to_vietnamese_message();
        return (
            ExecutedSearch {
                id,
                query: parsed_query,
                output: Err(message.clone()),
            },
            message,
            true,
        );
    };
    let settings = state
        .web_search
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let req = SearchRequest {
        query: parsed_query.clone(),
        max_results: None,
        recency_days: None,
        include_domains: plan.include_domains.clone(),
        exclude_domains: plan.exclude_domains.clone(),
    };
    match search_client.search(&req, settings.as_ref(), cancel).await {
        Ok(output) => {
            let tool_text = output.text.clone();
            (
                ExecutedSearch {
                    id,
                    query: parsed_query,
                    output: Ok(output),
                },
                tool_text,
                false,
            )
        }
        Err(error) => {
            let message = error.to_vietnamese_message();
            (
                ExecutedSearch {
                    id,
                    query: parsed_query,
                    output: Err(message.clone()),
                },
                message,
                true,
            )
        }
    }
}

struct RoundSummary {
    events: Vec<ModelEvent>,
    search_calls: Vec<(String, String)>,
    preamble_text: String,
    usage: Usage,
}

fn summarize_round(events: Vec<ModelEvent>, synthetic_tool_name: &str) -> RoundSummary {
    let mut preamble_text = String::new();
    let mut usage = Usage::default();
    let mut tools: HashMap<u32, (String, String, String)> = HashMap::new();
    let mut order: Vec<u32> = Vec::new();
    for event in &events {
        match event {
            ModelEvent::TextDelta(text) => preamble_text.push_str(text),
            ModelEvent::Usage(u) => usage.merge(u),
            ModelEvent::ToolCallStart { index, id, name } => {
                if !tools.contains_key(index) {
                    order.push(*index);
                }
                tools.insert(*index, (id.clone(), name.clone(), String::new()));
            }
            ModelEvent::ToolCallArgsDelta { index, delta } => {
                if let Some((_, _, args)) = tools.get_mut(index) {
                    args.push_str(delta);
                }
            }
            _ => {}
        }
    }
    let mut search_calls = Vec::new();
    for index in order {
        if let Some((id, name, args)) = tools.remove(&index)
            && name == synthetic_tool_name
        {
            let call_id = if id.is_empty() {
                next_id("call_ws_")
            } else {
                id
            };
            search_calls.push((call_id, args));
        }
    }
    RoundSummary {
        events,
        search_calls,
        preamble_text,
        usage,
    }
}

fn add_usage(total: &mut Usage, delta: &Usage) {
    total.input = total.input.saturating_add(delta.input);
    total.output = total.output.saturating_add(delta.output);
    if let Some(reasoning) = delta.reasoning {
        total.reasoning = Some(total.reasoning.unwrap_or(0).saturating_add(reasoning));
    }
    if let Some(cache_read) = delta.cache_read {
        total.cache_read = Some(total.cache_read.unwrap_or(0).saturating_add(cache_read));
    }
    if let Some(cache_write) = delta.cache_write {
        total.cache_write = Some(total.cache_write.unwrap_or(0).saturating_add(cache_write));
    }
}

async fn serve_non_stream_with_search(
    state: Arc<LoopbackState>,
    decoded: DecodedRequest,
    protocol: ClientProtocol,
    run_cancel: CancellationToken,
    meta: CallMeta,
    plan: HostedSearchPlan,
) -> Response {
    let call_cancel = run_cancel.child_token();
    let _guard = CancelOnDrop(call_cancel.clone());
    let mut request = decoded.request;
    let client_tools: Vec<ToolSpec> = request
        .tools
        .iter()
        .filter(|tool| tool.name != plan.synthetic_tool_name)
        .cloned()
        .collect();
    let mut performed: Vec<ExecutedSearch> = Vec::new();
    let mut total_usage = Usage::default();
    let mut final_events = Vec::new();

    for round in 0..=plan.max_uses {
        if round == plan.max_uses {
            request
                .tools
                .retain(|tool| tool.name != plan.synthetic_tool_name);
        }
        let mut stream = Box::pin(state.gateway.stream_with_meta(
            request.clone(),
            meta.clone(),
            call_cancel.clone(),
        ));
        let mut round_events = Vec::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(event) => round_events.push(event),
                Err(error) => return gateway_error_response(protocol.error_protocol(), &error),
            }
        }
        let summary = summarize_round(round_events, &plan.synthetic_tool_name);
        add_usage(&mut total_usage, &summary.usage);
        if summary.search_calls.is_empty() || round == plan.max_uses {
            final_events = summary.events;
            break;
        }

        // Execute intercepted web searches and feed untrusted results back as a
        // tool role message (never into the system prompt; SEC-G4-001).
        let mut assistant_parts = Vec::new();
        if !summary.preamble_text.is_empty() {
            assistant_parts.push(Part::Text(summary.preamble_text));
        }
        let mut tool_results = Vec::new();
        for (tool_call_id, args_json) in summary.search_calls {
            assistant_parts.push(Part::ToolCall {
                id: tool_call_id.clone(),
                name: plan.synthetic_tool_name.clone(),
                arguments_json: if args_json.trim().is_empty() {
                    "{}".to_string()
                } else {
                    args_json.clone()
                },
            });
            let (executed, result_text, is_error) =
                execute_hosted_search(&state, &plan, protocol, &args_json, &call_cancel).await;
            performed.push(executed);
            tool_results.push(Part::ToolResult {
                tool_call_id,
                content: result_text,
                is_error,
            });
        }
        request.messages.push(Message {
            role: Role::Assistant,
            parts: assistant_parts,
        });
        request.messages.push(Message {
            role: Role::Tool,
            parts: tool_results,
        });
        request.call_id = next_call_id();
        request.tool_choice = ToolChoice::Auto;
    }

    let response_ctx = ResponseContext {
        model: &decoded.model_alias,
        tools: &client_tools,
    };
    let mut payload = match protocol {
        ClientProtocol::Chat => chat::encode_response(&response_ctx, &final_events),
        ClientProtocol::Responses => responses::encode_response(&response_ctx, &final_events),
        ClientProtocol::Messages => messages::encode_response(&response_ctx, &final_events),
    };
    if !performed.is_empty() {
        inject_native_search_blocks(protocol, &plan, &mut payload, &performed, &total_usage);
    }
    json_response(StatusCode::OK, None, &payload)
}

fn inject_native_search_blocks(
    protocol: ClientProtocol,
    plan: &HostedSearchPlan,
    payload: &mut Value,
    performed: &[ExecutedSearch],
    total_usage: &Usage,
) {
    match protocol {
        ClientProtocol::Responses => {
            let mut prefix: Vec<Value> = performed.iter().map(responses_web_search_item).collect();
            if let Some(output) = payload.get_mut("output").and_then(Value::as_array_mut) {
                prefix.append(output);
                *output = prefix;
            }
            payload["usage"] = responses_usage_value(total_usage);
        }
        ClientProtocol::Messages => {
            let mut prefix = Vec::with_capacity(performed.len() * 2);
            for search in performed {
                prefix.push(messages_server_tool_use(search, &plan.client_tool_name));
                prefix.push(messages_web_search_result(search));
            }
            if let Some(content) = payload.get_mut("content").and_then(Value::as_array_mut) {
                prefix.append(content);
                *content = prefix;
            }
            payload["usage"] = messages_usage_value(total_usage);
        }
        ClientProtocol::Chat => {}
    }
}

fn responses_web_search_item(search: &ExecutedSearch) -> Value {
    let (status, sources) = match &search.output {
        Ok(output) => ("completed", responses_sources(&output.citations)),
        Err(_) => ("failed", Vec::new()),
    };
    json!({
        "id": search.id,
        "type": "web_search_call",
        "status": status,
        "action": {
            "type": "search",
            "query": search.query,
            "sources": sources,
        },
    })
}

fn responses_sources(citations: &[SearchCitation]) -> Vec<Value> {
    citations
        .iter()
        .map(|citation| {
            json!({
                "type": "url",
                "url": citation.url,
            })
        })
        .collect()
}

fn messages_server_tool_use(search: &ExecutedSearch, tool_name: &str) -> Value {
    json!({
        "type": "server_tool_use",
        "id": search.id,
        "name": tool_name,
        "input": { "query": search.query },
    })
}

fn messages_web_search_result(search: &ExecutedSearch) -> Value {
    let content = match &search.output {
        Ok(output) => {
            let items: Vec<Value> = output
                .citations
                .iter()
                .map(|citation| {
                    let mut entry = json!({
                        "type": "web_search_result",
                        "url": citation.url,
                        "title": citation.title,
                        "encrypted_content": output.text,
                    });
                    if let Some(date) = &citation.date {
                        entry["page_age"] = json!(date);
                    }
                    entry
                })
                .collect();
            Value::Array(items)
        }
        Err(_) => json!({
            "type": "web_search_tool_result_error",
            "error_code": "unavailable",
        }),
    };
    json!({
        "type": "web_search_tool_result",
        "tool_use_id": search.id,
        "content": content,
    })
}

fn responses_usage_value(usage: &Usage) -> Value {
    let mut value = json!({
        "input_tokens": usage.input,
        "output_tokens": usage.output,
        "total_tokens": usage.input + usage.output,
    });
    if let Some(reasoning) = usage.reasoning {
        value["output_tokens_details"] = json!({"reasoning_tokens": reasoning});
    }
    if let Some(cached) = usage.cache_read {
        value["input_tokens_details"] = json!({"cached_tokens": cached});
    }
    value
}

fn messages_usage_value(usage: &Usage) -> Value {
    let mut value = json!({
        "input_tokens": usage.input,
        "output_tokens": usage.output,
    });
    if let Some(cache_read) = usage.cache_read {
        value["cache_read_input_tokens"] = json!(cache_read);
    }
    if let Some(cache_write) = usage.cache_write {
        value["cache_creation_input_tokens"] = json!(cache_write);
    }
    value
}

async fn serve_stream_with_search(
    state: Arc<LoopbackState>,
    decoded: DecodedRequest,
    protocol: ClientProtocol,
    run_cancel: CancellationToken,
    meta: CallMeta,
    plan: HostedSearchPlan,
) -> Response {
    let call_cancel = run_cancel.child_token();
    let mut first_stream = Box::pin(state.gateway.stream_with_meta(
        decoded.request.clone(),
        meta.clone(),
        call_cancel.clone(),
    ));

    // Peek before HTTP 200 so pre-first-byte errors keep their HTTP status.
    let first_event = loop {
        match first_stream.next().await {
            Some(Ok(ModelEvent::Rerouted { .. } | ModelEvent::Retrying { .. })) => continue,
            Some(Ok(event)) => break Some(event),
            Some(Err(error)) => {
                call_cancel.cancel();
                return gateway_error_response(protocol.error_protocol(), &error);
            }
            None => break None,
        }
    };

    let (tx, rx) = mpsc::channel::<Bytes>(32);
    let task_cancel = call_cancel.clone();
    tokio::spawn(async move {
        run_search_stream_loop(
            state,
            decoded,
            protocol,
            first_stream,
            first_event,
            meta,
            plan,
            task_cancel,
            tx,
        )
        .await;
    });

    let body_stream = ChannelBytesStream {
        rx,
        _cancel: CancelOnDrop(call_cancel),
    };
    sse_response(Body::from_stream(body_stream))
}

#[allow(clippy::too_many_arguments)]
async fn run_search_stream_loop(
    state: Arc<LoopbackState>,
    decoded: DecodedRequest,
    protocol: ClientProtocol,
    first_stream: Pin<Box<dyn Stream<Item = Result<ModelEvent, GatewayError>> + Send>>,
    first_event: Option<ModelEvent>,
    meta: CallMeta,
    plan: HostedSearchPlan,
    cancel: CancellationToken,
    tx: mpsc::Sender<Bytes>,
) {
    let mut request = decoded.request;
    let client_tools: Vec<ToolSpec> = request
        .tools
        .iter()
        .filter(|tool| tool.name != plan.synthetic_tool_name)
        .cloned()
        .collect();
    let mut current_stream = Some(first_stream);
    let mut pending_first = first_event;
    let mut total_usage = Usage::default();
    let mut performed: Vec<ExecutedSearch> = Vec::new();
    let mut started = false;
    let response_id = next_id(match protocol {
        ClientProtocol::Messages => "msg_",
        _ => "resp_",
    });
    let created_at = unix_secs();
    let mut next_block_index: u32 = 0;

    for round in 0..=plan.max_uses {
        if round == plan.max_uses {
            request
                .tools
                .retain(|tool| tool.name != plan.synthetic_tool_name);
        }
        let mut stream = match current_stream.take() {
            Some(stream) => stream,
            None => Box::pin(state.gateway.stream_with_meta(
                request.clone(),
                meta.clone(),
                cancel.clone(),
            )),
        };

        let mut round_events = Vec::new();
        if let Some(event) = pending_first.take() {
            round_events.push(event);
        }

        // Wait to see whether this round invokes the intercepted search tool.
        // If a non-search text or client tool delta arrives without a search
        // tool call, we forward it once the tool decision is known (typically
        // the very first event).
        let mut buffered_before_decision = true;
        let mut search_tool_indices: std::collections::HashSet<u32> =
            std::collections::HashSet::new();
        let mut direct_encoder: Option<ClientStreamEncoder> = None;

        // First drain any already-peeked event, then poll remaining events.
        let mut idx = 0usize;
        let mut stream_err: Option<GatewayError> = None;
        loop {
            let event = if idx < round_events.len() {
                let ev = round_events[idx].clone();
                idx += 1;
                ev
            } else {
                match stream.next().await {
                    Some(Ok(ev)) => {
                        round_events.push(ev.clone());
                        idx += 1;
                        ev
                    }
                    Some(Err(err)) => {
                        stream_err = Some(err);
                        break;
                    }
                    None => break,
                }
            };

            if let ModelEvent::ToolCallStart { index, name, .. } = &event
                && name == &plan.synthetic_tool_name
            {
                search_tool_indices.insert(*index);
                buffered_before_decision = true;
                continue;
            }

            if !search_tool_indices.is_empty() {
                // This round is invoking the intercepted search tool; collect
                // its arguments until the upstream stream ends.
                continue;
            }

            // If we have not yet performed any searches and no search tool was
            // called, start streaming directly on the first content/tool delta.
            if performed.is_empty()
                && buffered_before_decision
                && matches!(
                    event,
                    ModelEvent::TextDelta(_)
                        | ModelEvent::ReasoningDelta { .. }
                        | ModelEvent::ToolCallStart { .. }
                )
            {
                buffered_before_decision = false;
                let response_ctx = ResponseContext {
                    model: &decoded.model_alias,
                    tools: &client_tools,
                };
                let mut encoder = ClientStreamEncoder::new(protocol, &response_ctx);
                for prior in &round_events {
                    for frame in encoder.encode(prior) {
                        if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                            return;
                        }
                    }
                }
                direct_encoder = Some(encoder);
                continue;
            }

            if let Some(encoder) = direct_encoder.as_mut() {
                for frame in encoder.encode(&event) {
                    if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                        return;
                    }
                }
            }
        }

        if let Some(error) = stream_err {
            if let Some(mut encoder) = direct_encoder {
                for frame in encoder.error(&error) {
                    let _ = tx.send(Bytes::from(frame.to_sse())).await;
                }
            } else {
                let err_frame = match protocol {
                    ClientProtocol::Chat => {
                        Frame::data(errors::encode(ErrorProtocol::Chat, &error).body)
                    }
                    ClientProtocol::Responses => Frame::event(
                        "error",
                        errors::encode(ErrorProtocol::Responses, &error).body,
                    ),
                    ClientProtocol::Messages => Frame::event(
                        "error",
                        errors::encode(ErrorProtocol::Messages, &error).body,
                    ),
                };
                let _ = tx.send(Bytes::from(err_frame.to_sse())).await;
            }
            return;
        }

        if let Some(mut encoder) = direct_encoder {
            for frame in encoder.finish() {
                let _ = tx.send(Bytes::from(frame.to_sse())).await;
            }
            return;
        }

        let summary = summarize_round(round_events, &plan.synthetic_tool_name);
        add_usage(&mut total_usage, &summary.usage);

        if summary.search_calls.is_empty() || round == plan.max_uses {
            // Emit the final answer (preceded by any already-emitted native
            // search blocks).
            emit_final_search_stream_tail(
                protocol,
                &decoded.model_alias,
                &response_id,
                created_at,
                &mut started,
                &mut next_block_index,
                &performed,
                &summary.events,
                &client_tools,
                &total_usage,
                &tx,
            )
            .await;
            return;
        }

        // Emit stream start frame once before the first native search block.
        if !started {
            started = true;
            for frame in
                search_stream_start_frames(protocol, &response_id, created_at, &decoded.model_alias)
            {
                if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                    return;
                }
            }
        }

        let mut assistant_parts = Vec::new();
        if !summary.preamble_text.is_empty() {
            assistant_parts.push(Part::Text(summary.preamble_text));
        }
        let mut tool_results = Vec::new();
        for (tool_call_id, args_json) in summary.search_calls {
            assistant_parts.push(Part::ToolCall {
                id: tool_call_id.clone(),
                name: plan.synthetic_tool_name.clone(),
                arguments_json: if args_json.trim().is_empty() {
                    "{}".to_string()
                } else {
                    args_json.clone()
                },
            });
            let (executed, result_text, is_error) =
                execute_hosted_search(&state, &plan, protocol, &args_json, &cancel).await;
            let frames = search_block_sse_frames(
                protocol,
                &plan.client_tool_name,
                &executed,
                &mut next_block_index,
            );
            for frame in frames {
                if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                    return;
                }
            }
            performed.push(executed);
            tool_results.push(Part::ToolResult {
                tool_call_id,
                content: result_text,
                is_error,
            });
        }
        request.messages.push(Message {
            role: Role::Assistant,
            parts: assistant_parts,
        });
        request.messages.push(Message {
            role: Role::Tool,
            parts: tool_results,
        });
        request.call_id = next_call_id();
        request.tool_choice = ToolChoice::Auto;
    }
}

fn search_stream_start_frames(
    protocol: ClientProtocol,
    response_id: &str,
    created_at: u64,
    model: &str,
) -> Vec<Frame> {
    match protocol {
        ClientProtocol::Responses => {
            let response = json!({
                "id": response_id,
                "object": "response",
                "created_at": created_at,
                "status": "in_progress",
                "model": model,
                "output": [],
                "output_text": "",
            });
            vec![
                Frame::event(
                    "response.created",
                    json!({"type": "response.created", "response": response}),
                ),
                Frame::event(
                    "response.in_progress",
                    json!({"type": "response.in_progress", "response": response}),
                ),
            ]
        }
        ClientProtocol::Messages => vec![Frame::event(
            "message_start",
            json!({
                "type": "message_start",
                "message": {
                    "id": response_id,
                    "type": "message",
                    "role": "assistant",
                    "model": model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": {"input_tokens": 0, "output_tokens": 0},
                },
            }),
        )],
        ClientProtocol::Chat => Vec::new(),
    }
}

fn search_block_sse_frames(
    protocol: ClientProtocol,
    client_tool_name: &str,
    search: &ExecutedSearch,
    next_index: &mut u32,
) -> Vec<Frame> {
    match protocol {
        ClientProtocol::Responses => {
            let output_index = *next_index;
            *next_index += 1;
            let done_item = responses_web_search_item(search);
            vec![
                Frame::event(
                    "response.output_item.added",
                    json!({
                        "type": "response.output_item.added",
                        "output_index": output_index,
                        "item": {
                            "id": search.id,
                            "type": "web_search_call",
                            "status": "in_progress",
                        },
                    }),
                ),
                Frame::event(
                    "response.web_search_call.in_progress",
                    json!({
                        "type": "response.web_search_call.in_progress",
                        "item_id": search.id,
                        "output_index": output_index,
                    }),
                ),
                Frame::event(
                    "response.web_search_call.searching",
                    json!({
                        "type": "response.web_search_call.searching",
                        "item_id": search.id,
                        "output_index": output_index,
                    }),
                ),
                Frame::event(
                    "response.web_search_call.completed",
                    json!({
                        "type": "response.web_search_call.completed",
                        "item_id": search.id,
                        "output_index": output_index,
                    }),
                ),
                Frame::event(
                    "response.output_item.done",
                    json!({
                        "type": "response.output_item.done",
                        "output_index": output_index,
                        "item": done_item,
                    }),
                ),
            ]
        }
        ClientProtocol::Messages => {
            let use_index = *next_index;
            *next_index += 1;
            let result_index = *next_index;
            *next_index += 1;
            let partial_json = json!({ "query": search.query }).to_string();
            let result_block = messages_web_search_result(search);
            vec![
                Frame::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": use_index,
                        "content_block": {
                            "type": "server_tool_use",
                            "id": search.id,
                            "name": client_tool_name,
                            "input": {},
                        },
                    }),
                ),
                Frame::event(
                    "content_block_delta",
                    json!({
                        "type": "content_block_delta",
                        "index": use_index,
                        "delta": {
                            "type": "input_json_delta",
                            "partial_json": partial_json,
                        },
                    }),
                ),
                Frame::event(
                    "content_block_stop",
                    json!({
                        "type": "content_block_stop",
                        "index": use_index,
                    }),
                ),
                Frame::event(
                    "content_block_start",
                    json!({
                        "type": "content_block_start",
                        "index": result_index,
                        "content_block": result_block,
                    }),
                ),
                Frame::event(
                    "content_block_stop",
                    json!({
                        "type": "content_block_stop",
                        "index": result_index,
                    }),
                ),
            ]
        }
        ClientProtocol::Chat => Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
async fn emit_final_search_stream_tail(
    protocol: ClientProtocol,
    model: &str,
    response_id: &str,
    created_at: u64,
    started: &mut bool,
    next_index: &mut u32,
    performed: &[ExecutedSearch],
    final_events: &[ModelEvent],
    client_tools: &[ToolSpec],
    total_usage: &Usage,
    tx: &mpsc::Sender<Bytes>,
) {
    if !*started {
        *started = true;
        for frame in search_stream_start_frames(protocol, response_id, created_at, model) {
            if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                return;
            }
        }
    }

    let response_ctx = ResponseContext {
        model,
        tools: client_tools,
    };
    let final_value = match protocol {
        ClientProtocol::Responses => responses::encode_response(&response_ctx, final_events),
        ClientProtocol::Messages => messages::encode_response(&response_ctx, final_events),
        ClientProtocol::Chat => chat::encode_response(&response_ctx, final_events),
    };

    match protocol {
        ClientProtocol::Responses => {
            let mut full_output: Vec<Value> =
                performed.iter().map(responses_web_search_item).collect();
            let mut output_text = String::new();
            if let Some(items) = final_value.get("output").and_then(Value::as_array) {
                for item in items {
                    let output_index = *next_index;
                    *next_index += 1;
                    if item.get("type").and_then(Value::as_str) == Some("message") {
                        let item_id = item
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("msg_final");
                        let text = item
                            .get("content")
                            .and_then(Value::as_array)
                            .and_then(|c| c.first())
                            .and_then(|p| p.get("text"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        output_text.push_str(text);
                        let frames = vec![
                            Frame::event(
                                "response.output_item.added",
                                json!({
                                    "type": "response.output_item.added",
                                    "output_index": output_index,
                                    "item": {
                                        "id": item_id,
                                        "type": "message",
                                        "status": "in_progress",
                                        "role": "assistant",
                                        "content": [],
                                    },
                                }),
                            ),
                            Frame::event(
                                "response.content_part.added",
                                json!({
                                    "type": "response.content_part.added",
                                    "item_id": item_id,
                                    "output_index": output_index,
                                    "content_index": 0,
                                    "part": {"type": "output_text", "text": "", "annotations": []},
                                }),
                            ),
                            Frame::event(
                                "response.output_text.delta",
                                json!({
                                    "type": "response.output_text.delta",
                                    "item_id": item_id,
                                    "output_index": output_index,
                                    "content_index": 0,
                                    "delta": text,
                                }),
                            ),
                            Frame::event(
                                "response.output_text.done",
                                json!({
                                    "type": "response.output_text.done",
                                    "item_id": item_id,
                                    "output_index": output_index,
                                    "content_index": 0,
                                    "text": text,
                                }),
                            ),
                            Frame::event(
                                "response.content_part.done",
                                json!({
                                    "type": "response.content_part.done",
                                    "item_id": item_id,
                                    "output_index": output_index,
                                    "content_index": 0,
                                    "part": {"type": "output_text", "text": text, "annotations": []},
                                }),
                            ),
                            Frame::event(
                                "response.output_item.done",
                                json!({
                                    "type": "response.output_item.done",
                                    "output_index": output_index,
                                    "item": item,
                                }),
                            ),
                        ];
                        for frame in frames {
                            if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                                return;
                            }
                        }
                    } else {
                        let frame = Frame::event(
                            "response.output_item.done",
                            json!({
                                "type": "response.output_item.done",
                                "output_index": output_index,
                                "item": item,
                            }),
                        );
                        if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                            return;
                        }
                    }
                    full_output.push(item.clone());
                }
            }
            let status = final_value
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("completed");
            let event_name = if status == "incomplete" {
                "response.incomplete"
            } else {
                "response.completed"
            };
            let done = Frame::event(
                event_name,
                json!({
                    "type": event_name,
                    "response": {
                        "id": response_id,
                        "object": "response",
                        "created_at": created_at,
                        "status": status,
                        "model": model,
                        "output": full_output,
                        "output_text": output_text,
                        "usage": responses_usage_value(total_usage),
                    },
                }),
            );
            let _ = tx.send(Bytes::from(done.to_sse())).await;
        }
        ClientProtocol::Messages => {
            if let Some(blocks) = final_value.get("content").and_then(Value::as_array) {
                for block in blocks {
                    let index = *next_index;
                    *next_index += 1;
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = block
                                .get("text")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let frames = vec![
                                Frame::event(
                                    "content_block_start",
                                    json!({
                                        "type": "content_block_start",
                                        "index": index,
                                        "content_block": {"type": "text", "text": ""},
                                    }),
                                ),
                                Frame::event(
                                    "content_block_delta",
                                    json!({
                                        "type": "content_block_delta",
                                        "index": index,
                                        "delta": {"type": "text_delta", "text": text},
                                    }),
                                ),
                                Frame::event(
                                    "content_block_stop",
                                    json!({"type": "content_block_stop", "index": index}),
                                ),
                            ];
                            for frame in frames {
                                if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                                    return;
                                }
                            }
                        }
                        Some("tool_use") => {
                            let id = block.get("id").and_then(Value::as_str).unwrap_or_default();
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let partial_json = block
                                .get("input")
                                .map(Value::to_string)
                                .unwrap_or_else(|| "{}".to_string());
                            let frames = vec![
                                Frame::event(
                                    "content_block_start",
                                    json!({
                                        "type": "content_block_start",
                                        "index": index,
                                        "content_block": {"type": "tool_use", "id": id, "name": name, "input": {}},
                                    }),
                                ),
                                Frame::event(
                                    "content_block_delta",
                                    json!({
                                        "type": "content_block_delta",
                                        "index": index,
                                        "delta": {"type": "input_json_delta", "partial_json": partial_json},
                                    }),
                                ),
                                Frame::event(
                                    "content_block_stop",
                                    json!({"type": "content_block_stop", "index": index}),
                                ),
                            ];
                            for frame in frames {
                                if tx.send(Bytes::from(frame.to_sse())).await.is_err() {
                                    return;
                                }
                            }
                        }
                        _ => {}
                    }
                }
            }
            let stop_reason = final_value
                .get("stop_reason")
                .cloned()
                .unwrap_or_else(|| json!("end_turn"));
            let delta = Frame::event(
                "message_delta",
                json!({
                    "type": "message_delta",
                    "delta": {"stop_reason": stop_reason, "stop_sequence": Value::Null},
                    "usage": messages_usage_value(total_usage),
                }),
            );
            let stop = Frame::event("message_stop", json!({"type": "message_stop"}));
            let _ = tx.send(Bytes::from(delta.to_sse())).await;
            let _ = tx.send(Bytes::from(stop.to_sse())).await;
        }
        ClientProtocol::Chat => {
            let mut encoder = chat::StreamEncoder::new(&response_ctx);
            for event in final_events {
                for frame in encoder.encode(event) {
                    let _ = tx.send(Bytes::from(frame.to_sse())).await;
                }
            }
            for frame in encoder.finish() {
                let _ = tx.send(Bytes::from(frame.to_sse())).await;
            }
        }
    }
}

struct ChannelBytesStream {
    rx: mpsc::Receiver<Bytes>,
    _cancel: CancelOnDrop,
}

impl Stream for ChannelBytesStream {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(
        self: Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        self.get_mut().rx.poll_recv(cx).map(|opt| opt.map(Ok))
    }
}

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

// ---------------------------------------------------------------------------
// Auth, Origin rejection, response helpers, base64url token generator
// ---------------------------------------------------------------------------

fn authorize(
    state: &LoopbackState,
    headers: &HeaderMap,
    protocol: ErrorProtocol,
) -> Result<TokenEntry, Response> {
    // Reject any request carrying an Origin header (browsers are never allowed
    // on the loopback gateway; no CORS headers are ever emitted).
    if headers.contains_key(header::ORIGIN) {
        return Err(protocol_error_response(
            protocol,
            StatusCode::FORBIDDEN,
            "Origin header is not permitted on the loopback gateway",
        ));
    }
    let Some(token) = extract_token(headers) else {
        return Err(protocol_error_response(
            protocol,
            StatusCode::UNAUTHORIZED,
            "missing loopback gateway token",
        ));
    };
    let registry = state
        .registry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let matched = registry
        .tokens
        .iter()
        .find(|(stored, _)| constant_time_eq(stored.as_bytes(), token.as_bytes()))
        .map(|(_, entry)| entry.clone());
    matched.ok_or_else(|| {
        protocol_error_response(
            protocol,
            StatusCode::UNAUTHORIZED,
            "invalid or revoked loopback gateway token",
        )
    })
}

fn extract_token(headers: &HeaderMap) -> Option<&str> {
    if let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
    {
        let trimmed = auth.trim();
        if trimmed
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("bearer "))
            && let Some(token) = trimmed.get(7..)
        {
            let token = token.trim();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    if let Some(api_key) = headers
        .get("x-api-key")
        .and_then(|value| value.to_str().ok())
    {
        let token = api_key.trim();
        if !token.is_empty() {
            return Some(token);
        }
    }
    None
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&a, &b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

fn generate_token() -> std::io::Result<Zeroizing<String>> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|error| std::io::Error::other(format!("getrandom failed: {error}")))?;
    Ok(Zeroizing::new(encode_base64url(&bytes)))
}

/// RFC 4648 base64url encoder without padding.
fn encode_base64url(input: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
        let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(ALPHABET[((triple >> 18) & 0x3f) as usize] as char);
        out.push(ALPHABET[((triple >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(ALPHABET[((triple >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(ALPHABET[(triple & 0x3f) as usize] as char);
        }
    }
    out
}

fn gateway_error_response(protocol: ErrorProtocol, error: &GatewayError) -> Response {
    let encoded = errors::encode(protocol, error);
    let status = StatusCode::from_u16(encoded.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_response(status, encoded.retry_after, &encoded.body)
}

fn protocol_error_response(protocol: ErrorProtocol, status: StatusCode, message: &str) -> Response {
    let (clean, _) = windagent_redaction::redact_secrets(message);
    let error = match status {
        StatusCode::UNAUTHORIZED => GatewayError::Auth,
        _ => GatewayError::Client {
            status: status.as_u16(),
            body: clean.clone(),
        },
    };
    let mut body = errors::encode(protocol, &error).body;
    match protocol {
        ErrorProtocol::Messages => {
            body["error"]["message"] = Value::String(clean.clone());
        }
        ErrorProtocol::Chat | ErrorProtocol::Responses => {
            body["error"]["message"] = Value::String(clean);
        }
    }
    json_response(status, None, &body)
}

fn json_response(status: StatusCode, retry_after: Option<u64>, body: &Value) -> Response {
    let mut builder = Response::builder()
        .status(status)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(seconds) = retry_after
        && let Ok(value) = HeaderValue::from_str(&seconds.to_string())
    {
        builder = builder.header(header::RETRY_AFTER, value);
    }
    builder
        .body(Body::from(body.to_string()))
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn sse_response(body: Body) -> Response {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/event-stream")
        .header(header::CACHE_CONTROL, "no-cache")
        .body(body)
        .unwrap_or_else(|_| Response::new(Body::empty()))
}

fn next_call_id() -> CallId {
    CallId::from(next_id("loopback-"))
}

fn next_id(prefix: &str) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    format!(
        "{prefix}{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_token_has_256_bits_and_url_safe_charset() {
        let token = generate_token().expect("generate token");
        assert_eq!(token.len(), 43);
        assert!(
            token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "token must use RFC 4648 base64url alphabet"
        );
        let second = generate_token().expect("second token");
        assert_ne!(token.as_str(), second.as_str());
    }

    #[test]
    fn constant_time_eq_checks_exact_equality() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
    }
}
