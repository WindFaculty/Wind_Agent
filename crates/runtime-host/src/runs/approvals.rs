//! Tells clients how many approvals of background work are waiting.

use std::sync::Arc;

use windagent_protocol::v3::RunState;

use super::Runs;

/// Emits `approvals/changed` with the current pending count.
pub(crate) async fn emit_approvals_changed(state: &Arc<Runs>) {
    let Some(notifier) = state.notifier() else {
        return;
    };
    let count = state
        .work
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
        .with_conn(crate::work::orchestration::count_pending_orch_approvals)
        .unwrap_or(0);
    notifier
        .notify_approvals_changed(
            count
                .saturating_add(company_count)
                .saturating_add(orch_count),
        )
        .await;
}
