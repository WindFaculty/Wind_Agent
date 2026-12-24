//! Background work next to the user's own turns: the slots that runs and
//! workers share, their worktrees and the approvals they wait for.

use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

use futures_util::future::BoxFuture;

use windagent_run::ParallelSlots;

use crate::vm::Machines;

pub mod approvals;
pub mod cleanup;
pub mod worktrees;

/// Hands free slots to whatever waits for one. Set by the layer that knows
/// every queue.
pub(crate) trait SlotPump: Send + Sync {
    /// Soon, once for many calls; safe to call from sync code.
    fn wake(&self);
    fn fill(&self) -> BoxFuture<'_, ()>;
}

pub struct Runs {
    pub(crate) layer: Arc<Machines>,
    pub slots: Arc<ParallelSlots>,
    pub(crate) pump: OnceLock<Arc<dyn SlotPump>>,
    /// One-shot preview tokens for `worktree/cleanup_apply` (PH17).
    pub worktree_cleanup: cleanup::WorktreeCleanupState,
    /// PH22: true when the company core migration marker is applied and
    /// `company.orchestration_core` is enabled. Both queues and the approval
    /// count depend on which core runs company work.
    pub(crate) company_core_active: AtomicBool,
}

impl Deref for Runs {
    type Target = Arc<Machines>;

    fn deref(&self) -> &Arc<Machines> {
        &self.layer
    }
}

impl Runs {
    /// A slot or something a waiting worker needs was freed (PH10).
    pub fn on_parallel_slot_freed(&self) {
        if let Some(pump) = self.pump.get() {
            pump.wake();
        }
    }

    /// Starts what can start now and returns when that is decided.
    pub async fn pump_parallel(&self) {
        if let Some(pump) = self.pump.get() {
            pump.fill().await;
        }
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

    /// PH22: true when the migration marker is applied (regardless of the
    /// current flag); used to block the legacy path until a backup restore.
    #[must_use]
    pub fn company_migration_applied(&self) -> bool {
        self.company_core_active.load(Ordering::SeqCst)
            || self.work.company_migration_applied().unwrap_or(false)
    }

    /// Orchestration workers/pump/wake are active when either the
    /// orchestration core is enabled or company runs on the core.
    #[must_use]
    pub fn orchestration_runtime_enabled(&self) -> bool {
        self.settings_snapshot().effective_orchestration_enabled() || self.company_core_enabled()
    }
}
