//! Runtime-backed control service (WA03.P1.T3, P2.T4; WP03).
//!
//! [`RuntimeControl`] is the only place that turns a control request into
//! runtime facade calls. It owns the command allowlist, the durable idempotency
//! response cache (payload digest + conflict), the snapshot watermark/tail
//! reads and the emergency-stop gate. It never exposes storage, providers or
//! the gateway.
//!
//! WP03 connects a typed goal to the coding loop: `task_create` with a `goal`
//! (or the explicit `task_execute`) runs `AgentFacade::coding_task` and returns
//! the real deliverable â€” changed files, a bounded patch and the deterministic
//! verification result â€” not just a session state.

use crate::bootstrap::error::AppError;
use crate::control::contract::{
    error, failure, malformed, success, ControlService, HealthView, SnapshotView, TaskSummaryView,
    TaskView, DEFAULT_TAIL_BATCH, DEFAULT_TAIL_RETENTION, MAX_TAIL_BATCH,
};
use crate::control::execution::{spawn_execution_worker, ExecutionCancels};
use crate::WindRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wind_kernel::{ErrorCode, RuntimeError, SessionId};
use wind_protocol::control::{
    ControlEvent, ControlMethod, ControlRequest, ControlResponse, EventTail, SnapshotWatermark,
};
use wind_protocol::CommandReceipt;

/// A replayed response plus the digest of the payload that produced it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct IdempotencyRecord {
    digest: String,
    response: ControlResponse,
}

/// Outcome of looking a mutating request up in the idempotency store.
enum IdempotencyLookup {
    Miss,
    Replay(ControlResponse),
    Conflict,
}

/// Control service over one live runtime.
pub struct RuntimeControl {
    runtime: Arc<WindRuntime>,
    workspace_root: PathBuf,
    generation: u64,
    emergency_stopped: AtomicBool,
    cache: Mutex<BTreeMap<String, IdempotencyRecord>>,
    idempotency_path: PathBuf,
    workspaces: Mutex<BTreeMap<String, PathBuf>>,
    cancels: Arc<ExecutionCancels>,
}

