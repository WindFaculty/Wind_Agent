//! Company tier on the orchestration core (PH22 · TASK-ORCH-022).
//!
//! When `company.orchestration_core` is enabled (and the one-way migration
//! marker is `applied`), company tasks live in `orch_tasks`/`orch_dispatches`
//! with company metadata in `orch_company_*`; the legacy `company/*` RPC
//! surface projects those rows. The legacy path stays untouched behind the
//! flag.

pub(crate) mod flow;
pub(crate) mod migrate;
pub(crate) mod profile;
pub(crate) mod projection;
pub(crate) mod store;

pub use flow::list_company_tasks;
pub(crate) use flow::{
    CompanyApprovalError, HeartbeatOutcome, after_dispatch, company_start_core,
    decide_company_approval_core, dispatch_from_heartbeat, ensure_company_coordinators,
    pause_company, sync_meta_after_settlement, tasks_by_state_core,
};
pub use migrate::{
    ApprovalsMigrationOutcome, MigrationOutcome, PendingRestoreOutcome, apply_pending_restore,
    ensure_approvals_migrated, ensure_migrated,
};
pub(crate) use migrate::{clear_pending_restore, old_path_blocked, schedule_rollback};

impl crate::state::HostState {
    /// PH22: true when the migration marker is applied (regardless of the
    /// current flag); used to block the legacy path until a backup restore.
    #[must_use]
    pub fn company_migration_applied(&self) -> bool {
        self.company_core_active
            .load(std::sync::atomic::Ordering::SeqCst)
            || old_path_blocked(self.scheduler.store()).unwrap_or(false)
    }
}
