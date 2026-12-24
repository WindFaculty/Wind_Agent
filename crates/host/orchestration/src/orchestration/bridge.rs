//! Loopback HTTP bridge between the runtime host and `--mcp-orch` child
//! processes (DOC-AUTO-005 · DES-ORCH-014, TASK-ORCH-012).
//!
//! The host owns a small HTTP listener on `127.0.0.1:<ephemeral>` (started
//! lazily) with a single route `POST /v1/worker/call`. A child authenticates
//! with the per-dispatch bearer token (`wao_…`); the host hashes it, resolves
//! the dispatch through `orch_worker_tokens`, re-checks the dispatch/worker
//! state and forwards the call to the same `*_binding` worker functions used
//! by the internal `orch_ask`/`orch_note`/`orch_done` tools. Raw tokens never
//! appear in logs, DTOs, receipts or the database.
//!
//! A revoked token (kept as `token_hash` + `revoked_ms`) may only replay an
//! existing receipt with the same `(run_id, method, request_id)` and
//! `payload_hash` (so a worker resending `done` after a lost HTTP response
//! gets its stored result); every other request with a revoked token is
//! rejected with `policy_denied`.

use std::fmt;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::routing::post;
use axum::{Json, response::IntoResponse};
use serde::Deserialize;
use serde_json::{Value, json};
use windagent_agent_api::orchestration::{
    OrchAskOutcome, OrchAskParams, OrchDoneParams, OrchNoteParams,
};
use windagent_clock::now_ms;
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchOutcome, OrchTask, OrchWorkerState,
};
use windagent_types::{ErrorCode, OrchDispatchId, SafeU64};

use super::lifecycle;
use super::tokens::{self, WorkerToken};
use super::workers::{self, DoneMeta};
use crate::orchestration::Orchestrator;
use windagent_host_base::base::Base;

/// Maximum HTTP request body accepted by the bridge (64 KiB).
pub const MAX_BRIDGE_BODY_BYTES: usize = 64 * 1024;

const AUTH_FAILED_MESSAGE: &str = "invalid or revoked worker token";
const KNOWN_ERROR_CODES: &[&str] = &[
    "invalid_params",
    "stale_dispatch",
    "lifecycle_conflict",
    "request_conflict",
    "not_found",
    "policy_denied",
    "internal",
];

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

/// Running loopback bridge listener. The endpoint only exposes the local
/// loopback address with the ephemeral port.
pub struct OrchBridge {
    endpoint: String,
}

impl OrchBridge {
    #[must_use]
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

/// Starts (once per host) the loopback bridge listener and returns it.
pub async fn ensure_orch_bridge(state: &Arc<Orchestrator>) -> Result<Arc<OrchBridge>, String> {
    state
        .orch_bridge
        .get_or_try_init(|| async {
            let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
                .await
                .map_err(|error| format!("internal: worker bridge bind failed: {error}"))?;
            let port = listener
                .local_addr()
                .map_err(|error| format!("internal: worker bridge address failed: {error}"))?
                .port();
            let endpoint = format!("http://127.0.0.1:{port}");
            let app = Router::new()
                .route("/v1/worker/call", post(worker_call))
                .layer(DefaultBodyLimit::max(MAX_BRIDGE_BODY_BYTES))
                .with_state(Arc::clone(state));
            let shutdown = state.shutdown.clone();
            tokio::spawn(async move {
                let _ = axum::serve(listener, app)
                    .with_graceful_shutdown(shutdown.cancelled_owned())
                    .await;
            });
            Ok::<Arc<OrchBridge>, String>(Arc::new(OrchBridge { endpoint }))
        })
        .await
        .cloned()
}

fn dispatch_is_active(dispatch: &OrchDispatch) -> bool {
    matches!(
        dispatch.state,
        OrchDispatchState::Pending | OrchDispatchState::Dispatched
    ) && matches!(
        dispatch.worker.state,
        OrchWorkerState::Starting | OrchWorkerState::Ready
    )
}

fn validate_token_shape(raw: &str) -> bool {
    !raw.is_empty() && raw.len() <= 256 && raw.starts_with("wao_")
}

/// `call_id` is `<32 lowercase hex nonce>:<mcp request id>`; the MCP request
/// id is 1..=64 characters and the whole value is at most 128 characters.
pub fn validate_call_id(call_id: &str) -> Result<(), String> {
    if call_id.chars().count() > 128 {
        return Err("call_id must be at most 128 characters".to_string());
    }
    let Some((nonce, request_id)) = call_id.split_once(':') else {
        return Err("call_id must have the form <nonce>:<request_id>".to_string());
    };
    if nonce.len() != 32
        || !nonce
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))
    {
        return Err("call_id nonce must be 32 lowercase hex characters".to_string());
    }
    if request_id.is_empty() || request_id.chars().count() > 64 {
        return Err("call_id request id must be 1..=64 characters".to_string());
    }
    Ok(())
}

