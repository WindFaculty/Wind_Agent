//! Workspace and session actors (DES-G3-005).
//!
//! One `WorkspaceActor` per open workspace serialises ChangeSet commits and
//! forwards watcher/commit events as `workspace/update`. One `SessionActor`
//! per loaded session is the single writer of its event log and the bridge
//! between the agent runtime and the protocol notifications.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures_util::future::BoxFuture;
use tokio::task::JoinHandle;
use windagent_agent::wire::WireCode as _;
use windagent_agent::{NoopWorkspaceSink, Session, SessionLoadParams, SessionParams, UpdateSink};
use windagent_protocol::v3::{
    ChangeSetId, ChangeSource, ErrorCode, SessionId, SessionMode, SessionUpdate,
    SessionUpdateNotification, StorageMode, TurnId, WorkspaceId, WorkspaceUpdate,
    WorkspaceUpdateNotification,
};
use windagent_store::{
    ProfileRoot, ensure_workspace_gitignore,
    eventlog::{SessionKind, read_log},
    index::SessionRow,
};
use windagent_workspace::{RestoredChangeSet, RestoredFile, Workspace, WorkspaceEvent};

use crate::base::Base;
use crate::session_config::{SessionConfig, SessionPermission};
use crate::{
    models::{context_window_of, protocol_of},
    state::HostState,
};

/// `WINDAGENT_TEMPERATURE` (P5.4): mẫu nhiệt sampling cho phiên tạo qua
/// đường này; unset/không hợp lệ = `None` (mặc định của provider, hành vi
/// hiện tại của phiên tương tác).
const TEMPERATURE_ENV: &str = "WINDAGENT_TEMPERATURE";

fn parse_temperature(raw: &str) -> Option<f32> {
    let value: f32 = raw.trim().parse().ok()?;
    (value.is_finite() && (0.0..=2.0).contains(&value)).then_some(value)
}

fn temperature_from_env() -> Option<f32> {
    let raw = std::env::var(TEMPERATURE_ENV).ok()?;
    match parse_temperature(&raw) {
        Some(value) => Some(value),
        None => {
            eprintln!(
                "windagent-runtime-host: ignoring invalid {TEMPERATURE_ENV}={raw:?} (expected 0..=2)"
            );
            None
        }
    }
}

/// Nhiệt độ của phiên sắp tạo: giá trị env, trừ con sub-agent mode Plan
/// (reviewer/`spawn_agent(mode:"plan")`) bị ép 0.0 — chỉ khi env opt-in có
/// mặt, để phiên tương tác giữ nguyên hành vi cũ khi env unset.
fn temperature_for(kind: SessionKind, mode: Option<SessionMode>) -> Option<f32> {
    let env_temp = temperature_from_env()?;
    if kind == SessionKind::Subagent && mode == Some(SessionMode::Plan) {
        Some(0.0)
    } else {
        Some(env_temp)
    }
}

fn change_source_of(source: windagent_workspace::EventSource) -> Option<ChangeSource> {
    match source {
        windagent_workspace::EventSource::Agent => Some(ChangeSource::Agent),
        windagent_workspace::EventSource::Subagent => Some(ChangeSource::Subagent),
        windagent_workspace::EventSource::ExternalAgent => Some(ChangeSource::ExternalAgent),
        windagent_workspace::EventSource::User => Some(ChangeSource::User),
        windagent_workspace::EventSource::Revert => Some(ChangeSource::Revert),
        windagent_workspace::EventSource::External => None,
    }
}

/// One open workspace and its event forwarder.
pub struct WorkspaceActor {
    pub state: Arc<HostState>,
    pub workspace: Arc<Workspace>,
    storage_mode: RwLock<StorageMode>,
    seq: AtomicU64,
    send_order: tokio::sync::Mutex<()>,
    active_turns: Mutex<Vec<(TurnId, tokio::sync::OwnedRwLockReadGuard<()>)>>,
    /// Shared by interactive turns, background execution, and rollback.
    pub(crate) execution_lock: Arc<tokio::sync::RwLock<()>>,
    /// Owner (`run:<id>` or `worker:<dispatch_id>`) currently holding the
    /// exclusive workspace lock for a shared-isolation execution (PH10).
    exclusive_holder: Mutex<Option<String>>,
    forwarder: Mutex<Option<JoinHandle<()>>>,
}

/// Clears the workspace `exclusive_holder` flag on drop.
pub struct ExclusiveHolderGuard {
    actor: Arc<WorkspaceActor>,
    owner: String,
}

impl Drop for ExclusiveHolderGuard {
    fn drop(&mut self) {
        if let Ok(mut holder) = self.actor.exclusive_holder.lock()
            && holder.as_deref() == Some(self.owner.as_str())
        {
            *holder = None;
        }
    }
}

