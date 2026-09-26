//! HTTP/SSE surface of the router service (ADR-017 §3.2).
//!
//! Endpoints:
//!
//! ```text
//! POST /v1/model-requests                     create/replay by idempotency key
//! GET  /v1/model-requests/{id}                status + committed outcome
//! GET  /v1/model-requests/{id}/events         SSE, replayable from after_seq
//! POST /v1/model-requests/{id}/cancel         idempotent cancel
//! GET  /v1/meta                               wire API + service version
//! POST /v1/admin/prune                        retention prune (terminal only)
//! GET  /v1/admin/quota-windows                every declared quota window
//! GET  /v1/admin/quota-windows/{group}        one group's window
//! PUT  /v1/admin/quota-windows/{group}        declare/edit a window by hand
//! GET  /metrics                               Prometheus text exposition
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
use axum::http::{header, HeaderMap, StatusCode};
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
use crate::pool::QuotaWindow;
use crate::protocol::{
    encode_event, service_version, CreateRequest, ListRequestsResponse, MetaResponse,
    SubmitOutcome, API_VERSION, API_VERSION_HEADER, MODEL_EVENT_NAME,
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
    if let Err(message) = crate::security::validate_bind_security(bound, service.auth_token()) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            message,
        ));
    }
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
        .route(
            "/v1/model-requests",
            post(create_request).get(list_requests),
        )
        .route("/v1/model-requests/{id}", get(get_request))
        .route("/v1/model-requests/{id}/events", get(stream_events))
        .route("/v1/model-requests/{id}/cancel", post(cancel_request))
        .route("/v1/meta", get(meta))
        .route("/v1/admin/prune", post(prune))
        .route("/v1/admin/reload", post(reload))
        .route("/v1/admin/quota-windows", get(list_quota_windows))
        .route(
            "/v1/admin/quota-windows/{group}",
            get(get_quota_window).put(put_quota_window),
        )
        .route("/metrics", get(metrics))
        .layer(middleware::from_fn_with_state(state.clone(), require_token));
    Router::new()
        .route("/health/live", get(health_live))
        .route("/health/ready", get(health_ready))
        .merge(protected)
        .with_state(state)
}

/// Constant-time equality for an auth secret. `str == str` short-circuits on the
/// first differing byte, so its response time would disclose how much of a
/// guessed `Authorization` / `x-wind-router-token` value is correct. Lengths
/// are not secret — the header length is observable anyway — so a length
/// mismatch returns early; equal lengths are compared in full. `black_box` on
/// the accumulator keeps the optimiser from deleting the loop once it sees that
/// only the accumulator's zero-ness is used.
fn ct_eq(expected: &str, found: Option<&str>) -> bool {
    let Some(found) = found else {
        return false;
    };
    let (expected, found) = (expected.as_bytes(), found.as_bytes());
    if expected.len() != found.len() {
        return false;
    }
    let mut diff = 0u8;
    for (left, right) in expected.iter().zip(found) {
        diff |= left ^ right;
    }
    std::hint::black_box(diff) == 0
}

/// Local-token gate for `/v1/*` and `/metrics`. Loopback binding is the default,
/// but a token is still required whenever one is configured. An explicit
/// mismatched `x-wind-router-api` header is rejected with `426` before auth so
/// a version-skewed client gets a precise error.
async fn require_token(State(state): State<AppState>, request: Request, next: Next) -> Response {
    if let Some(response) = reject_api_mismatch(request.headers()) {
        return response;
    }
    let Some(expected) = state.service.auth_token() else {
        return next.run(request).await;
    };
    let headers = request.headers();
    let bearer_ok = ct_eq(
        expected,
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer ")),
    );
    let header_ok = ct_eq(
        expected,
        headers
            .get("x-wind-router-token")
            .and_then(|value| value.to_str().ok()),
    );
    if bearer_ok || header_ok {
        return next.run(request).await;
    }
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized" })),
    )
        .into_response()
}

/// Reject a client that explicitly declares a different wire API version.
/// Absent headers stay accepted (pre-handshake curl/ops traffic).
fn reject_api_mismatch(headers: &HeaderMap) -> Option<Response> {
    let raw = headers.get(API_VERSION_HEADER)?.to_str().ok()?;
    match raw.trim().parse::<u32>() {
        Ok(found) if found == API_VERSION => None,
        Ok(found) => Some(
            (
                StatusCode::UPGRADE_REQUIRED,
                Json(json!({
                    "error": "api_version_mismatch",
                    "expected": API_VERSION,
                    "found": found,
                })),
            )
                .into_response(),
        ),
        Err(_) => Some(
            (
                StatusCode::UPGRADE_REQUIRED,
                Json(json!({
                    "error": "api_version_invalid",
                    "expected": API_VERSION,
                    "found": raw,
                })),
            )
                .into_response(),
        ),
    }
}