fn bearer_token(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let token = value.strip_prefix("Bearer ")?;
    let token = token.trim();
    if token.is_empty() { None } else { Some(token) }
}

fn content_type_is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("application/json")
        })
}

fn split_error(error: &str) -> (&str, &str) {
    if let Some((code, message)) = error.split_once(": ")
        && KNOWN_ERROR_CODES.contains(&code)
    {
        return (code, message);
    }
    ("internal", error)
}

fn unauthorized() -> (StatusCode, Json<Value>) {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({
            "ok": false,
            "error": { "code": "policy_denied", "message": AUTH_FAILED_MESSAGE }
        })),
    )
}

fn business_error(code: &str, message: &str) -> (StatusCode, Json<Value>) {
    (
        StatusCode::OK,
        Json(json!({
            "ok": false,
            "error": { "code": code, "message": message }
        })),
    )
}

fn log_auth_failed(state: &Base, reason: &str) {
    state.log.log(
        "orch_worker_bridge_auth_failed",
        json!({ "reason": reason }),
    );
}

fn log_call(state: &Base, tool: &str, dispatch_id: &OrchDispatchId, outcome: &str) {
    state.log.log(
        "orch_worker_bridge_call",
        json!({
            "tool": tool,
            "dispatch_id": dispatch_id.as_str(),
            "outcome": outcome,
        }),
    );
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BridgeRequest {
    tool: String,
    call_id: String,
    arguments: Value,
}

async fn worker_call(
    State(state): State<Arc<Orchestrator>>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    let raw = match bearer_token(&headers) {
        Some(raw) if validate_token_shape(raw) => raw.to_string(),
        Some(_) => {
            log_auth_failed(&state, "unknown_or_revoked");
            return unauthorized();
        }
        None => {
            log_auth_failed(&state, "missing");
            return unauthorized();
        }
    };
    let hash = tokens::hash_token(&raw);
    let store = &state.work;
    let (dispatch_id, revoked) =
        match store.with_conn(|conn| tokens::find_worker_token_by_hash(conn, &hash)) {
            Ok(Some(found)) => (found.dispatch_id, found.revoked),
            Ok(None) => {
                log_auth_failed(&state, "unknown_or_revoked");
                return unauthorized();
            }
            Err(error) => return business_error("internal", &format!("store error: {error}")),
        };
    let dispatch = match store.get_orch_dispatch(&dispatch_id) {
        Ok(Some(dispatch)) => dispatch,
        Ok(None) => {
            log_auth_failed(&state, "unknown_or_revoked");
            return unauthorized();
        }
        Err(error) => return business_error("internal", &format!("store error: {error}")),
    };
    if revoked {
        return handle_revoked_request(&state, &dispatch, &headers, &body);
    }
    if !content_type_is_json(&headers) {
        return (
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            Json(json!({
                "ok": false,
                "error": {
                    "code": "invalid_params",
                    "message": "content-type must be application/json"
                }
            })),
        );
    }

    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "error": { "code": "invalid_params", "message": "invalid JSON body" }
                })),
            );
        }
    };
    let tool_hint = value
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let request: BridgeRequest = match serde_json::from_value(value) {
        Ok(request) => request,
        Err(error) => {
            log_call(&state, &tool_hint, &dispatch.id, "invalid_params");
            return business_error("invalid_params", &format!("invalid request: {error}"));
        }
    };
    let tool = request.tool.as_str();
    if !matches!(tool, "ask" | "note" | "done") {
        log_call(&state, tool, &dispatch.id, "invalid_params");
        return business_error("invalid_params", &format!("unknown tool: {tool}"));
    }
    if let Err(message) = validate_call_id(&request.call_id) {
        log_call(&state, tool, &dispatch.id, "invalid_params");
        return business_error("invalid_params", &message);
    }
    if !request.arguments.is_object() {
        log_call(&state, tool, &dispatch.id, "invalid_params");
        return business_error("invalid_params", "arguments must be an object");
    }
    if !state.orchestration_runtime_enabled() {
        log_call(&state, tool, &dispatch.id, "policy_denied");
        return business_error("policy_denied", "orchestration is disabled");
    }
    if !dispatch_is_active(&dispatch) {
        // Abnormal: the dispatch is no longer active but its token row was
        // not revoked with the transition; revoke it now.
        let _ = tokens::revoke_in_store(store, &dispatch.id, now_safe());
        state.orchestration_tokens.remove(&dispatch.id);
        log_call(&state, tool, &dispatch.id, "stale_dispatch");
        return business_error(
            "stale_dispatch",
            &format!("dispatch {} is no longer active", dispatch.id),
        );
    }

    let worker_session_id = dispatch.worker.session_id.clone();
    let dispatch_for_log = dispatch.id.clone();
    let binding = match workers::binding_for_dispatch(&state, dispatch) {
        Ok(binding) => binding,
        Err(error) => {
            let (code, message) = split_error(&error);
            log_call(&state, tool, &dispatch_for_log, code);
            return business_error(code, message);
        }
    };
    let request_id = format!("{dispatch_for_log}:{}", request.call_id);
    let arguments = request.arguments;
    let result: Result<Value, String> = match tool {
        "ask" => match serde_json::from_value::<OrchAskParams>(arguments) {
            Ok(params) => workers::ask_binding(&state, &binding, &request_id, params)
                .await
                .and_then(|outcome| {
                    serde_json::to_value(outcome.result)
                        .map_err(|error| format!("internal: {error}"))
                }),
            Err(error) => Err(format!("invalid_params: {error}")),
        },
        "note" => match serde_json::from_value::<OrchNoteParams>(arguments) {
            Ok(params) => workers::note_binding(&state, &binding, &request_id, params)
                .await
                .map(|outcome| {
                    json!({
                        "task_id": outcome.result.id,
                        "note": outcome.result.note,
                    })
                }),
            Err(error) => Err(format!("invalid_params: {error}")),
        },
        "done" => match serde_json::from_value::<OrchDoneParams>(arguments) {
            Ok(params) => {
                let meta = DoneMeta {
                    session_id: worker_session_id,
                    turn_id: None,
                    tool_call_id: None,
                };
                workers::done_binding(&state, &binding, &request_id, meta, params)
                    .await
                    .and_then(|outcome| {
                        serde_json::to_value(outcome.result)
                            .map_err(|error| format!("internal: {error}"))
                    })
            }
            Err(error) => Err(format!("invalid_params: {error}")),
        },
        _ => Err("invalid_params: unknown tool".to_string()),
    };
    match result {
        Ok(result) => {
            log_call(&state, tool, &dispatch_for_log, "ok");
            (
                StatusCode::OK,
                Json(json!({ "ok": true, "result": result })),
            )
        }
        Err(error) => {
            let (code, message) = split_error(&error);
            log_call(&state, tool, &dispatch_for_log, code);
            business_error(code, message)
        }
    }
}