impl WorkspaceActor {
    pub async fn open(
        state: Arc<HostState>,
        workspace: Arc<Workspace>,
        storage_mode: StorageMode,
    ) -> Result<Arc<Self>, ErrorCode> {
        if storage_mode == StorageMode::Workspace
            && let Err(error) = ensure_workspace_gitignore(workspace.display_root())
        {
            state.log.log(
                "workspace_gitignore_failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        // Recovery of this workspace's journals before serving any request.
        if let Err(error) = windagent_workspace::recover_workspace_journals(&workspace).await {
            state.log.log(
                "workspace_recovery_failed",
                serde_json::json!({ "error": error.to_string() }),
            );
        }
        restore_changesets(&state, &workspace).await;
        if state.index.try_access().await.is_none() {
            // The index is being rebuilt; restore the review registry once it
            // is ready so old ChangeSets stay reviewable.
            let state = Arc::clone(&state);
            let workspace = Arc::clone(&workspace);
            tokio::spawn(async move {
                let _ = state.index.access().await;
                restore_changesets(&state, &workspace).await;
            });
        }
        let watcher_workspace = Arc::clone(&workspace);
        let watcher_state = Arc::clone(&state);
        tokio::spawn(async move {
            let ws_for_block = Arc::clone(&watcher_workspace);
            let res = tokio::task::spawn_blocking(move || ws_for_block.start_watcher()).await;
            match res {
                Ok(Err(error)) => {
                    watcher_state.log.log(
                        "workspace_watcher_failed",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
                Err(error) => {
                    watcher_state.log.log(
                        "workspace_watcher_failed",
                        serde_json::json!({ "error": error.to_string() }),
                    );
                }
                Ok(Ok(())) => {
                    // Only the host shutdown stops a just-started watcher here:
                    // the actor is inserted into `HostState.workspaces` after
                    // `open` returns, so that map cannot detect a close yet
                    // (the registry close path stops the watcher itself).
                    if watcher_state.shutdown.is_cancelled() {
                        watcher_workspace.stop_watcher();
                    }
                }
            }
        });
        let actor = Arc::new(Self {
            state,
            workspace,
            storage_mode: RwLock::new(storage_mode),
            seq: AtomicU64::new(0),
            send_order: tokio::sync::Mutex::new(()),
            active_turns: Mutex::new(Vec::new()),
            execution_lock: Arc::new(tokio::sync::RwLock::new(())),
            exclusive_holder: Mutex::new(None),
            forwarder: Mutex::new(None),
        });
        actor.start_forwarder();
        Ok(actor)
    }

    pub fn storage_mode(&self) -> StorageMode {
        self.storage_mode
            .read()
            .map(|mode| *mode)
            .unwrap_or(StorageMode::AppData)
    }

    pub fn set_storage_mode(&self, mode: StorageMode) {
        if let Ok(mut current) = self.storage_mode.write() {
            *current = mode;
        }
        if mode == StorageMode::Workspace {
            let _ = ensure_workspace_gitignore(self.workspace.display_root());
        }
    }

    /// Log directory for new sessions, `None` for the profile default.
    pub fn session_log_dir(&self) -> Result<Option<PathBuf>, ErrorCode> {
        match self.storage_mode() {
            StorageMode::AppData => Ok(None),
            StorageMode::Workspace => {
                ensure_workspace_gitignore(self.workspace.display_root())
                    .map_err(|_| ErrorCode::Internal)?;
                let directory =
                    ProfileRoot::workspace_local(self.workspace.display_root()).sessions_dir();
                std::fs::create_dir_all(&directory).map_err(|_| ErrorCode::Internal)?;
                Ok(Some(directory))
            }
        }
    }

    /// Sends one `workspace/update` with the actor's own seq.
    pub async fn emit(&self, update: WorkspaceUpdate) {
        let _order = self.send_order.lock().await;
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        if let Some(notifier) = self.state.notifier() {
            notifier
                .notify_workspace(WorkspaceUpdateNotification {
                    workspace_id: self.workspace.id().clone(),
                    seq: windagent_protocol::v3::SafeU64::saturating(seq),
                    update,
                })
                .await;
        }
    }

    /// Marks a turn as running in this workspace. The edit lock is reported as
    /// held while any turn runs (DES-G3-032, API-G3-003).
    pub async fn begin_turn(&self, turn_id: &TurnId) {
        let execution = Arc::clone(&self.execution_lock).read_owned().await;
        let first = {
            let Ok(mut active) = self.active_turns.lock() else {
                return;
            };
            if active.iter().any(|(existing, _)| existing == turn_id) {
                return;
            }
            let first = active.is_empty();
            active.push((turn_id.clone(), execution));
            first
        };
        if first {
            self.emit(WorkspaceUpdate::LockChanged {
                locked: true,
                by_turn_id: Some(turn_id.clone()),
            })
            .await;
        }
    }

    pub async fn end_turn(&self, turn_id: &TurnId) {
        let empty = {
            let Ok(mut active) = self.active_turns.lock() else {
                return;
            };
            active.retain(|(existing, _)| existing != turn_id);
            active.is_empty()
        };
        if empty {
            self.emit(WorkspaceUpdate::LockChanged {
                locked: false,
                by_turn_id: None,
            })
            .await;
        }
    }

    /// Turn that currently holds the workspace edit lock, if any.
    pub fn busy_turn(&self) -> Option<TurnId> {
        self.active_turns
            .lock()
            .ok()
            .and_then(|active| active.first().map(|(turn, _)| turn.clone()))
    }

    /// True when the workspace cannot accept a shared-isolation execution: an
    /// interactive turn is running or a background run/worker holds the
    /// exclusive workspace lock (PH10).
    #[must_use]
    pub fn busy_for_shared(&self) -> bool {
        self.busy_turn().is_some()
            || self
                .exclusive_holder
                .lock()
                .map(|holder| holder.is_some())
                .unwrap_or(false)
    }

    /// Owner string (`run:<id>` or `worker:<dispatch_id>`) of the exclusive
    /// workspace holder, if any (PH10).
    #[must_use]
    pub fn exclusive_holder_owner(&self) -> Option<String> {
        self.exclusive_holder
            .lock()
            .ok()
            .and_then(|holder| holder.clone())
    }

    /// Marks this workspace as exclusively claimed by `owner` until the
    /// returned guard drops (or the holder is replaced). A shared worker keeps
    /// the claim while waiting between turns even though it yields the write
    /// side of [`Self::execution_lock`] so the coordinator can run (PH10).
    #[must_use]
    pub fn acquire_exclusive_holder(self: &Arc<Self>, owner: String) -> ExclusiveHolderGuard {
        if let Ok(mut holder) = self.exclusive_holder.lock() {
            *holder = Some(owner.clone());
        }
        ExclusiveHolderGuard {
            actor: Arc::clone(self),
            owner,
        }
    }

    fn start_forwarder(self: &Arc<Self>) {
        let mut receiver = self.workspace.subscribe();
        let actor = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    event = receiver.recv() => match event {
                        Ok(WorkspaceEvent::FilesChanged { paths, source }) => {
                            match change_source_of(source) {
                                Some(source) => {
                                    actor
                                        .emit(WorkspaceUpdate::FilesChanged { paths, source })
                                        .await;
                                }
                                None => {
                                    actor
                                        .emit(WorkspaceUpdate::ExternalChangeDetected { paths })
                                        .await;
                                }
                            }
                        }
                        // The UI reloads on demand; only derived indexes rescan.
                        Ok(WorkspaceEvent::RescanNeeded) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    },
                    () = actor.state.shutdown.cancelled() => break,
                }
            }
        });
        if let Ok(mut slot) = self.forwarder.lock() {
            *slot = Some(handle);
        }
    }
}

