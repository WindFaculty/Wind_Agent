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

use crate::application::mission::{MissionService, MissionSubmitError};
use crate::bootstrap::error::AppError;
use crate::composition::film_director::FilmDirector;
use crate::control::contract::{
    error, failure, malformed, success, ControlService, HealthView, SnapshotView, TaskSummaryView,
    TaskView, DEFAULT_TAIL_BATCH, DEFAULT_TAIL_RETENTION, MAX_TAIL_BATCH,
};
use crate::control::execution::{spawn_execution_worker, ExecutionCancels, RouterProgressStore};
use crate::WindRuntime;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use wind_adapters::assets::AssetLibrary;
use wind_adapters::film::FilmStudio;
use wind_adapters::projects::{OutputCatalog, SystemFolderOpener};
use wind_kernel::{ErrorCode, RuntimeError, SessionId, SystemClock};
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
    // `pub(crate)`: sibling modules (`control::agent`) project the same runtime
    // and reuse the mission acceptance path instead of rebuilding it.
    pub(crate) runtime: Arc<WindRuntime>,
    pub(crate) workspace_root: PathBuf,
    generation: u64,
    emergency_stopped: AtomicBool,
    cache: Mutex<BTreeMap<String, IdempotencyRecord>>,
    idempotency_path: PathBuf,
    idempotency_error: Option<String>,
    pub(crate) missions: MissionService,
    cancels: Arc<ExecutionCancels>,
    router_progress: RouterProgressStore,
    /// Global Asset Library: metadata rows in this runtime's storage, bytes
    /// under `<runtime_root>/assets`. Built here because the control plane is
    /// the host's only durable entry point (desktop/02-assets).
    assets: AssetLibrary,
    /// Film Studio projects and content rows in this runtime's storage
    /// (desktop/03-film-core).
    films: Arc<FilmStudio>,
    /// Final-output metadata and workspace-scoped file operations
    /// (desktop/04-projects).
    outputs: OutputCatalog,
    /// Film Director: runs stage work through the agent runtime over the
    /// persisted pipeline (desktop/08-film-director).
    director: FilmDirector,
}

impl RuntimeControl {
    pub fn new(runtime: Arc<WindRuntime>, workspace_root: PathBuf, generation: u64) -> Self {
        Self::new_with_router_progress(
            runtime,
            workspace_root,
            generation,
            RouterProgressStore::default(),
        )
    }