fn revoked_denied(state: &Base, tool: &str, dispatch: &OrchDispatch) -> (StatusCode, Json<Value>) {
    log_call(state, tool, &dispatch.id, "policy_denied");
    unauthorized()
}

/// Handles a request carrying a revoked token: only an exact replay of an
/// existing receipt (`run_id`, `method`, `request_id` and `payload_hash` all
/// match) returns the stored result; every other request is denied with the
/// same 401 `policy_denied` response as an unknown token.
fn handle_revoked_request(
    state: &windagent_host_sessions::sessions::Sessions,
    dispatch: &OrchDispatch,
    headers: &HeaderMap,
    body: &[u8],
) -> (StatusCode, Json<Value>) {
    if !content_type_is_json(headers) {
        return revoked_denied(state, "unknown", dispatch);
    }
    let Ok(value) = serde_json::from_slice::<Value>(body) else {
        return revoked_denied(state, "unknown", dispatch);
    };
    let tool_hint = value
        .get("tool")
        .and_then(Value::as_str)
        .unwrap_or("unknown")
        .to_string();
    let Ok(request) = serde_json::from_value::<BridgeRequest>(value) else {
        return revoked_denied(state, &tool_hint, dispatch);
    };
    let tool = request.tool.as_str();
    if !matches!(tool, "ask" | "note" | "done")
        || validate_call_id(&request.call_id).is_err()
        || !request.arguments.is_object()
    {
        return revoked_denied(state, &tool_hint, dispatch);
    }
    let request_id = format!("{}:{}", dispatch.id, request.call_id);
    let (method, payload_hash) = match tool {
        "ask" => {
            let Ok(params) = serde_json::from_value::<OrchAskParams>(request.arguments) else {
                return revoked_denied(state, tool, dispatch);
            };
            if workers::validate_ask_params(&params).is_err() {
                return revoked_denied(state, tool, dispatch);
            }
            let Ok(payload) = serde_json::to_value(&params) else {
                return revoked_denied(state, tool, dispatch);
            };
            ("orch_ask", lifecycle::receipt_payload_hash(&payload))
        }
        "note" => {
            let Ok(params) = serde_json::from_value::<OrchNoteParams>(request.arguments) else {
                return revoked_denied(state, tool, dispatch);
            };
            if workers::validate_note_params(&params).is_err() {
                return revoked_denied(state, tool, dispatch);
            }
            let Ok(payload) = serde_json::to_value(&params) else {
                return revoked_denied(state, tool, dispatch);
            };
            ("orch_note", lifecycle::receipt_payload_hash(&payload))
        }
        "done" => {
            let Ok(params) = serde_json::from_value::<OrchDoneParams>(request.arguments) else {
                return revoked_denied(state, tool, dispatch);
            };
            if workers::validate_done_params(&params).is_err() {
                return revoked_denied(state, tool, dispatch);
            }
            // Same raw-params payload hash as `done_binding` (independent of
            // the effective merged worktree files/changeset).
            let Ok(payload) = serde_json::to_value(&params) else {
                return revoked_denied(state, tool, dispatch);
            };
            ("orch_done", lifecycle::receipt_payload_hash(&payload))
        }
        _ => return revoked_denied(state, &tool_hint, dispatch),
    };
    let store = &state.work;
    let receipt = match store.with_conn(|conn| {
        windagent_orchestration::store::fetch_orch_receipt(
            conn,
            &dispatch.run_id,
            method,
            &request_id,
        )
    }) {
        Ok(Some(receipt)) => receipt,
        Ok(None) => return revoked_denied(state, tool, dispatch),
        Err(error) => return business_error("internal", &format!("store error: {error}")),
    };
    if receipt.payload_hash != payload_hash {
        return revoked_denied(state, tool, dispatch);
    }
    let result: Value = match tool {
        "ask" => match serde_json::from_str::<OrchAskOutcome>(&receipt.result_json) {
            Ok(outcome) => match serde_json::to_value(outcome) {
                Ok(value) => value,
                Err(_) => return business_error("internal", "stored receipt result is invalid"),
            },
            Err(_) => return business_error("internal", "stored receipt result is invalid"),
        },
        "note" => match serde_json::from_str::<OrchTask>(&receipt.result_json) {
            Ok(task) => json!({
                "task_id": task.id,
                "note": task.note,
            }),
            Err(_) => return business_error("internal", "stored receipt result is invalid"),
        },
        "done" => match serde_json::from_str::<windagent_orchestration::worker::WorkerCompletion>(
            &receipt.result_json,
        ) {
            Ok(completion) => {
                let outcome =
                    workers::done_outcome_from_completion(completion, OrchOutcome::Failed);
                match serde_json::to_value(outcome) {
                    Ok(value) => value,
                    Err(_) => {
                        return business_error("internal", "stored receipt result is invalid");
                    }
                }
            }
            Err(_) => return business_error("internal", "stored receipt result is invalid"),
        },
        _ => return revoked_denied(state, &tool_hint, dispatch),
    };
    log_call(state, tool, &dispatch.id, "ok");
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "result": result })),
    )
}