async fn create_request(
    State(state): State<AppState>,
    Json(create): Json<CreateRequest>,
) -> Response {
    // The registry's admission path (`RequestRegistry::submit_bounded`) is the
    // single owner of the `payload_hash` checks. The non-empty `request_id` /
    // `idempotency_key` rule stays here: no lower layer enforces it.
    if create.request_id.trim().is_empty() || create.idempotency_key.trim().is_empty() {
        return bad_request("request_id and idempotency_key must be non-empty");
    }
    let outcome = match state.service.submit(&create) {
        Ok(outcome) => outcome,
        // The registry rejects a blank or non-reproducible `payload_hash` as a
        // client error, not a store outage.
        Err(StoreError::InvalidState(message)) => return bad_request(&message),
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
                let frame = match sse_event(seq, &event) {
                    Ok(frame) => frame,
                    // The stream cannot carry a failure frame, so end it and log:
                    // the client sees a clean close instead of a frame whose id
                    // is real but whose data is a placeholder.
                    Err(error) => {
                        tracing::error!(
                            component = "wind-router",
                            event = "router.sse_encode_error",
                            request_id = %state.request_id,
                            seq = seq,
                            error = %error,
                            "SSE event encode failed; ending stream"
                        );
                        return None;
                    }
                };
                return Some((Ok(frame), state));
            }
            // Register interest before reading so a concurrent write cannot be
            // lost between the read and the wait.
            let notify = state.registry.notify_handle();
            let notified = notify.notified();
            let (batch, terminal) =
                match state.registry.events_after(&state.request_id, state.cursor) {
                    Ok(Some(value)) => value,
                    Ok(None) => return None,
                    Err(error) => {
                        tracing::error!(
                            component = "wind-router",
                            event = "router.sse_store_error",
                            request_id = %state.request_id,
                            error = %error,
                            "SSE event read failed"
                        );
                        return None;
                    }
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
            // Periodic wake-up so lost or coalesced notifications cannot stall an SSE client.
            let _ = tokio::time::timeout(Duration::from_millis(500), notified).await;
        }
    })
}

fn sse_event(seq: u64, event: &ModelStreamEvent) -> Result<Event, serde_json::Error> {
    Ok(Event::default()
        .id(seq.to_string())
        .event(MODEL_EVENT_NAME)
        .data(encode_event(event)?))
}

async fn health_live() -> StatusCode {
    StatusCode::OK
}

/// Readiness reflects the durable store: the service is ready to admit a
/// logical request only while its store answers. The payload doubles as the
/// version handshake for health probes.
async fn health_ready(State(state): State<AppState>) -> Response {
    match state.service.registry().active_count() {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({
                "status": "ready",
                "version": service_version(),
                "api_version": API_VERSION,
            })),
        )
            .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "status": "store_unavailable" })),
        )
            .into_response(),
    }
}

/// `GET /v1/meta`: wire API + service version for a separately deployed client.
async fn meta(State(state): State<AppState>) -> Response {
    (
        StatusCode::OK,
        Json(MetaResponse {
            api_version: API_VERSION,
            service_version: service_version().to_string(),
            config_revision: state.service.config_revision(),
        }),
    )
        .into_response()
}

/// `POST /v1/admin/reload`: re-read the router configuration and apply the
/// quota/budget policy to future admissions (P02 item 8). Requests admitted
/// before the reload keep their pinned revision; the response carries the new
/// one. A service built without a configuration path reports `reload_disabled`.
async fn reload(State(state): State<AppState>) -> Response {
    match state.service.reload() {
        Ok(Some(revision)) => (
            StatusCode::OK,
            Json(json!({
                "config_revision": revision,
                "applies_to": "future admissions",
            })),
        )
            .into_response(),
        Ok(None) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "reload_disabled",
                "message": "this service has no configuration path attached",
            })),
        )
            .into_response(),
        Err(error) => (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "reload_rejected",
                "message": error,
            })),
        )
            .into_response(),
    }
}

/// `POST /v1/admin/prune`: retention prune over terminal requests only.
async fn prune(State(state): State<AppState>) -> Response {
    if state.service.retention().is_none() {
        return (
            StatusCode::CONFLICT,
            Json(json!({
                "error": "retention_disabled",
                "message": "no retention policy is attached to this service",
            })),
        )
            .into_response();
    }
    match state.service.prune() {
        Ok(deleted) => {
            (StatusCode::OK, Json(json!({ "deleted_requests": deleted }))).into_response()
        }
        Err(error) => store_error(error),
    }
}

