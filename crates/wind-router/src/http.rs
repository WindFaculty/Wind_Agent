//! HTTP/SSE surface of the router service (ADR-017 §3.2).
//!
//! Endpoints:
//!
//! ```text
//! POST /v1/model-requests                     create/replay by idempotency key
//! GET  /v1/model-requests/{id}                status + committed outcome
//! GET  /v1/model-requests/{id}/events         SSE, replayable from after_seq
//! POST /v1/model-requests/{id}/cancel         idempotent cancel
//! GET  /health/live, GET /health/ready        liveness / readiness
//! ```
//!
//! The SSE frames carry the canonical `ModelStreamEvent` JSON verbatim under
//! `event: model_event` with a strictly increasing `id: <seq>`.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures_util::stream;
use serde::Deserialize;
use serde_json::json;

use wind_model::domain::ModelStreamEvent;

use crate::persistence::StoreError;
use crate::protocol::{
    encode_event, CreateRequest, ListRequestsResponse, SubmitOutcome, MODEL_EVENT_NAME,
};
use crate::router::RouterService;
use crate::state::RequestRegistry;

const SSE_KEEP_ALIVE_SECS: u64 = 15;

#[derive(Clone)]
struct AppState {
    service: Arc<RouterService>,
}

/// Bind `addr` (loopback by default) and serve until the process stops.
pub async fn serve(service: Arc<RouterService>, addr: std::net::SocketAddr) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    serve_listener(service, listener).await
}

/// Serve on an already-bound listener. Lets a caller that needs the OS-chosen
/// port (for example a test harness) own the bind and avoid port reuse races.
pub async fn serve_listener(
    service: Arc<RouterService>,
    listener: tokio::net::TcpListener,
) -> std::io::Result<()> {
    let bound = listener.local_addr()?;
    tracing::info!(
        component = "wind-router",
        event = "router.listening",
        address = %bound,
        authenticated = service.auth_token().is_some(),
        "router service listening"
    );
    axum::serve(listener, router(service)).await
}

/// Handle to a router service serving on a background thread. Dropping it
/// detaches the thread; the OS reclaims it when the process exits.
pub struct SpawnedRouter {
    /// Actual bound address (port 0 resolves to an OS-chosen port).
    pub addr: std::net::SocketAddr,
    _thread: std::thread::JoinHandle<()>,
}

/// Bind `addr` on a background thread and serve until the process exits.
///
/// Used by the process-level integration harness and by the runtime's scripted
/// router so a test can own an ephemeral loopback endpoint without leaking
/// `tokio`/`axum` types into the caller.
pub fn spawn(
    service: Arc<RouterService>,
    addr: std::net::SocketAddr,
) -> std::io::Result<SpawnedRouter> {
    let (tx, rx) = std::sync::mpsc::channel::<std::io::Result<std::net::SocketAddr>>();
    let thread = std::thread::Builder::new()
        .name("wind-router-serve".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = tx.send(Err(error));
                    return;
                }
            };
            runtime.block_on(async move {
                service.resume();
                match tokio::net::TcpListener::bind(addr).await {
                    Ok(listener) => {
                        let bound = match listener.local_addr() {
                            Ok(bound) => bound,
                            Err(error) => {
                                let _ = tx.send(Err(error));
                                return;
                            }
                        };
                        let _ = tx.send(Ok(bound));
                        let _ = serve_listener(service, listener).await;
                    }
                    Err(error) => {
                        let _ = tx.send(Err(error));
                    }
                }
            });
        })?;
    let bound = rx
        .recv()
        .map_err(|_| std::io::Error::other("router server thread exited before binding"))??;
    Ok(SpawnedRouter {
        addr: bound,
        _thread: thread,
    })
}

/// Build the axum application (kept private: the transport types must not leak
/// into the crate's public surface).
fn router(service: Arc<RouterService>) -> Router {
    let state = AppState { service };
    let protected = Router::new()
        .route("/v1/model-requests", post(create_request).get(list_requests))
        .route("/v1/model-requests/{id}", get(get_request))
        .route("/v1/model-requests/{id}/events", get(stream_events))
        .route("/v1/model-requests/{id}/cancel", post(cancel_request))
        .layer(middleware::from_fn_with_state(state.clone(), require_token));
    Router::new()
        .route("/health/live", get(health_live))
        .route("/health/ready", get(health_ready))
        .merge(protected)
        .with_state(state)
}

/// Local-token gate for `/v1/*`. Loopback binding is the default, but a token
/// is still required whenever one is configured.
async fn require_token(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let Some(expected) = state.service.auth_token() else {
        return next.run(request).await;
    };
    let headers = request.headers();
    let bearer_ok = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        == Some(expected);
    let header_ok = headers
        .get("x-wind-router-token")
        .and_then(|value| value.to_str().ok())
        == Some(expected);
    if bearer_ok || header_ok {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized" })),
    )
        .into_response()
}

