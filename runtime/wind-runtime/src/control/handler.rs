//! Runtime-backed control service (WA03.P1.T3, P2.T4).
//!
//! [`RuntimeControl`] is the only place that turns a control request into
//! runtime facade calls. It owns the command allowlist, the idempotency
//! response cache, the snapshot watermark/tail reads and the emergency-stop
//! gate. It never exposes storage, providers or the gateway.

use crate::bootstrap::error::AppError;
use crate::control::contract::{
    error, failure, malformed, success, ControlService, HealthView, SnapshotView, TaskSummaryView,
    TaskView, DEFAULT_TAIL_BATCH, DEFAULT_TAIL_RETENTION, MAX_TAIL_BATCH,
};
use crate::WindRuntime;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wind_kernel::{ErrorCode, RuntimeError, SessionId};
use wind_protocol::control::{
    ControlEvent, ControlMethod, ControlRequest, ControlResponse, EventTail, SnapshotWatermark,
};
use wind_protocol::CommandReceipt;

/// Control service over one live runtime.
pub struct RuntimeControl {
    runtime: Arc<WindRuntime>,
    workspace_root: PathBuf,
    generation: u64,
    emergency_stopped: AtomicBool,
    cache: Mutex<BTreeMap<String, ControlResponse>>,
}

impl RuntimeControl {
    pub fn new(runtime: Arc<WindRuntime>, workspace_root: PathBuf, generation: u64) -> Self {
        Self {
            runtime,
            workspace_root,
            generation,
            emergency_stopped: AtomicBool::new(false),
            cache: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn workspace_root(&self) -> &std::path::Path {
        &self.workspace_root
    }

    pub fn emergency_stopped(&self) -> bool {
        self.emergency_stopped.load(Ordering::SeqCst)
    }

    fn cache_key(request: &ControlRequest) -> Option<String> {
        request
            .idempotency_key
            .as_ref()
            .map(|key| format!("{}|{}", request.method.as_str(), key.as_str()))
    }

    fn cached(&self, request: &ControlRequest) -> Option<ControlResponse> {
        let key = Self::cache_key(request)?;
        let guard = self.cache.lock().ok()?;
        let mut cached = guard.get(&key)?.clone();
        cached.request_id = request.request_id.clone();
        Some(cached)
    }

    fn remember(&self, request: &ControlRequest, response: &ControlResponse) {
        if let Some(key) = Self::cache_key(request) {
            if let Ok(mut guard) = self.cache.lock() {
                guard.insert(key, response.clone());
            }
        }
    }

    fn dispatch(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        match request.method {
            ControlMethod::Health => self.health(request),
            ControlMethod::TaskCreate => self.task_create(request),
            ControlMethod::TaskGet => self.task_get(request),
            ControlMethod::TaskList => self.task_list(request),
            ControlMethod::TaskStart
            | ControlMethod::TaskPause
            | ControlMethod::TaskResume
            | ControlMethod::TaskCancel => self.task_lifecycle(request),
            ControlMethod::TaskSnapshot => self.task_snapshot(request),
            ControlMethod::TaskSubscribe => self.task_subscribe(request),
            ControlMethod::SettingsGet => self.settings_get(request),
            ControlMethod::GrantsGet => self.grants_get(request),
            ControlMethod::EmergencyStop => self.emergency_stop(request),
        }
    }

    fn health(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let tasks = self
            .runtime
            .sessions
            .list(true)
            .map_err(|app| map_app(request, app))?;
        let view = HealthView {
            status: "READY".to_string(),
            pid: std::process::id(),
            host_generation: self.generation,
            protocol_version: wind_protocol::control::CURRENT_CONTROL_PROTOCOL_VERSION,
            schema_version: wind_protocol::SCHEMA_VERSION,
            task_count: tasks.len() as u64,
            emergency_stopped: self.emergency_stopped(),
            recovery: self.runtime.recovery().to_json(),
        };
        to_value(request, &view)
    }

    fn task_create(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let mode = match request.payload.get("mode").and_then(|value| value.as_str()) {
            Some(mode @ ("new" | "existing")) => mode,
            _ => {
                return Err(error(
                    request,
                    ErrorCode::InvalidCommand,
                    "task_create mode must be \"new\" or \"existing\"",
                ))
            }
        };
        let workspace_root = request
            .payload
            .get("workspace_root")
            .and_then(|value| value.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.workspace_root.clone());
        let key = request.idempotency_key.as_ref().map(|key| key.as_str());
        let receipt = self
            .runtime
            .sessions
            .create_for_workspace(&workspace_root, mode, key)
            .map_err(|app| map_app(request, app))?;
        let session_id = session_id_from_receipt(request, &receipt)?;
        self.task_view(request, &session_id)
    }

    fn task_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session_id = crate::control::contract::task_id(request)?;
        self.task_view(request, &session_id)
    }

    fn task_list(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let include_archived = request
            .payload
            .get("include_archived")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
        let sessions = self
            .runtime
            .sessions
            .list(include_archived)
            .map_err(|app| map_app(request, app))?;
        let views: Vec<TaskSummaryView> = sessions
            .iter()
            .map(|summary| TaskSummaryView {
                task_id: summary.session_id.as_str().to_string(),
                state: summary.state.as_str().to_string(),
                revision: summary.revision,
                workspace_id: summary.workspace_id.as_str().to_string(),
                archived: summary.archived_at.is_some(),
                last_sequence: summary.last_sequence,
                created_at: summary.created_at.to_rfc3339_utc(),
                updated_at: summary.updated_at.to_rfc3339_utc(),
            })
            .collect();
        to_value(request, &views)
    }

    fn task_lifecycle(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session_id = crate::control::contract::task_id(request)?;
        let key = request.idempotency_key.as_ref().map(|key| key.as_str());
        let receipt = match request.method {
            ControlMethod::TaskStart => self.runtime.sessions.start(&session_id, key),
            ControlMethod::TaskPause => self.runtime.sessions.pause(&session_id, key),
            ControlMethod::TaskResume => self.runtime.sessions.resume(&session_id, key),
            ControlMethod::TaskCancel => self.runtime.sessions.cancel(&session_id, key),
            _ => unreachable!("task_lifecycle only handles lifecycle methods"),
        }
        .map_err(|app| map_app(request, app))?;
        if let Some(rejection) = receipt.error.clone() {
            return Err(rejection);
        }
        self.task_view(request, &session_id)
    }

    fn task_snapshot(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session_id = crate::control::contract::task_id(request)?;
        let view = self
            .runtime
            .sessions
            .show(&session_id)
            .map_err(|app| map_app(request, app))?;
        let snapshot = SnapshotView {
            watermark: SnapshotWatermark {
                task_id: session_id,
                sequence: view.last_sequence,
                generation: self.generation,
            },
            task: TaskView::from_session(&view),
        };
        to_value(request, &snapshot)
    }

    fn task_subscribe(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session_id = crate::control::contract::task_id(request)?;
        let after = request
            .payload
            .get("after_sequence")
            .and_then(|value| value.as_u64())
            .ok_or_else(|| malformed(request, "after_sequence must be an unsigned integer"))?;
        let retention = request
            .payload
            .get("retention")
            .and_then(|value| value.as_u64())
            .unwrap_or(DEFAULT_TAIL_RETENTION);
        let batch = request
            .payload
            .get("max_events")
            .and_then(|value| value.as_u64())
            .unwrap_or(DEFAULT_TAIL_BATCH)
            .clamp(1, MAX_TAIL_BATCH);

        let view = self
            .runtime
            .sessions
            .show(&session_id)
            .map_err(|app| map_app(request, app))?;
        let last = view.last_sequence;
        let floor = last.saturating_sub(retention);
        let cursor_expired = after < floor.saturating_sub(1) && after < last;
        let events = if cursor_expired || after >= last {
            Vec::new()
        } else {
            self.runtime
                .sessions
                .history(&session_id, after, batch)
                .map_err(|app| map_app(request, app))?
        };
        let control_events: Vec<ControlEvent> = events
            .into_iter()
            .filter_map(|event| {
                let sequence = event.sequence?;
                Some(ControlEvent {
                    task_id: session_id.clone(),
                    sequence,
                    event,
                })
            })
            .collect();
        let highest = control_events
            .last()
            .map(|event| event.sequence)
            .unwrap_or(after);
        let tail = EventTail {
            watermark: SnapshotWatermark {
                task_id: session_id,
                sequence: last,
                generation: self.generation,
            },
            has_more: highest < last && !cursor_expired,
            events: control_events,
            cursor_expired,
        };
        to_value(request, &tail)
    }

    fn settings_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let _ = request;
        let value = json!({
            "effective": self.runtime.config().to_safe_json(),
            "selected_model": self.runtime.models.selected_model(),
            "router_backed": self.runtime.models.router_backed(),
            "providers": self.runtime.models.providers_config().to_safe_json(),
            "tool_policy": self.runtime.tools.policy_summary(),
        });
        Ok(value)
    }