    pub fn new_with_router_progress(
        runtime: Arc<WindRuntime>,
        workspace_root: PathBuf,
        generation: u64,
        router_progress: RouterProgressStore,
    ) -> Self {
        let idempotency_path = idempotency_path(&workspace_root);
        // A durable store survives a host restart: same key + same payload
        // replays the original outcome, same key + a different payload is a
        // conflict (AC02).
        let (cache, idempotency_error) = match load_idempotency(&idempotency_path) {
            Ok(cache) => (cache, None),
            Err(reason) => {
                runtime.mark_degraded(format!("control idempotency load failed: {reason}"));
                (BTreeMap::new(), Some(reason))
            }
        };
        let cancels = Arc::new(ExecutionCancels::default());
        let missions = MissionService::new(Arc::clone(&runtime), Arc::clone(&cancels));
        let assets = AssetLibrary::new(
            Arc::clone(&runtime.core.storage),
            runtime.core.storage.paths().runtime_root().join("assets"),
            Arc::new(SystemClock),
        );
        let films = Arc::new(FilmStudio::new(
            Arc::clone(&runtime.core.storage),
            Arc::new(SystemClock),
        ));
        let director = FilmDirector::new(
            Arc::clone(&runtime),
            Arc::clone(&films),
            workspace_root.clone(),
        );
        let outputs = OutputCatalog::new(
            Arc::clone(&runtime.core.storage),
            workspace_root.clone(),
            Arc::new(SystemClock),
            Arc::new(SystemFolderOpener),
        );
        let control = Self {
            runtime,
            workspace_root,
            generation,
            emergency_stopped: AtomicBool::new(false),
            cache: Mutex::new(cache),
            idempotency_path,
            idempotency_error,
            missions,
            cancels: Arc::clone(&cancels),
            router_progress,
            assets,
            films,
            outputs,
            director,
        };
        // WA04: the delegation driver loop, on the same evidence and for the
        // same reason as the control-execution drain below — a sub-agent worker
        // thread must outlive the IPC request that asked for it. The reasoning
        // and the failure handling live in `control::delegation::start_driver`.
        crate::control::delegation::start_driver(&control.runtime);
        // A host restart drains submissions that were durably QUEUED. Work
        // observed RUNNING is classified by the facade as reconciliation-only
        // and is never blindly re-executed. A recovery or spawn failure is
        // never silently dropped: it is recorded and the host reports DEGRADED
        // until a restart proves recovery again.
        match control.runtime.agents.recover_control_executions() {
            Ok(queued) => {
                for operation_id in queued {
                    let runtime = Arc::clone(&control.runtime);
                    let cancels = Arc::clone(&cancels);
                    if let Err(spawn) =
                        spawn_execution_worker(runtime, cancels, operation_id.clone())
                    {
                        control.runtime.mark_degraded(format!(
                            "queued execution {operation_id} could not be scheduled: {spawn}"
                        ));
                        tracing::error!(
                            component = "wind-control",
                            event = "control.execution.spawn_failed",
                            operation_id = %operation_id,
                            error = %spawn,
                            "durably queued execution has no worker"
                        );
                    }
                }
            }
            Err(error) => {
                control
                    .runtime
                    .mark_degraded(format!("control-execution recovery failed: {error}"));
                tracing::error!(
                    component = "wind-control",
                    event = "control.recovery.failed",
                    error = %error,
                    "durable queued executions could not be recovered"
                );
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

    fn remember(&self, request: &ControlRequest, response: &ControlResponse) -> Result<(), String> {
        let Some(key) = Self::cache_key(request) else {
            return Ok(());
        };
        let digest = Self::payload_digest(request);
        let mut guard = match self.cache.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        };
        let mut next = guard.clone();
        next.insert(
            key,
            IdempotencyRecord {
                digest,
                response: response.clone(),
            },
        );
        if let Err(reason) = persist_idempotency(&self.idempotency_path, &next) {
            self.runtime
                .mark_degraded(format!("control idempotency persist failed: {reason}"));
            return Err(reason);
        }
        *guard = next;
        Ok(())
    }

    fn dispatch(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
        match request.method {
            ControlMethod::Health => self.health(request),
            ControlMethod::MissionSubmit => self.mission_submit(request),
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
            ControlMethod::SettingsSet => self.settings_set(request),
            ControlMethod::GrantsGet => self.grants_get(request),
            ControlMethod::GrantsDecide => crate::control::grants::decide(&self.runtime, request),
            ControlMethod::UsageGet => crate::control::usage::totals(&self.runtime, request),
            ControlMethod::RouterDashboardGet => {
                crate::control::router::dashboard(&self.runtime, request)
            }
            ControlMethod::RouterHealthGet => {
                crate::control::router::health(&self.runtime, request)
            }
            ControlMethod::RouterRequestsList => {
                crate::control::router::requests(&self.runtime, request)
            }
            ControlMethod::RouterRequestGet => {
                crate::control::router::request(&self.runtime, request)
            }
            ControlMethod::CredentialPut => self.credential_put(request),
            ControlMethod::CredentialStatus => self.credential_status(request),
            ControlMethod::CredentialDelete => self.credential_delete(request),
            ControlMethod::EmergencyStop => self.emergency_stop(request),
            ControlMethod::IntegrationStatus => self.integration_status(request),
            ControlMethod::IntegrationDispatch => self.integration_dispatch(request),
            ControlMethod::IntegrationGet => self.integration_get(request),
            ControlMethod::IntegrationReconcile => self.integration_reconcile(request),
            ControlMethod::DelegationSubmit => {
                crate::control::delegation::submit(&self.runtime, &self.workspace_root, request)
            }
            ControlMethod::DelegationGet => crate::control::delegation::get(&self.runtime, request),
            ControlMethod::DelegationCancel => {
                crate::control::delegation::cancel(&self.runtime, request)
            }
            // Desktop V1 agent surface (`control::agent`).
            ControlMethod::AgentSessionsList => self.agent_sessions_list(request),
            ControlMethod::AgentSessionCreate => self.agent_session_create(request),
            ControlMethod::AgentSessionGet => self.agent_session_get(request),
            ControlMethod::AgentSessionDelete => self.agent_session_delete(request),
            ControlMethod::AgentMessagesList => self.agent_messages_list(request),
            ControlMethod::AgentMessageSend => self.agent_message_send(request),
            ControlMethod::AgentTurnCancel => self.agent_turn_cancel(request),
            ControlMethod::AgentSubagentsList => self.agent_subagents_list(request),
            ControlMethod::AgentSubagentGet => self.agent_subagent_get(request),
            ControlMethod::AgentTodosList => self.agent_todos_list(request),
            ControlMethod::AgentToolsList => self.agent_tools_list(request),
            ControlMethod::AgentLogsList => self.agent_logs_list(request),
            ControlMethod::AgentUsageGet => self.agent_usage_get(request),
            ControlMethod::AgentEventsPoll => self.agent_events_poll(request),
            // Global Asset Library (desktop/02-assets). Handlers live in
            // `control::assets.rs`; the dispatch arm stays here, where the
            // allowlist is.
            ControlMethod::AssetsList
            | ControlMethod::AssetsGet
            | ControlMethod::AssetsImport
            | ControlMethod::AssetsUpdate
            | ControlMethod::AssetsDelete
            | ControlMethod::AssetsUsageGet
            | ControlMethod::AssetsVersionsList => {
                crate::control::assets::dispatch(&self.assets, request)
            }
            // Film Studio (desktop/03-film-core). Its handlers live here so
            // this dispatch stays next to the method allowlist.
            ControlMethod::FilmProjectsList
            | ControlMethod::FilmProjectCreate
            | ControlMethod::FilmProjectGet
            | ControlMethod::FilmPipelineGet
            | ControlMethod::FilmPipelineUpdate
            | ControlMethod::FilmStageGet
            | ControlMethod::FilmStoryGet
            | ControlMethod::FilmStorySave
            | ControlMethod::FilmScriptGet
            | ControlMethod::FilmScriptSave
            | ControlMethod::FilmStoryboardList
            | ControlMethod::FilmCharactersList
            | ControlMethod::FilmScenesList
            | ControlMethod::FilmShotsList
            | ControlMethod::FilmShootingGet
            | ControlMethod::FilmEditGet
            | ControlMethod::FilmReviewGet
            | ControlMethod::FilmArtifactsList => {
                crate::control::film::dispatch(&self.films, &self.director, request)
            }
            // Final-output catalog (desktop/04-projects). Path operations are
            // scoped to the workspace selected by the host.
            ControlMethod::ProjectsOutputsList
            | ControlMethod::ProjectsOutputGet
            | ControlMethod::ProjectsOpenFolder
            | ControlMethod::ProjectsExport => {
                crate::control::projects::dispatch(&self.outputs, request)
            }
            ControlMethod::FilmArtifactAttach => crate::control::film::attach(&self.films, request),
            // Recording control (desktop/10-film-recording): typed façade over
            // the integration runtime's capture plugin.
            ControlMethod::RecordingStart
            | ControlMethod::RecordingPause
            | ControlMethod::RecordingResume
            | ControlMethod::RecordingStop
            | ControlMethod::RecordingStatus
            | ControlMethod::RecordingExport => {
                crate::control::recording::dispatch(&self.runtime, self.generation, request)
            }
        }
    }

    /// `task_create` is lifecycle only: it records a durable task in `CREATED`
    /// and never starts a coding turn. Execution is accepted by
    /// `mission_submit` (create + execute) or `task_execute` (existing task).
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

    /// `mission_submit` creates the task and durably accepts its coding
    /// execution as one logical operation. The task, turn and dispatchable
    /// queue row are persisted before `MissionAccepted` returns; if acceptance
    /// cannot be persisted the caller gets an explicit error and no running
    /// mission. Execution itself is owned by a background worker, never by
    /// this IPC request.
    fn mission_submit(&self, request: &ControlRequest) -> Result<Value, RuntimeError> {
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
                    "mission_submit requires a non-empty goal",
                )
            })?
            .to_string();
        let workspace_root = request
            .payload
            .get("workspace_root")
            .and_then(|value| value.as_str())
            .map(PathBuf::from)
            .unwrap_or_else(|| self.workspace_root.clone());
        let key = request
            .idempotency_key
            .as_ref()
            .map(|key| key.as_str())
            .ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "mission_submit requires idempotency_key",
                )
            })?;
        let verify = verify_plan(request)?;
        let accepted = self
            .missions
            .submit_new(&workspace_root, &goal, verify, key)
            .map_err(|failure| map_mission_error(&self.runtime, request, failure))?;
        Ok(json!({
            "session_id": accepted.session_id.as_str(),
            "task_id": accepted.session_id.as_str(),
            "operation_id": accepted.operation_id,
            "turn_id": accepted.turn_id.as_str(),
            "state": accepted.state,
            "accepted": true,
        }))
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
        let verify = verify_plan(request)?;
        let workspace_root = self
            .runtime
            .sessions
            .workspace_root(&session_id)
            .map_err(|app| map_app(request, app))?;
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
            .missions
            .submit_existing(&session_id, &goal, &workspace_root, verify, key)
            .map_err(|failure| map_mission_error(&self.runtime, request, failure))?;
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
        let mut view = self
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
        if let Some(request_id) = self
            .runtime
            .agents
            .latest_active_model_request_id(&view.turn_id)
            .map_err(|app| map_app(request, app))?
        {
            view.router_progress = self.router_progress.get(&request_id);
        }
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
            if let Err(spawn) = spawn_execution_worker(runtime, cancels, operation_id.clone()) {
                self.runtime.mark_degraded(format!(
                    "reconciled execution {operation_id} could not be scheduled: {spawn}"
                ));
                return Err(error(
                    request,
                    ErrorCode::Internal,
                    format!("worker spawn failed after reconciliation: {spawn}"),
                ));
            }
        }
        to_value(request, &view)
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
        if request.method.is_mutating() {
            if let Some(reason) = self.idempotency_error.as_deref() {
                return failure(
                    request,
                    error(
                        request,
                        ErrorCode::StorageError,
                        format!("control idempotency store is unavailable: {reason}"),
                    ),
                );
            }
        }
        // Mission/execution acceptance keeps its idempotency in the durable
        // command layer, so a retry re-runs the acceptance path (which replays
        // the same operation) instead of returning a cached response that
        // might leave queued work without a worker.
        if request.method.is_mutating()
            && !matches!(
                request.method,
                ControlMethod::TaskExecute | ControlMethod::MissionSubmit
            )
        {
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
                if request.method.is_mutating()
                    && !matches!(
                        request.method,
                        ControlMethod::TaskExecute | ControlMethod::MissionSubmit
                    )
                {
                    if let Err(reason) = self.remember(request, &response) {
                        return failure(
                            request,
                            error(
                                request,
                                ErrorCode::StorageError,
                                format!("control idempotency response was not persisted: {reason}"),
                            ),
                        );
                    }
                }
                response
            }
            Err(error) => failure(request, error),
        }
    }
}

// `pub(crate)` so `control::usage` can reuse `map_app`/`to_value` instead of
// growing this file past the 1000-LOC gate in `tests/architecture/file_size.rs`.
mod health;
pub(crate) mod request_support;
mod settings;
use request_support::*;

// The unit tests live in `handler/tests.rs` because this file is at the
// 1000-LOC architecture gate: the agent dispatch arms below need the room.
#[cfg(test)]
mod tests;