impl Drop for WorkspaceActor {
    fn drop(&mut self) {
        if let Ok(mut slot) = self.forwarder.lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
        // The watcher belongs to the shared `Workspace`; `workspace/close`
        // stops it through the registry.
    }
}

/// Rebuilds the in-memory review registry from persisted index metadata.
async fn restore_changesets(state: &Base, workspace: &Arc<Workspace>) {
    let Some(access) = state.index.try_access().await else {
        return;
    };
    let path = access.path.clone();
    let workspace_id = workspace.id().clone();
    let workspace_for_blocking = Arc::clone(workspace);
    let restored = tokio::task::spawn_blocking(move || {
        use windagent_store::index::IndexReader;
        let reader = IndexReader::open(&path)?;
        let mut records = Vec::new();
        for changeset in reader.changesets_for_workspace(&workspace_id)? {
            let files = reader
                .changeset_files(&changeset.id)?
                .into_iter()
                .map(|file| RestoredFile {
                    path: file.path,
                    old_path: file.old_path,
                    op: file.op,
                    pre_hash: file.pre_hash,
                    post_hash: file.post_hash,
                    added: file.added,
                    removed: file.removed,
                    review_state: file.review_state,
                })
                .collect();
            records.push(RestoredChangeSet {
                changeset_id: changeset.id,
                workspace_id: changeset.workspace_id,
                session_id: changeset.session_id,
                turn_id: changeset.turn_id,
                tool_call_id: None,
                source: match changeset.source.as_str() {
                    "subagent" => ChangeSource::Subagent,
                    "external_agent" => ChangeSource::ExternalAgent,
                    "user" => ChangeSource::User,
                    "revert" => ChangeSource::Revert,
                    _ => ChangeSource::Agent,
                },
                created_ms: changeset.created.max(0) as u64,
                files,
            });
        }
        Ok::<_, windagent_store::StoreError>((records, workspace_for_blocking))
    })
    .await;
    let Ok(Ok((records, workspace))) = restored else {
        return;
    };
    for record in records {
        workspace.restore_changeset(record);
    }
}

/// Protocol sink for one session. Writes nothing to disk itself: the agent
/// session owns the log, this only forwards notifications and wakes the
/// projection.
pub struct HostUpdateSink {
    pub state: Arc<HostState>,
}