impl RuntimeControl {
    pub fn new(runtime: Arc<WindRuntime>, workspace_root: PathBuf, generation: u64) -> Self {
        let idempotency_path = idempotency_path(&workspace_root);
        // A durable store survives a host restart: same key + same payload
        // replays the original outcome, same key + a different payload is a
        // conflict (AC02).
        let cache = load_idempotency(&idempotency_path);
        let cancels = Arc::new(ExecutionCancels::default());
        let control = Self {
            runtime,
            workspace_root,
            generation,
            emergency_stopped: AtomicBool::new(false),
            cache: Mutex::new(cache),
            idempotency_path,
            workspaces: Mutex::new(BTreeMap::new()),
            cancels: Arc::clone(&cancels),
        };
        // A host restart drains submissions that were durably QUEUED. Work
        // observed RUNNING is classified by the facade as reconciliation-only
        // and is never blindly re-executed.
        if let Ok(queued) = control.runtime.agents.recover_control_executions() {
            for operation_id in queued {
                let runtime = Arc::clone(&control.runtime);
                let cancels = Arc::clone(&cancels);
                let _ = spawn_execution_worker(runtime, cancels, operation_id);
            }
        }
        control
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

    /// Canonical digest of the typed payload (sha256 over the ordered JSON).
    fn payload_digest(request: &ControlRequest) -> String {
        let mut hasher = Sha256::new();
        hasher.update(serde_json::to_vec(&request.payload).unwrap_or_default());
        to_hex(&hasher.finalize())
    }

    fn lookup(&self, request: &ControlRequest) -> IdempotencyLookup {
        let Some(key) = Self::cache_key(request) else {
            return IdempotencyLookup::Miss;
        };
        let digest = Self::payload_digest(request);
        let guard = match self.cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        match guard.get(&key) {
            None => IdempotencyLookup::Miss,
            Some(record) if record.digest == digest => {
                let mut cached = record.response.clone();
                cached.request_id = request.request_id.clone();
                IdempotencyLookup::Replay(cached)
            }
            Some(_) => IdempotencyLookup::Conflict,
        }
    }

    fn remember(&self, request: &ControlRequest, response: &ControlResponse) {
        let Some(key) = Self::cache_key(request) else {
            return;
        };
        let digest = Self::payload_digest(request);
        let mut guard = match self.cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        guard.insert(
            key,
            IdempotencyRecord {
                digest,
                response: response.clone(),
            },
        );
        // Best-effort durability: a write failure never fails the operation,
        // it only means the record will not survive a restart.
        persist_idempotency(&self.idempotency_path, &guard);
    }

    fn remember_workspace(&self, session_id: &SessionId, workspace_root: &Path) {
        if let Ok(mut guard) = self.workspaces.lock() {
            guard.insert(
                session_id.as_str().to_string(),
                workspace_root.to_path_buf(),
            );
        }
    }

    fn workspace_for(&self, session_id: &SessionId) -> PathBuf {
        self.workspaces
            .lock()
            .ok()
            .and_then(|guard| guard.get(session_id.as_str()).cloned())
            .unwrap_or_else(|| self.workspace_root.clone())
    }

    fn dispatch(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        match request.method {
            ControlMethod::Health => self.health(request),
            ControlMethod::TaskCreate => self.task_create(request),
            ControlMethod::TaskExecute => self.task_execute(request),
            ControlMethod::ExecutionGet => self.execution_get(request),
            ControlMethod::ExecutionCancel => self.execution_cancel(request),
            ControlMethod::ExecutionReconcile => self.execution_reconcile(request),
            ControlMethod::TaskGet => self.task_get(request),
            ControlMethod::TaskList => self.task_list(request),
            ControlMethod::TaskStart
            | ControlMethod::TaskPause
            | ControlMethod::TaskResume
            | ControlMethod::TaskComplete
            | ControlMethod::TaskCancel => self.task_lifecycle(request),
            ControlMethod::TaskSnapshot => self.task_snapshot(request),
            ControlMethod::TaskSubscribe => self.task_subscribe(request),
            ControlMethod::SettingsGet => self.settings_get(request),
            ControlMethod::GrantsGet => self.grants_get(request),
            ControlMethod::CredentialPut => self.credential_put(request),
            ControlMethod::CredentialStatus => self.credential_status(request),
            ControlMethod::CredentialDelete => self.credential_delete(request),
            ControlMethod::EmergencyStop => self.emergency_stop(request),
            ControlMethod::IntegrationStatus => self.integration_status(request),
            ControlMethod::IntegrationDispatch => self.integration_dispatch(request),
            ControlMethod::IntegrationGet => self.integration_get(request),
            ControlMethod::IntegrationReconcile => self.integration_reconcile(request),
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
        // Fail closed on a malformed goal before creating any durable state.
        let goal = match request.payload.get("goal").and_then(|value| value.as_str()) {
            Some(goal) if goal.trim().is_empty() => {
                return Err(error(
                    request,
                    ErrorCode::InvalidCommand,
                    "task_create goal must not be empty",
                ))
            }
            other => other.map(str::to_string),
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
        self.remember_workspace(&session_id, &workspace_root);

        let Some(goal) = goal else {
            return self.task_view(request, &session_id);
        };
        // A bare goal keeps the original control-plane contract: creating a task
        // only records it in `CREATED`. The coding loop runs solely on an
        // explicit execution request â€” a `verify` plan or `execute: true` â€” so a
        // create never touches the model/router before the caller asked.
        if !explicit_execution(request) {
            return self.task_view(request, &session_id);
        }
        // Compatibility wrapper: explicit execution now durably accepts work
        // and returns its identity. Execution is owned by a background worker,
        // never by this IPC request.
        self.ensure_started(request, &session_id)?;
        let accepted = self.submit_coding(request, &session_id, &goal, &workspace_root)?;
        let mut value = self.task_view(request, &session_id)?;
        if let Value::Object(map) = &mut value {
            map.insert("execution".to_string(), accepted);
        }
        Ok(value)
    }

    fn task_execute(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let session_id = crate::control::contract::task_id(request)?;
        let goal = request
            .payload
            .get("goal")
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|goal| !goal.is_empty())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "task_execute requires a non-empty goal",
                )
            })?
            .to_string();
        let workspace_root = self.workspace_for(&session_id);
        self.ensure_started(request, &session_id)?;
        self.submit_coding(request, &session_id, &goal, &workspace_root)
    }

    /// Commit acceptance, then schedule an independently-lived worker.
    fn submit_coding(
        &self,
        request: &ControlRequest,
        session_id: &SessionId,
        goal: &str,
        workspace_root: &Path,
    ) -> Result<Value, RuntimeError> {
        let verify = verify_plan(request)?;
        let key = request
            .idempotency_key
            .as_ref()
            .map(|key| key.as_str())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "task_execute requires idempotency_key",
                )
            })?;
        let accepted = self
            .runtime
            .agents
            .accept_coding_execution(session_id, goal, workspace_root, verify, key)
            .map_err(|app| map_app(request, app))?;
        let operation_id = accepted.operation_id.clone();
        let runtime = Arc::clone(&self.runtime);
        let cancels = Arc::clone(&self.cancels);
        spawn_execution_worker(runtime, cancels, operation_id).map_err(|spawn| {
            error(
                request,
                ErrorCode::Internal,
                format!("worker spawn failed after durable acceptance: {spawn}"),
            )
        })?;
        Ok(json!({
            "session_id": accepted.session_id.as_str(),
            "session_state": "ACTIVE",
            "task_id": Value::Null,
            "task_state": Value::Null,
            "operation_id": accepted.operation_id,
            "turn_id": accepted.turn_id.as_str(),
            "execution_state": accepted.state,
            "accepted": true,
        }))
    }

    fn execution_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let operation_id = request
            .payload
            .get("operation_id")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed(request, "operation_id must be a string"))?;
        let view = self
            .runtime
            .agents
            .coding_execution(operation_id)
            .map_err(|app| map_app(request, app))?
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::NotFound,
                    format!("execution {operation_id} was not found"),
                )
            })?;
        to_value(request, &view)
    }

    /// Durable cancel request. The ACK records the request; it never claims the
    /// effect stopped. A running worker is signalled after the durable write.
    fn execution_cancel(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let operation_id = request
            .payload
            .get("operation_id")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed(request, "operation_id must be a string"))?;
        let reason = request.payload.get("reason").and_then(Value::as_str);
        let ack = self
            .runtime
            .agents
            .cancel_coding_execution(operation_id, reason)
            .map_err(|app| map_app(request, app))?;
        let signalled = if ack.signal_required {
            self.cancels.signal(operation_id)
        } else {
            false
        };
        let mut value = to_value(request, &ack.execution)?;
        if let Value::Object(map) = &mut value {
            map.insert("signal_required".to_string(), json!(ack.signal_required));
            map.insert("worker_signalled".to_string(), json!(signalled));
        }
        Ok(value)
    }

    /// Resolve a quarantined execution from durable evidence. The decision is
    /// persisted; a second call reports the recorded decision.
    fn execution_reconcile(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let operation_id = request
            .payload
            .get("operation_id")
            .and_then(Value::as_str)
            .ok_or_else(|| malformed(request, "operation_id must be a string"))?;
        let view = self
            .runtime
            .agents
            .reconcile_coding_execution(operation_id)
            .map_err(|app| map_app(request, app))?;
        // A requeued execution is ready work: the control plane owns worker
        // spawn, exactly as it does for durable acceptance.
        if view.decision == "requeued" {
            let runtime = Arc::clone(&self.runtime);
            let cancels = Arc::clone(&self.cancels);
            let operation_id = view.operation_id.clone();
            spawn_execution_worker(runtime, cancels, operation_id).map_err(|spawn| {
                error(
                    request,
                    ErrorCode::Internal,
                    format!("worker spawn failed after reconciliation: {spawn}"),
                )
            })?;
        }
        to_value(request, &view)
    }

    /// Transition CREATED -> ACTIVE, tolerating an already-active session.
    fn ensure_started(
        &self,
        request: &ControlRequest,
        session_id: &SessionId,
    ) -> Result<(), RuntimeError> {
        match self.runtime.sessions.start(session_id, None) {
            Ok(_) => Ok(()),
            Err(app) => {
                let mapped = map_app(request, app);
                if mapped.code == ErrorCode::InvalidTransition {
                    Ok(())
                } else {
                    Err(mapped)
                }
            }
        }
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
                session_id: summary.session_id.as_str().to_string(),
                session_state: summary.state.as_str().to_string(),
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
            ControlMethod::TaskComplete => self.runtime.sessions.complete(&session_id, key),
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

    /// `credential_put`: store a provider credential in the OS credential
    /// manager (P02 item 9 / A02). The plaintext value is never echoed, never
    /// logged and never written to the workspace.
    fn credential_put(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let provider = credential_provider(request)?;
        let secret = request
            .payload
            .get("secret")
            .and_then(|value| value.as_str())
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "credential_put requires a non-empty secret",
                )
            })?;
        self.runtime
            .models
            .set_credential(&provider, secret)
            .map_err(|app| map_app(request, app))?;
        Ok(json!({
            "provider": provider,
            "present": true,
            "backend": self.runtime.models.credential_backend(),
        }))
    }

    /// `credential_status`: presence and backend only; never the value.
    fn credential_status(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let provider = credential_provider(request)?;
        let present = self
            .runtime
            .models
            .has_credential(&provider)
            .map_err(|app| map_app(request, app))?;
        let instances: Vec<Value> = self
            .runtime
            .models
            .providers_config()
            .instances
            .iter()
            .filter(|instance| {
                instance
                    .credential_ref
                    .as_deref()
                    .map(|reference| credential_reference_name(reference) == provider)
                    .unwrap_or(false)
            })
            .map(|instance| {
                json!({
                    "instance_id": instance.id,
                    "credential_present": self.runtime.models.credential_present(&instance.id),
                })
            })
            .collect();
        Ok(json!({
            "provider": provider,
            "present": present,
            "backend": self.runtime.models.credential_backend(),
            "instances": instances,
        }))
    }

    /// `credential_delete`: remove the credential (idempotent).
    fn credential_delete(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        let provider = credential_provider(request)?;
        self.runtime
            .models
            .delete_credential(&provider)
            .map_err(|app| map_app(request, app))?;
        Ok(json!({
            "provider": provider,
            "present": false,
            "backend": self.runtime.models.credential_backend(),
        }))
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

    fn integration_status(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        crate::control::integration::status(&self.runtime, self.generation, request)
    }

    fn integration_dispatch(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        crate::control::integration::dispatch(&self.runtime, self.generation, request)
    }

    fn integration_get(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        crate::control::integration::get(&self.runtime, request)
    }

    fn integration_reconcile(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        crate::control::integration::reconcile(&self.runtime, request)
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
        // The emergency-stop gate is checked before any cached replay: a stale
        // success must never bypass an operator stop.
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
        if request.method.is_mutating() && request.method != ControlMethod::TaskExecute {
            match self.lookup(request) {
                IdempotencyLookup::Replay(response) => return response,
                IdempotencyLookup::Conflict => {
                    return failure(
                        request,
                        error(
                            request,
                            ErrorCode::IdempotencyPayloadMismatch,
                            "idempotency_key was already used with a different payload",
                        ),
                    )
                }
                IdempotencyLookup::Miss => {}
            }
        }
        match self.dispatch(request) {
            Ok(value) => {
                let response = success(request, value);
                if request.method.is_mutating() && request.method != ControlMethod::TaskExecute {
                    self.remember(request, &response);
                }
                response
            }
            Err(error) => failure(request, error),
        }
    }
}

