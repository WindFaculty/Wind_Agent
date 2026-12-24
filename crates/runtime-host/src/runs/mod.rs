//! Background work next to the user's own turns: the slots that runs and
//! workers share, their worktrees and the approvals they wait for.

use std::ops::Deref;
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

    #[must_use]
    pub fn company_enabled(&self) -> bool {
        self.settings_snapshot()
            .company
            .is_some_and(|company| company.enabled)
    }

    /// Workers, the pump and wake-ups run for orchestration and for the
    /// company, whose tasks are orchestration tasks.
    #[must_use]
    pub fn orchestration_runtime_enabled(&self) -> bool {
        self.settings_snapshot().effective_orchestration_enabled() || self.company_enabled()
    }
}
