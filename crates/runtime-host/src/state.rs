//! Host-wide state: profile layout, settings, index, audit, catalog and
//! background recovery (DES-G3-002/006, F4c).
//!
//! One [`HostState`] is built per v3 connection and owns every long-lived
//! service. `HostRuntime` keeps the G2 engine for the legacy v2 probe; both
//! share the same profile layout.

use std::{
    collections::HashMap,
    io,
    ops::Deref,
    path::Path,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};
use windagent_protocol::v3::TurnId;

use windagent_agent::wire::WireCode as _;
use windagent_protocol::v3::{ErrorCode, SessionId, StorageMode, WorkspaceId};
use windagent_workspace::{Workspace, WorkspaceRegistry};

use crate::{
    actors::{SessionActor, WorkspaceActor},
    base::{
        notify::Notifier,
        settings::{WorkspaceRecord, save_workspace_records},
    },
    hooks::HookApprovalStore,
    memory_service::MemoryExtractor,
    models::Models,
    supervisor::ProcessSupervisor,
};

/// Current recovery progress reported by `host/status`.
#[derive(Debug, Clone)]
pub struct RecoveryView {
    pub phase: String,
    pub done: u64,
    pub total: u64,
}

impl Default for RecoveryView {
    fn default() -> Self {
        Self {
            phase: "idle".to_string(),
            done: 0,
            total: 0,
        }
    }
}

/// The host side of one v3 connection.
pub struct HostState {
    pub(crate) models: Arc<Models>,
    pub registry: Arc<WorkspaceRegistry>,
    pub registry_records: RwLock<Vec<WorkspaceRecord>>,
    pub workspaces: RwLock<HashMap<WorkspaceId, Arc<WorkspaceActor>>>,
    pub sessions: RwLock<HashMap<SessionId, Arc<SessionActor>>>,
    /// Serialises worktree merges across sub-agent children.
    pub subagent_lock: tokio::sync::Mutex<()>,
    /// Serializes attempt finalization with manager rollback and cancellation.
    pub(crate) run_mutation_lock: tokio::sync::Mutex<()>,
    pub browser: Arc<windagent_browser::BrowserManager>,
    pub browser_search: Arc<dyn windagent_gateway::search::BrowserSearchBackend>,
    pub(crate) lsp: Arc<crate::lsp::LspManager>,
    pub codegraph: crate::codegraph::CodegraphService,
    pub skills: Arc<crate::skills::SkillManager>,
    pub checkpoints: Arc<crate::checkpoints::CheckpointManager>,
    pub scheduler: Arc<crate::scheduler::Scheduler>,
    /// Change-log cursor and flush lock for `orch/update` notifications (PH14).
    pub orchestration_events: Arc<crate::orchestration::events::OrchestrationEvents>,
    /// One-shot preview tokens for `worktree/cleanup_apply` (PH17).
    pub worktree_cleanup: crate::worktree_cleanup::WorktreeCleanupState,
    pub background_executor: Arc<crate::scheduler::executor::BackgroundExecutor>,
    /// In-memory executors of orchestration workers (PH08); empty right after
    /// host startup (PH09 reconciles durable state against `live_executors`).
    pub orchestration_workers: Arc<crate::orchestration::workers::WorkerPool>,
    /// Event-driven wake pump for orchestration mailboxes (PH09).
    pub orchestration_wake: Arc<crate::orchestration::wake::OrchestrationWake>,
    /// Host-side Git coordination: per-root mutation locks and last commit
    /// failure cache for Fix with AI (PH19).
    pub git: Arc<crate::git::GitService>,
    /// GitHub poll loop and local loopback webhook listener (PH20).
    pub triggers: Arc<crate::scheduler::trigger::TriggerService>,
    /// Serializes the global parallel-slot arbiter (PH10).
    pub(crate) schedule_lock: tokio::sync::Mutex<()>,
    /// True while a parallel pump task is scheduled/running (coalesces events).
    pub(crate) parallel_pump_queued: AtomicBool,
    /// In-memory raw worker tokens for the MCP bridge (PH12); DB stores only
    /// sha256 hashes.
    pub orchestration_tokens: Arc<crate::orchestration::tokens::OrchTokens>,
    /// PH22: true when the company core migration marker is applied and
    /// `company.orchestration_core` is enabled.
    pub(crate) company_core_active: AtomicBool,
    /// Serializes company coordinator creation / migration-related work.
    pub company_lock: tokio::sync::Mutex<()>,
    /// Lazily started loopback HTTP bridge for `--mcp-orch` children (PH12).
    pub orch_bridge: tokio::sync::OnceCell<Arc<crate::orchestration::bridge::OrchBridge>>,
    pub supervisor: Arc<ProcessSupervisor>,
    pub hook_approvals: Arc<HookApprovalStore>,
    pub mcp_credentials: Arc<dyn crate::mcp::credentials::McpCredentialStore>,
    pub mcp: Arc<crate::mcp::McpManager>,
    pub acp: Arc<crate::acp::AcpService>,
    pub memory_extractor: Arc<MemoryExtractor>,
    /// PH21: Look around + memory upkeep scheduler/locks and employee docs.
    pub maintenance: Arc<crate::maintenance::MaintenanceService>,
    pub(crate) journals_ready: tokio::sync::watch::Sender<bool>,
    pub(crate) recovery: RwLock<RecoveryView>,
    pub(crate) recovery_started: AtomicBool,
    /// Nhật ký hoạt động của máy chủ và các máy ảo trong hồ sơ này.
    pub vm_activities: Arc<windagent_vm_activity::ActivityStore>,
    /// Dịch vụ máy ảo agent (G6, ADR-G6-001).
    pub vm: Arc<crate::vm::VmService>,
    /// Proxy phía host cho các phiên chạy trong máy ảo dùng chung (G7 P5).
    pub vm_sessions: Arc<crate::vm_session::VmSessionManager>,
    /// Trợ lý ảo Gemini 4 Live.
    pub assistant: Arc<crate::assistant::AssistantService>,
    /// Quyền đọc/thao tác ứng dụng Windows cho worker orchestration (FW6).
    pub worker_desktop: Arc<crate::assistant::worker_desktop::WorkerDesktop>,
}