/// The credential namespace a `credential_*` method addresses. The name is
/// used verbatim as the OS-store entry name, so it must satisfy the secret
/// reference character set before anything is written.
fn credential_provider(request: &ControlRequest) -> Result<String, RuntimeError> {
    let provider = request
        .payload
        .get("provider")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                "credential method requires a non-empty provider",
            )
        })?;
    let valid = provider.len() <= 128
        && provider
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
    if !valid {
        return Err(error(
            request,
            ErrorCode::InvalidCommand,
            "provider must be at most 128 characters of [A-Za-z0-9._-]",
        ));
    }
    Ok(provider.to_string())
}

/// The OS-store name a configured reference points at: `secret://name` or a
/// bare name (the default scheme). `env://` references have no OS entry.
fn credential_reference_name(reference: &str) -> String {
    if reference.starts_with("env://") {
        return String::new();
    }
    reference
        .strip_prefix("secret://")
        .unwrap_or(reference)
        .to_string()
}

/// Whether `task_create` was explicitly asked to run the coding loop now: a
/// `verify` plan or an `execute: true` flag. Without one, `task_create` only
/// records the task in `CREATED`.
fn explicit_execution(request: &ControlRequest) -> bool {
    request.payload.get("verify").is_some()
        || request
            .payload
            .get("execute")
            .and_then(|value| value.as_bool())
            .unwrap_or(false)
}