impl UpdateSink for HostUpdateSink {
    fn send<'a>(&'a self, notification: SessionUpdateNotification) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if let SessionUpdate::ModelCallStarted { call_id, .. } = &notification.update
                && let Ok(mut calls) = self.state.usage_calls.lock()
            {
                calls.insert(call_id.clone(), notification.session_id.clone());
            }
            if let Some(notifier) = self.state.notifier() {
                notifier.notify_session(notification.clone()).await;
            }
            if let Some(actor) = self.state.session(&notification.session_id) {
                actor.notify_index();
            }
        })
    }
}

/// One loaded session: single writer of its log, owns the running turn task.
pub struct SessionActor {
    pub state: Arc<HostState>,
    pub session: Arc<Session>,
    pub workspace_id: WorkspaceId,
    prompt_ids: Mutex<HashMap<String, TurnId>>,
    /// Kết quả đã trả cho từng `client_request_id` của `session/steer` (G6 V6-B).
    steer_ids: Mutex<HashMap<String, bool>>,
    /// Cấu hình riêng của phiên, giữ qua lần khởi động lại host.
    config: Mutex<SessionConfig>,
    index_notify: Arc<tokio::sync::Notify>,
    indexer: Mutex<Option<JoinHandle<()>>>,
    last_indexed: Arc<AtomicU64>,
}

impl SessionActor {
    pub async fn create(
        state: Arc<HostState>,
        workspace: Arc<WorkspaceActor>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
    ) -> Result<Arc<Self>, ErrorCode> {
        let log_dir = workspace.session_log_dir()?;
        Self::create_in(
            state,
            Arc::clone(&workspace.workspace),
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            None,
            mode,
            None,
        )
        .await
    }

    /// Like [`Self::create`], installing the company context before MCP
    /// session wiring so employee connector scopes resolve from the first
    /// server connection (Phase 8, shared-isolation company runs).
    pub async fn create_with_context(
        state: Arc<HostState>,
        workspace: Arc<WorkspaceActor>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        company_context: windagent_agent::CompanyContext,
    ) -> Result<Arc<Self>, ErrorCode> {
        let log_dir = workspace.session_log_dir()?;
        Self::create_in(
            state,
            Arc::clone(&workspace.workspace),
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            None,
            mode,
            Some(company_context),
        )
        .await
    }

    /// Creates a session for the shared-isolation company path, installing
    /// `company_context` before MCP wiring when present.
    pub async fn create_with_optional_context(
        state: Arc<HostState>,
        workspace: Arc<WorkspaceActor>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        company_context: Option<windagent_agent::CompanyContext>,
    ) -> Result<Arc<Self>, ErrorCode> {
        match company_context {
            Some(company_context) => {
                Self::create_with_context(state, workspace, model_ref, title, mode, company_context)
                    .await
            }
            None => Self::create(state, workspace, model_ref, title, mode).await,
        }
    }