impl HostState {
    /// The layer below, for what must hold on to it.
    pub fn models(&self) -> &Arc<Models> {
        &self.models
    }
}

impl Deref for HostState {
    type Target = Models;

    fn deref(&self) -> &Models {
        &self.models
    }
}

impl HostState {
    pub fn attach_notifier(&self, notifier: Notifier) {
        self.scheduler.attach_notifier(notifier.clone());
        self.set_notifier(notifier);
    }

    /// PH22: `company.enabled && company.orchestration_core` and the
    /// one-way migration marker is applied.
    #[must_use]
    pub fn company_core_enabled(&self) -> bool {
        let enabled = self
            .settings_snapshot()
            .company
            .as_ref()
            .is_some_and(|company| company.enabled && company.orchestration_core);
        enabled && self.company_core_active.load(Ordering::SeqCst)
    }

    pub fn set_company_core_active(&self, active: bool) {
        self.company_core_active.store(active, Ordering::SeqCst);
    }

    /// Orchestration workers/pump/wake are active when either the
    /// orchestration core is enabled or company runs on the core.
    #[must_use]
    pub fn orchestration_runtime_enabled(&self) -> bool {
        self.settings_snapshot().effective_orchestration_enabled() || self.company_core_enabled()
    }

    pub fn recovery_view(&self) -> RecoveryView {
        self.recovery
            .read()
            .map(|view| view.clone())
            .unwrap_or_default()
    }

    pub fn workspace(&self, id: &WorkspaceId) -> Option<Arc<WorkspaceActor>> {
        self.workspaces
            .read()
            .ok()
            .and_then(|workspaces| workspaces.get(id).cloned())
    }

    pub fn session(&self, id: &SessionId) -> Option<Arc<SessionActor>> {
        self.sessions
            .read()
            .ok()
            .and_then(|sessions| sessions.get(id).cloned())
    }

    pub fn register_session(&self, actor: Arc<SessionActor>) {
        if let Ok(mut sessions) = self.sessions.write() {
            sessions.insert(actor.session.id().clone(), actor);
        }
    }

    pub fn unregister_session(&self, id: &SessionId) {
        if let Ok(mut sessions) = self.sessions.write() {
            sessions.remove(id);
        }
    }

    /// Refreshes registered MCP tools and policy rules on every loaded session.
    pub async fn refresh_sessions_mcp(&self) {
        let sessions: Vec<Arc<SessionActor>> = self
            .sessions
            .read()
            .map(|sessions| sessions.values().cloned().collect())
            .unwrap_or_default();
        for actor in sessions {
            self.mcp.refresh_session(&actor.session).await;
        }
    }

    pub fn records(&self) -> Vec<WorkspaceRecord> {
        self.registry_records
            .read()
            .map(|records| records.clone())
            .unwrap_or_default()
    }

    pub fn record(&self, id: &WorkspaceId) -> Option<WorkspaceRecord> {
        self.records()
            .into_iter()
            .find(|record| &record.workspace_id == id)
    }

    pub fn set_storage_mode(&self, id: &WorkspaceId, mode: StorageMode) -> io::Result<()> {
        let mut records = self
            .registry_records
            .write()
            .map_err(|_| io::Error::other("workspace registry is poisoned"))?;
        if let Some(record) = records.iter_mut().find(|record| &record.workspace_id == id) {
            record.storage_mode = mode;
        }
        save_workspace_records(&self.profile_root, &records)
    }