async fn create_request(
    State(state): State<AppState>,
    Json(create): Json<CreateRequest>,
) -> Response {
    if create.request_id.trim().is_empty() || create.idempotency_key.trim().is_empty() {
        return bad_request("request_id and idempotency_key must be non-empty");
    }
    let canonical = create.canonical_hash();
    if !create.payload_hash.is_empty() && create.payload_hash != canonical {
        return bad_request("payload_hash does not match the canonical request payload");
    }
    let outcome = match state.service.submit(&create) {
        Ok(outcome) => outcome,
        Err(error) => return store_error(error),
    };
    match outcome {
        SubmitOutcome::Created(status) => (StatusCode::CREATED, Json(status)).into_response(),
        SubmitOutcome::Existing(status) => (StatusCode::OK, Json(status)).into_response(),
        SubmitOutcome::Conflict {
            request_id,
            existing_payload_hash,
            incoming_payload_hash,
        } => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "idempotency_conflict",
                "request_id": request_id,
                "existing_payload_hash": existing_payload_hash,
                "incoming_payload_hash": incoming_payload_hash,
            })),
        )
            .into_response(),
        SubmitOutcome::Rejected { reason } => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "queue_full", "message": reason })),
        )
            .into_response(),
    }
}

async fn get_request(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.service.status(&id) {
        Ok(Some(status)) => (StatusCode::OK, Json(status)).into_response(),
        Ok(None) => not_found(&id),
        Err(error) => store_error(error),
    }
}

#[derive(Debug, Deserialize)]
struct ListQuery {
    #[serde(default)]
    limit: Option<usize>,
}

/// `GET /v1/model-requests?limit=…`: recent logical requests, newest first.
async fn list_requests(State(state): State<AppState>, Query(query): Query<ListQuery>) -> Response {
    let limit = query.limit.unwrap_or(20).clamp(1, 200);
    match state.service.registry().list_recent(limit) {
        Ok(requests) => (StatusCode::OK, Json(ListRequestsResponse { requests })).into_response(),
        Err(error) => store_error(error),
    }
}

async fn cancel_request(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    match state.service.cancel(&id) {
        Ok(Some(status)) => (StatusCode::OK, Json(status)).into_response(),
        Ok(None) => not_found(&id),
        Err(error) => store_error(error),
    }
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    #[serde(default)]
    after_seq: Option<u64>,
}

async fn stream_events(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<EventsQuery>,
) -> Response {
    match state.service.status(&id) {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(&id),
        Err(error) => return store_error(error),
    }
    let stream = event_stream(
        Arc::clone(state.service.registry()),
        id,
        query.after_seq.unwrap_or(0),
    );
    Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(SSE_KEEP_ALIVE_SECS))
                .text("keep-alive"),
        )
        .into_response()
}

/// Replay-then-live SSE stream. The registry log is authoritative: the loop
/// emits every stored event after `after_seq`, then waits for a wake-up until
/// the request is terminal (and drained) or the client disconnects.
fn event_stream(
    registry: Arc<RequestRegistry>,
    request_id: String,
    after_seq: u64,
) -> impl futures_util::Stream<Item = Result<Event, Infallible>> {
    struct SseState {
        registry: Arc<RequestRegistry>,
        request_id: String,
        cursor: u64,
        pending: VecDeque<(u64, ModelStreamEvent)>,
    }
    let initial = SseState {
        registry,
        request_id,
        cursor: after_seq,
        pending: VecDeque::new(),
    };
    stream::unfold(initial, |mut state| async move {
        loop {
            if let Some((seq, event)) = state.pending.pop_front() {
                return Some((Ok(sse_event(seq, &event)), state));
            }
            // Register interest before reading so a concurrent write cannot be
            // lost between the read and the wait.
            let notify = state.registry.notify_handle();
            let notified = notify.notified();
            let (batch, terminal) =
                match state.registry.events_after(&state.request_id, state.cursor) {
                    Ok(Some(value)) => value,
                    _ => return None,
                };
            if !batch.is_empty() {
                // Advance the cursor past this batch before queuing it, so a
                // drained buffer never re-fetches the same events.
                if let Some((last, _)) = batch.last() {
                    state.cursor = *last;
                }
                state.pending = batch.into();
                continue;
            }
            if terminal {
                return None;
            }
            notified.await;
        }
    })
}

fn sse_event(seq: u64, event: &ModelStreamEvent) -> Event {
    Event::default()
        .id(seq.to_string())
        .event(MODEL_EVENT_NAME)
        .data(encode_event(event))
}

async fn health_live() -> StatusCode {
    StatusCode::OK
}

/// Readiness reflects the durable store: the service is ready to admit a
/// logical request only while its store answers.
async fn health_ready(State(state): State<AppState>) -> Response {
    match state.service.registry().active_count() {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ready" }))).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "store_unavailable" })),
        )
            .into_response(),
    }
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "invalid_request", "message": message })),
    )
        .into_response()
}

fn not_found(id: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "error": "not_found", "request_id": id })),
    )
        .into_response()
}

fn store_error(error: StoreError) -> Response {
    tracing::error!(
        component = "wind-router",
        event = "router.store_error",
        error = %error,
        "durable request store failed"
    );
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        Json(json!({ "error": "store_unavailable" })),
    )
        .into_response()
}
