//! Tells clients how many approvals of background work are waiting.

use std::sync::Arc;

use windagent_run_api::ApprovalsChangedNotification;
use windagent_types::{RunState, SafeU64};

use super::Runs;

/// Emits `approvals/changed` with the current pending count.
pub(crate) async fn emit_approvals_changed(state: &Arc<Runs>) {
    if !state.events.has_listener() {
        return;
    }
    let count = state
        .work
        .runs()
        .list_runs(None, None, Some(RunState::NeedsApproval), 10_000)
        .map(|runs| runs.len() as u64)
        .unwrap_or(0);
    let company_count = if state.company_migration_applied() {
        0
    } else {
        state
            .work
            .list_company_approvals(None)
            .map(|entries| entries.len() as u64)
            .unwrap_or(0)
    };
    let orch_count = state
        .work
        .with_conn(windagent_orchestration::store::count_pending_orch_approvals)
        .unwrap_or(0);
    let pending = count
        .saturating_add(company_count)
        .saturating_add(orch_count);
    state
        .events
        .emit(ApprovalsChangedNotification {
            pending_count: SafeU64::saturating(pending),
        })
        .await;
}