/// `GET /v1/admin/quota-windows`: every declared quota window, ordered by group.
///
/// A service with no credential pool attached has no windows to report, and says
/// so with `409` rather than an empty list that reads like "no windows exist".
async fn list_quota_windows(State(state): State<AppState>) -> Response {
    let Some(pool) = state.service.pool() else {
        return quota_windows_disabled();
    };
    (StatusCode::OK, Json(pool.quota_windows())).into_response()
}

/// `GET /v1/admin/quota-windows/{group}`: one group's window, or `404` for a
/// group that declares none — which is the honest answer, not "unlimited".
async fn get_quota_window(State(state): State<AppState>, Path(group): Path<String>) -> Response {
    let Some(pool) = state.service.pool() else {
        return quota_windows_disabled();
    };
    match pool.quota_window(&group) {
        Some(window) => (StatusCode::OK, Json(window)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({
                "error": "no_quota_window",
                "quota_group": group,
                "message": "this quota group declares no window; the pool holds no ceiling over it",
            })),
        )
            .into_response(),
    }
}

/// `PUT /v1/admin/quota-windows/{group}`: declare or edit a group's window by
/// hand. The body is the whole window, usage included, so an operator can also
/// correct a `used_tokens` the router banked from a provider that reports usage
/// a window does not count.
///
/// The write is validated exactly like a configuration declaration: a
/// zero-length window, a zero ceiling or a `resets_at_utc` that is not an
/// RFC3339 instant is a `400` naming the field, and nothing is stored. Refusing
/// is the only safe answer — accepting it would either remove the gate or stop
/// the router, and the operator would not know which.
async fn put_quota_window(
    State(state): State<AppState>,
    Path(group): Path<String>,
    Json(window): Json<QuotaWindow>,
) -> Response {
    let Some(pool) = state.service.pool() else {
        return quota_windows_disabled();
    };
    if window.group_id != group {
        return bad_request(&format!(
            "quota window group_id {:?} does not match the path {group:?}",
            window.group_id
        ));
    }
    if let Err(message) = validate_window(&window) {
        return bad_request(&message);
    }
    pool.apply_windows(vec![window]);
    (StatusCode::OK, Json(pool.quota_window(&group))).into_response()
}

/// The same rules the configuration file goes through, so a hand-written window
/// can never be one the config would have refused.
fn validate_window(window: &QuotaWindow) -> Result<(), String> {
    if window.window_seconds == 0 {
        return Err(format!(
            "quota_groups.{}.window_seconds must be greater than 0: \
             a zero-length window has no instant a request could ever be inside",
            window.group_id
        ));
    }
    if window.token_ceiling == 0 {
        return Err(format!(
            "quota_groups.{}.token_ceiling must be greater than 0: \
             0 means no tokens at all, which is not a usable ceiling",
            window.group_id
        ));
    }
    Ok(())
}

fn quota_windows_disabled() -> Response {
    (
        StatusCode::CONFLICT,
        Json(json!({
            "error": "quota_windows_disabled",
            "message": "this service has no credential pool, so it has no quota groups",
        })),
    )
        .into_response()
}

/// `GET /metrics`: Prometheus text exposition (counters + live gauges).
async fn metrics(State(state): State<AppState>) -> Response {
    match state.service.metrics_snapshot() {
        Ok(snapshot) => (
            StatusCode::OK,
            [(
                header::CONTENT_TYPE,
                "text/plain; version=0.0.4; charset=utf-8",
            )],
            snapshot.to_prometheus(),
        )
            .into_response(),
        Err(error) => store_error(error),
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

#[cfg(test)]
mod tests {
    use super::ct_eq;

    /// The helper must be a drop-in for the `== Some(expected)` expression it
    /// replaced: same verdict on every input shape, only the timing differs.
    #[test]
    fn ct_eq_agrees_with_option_str_eq() {
        let cases = [
            ("s3cr3t", Some("s3cr3t")),
            ("s3cr3t", Some("S3cr3t")),
            ("s3cr3t", Some("s3cr3T")),
            ("s3cr3t", Some("s3cr3t-longer")),
            ("s3cr3t", Some("s3cr3")),
            ("s3cr3t", Some("")),
            ("", Some("")),
            ("", Some("x")),
            ("", None),
            ("s3cr3t", None),
            ("t\u{1F512}ken-\u{1F600}", Some("t\u{1F512}ken-\u{1F600}")),
            ("t\u{1F512}ken-\u{1F600}", Some("t\u{1F512}ken-\u{1F601}")),
        ];
        for (expected, found) in cases {
            assert_eq!(
                ct_eq(expected, found),
                found == Some(expected),
                "ct_eq disagreed with == for {expected:?} / {found:?}"
            );
        }
    }
}