    /// Upserts a workspace in `config/workspaces.json` and (when ready) the
    /// index.
    pub async fn upsert_workspace_record(&self, record: WorkspaceRecord) -> io::Result<()> {
        {
            let mut records = self
                .registry_records
                .write()
                .map_err(|_| io::Error::other("workspace registry is poisoned"))?;
            match records
                .iter_mut()
                .find(|existing| existing.workspace_id == record.workspace_id)
            {
                Some(existing) => *existing = record.clone(),
                None => records.push(record.clone()),
            }
            save_workspace_records(&self.profile_root, &records)?;
        }
        if let Some(access) = self.index.try_access().await {
            let info = windagent_store::WorkspaceInfo {
                id: record.workspace_id.clone(),
                root: record.root.clone(),
                name: record.name.clone(),
                storage_mode: record.storage_mode,
                last_opened: record.last_opened,
            };
            access
                .writer
                .upsert_workspace(info)
                .map_err(io::Error::other)?;
        }
        Ok(())
    }

    pub fn open_workspace_from_registry(
        &self,
        id: &WorkspaceId,
    ) -> Result<Arc<Workspace>, windagent_workspace::WorkspaceError> {
        let record = self
            .record(id)
            .ok_or_else(|| windagent_workspace::WorkspaceError::NotFound(id.to_string()))?;
        self.registry.open(record.root)
    }

    pub async fn ensure_workspace(
        self: &Arc<Self>,
        id: &WorkspaceId,
    ) -> Result<Arc<WorkspaceActor>, ErrorCode> {
        if let Some(actor) = self.workspace(id) {
            return Ok(actor);
        }
        let record = self.record(id).ok_or(ErrorCode::NotFound)?;
        let workspace = self
            .registry
            .open(&record.root)
            .map_err(|error| error.error_code())?;
        let actor = WorkspaceActor::open(Arc::clone(self), workspace, record.storage_mode).await?;
        let mut workspaces = self.workspaces.write().map_err(|_| ErrorCode::Internal)?;
        Ok(Arc::clone(workspaces.entry(id.clone()).or_insert(actor)))
    }

    pub async fn ensure_session(
        self: &Arc<Self>,
        id: &SessionId,
    ) -> Result<Arc<SessionActor>, ErrorCode> {
        if let Some(actor) = self.session(id) {
            return Ok(actor);
        }
        let row = {
            let id = id.clone();
            self.index
                .reader(move |reader| reader.session(&id))
                .await?
                .ok_or(ErrorCode::NotFound)?
        };
        let workspace = self.ensure_workspace(&row.workspace_id).await?;
        let is_shared_vm = crate::vm_session::has_proxy_metadata(Path::new(&row.log_path));
        let actor =
            SessionActor::load_with_options(Arc::clone(self), workspace, row, is_shared_vm).await?;
        let actor = {
            let mut sessions = self.sessions.write().map_err(|_| ErrorCode::Internal)?;
            match sessions.get(id) {
                Some(existing) => return Ok(Arc::clone(existing)),
                None => {
                    sessions.insert(id.clone(), Arc::clone(&actor));
                    actor
                }
            }
        };
        actor.start_indexer();
        if is_shared_vm {
            // G7 P5: phiên máy ảo dùng chung — gắn lại proxy + bù sự kiện (không hủy lượt).
            if let Err(error) = self.vm_sessions.reattach_session(self, &actor).await {
                eprintln!(
                    "windagent-runtime-host: gắn lại proxy máy ảo dùng chung cho phiên {} lỗi: {error}",
                    actor.session.id().as_str()
                );
            }
        } else {
            // G6: phiên cũ có máy ảo riêng thì gắn lại backend (không boot lại VM).
            self.vm.attach_loaded_session(self, &actor).await;
        }
        Ok(actor)
    }
}

/// Runs a turn that was already recorded, and what follows its end.
pub(crate) fn spawn_turn(state: Arc<HostState>, actor: Arc<SessionActor>, turn_id: TurnId) {
    state.memory_extractor.cancel_pending(actor.session.id());
    let session = Arc::clone(&actor.session);
    let workspace = state.workspace(&actor.workspace_id);
    tokio::spawn(async move {
        // G6: đồng bộ workspace → VM đầu lượt (chỉ khi phiên có máy ảo).
        state.vm.sync_turn_start(&state, &actor).await;
        let _ = session.run_turn(&turn_id, Arc::clone(&state.gateway)).await;
        let _ = session.flush().await;
        // G6: đồng bộ ngược guest → work\ cuối lượt để có diff mới nhất.
        state.vm.sync_turn_end(&state, &actor).await;
        actor.index_now().await;
        if let Some(workspace) = workspace {
            workspace.end_turn(&turn_id).await;
        }
        state
            .memory_extractor
            .schedule_after_turn(Arc::clone(&state), actor.clone());
        state
            .orchestration_wake
            .on_turn_finished(actor.session.id());
        // Final safety flush: emit any orchestration row changed during the
        // turn that its tool handler did not flush itself.
        crate::orchestration::events::flush_orch_updates(&state).await;
        // PH10: an interactive turn ending may free the shared workspace lock
        // for a pending shared worker.
        state.on_parallel_slot_freed();
    });
}
