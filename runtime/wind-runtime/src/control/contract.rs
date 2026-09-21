//! Typed control-plane contract (WA03.P1.T3/P3).
//!
//! This is the boundary between the transport (`wind-platform::ipc`) and the
//! runtime facades. A [`ControlService`] receives a validated
//! [`ControlRequest`] and returns a [`ControlResponse`]; the wire envelope
//! itself lives in `wind-protocol::control`. The DTOs below are the stable
//! JSON shapes desktop/CLI clients render.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use wind_kernel::{RuntimeError, SessionId};
use wind_protocol::control::{ControlMethod, ControlRequest, ControlResponse, SnapshotWatermark};
use wind_session::SessionView;

/// Default number of events the tail keeps before a cursor is considered
/// expired. Durable history still exists; the window bounds in-memory tail
/// replay and keeps a slow subscriber honest.
pub const DEFAULT_TAIL_RETENTION: u64 = 10_000;
/// Hard cap on one tail batch (backpressure for a slow subscriber).
pub const MAX_TAIL_BATCH: u64 = 1_000;
/// Default tail batch size when the client does not ask.
pub const DEFAULT_TAIL_BATCH: u64 = 200;

/// Implemented by the runtime-backed service and by test doubles.
pub trait ControlService: Send + Sync {
    /// Handle one validated request. The service never panics on bad input:
    /// it returns a failure response.
    fn handle(&self, request: &ControlRequest) -> ControlResponse;

    /// Wire protocol version this service speaks.
    fn protocol_version(&self) -> u32 {
        wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION
    }
}

/// Redacted health snapshot of the host.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HealthView {
    pub status: String,
    pub pid: u32,
    pub host_generation: u64,
    pub protocol_version: u32,
    pub schema_version: u32,
    pub task_count: u64,
    pub emergency_stopped: bool,
    pub recovery: Value,
}

/// Stable JSON view of one durable session and its optional latest domain task.
/// A session is never presented as a task outcome.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskView {
    pub session_id: String,
    pub session_state: String,
    /// Protocol-v1 compatibility alias for `session_id`. It is a navigation
    /// handle only and must never be interpreted as a domain task identity.
    pub task_id: String,
    /// Protocol-v1 compatibility alias for `session_state`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain_task_state: Option<String>,
    pub revision: u64,
    pub workspace_id: String,
    pub mode: String,
    pub forked_from: Option<String>,
    pub archived_at: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub last_sequence: u64,
    pub turns: u64,
    pub tasks: u64,
    pub agents: u64,
    pub nonterminal_turns: u64,
    pub artifacts: u64,
}

impl TaskView {
    pub fn from_session(view: &SessionView) -> Self {
        Self {
            session_id: view.session_id.as_str().to_string(),
            session_state: view.state.as_str().to_string(),
            task_id: view.session_id.as_str().to_string(),
            state: view.state.as_str().to_string(),
            domain_task_id: None,
            domain_task_state: None,
            revision: view.revision,
            workspace_id: view.workspace_id.as_str().to_string(),
            mode: view.mode.as_str().to_string(),
            forked_from: view
                .forked_from_session_id
                .as_ref()
                .map(|id| id.to_string()),
            archived_at: view
                .archived_at
                .as_ref()
                .map(|timestamp| timestamp.to_rfc3339_utc()),
            created_at: view.created_at.to_rfc3339_utc(),
            updated_at: view.updated_at.to_rfc3339_utc(),
            last_sequence: view.last_sequence,
            turns: view.turns.len() as u64,
            tasks: view.tasks.len() as u64,
            agents: view.agents.len() as u64,
            nonterminal_turns: view.nonterminal_turns,
            artifacts: view.artifacts,
        }
    }
}

/// Compact list entry for `task_list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskSummaryView {
    pub session_id: String,
    pub session_state: String,
    pub revision: u64,
    pub workspace_id: String,
    pub archived: bool,
    pub last_sequence: u64,
    pub created_at: String,
    pub updated_at: String,
}

/// Snapshot result: the authoritative view plus the watermark it was read at.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotView {
    pub task: TaskView,
    pub watermark: SnapshotWatermark,
}

/// Build a typed control failure response.
pub fn failure(request: &ControlRequest, error: RuntimeError) -> ControlResponse {
    ControlResponse::failure(request.request_id.clone(), error)
}

/// Build a typed control success response.
pub fn success(request: &ControlRequest, value: Value) -> ControlResponse {
    ControlResponse::success(request.request_id.clone(), value)
}

/// Parse the `task_id` payload field into a canonical session id.
pub fn task_id(request: &ControlRequest) -> Result<SessionId, RuntimeError> {
    match request
        .payload
        .get("task_id")
        .and_then(|value| value.as_str())
    {
        Some(raw) => SessionId::new(raw)
            .map_err(|error| malformed(request, format!("invalid task_id: {error}"))),
        None => Err(malformed(request, "missing required field task_id")),
    }
}

/// Build a `ProtocolError` attributed to the request.
pub fn malformed(request: &ControlRequest, message: impl Into<String>) -> RuntimeError {
    RuntimeError::new(
        wind_kernel::ErrorCode::ProtocolError,
        message,
        request.request_id.as_str(),
    )
}

/// Build a typed error with an explicit code.
pub fn error(
    request: &ControlRequest,
    code: wind_kernel::ErrorCode,
    message: impl Into<String>,
) -> RuntimeError {
    RuntimeError::new(code, message, request.request_id.as_str())
}

/// Whether the method is a read-only projection.
pub fn is_read(method: ControlMethod) -> bool {
    !method.is_mutating()
}