    /// Creates a sub-agent child session: own log, own notification stream and
    /// index rows, with `parent_session_id` set (DES-G3-033).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_child(
        state: Arc<HostState>,
        workspace: Arc<Workspace>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        parent_session_id: SessionId,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_protocol::v3::WorkspaceId>,
        mode: Option<SessionMode>,
        company_context: Option<windagent_agent::CompanyContext>,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::create_in(
            state,
            workspace,
            model_ref,
            title,
            SessionKind::Subagent,
            Some(parent_session_id),
            log_dir,
            record_workspace_id,
            mode,
            company_context,
        )
        .await
    }

    /// Creates a background-run session directly on an execution workspace
    /// (a run worktree) while recording it under the main workspace, so the
    /// log stays loadable after the worktree is removed (DES-G5-306).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_background(
        state: Arc<HostState>,
        workspace: Arc<Workspace>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_protocol::v3::WorkspaceId>,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::create_in(
            state,
            workspace,
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            record_workspace_id,
            mode,
            None,
        )
        .await
    }

    /// Like [`Self::create_background`], installing the company context
    /// before MCP session wiring so connector-scoped credentials resolve for
    /// the employee from the very first server connection (Phase 8).
    #[allow(clippy::too_many_arguments)]
    pub async fn create_background_with_context(
        state: Arc<HostState>,
        workspace: Arc<Workspace>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        mode: Option<SessionMode>,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_protocol::v3::WorkspaceId>,
        company_context: windagent_agent::CompanyContext,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::create_in(
            state,
            workspace,
            model_ref,
            title,
            SessionKind::Main,
            None,
            log_dir,
            record_workspace_id,
            mode,
            Some(company_context),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_in(
        state: Arc<HostState>,
        workspace: Arc<Workspace>,
        model_ref: windagent_protocol::v3::ModelRef,
        title: Option<String>,
        kind: SessionKind,
        parent_session_id: Option<SessionId>,
        log_dir: Option<PathBuf>,
        record_workspace_id: Option<windagent_protocol::v3::WorkspaceId>,
        mode: Option<SessionMode>,
        company_context: Option<windagent_agent::CompanyContext>,
    ) -> Result<Arc<Self>, ErrorCode> {
        let settings = state.settings_snapshot();
        let sink = Arc::new(HostUpdateSink {
            state: Arc::clone(&state),
        });
        let session = Session::create(SessionParams {
            workspace: Arc::clone(&workspace),
            model_ref: model_ref.clone(),
            title,
            kind,
            parent_session_id,
            sink,
            workspace_sink: Arc::new(NoopWorkspaceSink),
            log_path: None,
            log_dir,
            record_workspace_id,
            context_window: Some(context_window_of(&state, &model_ref)),
            max_steps: Some(settings.max_steps.get() as usize),
            summary_model: settings.summary_model.clone(),
            mode,
            context: settings.context.clone(),
        })
        .await
        .map_err(|error| error.code())?;
        if let Some(protocol) = protocol_of(&state, &model_ref) {
            session
                .set_protocol(protocol)
                .map_err(|error| error.code())?;
        }
        session.set_command_timeout_s(settings.command_timeout_s.get());
        if let Some(temperature) = temperature_for(kind, mode) {
            session.set_temperature(Some(temperature));
        }
        if let Some(budget) = state.agent_stream_retry_budget {
            session.set_stream_retry_budget(budget);
        }
        session.set_credentials(Arc::clone(&state.credentials));
        session.set_web_search_settings(settings.web_search.clone());
        session.set_skills_settings(settings.skills.clone());
        session.set_gateway(Arc::clone(&state.gateway));
        session.set_browser_settings(settings.browser.clone());
        session.set_browser_manager(Arc::clone(&state.browser));
        session.set_browser_search(Arc::clone(&state.browser_search));
        session.set_lsp_service(state.lsp.clone());
        crate::code_graph_agent::install(&session, &state, &workspace, &settings);
        let browser_enabled = settings
            .browser
            .as_ref()
            .map(|browser| browser.enabled)
            .unwrap_or(true);
        let _ = session.set_browser_enabled(browser_enabled);
        let memory_enabled = settings
            .memory
            .as_ref()
            .map(|memory| memory.enabled)
            .unwrap_or(true);
        session.set_memory_enabled(memory_enabled);
        let service = crate::subagents::HostSubagents::new(&state);
        session
            .set_subagent_service(service)
            .map_err(|error| error.code())?;
        if settings.effective_orchestration_enabled() {
            session
                .set_orchestration_service(
                    crate::orchestration::service::HostOrchestrationService::new(&state),
                )
                .map_err(|error| error.code())?;
        }
        if state
            .skills
            .check_workspace_changed(workspace.id(), workspace.display_root())
            && let Some(notifier) = state.notifier()
        {
            notifier
                .notify_skills_changed(windagent_protocol::v3::SkillsChangedNotification {
                    workspace_id: workspace.id().clone(),
                })
                .await;
        }
        let hook_runner = Arc::new(crate::hooks::HostHookRunner::new(
            Arc::clone(state.base()),
            Arc::clone(&state.hook_approvals),
            Arc::clone(&state.supervisor),
            workspace.id().clone(),
            workspace.display_root().to_path_buf(),
            &session,
        ));
        session.set_tool_hook_runner(hook_runner);
        if let Some(company_context) = company_context {
            session.set_company_context(company_context);
        }
        crate::safety::install(&session, state.models());
        apply_user_rules(&session, &settings);
        state.mcp.wire_session(&session).await;
        if kind == SessionKind::Main {
            session.set_checkpoint_service(Arc::new(crate::checkpoints::HostCheckpointService {
                state: Arc::downgrade(state.base()),
                manager: Arc::clone(&state.checkpoints),
                workspace: Arc::clone(&workspace),
            }));
        }
        let actor = Arc::new(Self {
            state,
            session,
            workspace_id: workspace.id().clone(),
            prompt_ids: Mutex::new(HashMap::new()),
            steer_ids: Mutex::new(HashMap::new()),
            config: Mutex::new(SessionConfig::default()),
            index_notify: Arc::new(tokio::sync::Notify::new()),
            indexer: Mutex::new(None),
            last_indexed: Arc::new(AtomicU64::new(0)),
        });
        actor.index_now().await;
        actor.start_indexer();
        Ok(actor)
    }

    pub async fn load(
        state: Arc<HostState>,
        workspace: Arc<WorkspaceActor>,
        row: SessionRow,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::load_with_options(state, workspace, row, false).await
    }

    /// Như [`Self::load`], nhưng cho phép giữ nguyên lượt đang `Running` cho
    /// phiên máy ảo dùng chung sắp gắn lại qua `VmSessionProxy` (G7 P5).
    pub async fn load_with_options(
        state: Arc<HostState>,
        workspace: Arc<WorkspaceActor>,
        row: SessionRow,
        preserve_running_turns: bool,
    ) -> Result<Arc<Self>, ErrorCode> {
        Self::load_with_recorded_workspace(state, workspace, row, preserve_running_turns, None)
            .await
    }

    /// Như [`Self::load_with_options`], nhưng `recorded_workspace` là id mà
    /// `session_created` trong log phải mang (`None` = id của `workspace`).
    /// Dùng khi chạy tiếp phiên con worktree (log ghi workspace chính, phiên
    /// chạy trong checkout worktree).
    pub async fn load_with_recorded_workspace(
        state: Arc<HostState>,
        workspace: Arc<WorkspaceActor>,
        row: SessionRow,
        preserve_running_turns: bool,
        recorded_workspace: Option<windagent_protocol::v3::WorkspaceId>,
    ) -> Result<Arc<Self>, ErrorCode> {
        let settings = state.settings_snapshot();
        let sink = Arc::new(HostUpdateSink {
            state: Arc::clone(&state),
        });
        let session = Session::load_with_recorded_workspace(
            SessionLoadParams {
                log_path: PathBuf::from(&row.log_path),
                workspace: Arc::clone(&workspace.workspace),
                sink,
                workspace_sink: Arc::new(NoopWorkspaceSink),
            },
            preserve_running_turns,
            recorded_workspace,
        )
        .await
        .map_err(|error| error.code())?;
        if let Ok(model) = session.model_ref() {
            if let Some(protocol) = protocol_of(&state, &model) {
                session
                    .set_protocol(protocol)
                    .map_err(|error| error.code())?;
            }
            session.set_context_window(context_window_of(&state, &model));
            let _ = session.set_context_settings(settings.context.clone());
            let _ = session.set_summary_model(settings.summary_model.clone());
        }
        session.set_command_timeout_s(settings.command_timeout_s.get());
        session.set_max_steps(settings.max_steps.get() as usize);
        if let Some(budget) = state.agent_stream_retry_budget {
            session.set_stream_retry_budget(budget);
        }
        session.set_credentials(Arc::clone(&state.credentials));
        session.set_web_search_settings(settings.web_search.clone());
        session.set_skills_settings(settings.skills.clone());
        session.set_gateway(Arc::clone(&state.gateway));
        session.set_browser_settings(settings.browser.clone());
        session.set_browser_manager(Arc::clone(&state.browser));
        session.set_browser_search(Arc::clone(&state.browser_search));
        session.set_lsp_service(state.lsp.clone());
        crate::code_graph_agent::install(&session, &state, &workspace.workspace, &settings);
        let browser_enabled = settings
            .browser
            .as_ref()
            .map(|browser| browser.enabled)
            .unwrap_or(true);
        let _ = session.set_browser_enabled(browser_enabled);
        let memory_enabled = settings
            .memory
            .as_ref()
            .map(|memory| memory.enabled)
            .unwrap_or(true);
        session.set_memory_enabled(memory_enabled);
        let service = crate::subagents::HostSubagents::new(&state);
        let _ = session.set_subagent_service(service);
        if settings.effective_orchestration_enabled() {
            let _ = session.set_orchestration_service(
                crate::orchestration::service::HostOrchestrationService::new(&state),
            );
        }
        let hook_runner = Arc::new(crate::hooks::HostHookRunner::new(
            Arc::clone(state.base()),
            Arc::clone(&state.hook_approvals),
            Arc::clone(&state.supervisor),
            workspace.workspace.id().clone(),
            workspace.workspace.display_root().to_path_buf(),
            &session,
        ));
        session.set_tool_hook_runner(hook_runner);
        let _ = session.restore_reviews();
        if state
            .skills
            .check_workspace_changed(workspace.workspace.id(), workspace.workspace.display_root())
            && let Some(notifier) = state.notifier()
        {
            notifier
                .notify_skills_changed(windagent_protocol::v3::SkillsChangedNotification {
                    workspace_id: workspace.workspace.id().clone(),
                })
                .await;
        }
        crate::safety::install(&session, state.models());
        apply_user_rules(&session, &settings);
        state.mcp.wire_session(&session).await;
        if session.kind().is_ok_and(|kind| kind == SessionKind::Main) {
            session.set_checkpoint_service(Arc::new(crate::checkpoints::HostCheckpointService {
                state: Arc::downgrade(state.base()),
                manager: Arc::clone(&state.checkpoints),
                workspace: Arc::clone(&workspace.workspace),
            }));
        }
        let actor = Arc::new(Self {
            state,
            session,
            workspace_id: workspace.workspace.id().clone(),
            prompt_ids: Mutex::new(HashMap::new()),
            steer_ids: Mutex::new(HashMap::new()),
            config: Mutex::new(SessionConfig::default()),
            index_notify: Arc::new(tokio::sync::Notify::new()),
            indexer: Mutex::new(None),
            last_indexed: Arc::new(AtomicU64::new(0)),
        });
        let config = actor
            .state
            .scheduler
            .store()
            .with_conn(|conn| Ok(crate::session_config::load(conn, actor.session.id())?))
            .map_err(|_| ErrorCode::Internal)?;
        actor.apply_config(config);
        actor.index_now().await;
        Ok(actor)
    }

    /// Saves the given fields, then applies them; the others stay. A running
    /// turn meets the new permission at its next tool call.
    pub fn configure(&self, change: SessionConfig) -> Result<(), ErrorCode> {
        let config = self.config().with(change);
        self.state
            .scheduler
            .store()
            .with_conn(|conn| {
                Ok(crate::session_config::save(
                    conn,
                    self.session.id(),
                    config,
                )?)
            })
            .map_err(|_| ErrorCode::Internal)?;
        self.apply_config(config);
        // More workers may be allowed to start now.
        self.state.on_parallel_slot_freed();
        Ok(())
    }

    fn apply_config(&self, config: SessionConfig) {
        if let Ok(mut slot) = self.config.lock() {
            *slot = config;
        }
        if let Some(permission) = config.permission {
            self.session
                .set_read_only(permission == SessionPermission::ReadOnly);
            crate::safety::install_with_mode(
                &self.session,
                self.state.models(),
                Some(permission.host_mode()),
            );
        }
    }

    #[must_use]
    pub fn config(&self) -> SessionConfig {
        self.config.lock().map(|config| *config).unwrap_or_default()
    }

    #[must_use]
    pub fn effective_permission(&self) -> SessionPermission {
        self.config().permission.unwrap_or_else(|| {
            self.state
                .settings_snapshot()
                .host_permission_mode
                .unwrap_or_default()
                .into()
        })
    }

    pub fn notify_index(&self) {
        self.index_notify.notify_one();
    }

    pub fn start_indexer(self: &Arc<Self>) {
        let Ok(mut slot) = self.indexer.lock() else {
            return;
        };
        if slot.is_some() {
            return;
        }
        let actor = Arc::clone(self);
        let handle = tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = actor.index_notify.notified() => {}
                    () = tokio::time::sleep(Duration::from_millis(300)) => {}
                    () = actor.state.shutdown.cancelled() => break,
                }
                actor.index_now().await;
            }
        });
        *slot = Some(handle);
    }

    fn stop_indexer(&self) {
        if let Ok(mut slot) = self.indexer.lock()
            && let Some(handle) = slot.take()
        {
            handle.abort();
        }
    }

    /// Flushes the batch writer and projects new events into the index.
    /// Returns `false` when the projection could not run (log flush failed or
    /// the index is not ready yet), so shutdown can decide whether the index
    /// is durably caught up.
    pub async fn index_now(&self) -> bool {
        if self.session.flush().await.is_err() {
            return false;
        }
        let Some(access) = self.state.index.try_access().await else {
            return false;
        };
        let path = self.session.log_path().to_path_buf();
        let last = self.last_indexed.load(Ordering::SeqCst);
        let read = tokio::task::spawn_blocking(move || read_log(&path)).await;
        let Ok(Ok(read)) = read else {
            return false;
        };
        let mut max = last;
        let mut ok = true;
        for record in read.events {
            if record.seq <= last {
                continue;
            }
            max = max.max(record.seq);
            if access
                .writer
                .submit(self.session.log_path(), record)
                .is_err()
            {
                ok = false;
                break;
            }
        }
        self.last_indexed.store(max, Ordering::SeqCst);
        if access.writer.flush().is_err() {
            ok = false;
        }
        ok
    }

    /// Requests cancellation of the running turn and waits up to 1.5 s for it
    /// to close (cooperative; the process deadline is enforced by shutdown).
    pub async fn cancel_running(&self) {
        self.stop_running(false).await;
    }

    /// Host shutdown: the running turn ends `interrupted` and stays resumable.
    pub async fn interrupt_running(&self) {
        self.stop_running(true).await;
    }

    async fn stop_running(&self, shutdown: bool) {
        let Ok(Some(turn_id)) = self.session.active_turn() else {
            return;
        };
        let _ = if shutdown {
            self.session.interrupt_for_shutdown(Some(&turn_id)).await
        } else {
            self.session.cancel(Some(&turn_id)).await
        };
        let deadline = Instant::now() + Duration::from_millis(1750);
        while Instant::now() < deadline {
            match self.session.active_turn() {
                Ok(Some(current)) if current == turn_id => {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                _ => break,
            }
        }
    }

    pub async fn flush(&self) {
        let _ = self.session.flush().await;
    }

    pub async fn close(&self) {
        self.close_session(true).await;
    }

    pub(crate) async fn close_aborted(&self) {
        self.close_session(false).await;
    }

    async fn close_session(&self, run_end_hook: bool) {
        self.state
            .memory_extractor
            .cancel_pending(self.session.id());
        self.stop_indexer();
        if run_end_hook {
            self.session.fire_session_end_hook().await;
        }
        self.state.browser.stop_session(self.session.id()).await;
        self.state
            .supervisor
            .stop_session(self.session.id().as_str());
        let _ = self.session.flush().await;
        let _ = self.session.close_without_hook().await;
    }

    pub fn remember_prompt(&self, client_request_id: &str, turn_id: &TurnId) {
        if let Ok(mut ids) = self.prompt_ids.lock() {
            ids.insert(client_request_id.to_string(), turn_id.clone());
        }
    }

    pub fn remembered_turn(&self, client_request_id: &str) -> Option<TurnId> {
        self.prompt_ids
            .lock()
            .ok()
            .and_then(|ids| ids.get(client_request_id).cloned())
    }

    /// Chạy `steer` đúng một lần cho mỗi `client_request_id` (G6 V6-B): giữ
    /// khóa bảng id suốt lời gọi (đồng bộ, không await) để hai yêu cầu trùng
    /// id chạy song song không cùng xếp hàng chỉ dẫn. Lần lặp lại trả kết quả
    /// đầu tiên; lỗi không được ghi nhớ.
    pub fn steer_once<E>(
        &self,
        client_request_id: &str,
        steer: impl FnOnce() -> Result<bool, E>,
    ) -> Result<bool, E> {
        let mut ids = self
            .steer_ids
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(accepted) = ids.get(client_request_id) {
            return Ok(*accepted);
        }
        let accepted = steer()?;
        ids.insert(client_request_id.to_string(), accepted);
        Ok(accepted)
    }

    pub fn remembered_steer(&self, client_request_id: &str) -> Option<bool> {
        self.steer_ids
            .lock()
            .ok()
            .and_then(|ids| ids.get(client_request_id).copied())
    }

    pub fn remember_steer(&self, client_request_id: &str, accepted: bool) {
        if let Ok(mut ids) = self.steer_ids.lock() {
            ids.insert(client_request_id.to_string(), accepted);
        }
    }
}