    fn grants_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let pending = self
            .runtime
            .tools
            .pending_approvals()
            .map_err(|app| map_app(request, app))?;
        let requests: Vec<Value> = pending
            .iter()
            .map(|row| {
                json!({
                    "approval_id": row.approval_id,
                    "operation_id": row.operation_id,
                    "state": "pending",
                })
            })
            .collect();
        let value = json!({
            "tool_policy": self.runtime.tools.policy_summary(),
            "pending_approvals": requests,
        });
        Ok(value)
    }

    fn emergency_stop(&self, _request: &ControlRequest) -> Result<Value, RuntimeError> {
        let already = self.emergency_stopped.swap(true, Ordering::SeqCst);
        // Revoke pending approval grants through the security owner so nothing
        // can proceed on the strength of an old approval.
        let mut revoked = 0u64;
        if let Ok(pending) = self.runtime.tools.pending_approvals() {
            for row in pending {
                if self
                    .runtime
                    .tools
                    .decide_approval(&row.approval_id, false, Some("emergency stop"))
                    .is_ok()
                {
                    revoked += 1;
                }
            }
        }
        Ok(json!({
            "emergency_stopped": true,
            "already_stopped": already,
            "revoked_approvals": revoked,
            "in_flight_effects": "unknown",
        }))
    }

    fn task_view(
        &self,
        request: &ControlRequest,
        session_id: &SessionId,
    ) -> Result<Value, RuntimeError> {
        let view = self
            .runtime
            .sessions
            .show(session_id)
            .map_err(|app| map_app(request, app))?;
        to_value(request, &TaskView::from_session(&view))
    }
}

