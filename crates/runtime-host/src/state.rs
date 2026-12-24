//! Host-wide state: profile layout, settings, index, audit, catalog and
//! background recovery (DES-G3-002/006, F4c).
//!
//! One [`HostState`] is built per v3 connection and owns every long-lived
//! service. `HostRuntime` keeps the G2 engine for the legacy v2 probe; both
//! share the same profile layout.

use std::{
    ops::Deref,
    sync::{Arc, RwLock, atomic::AtomicBool},
};
use windagent_types::TurnId;

use crate::ports::memory::ReadableSession;
use crate::scheduler::Schedules;
use crate::sessions::SessionActor;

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
    pub(crate) layer: Arc<Schedules>,
    pub(crate) memory: Arc<windagent_memory::Memory>,
    pub(crate) extension: Arc<windagent_extension::Extension>,
    /// PH21: Look around lock.
    pub maintenance: Arc<crate::maintenance::MaintenanceService>,
    pub(crate) journals_ready: tokio::sync::watch::Sender<bool>,
    pub(crate) recovery: RwLock<RecoveryView>,
    pub(crate) recovery_started: AtomicBool,
    /// Trợ lý ảo Gemini 4 Live.
    pub assistant: Arc<crate::assistant::AssistantService>,
}

// The target is the `Arc`, so a function that keeps the layer (`&Arc<Schedules>`)
// also takes a `&Arc<HostState>` as is.
impl Deref for HostState {
    type Target = Arc<Schedules>;

    fn deref(&self) -> &Arc<Schedules> {
        &self.layer
    }
}

impl HostState {
    pub fn recovery_view(&self) -> RecoveryView {
        self.recovery
            .read()
            .map(|view| view.clone())
            .unwrap_or_default()
    }
}

/// Runs a turn that was already recorded, and what follows its end.
pub(crate) fn spawn_turn(state: Arc<HostState>, actor: Arc<SessionActor>, turn_id: TurnId) {
    state.memory.session_busy(actor.session.id());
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
            .memory
            .session_idle(Arc::new(ReadableSession(Arc::clone(&actor))));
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