impl Drop for SessionActor {
    fn drop(&mut self) {
        self.stop_indexer();
    }
}

/// Applies user-configured deny rules from settings onto a session while
/// preserving the MCP-specific fields already synced by the host.
pub(crate) fn apply_user_rules(
    session: &windagent_agent::Session,
    settings: &windagent_protocol::v3::HostSettings,
) {
    if let Ok(mut rules) = session.rules() {
        rules.deny_path_globs = settings.deny_path_globs.clone();
        rules.deny_command_prefixes = settings.deny_command_prefixes.clone();
        let _ = session.set_rules(rules);
    }
}

/// Commits a ChangeSet on behalf of a user `fs/write` request.
pub async fn commit_user_changeset(
    workspace: &Arc<Workspace>,
    path: &str,
    base: &windagent_protocol::v3::VersionToken,
    content: &str,
) -> Result<ChangeSetId, ErrorCode> {
    use windagent_workspace::{ChangeSetDraft, Edit};
    let resolved = windagent_workspace::paths::resolve(workspace, path, None)
        .map_err(|error| error.error_code())?;
    let absolute = resolved.absolute.to_string_lossy();
    if resolved.secret
        || windagent_policy::is_protected_path(
            absolute.as_ref(),
            &workspace.profile().root().to_string_lossy(),
            &workspace.display_root().to_string_lossy(),
        )
    {
        return Err(ErrorCode::PolicyDenied);
    }
    let exists = resolved.absolute.exists();
    let draft = ChangeSetDraft::new(Arc::clone(workspace)).source(ChangeSource::User);
    let draft = if exists {
        draft.update(path, base, Edit::Text(content.to_string()))
    } else {
        draft.create(path, content)
    }
    .map_err(|error| error.error_code())?;
    let changeset = draft.build().map_err(|error| error.error_code())?;
    let committed = workspace
        .commit(changeset)
        .await
        .map_err(|error| error.error_code())?;
    Ok(committed.id)
}

impl crate::codegraph::GraphOwner for WorkspaceActor {
    fn workspace(&self) -> &Arc<Workspace> {
        &self.workspace
    }

    fn cache_root(&self) -> &std::path::Path {
        self.state.profile_root.root()
    }

    fn supervisor(&self) -> &Arc<crate::supervisor::ProcessSupervisor> {
        &self.state.supervisor
    }

    fn publish(&self, update: WorkspaceUpdate) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.emit(update).await })
    }
}

#[cfg(test)]
mod tests {
    use super::parse_temperature;

    #[test]
    fn temperature_parse_validates_range() {
        assert_eq!(parse_temperature("0"), Some(0.0));
        assert_eq!(parse_temperature("0.7"), Some(0.7));
        assert_eq!(parse_temperature(" 2 "), Some(2.0));
        assert_eq!(parse_temperature("2.5"), None);
        assert_eq!(parse_temperature("-1"), None);
        assert_eq!(parse_temperature("NaN"), None);
        assert_eq!(parse_temperature("inf"), None);
        assert_eq!(parse_temperature(""), None);
        assert_eq!(parse_temperature("hot"), None);
    }
}
