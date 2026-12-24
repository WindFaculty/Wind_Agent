//! Host-wide state: profile layout, settings, index, audit, catalog and
//! background recovery (DES-G3-002/006, F4c).
//!
//! One [`HostState`] is built per v3 connection and owns every long-lived
//! service. `HostRuntime` keeps the G2 engine for the legacy v2 probe; both
//! share the same profile layout.

use std::{
    ops::Deref,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering},
    },
};
use windagent_protocol::v3::TurnId;

use crate::sessions::Sessions;
use crate::{base::notify::Notifier, memory_service::MemoryExtractor, sessions::SessionActor};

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
    pub(crate) layer: Arc<Sessions>,
    /// Serializes attempt finalization with manager rollback and cancellation.
    pub(crate) run_mutation_lock: tokio::sync::Mutex<()>,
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

// The target is the `Arc`, so a function that keeps the layer (`&Arc<Sessions>`)
// also takes a `&Arc<HostState>` as is.
impl Deref for HostState {
    type Target = Arc<Sessions>;

    fn deref(&self) -> &Arc<Sessions> {
        &self.layer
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