/// Launches one worker with `ensure_worker_token`: returns the raw token (also
/// cached in `Orchestrator.orchestration_tokens`) and the bridge endpoint. If the
/// in-memory raw token is gone or no longer matches the stored hash, a new
/// token is issued (rotated) and the previous one stops working immediately.
pub async fn ensure_worker_token(
    state: &Arc<Orchestrator>,
    dispatch_id: &OrchDispatchId,
) -> Result<(WorkerToken, String), String> {
    let store = &state.work;
    let dispatch = store
        .get_orch_dispatch(dispatch_id)
        .map_err(|error| format!("internal: {error}"))?
        .ok_or_else(|| format!("not_found: dispatch {dispatch_id} not found"))?;
    if !state.orchestration_runtime_enabled() {
        return Err("policy_denied: orchestration is disabled".to_string());
    }
    if !dispatch_is_active(&dispatch) {
        state.orchestration_tokens.remove(dispatch_id);
        let _ = tokens::revoke_in_store(store, dispatch_id, now_safe());
        return Err(format!(
            "stale_dispatch: dispatch {dispatch_id} is no longer active"
        ));
    }
    let bridge = ensure_orch_bridge(state).await?;
    let endpoint = bridge.endpoint().to_string();
    if let Some(raw) = state.orchestration_tokens.raw(dispatch_id) {
        let hash = tokens::hash_token(&raw);
        let row = store
            .with_conn(|conn| tokens::fetch_worker_token_row(conn, dispatch_id))
            .map_err(|error| format!("internal: {error}"))?;
        if let Some(row) = row
            && row.revoked_ms.is_none()
            && row.token_hash.as_deref() == Some(hash.as_str())
        {
            return Ok((WorkerToken::from_raw(raw), endpoint));
        }
    }
    let now = now_safe();
    let issued = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            match tokens::issue_tx(&tx, &dispatch.run_id, dispatch_id, now) {
                Ok(token) => {
                    tx.commit()?;
                    Ok(Ok(token))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(|error| format!("internal: {error}"))?
        .map_err(|error| format!("{}: {}", error.code().as_str(), error.message))?;
    let raw = issued.expose().to_string();
    state
        .orchestration_tokens
        .store(dispatch_id.clone(), issued);
    Ok((WorkerToken::from_raw(raw), endpoint))
}

/// ACP `mcpServers` entry for one worker process (PH13 consumes this when
/// launching external workers). The token is only carried in `env`; the
/// `Debug` implementation redacts it.
pub struct OrchMcpLaunch {
    pub name: &'static str,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl fmt::Debug for OrchMcpLaunch {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let env: Vec<(String, &str)> = self
            .env
            .iter()
            .map(|(name, value)| {
                if name == "WINDAGENT_ORCH_TOKEN" {
                    (name.clone(), "***")
                } else {
                    (name.clone(), value.as_str())
                }
            })
            .collect();
        formatter
            .debug_struct("OrchMcpLaunch")
            .field("name", &self.name)
            .field("command", &self.command)
            .field("args", &self.args)
            .field("env", &env)
            .finish()
    }
}

#[must_use]
pub fn mcp_launch_config(command: PathBuf, endpoint: &str, token: &WorkerToken) -> OrchMcpLaunch {
    OrchMcpLaunch {
        name: "windagent-orch",
        command,
        args: vec!["--mcp-orch".to_string()],
        env: vec![
            ("WINDAGENT_ORCH_URL".to_string(), endpoint.to_string()),
            (
                "WINDAGENT_ORCH_TOKEN".to_string(),
                token.expose().to_string(),
            ),
        ],
    }
}

/// Debug RPC seam: returns `(endpoint, token)` for an active dispatch. Only
/// compiled in debug builds (`debug/orch_worker_token`).
pub async fn debug_worker_token(
    state: &Arc<Orchestrator>,
    dispatch_id: &OrchDispatchId,
) -> Result<(String, String), String> {
    let (token, endpoint) = ensure_worker_token(state, dispatch_id).await?;
    Ok((endpoint, token.expose().to_string()))
}

/// Maps a `"<code>: <message>"` string (from `ensure_worker_token`) to the
/// protocol error code for the debug RPC.
#[must_use]
pub fn debug_error_code(error: &str) -> ErrorCode {
    let (code, _) = split_error(error);
    match code {
        "invalid_params" => ErrorCode::InvalidParams,
        "not_found" => ErrorCode::NotFound,
        "policy_denied" => ErrorCode::PolicyDenied,
        "stale_dispatch" => ErrorCode::StaleDispatch,
        "lifecycle_conflict" => ErrorCode::LifecycleConflict,
        "request_conflict" => ErrorCode::RequestConflict,
        _ => ErrorCode::Internal,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn call_id_validation_accepts_nonce_and_request_id_and_rejects_bad_forms() {
        let nonce = "0123456789abcdef0123456789abcdef";
        assert!(validate_call_id(&format!("{nonce}:1")).is_ok());
        assert!(validate_call_id(&format!("{nonce}:abc-123")).is_ok());
        assert!(validate_call_id("short:1").is_err());
        assert!(validate_call_id(&format!("{}:1", "A".repeat(32))).is_err());
        assert!(validate_call_id(&format!("{nonce}:")).is_err());
        assert!(validate_call_id(&format!("{nonce}:{}", "x".repeat(65))).is_err());
        assert!(validate_call_id(&format!("{nonce}:{}", "x".repeat(64))).is_ok());
        assert!(validate_call_id("no-colon").is_err());
        assert!(validate_call_id(&format!("{nonce}:{}", "x".repeat(120))).is_err());
    }

    #[test]
    fn token_shape_and_bearer_parsing() {
        assert!(validate_token_shape("wao_abc"));
        assert!(!validate_token_shape(""));
        assert!(!validate_token_shape("abc"));
        assert!(!validate_token_shape(&format!("wao_{}", "a".repeat(253))));
        let mut headers = HeaderMap::new();
        assert_eq!(bearer_token(&headers), None);
        headers.insert(header::AUTHORIZATION, "Bearer wao_abc".parse().unwrap());
        assert_eq!(bearer_token(&headers), Some("wao_abc"));
        headers.insert(header::AUTHORIZATION, "Basic abc".parse().unwrap());
        assert_eq!(bearer_token(&headers), None);
        let mut headers = HeaderMap::new();
        assert!(!content_type_is_json(&headers));
        headers.insert(
            header::CONTENT_TYPE,
            "application/json; charset=utf-8".parse().unwrap(),
        );
        assert!(content_type_is_json(&headers));
        headers.insert(header::CONTENT_TYPE, "text/plain".parse().unwrap());
        assert!(!content_type_is_json(&headers));
    }

    #[test]
    fn error_splitting_maps_known_codes_and_keeps_unknown_internal() {
        assert_eq!(
            split_error("invalid_params: bad"),
            ("invalid_params", "bad")
        );
        assert_eq!(split_error("boom: nope"), ("internal", "boom: nope"));
        assert_eq!(split_error("plain"), ("internal", "plain"));
        assert_eq!(
            debug_error_code("stale_dispatch: x"),
            ErrorCode::StaleDispatch
        );
        assert_eq!(debug_error_code("not_found: x"), ErrorCode::NotFound);
        assert_eq!(
            debug_error_code("policy_denied: x"),
            ErrorCode::PolicyDenied
        );
        assert_eq!(debug_error_code("other: x"), ErrorCode::Internal);
    }

    #[test]
    fn mcp_launch_config_has_env_only_and_debug_redacts_token() {
        let token = WorkerToken::from_raw("wao_secret_value".to_string());
        let launch = mcp_launch_config(
            PathBuf::from("C:/bin/windagent-runtime-host.exe"),
            "http://127.0.0.1:4567",
            &token,
        );
        assert_eq!(launch.name, "windagent-orch");
        assert_eq!(launch.args, vec!["--mcp-orch".to_string()]);
        assert_eq!(
            launch.env,
            vec![
                (
                    "WINDAGENT_ORCH_URL".to_string(),
                    "http://127.0.0.1:4567".to_string()
                ),
                (
                    "WINDAGENT_ORCH_TOKEN".to_string(),
                    "wao_secret_value".to_string()
                ),
            ]
        );
        let debug = format!("{launch:?}");
        assert!(!debug.contains("wao_secret_value"), "{debug}");
        assert!(debug.contains("***"), "{debug}");
        assert!(launch.args.iter().all(|arg| !arg.contains("wao_")));
    }
}