fn verify_plan(request: &ControlRequest) -> Result<Option<(String, Vec<String>)>, RuntimeError> {
    let Some(verify) = request.payload.get("verify") else {
        return Ok(None);
    };
    let command = verify
        .get("command")
        .and_then(|value| value.as_str())
        .filter(|command| !command.trim().is_empty())
        .ok_or_else(|| {
            error(
                request,
                ErrorCode::InvalidCommand,
                "verify.command must be a non-empty string",
            )
        })?;
    let args = verify
        .get("args")
        .and_then(|value| value.as_array())
        .map(|values| {
            values
                .iter()
                .filter_map(|value| value.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(Some((command.to_string(), args)))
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

fn to_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Durable idempotency store path: `<workspace>/.wind/control/idempotency.json`.
fn idempotency_path(workspace_root: &Path) -> PathBuf {
    workspace_root
        .join(".wind")
        .join("control")
        .join("idempotency.json")
}

fn load_idempotency(path: &Path) -> BTreeMap<String, IdempotencyRecord> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return BTreeMap::new();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

fn persist_idempotency(path: &Path, cache: &BTreeMap<String, IdempotencyRecord>) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
    }
    let Ok(encoded) = serde_json::to_vec(cache) else {
        return;
    };
    let temporary = path.with_extension("json.tmp");
    if std::fs::write(&temporary, encoded).is_ok() {
        let _ = std::fs::rename(&temporary, path);
    }
}