impl ControlService for RuntimeControl {
    fn handle(&self, request: &ControlRequest) -> ControlResponse {
        if let Err(contract) = request.validate() {
            return failure(
                request,
                error(request, ErrorCode::ProtocolError, contract.to_string()),
            );
        }
        if request.method.is_mutating() {
            if let Some(cached) = self.cached(request) {
                return cached;
            }
        }
        if self.emergency_stopped()
            && request.method.is_mutating()
            && request.method != ControlMethod::EmergencyStop
        {
            return failure(
                request,
                error(
                    request,
                    ErrorCode::Cancelled,
                    "emergency stop is active; mutating dispatch is stopped",
                ),
            );
        }
        match self.dispatch(request) {
            Ok(value) => {
                let response = success(request, value);
                if request.method.is_mutating() {
                    self.remember(request, &response);
                }
                response
            }
            Err(error) => failure(request, error),
        }
    }
}

fn to_value<T: serde::Serialize>(
    request: &ControlRequest,
    value: &T,
) -> Result<Value, RuntimeError> {
    serde_json::to_value(value).map_err(|serde| {
        error(
            request,
            ErrorCode::Internal,
            format!("encode failure: {serde}"),
        )
    })
}

fn session_id_from_receipt(
    request: &ControlRequest,
    receipt: &CommandReceipt,
) -> Result<SessionId, RuntimeError> {
    if let Some(rejection) = &receipt.error {
        return Err(rejection.clone());
    }
    let raw = receipt
        .result
        .as_ref()
        .and_then(|value| value.get("session_id"))
        .and_then(|value| value.as_str())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::Internal,
                "session.create receipt is missing session_id",
            )
        })?;
    SessionId::new(raw).map_err(|id| {
        error(
            request,
            ErrorCode::Internal,
            format!("session.create returned an invalid id: {id}"),
        )
    })
}

fn map_app(request: &ControlRequest, app: AppError) -> RuntimeError {
    let correlation = request.request_id.as_str();
    match app {
        AppError::Rejected(error) => error,
        AppError::Storage(storage) => {
            RuntimeError::new(storage.code(), storage.to_string(), correlation)
        }
        AppError::Workspace(wind_workspace::WorkspaceError::Storage(storage)) => {
            RuntimeError::new(storage.code(), storage.to_string(), correlation)
        }
        AppError::Session(wind_session::SessionError::Storage(storage)) => {
            RuntimeError::new(storage.code(), storage.to_string(), correlation)
        }
        AppError::Session(wind_session::SessionError::Domain(domain)) => {
            domain.to_runtime(correlation)
        }
        other => RuntimeError::new(
            ErrorCode::Internal,
            format!("runtime failure: {other}"),
            correlation,
        ),
    }
}
