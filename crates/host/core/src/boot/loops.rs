//! What runs in the background for as long as the host does.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::sync::mpsc;
use windagent_events::Events;
use windagent_extension_api::McpStatusNotification;
use windagent_host_machines::vm::session::VmSessionManager;
use windagent_types::Event;

use crate::state::HostState;

/// Emits what a service puts in its queue.
pub(super) async fn forward<E: Event>(events: Events, mut updates: mpsc::UnboundedReceiver<E>) {
    while let Some(update) = updates.recv().await {
        events.emit(update).await;
    }
}

fn orphan_bytes(orphans: &[windagent_vm_api::VmOrphan]) -> u64 {
    orphans
        .iter()
        .filter_map(|orphan| orphan.bytes.map(windagent_types::SafeU64::get))
        .fold(0u64, u64::saturating_add)
}

/// Lists the machines nobody owns, once. Removing them needs the user.
pub(super) async fn report_orphan_machines(state: Arc<HostState>) {
    // No process is started only to find that nothing can run here.
    if state.vm_core.is_none() && state.vm.probe().reason().is_some() {
        return;
    }
    let live = state.live_session_ids().await;
    let live = live.into_iter().map(Into::into).collect();
    let shared = VmSessionManager::default_vm_name(&state.settings_snapshot());
    match state.vm.own.orphans(live, shared, false).await {
        Ok(found) if found.orphans.is_empty() => {}
        Ok(found) => {
            let bytes = orphan_bytes(&found.orphans);
            state.log.log(
                "vm_orphans",
                json!({ "orphans": found.orphans, "bytes": bytes }),
            );
        }
        Err(error) => state
            .log
            .log("vm_orphans_failed", json!({ "error": error.message })),
    }
}

/// PH22: host-owned coordinator sessions for company Runs.
pub(super) async fn start_company_coordinators(state: Arc<HostState>) {
    if let Err(error) =
        windagent_host_schedules::scheduler::company_orch::ensure_company_coordinators(&state).await
    {
        state
            .log
            .log("company_coordinator_failed", json!({ "error": error }));
    }
}

/// Waits for the journals, then picks up the orchestration of the last run.
pub(super) async fn resume_orchestration(state: Arc<HostState>) {
    state.wait_journals().await;
    let orchestrator = Arc::clone(&state.layer.layer);
    drop(state);
    windagent_host_orchestration::orchestration::wake::reconcile_startup(orchestrator).await;
}

/// Compares the worktrees on disk with the registry (DES-G5-307).
pub(super) async fn reconcile_worktrees(state: Arc<HostState>) {
    windagent_host_schedules::scheduler::executor::reconcile_worktrees(&state).await;
}

/// Tells every session when the tools of an MCP server change.
pub(super) async fn follow_mcp(
    state: Arc<HostState>,
    mut updates: broadcast::Receiver<McpStatusNotification>,
) {
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => break,
            status = updates.recv() => match status {
                Ok(status) => {
                    state.events.emit(status).await;
                    state.refresh_sessions_mcp().await;
                }
                Err(RecvError::Closed) => break,
                Err(RecvError::Lagged(_)) => {}
            }
        }
    }
}

/// Wakes the scheduler. Every 15 s and at once at the start, so that a jump of
/// the wall clock is noticed on the next pass.
pub(super) async fn tick(state: Arc<HostState>) {
    let mut interval = tokio::time::interval(Duration::from_secs(15));
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => break,
            _ = interval.tick() => {
                state.pump_parallel().await;
                if !state.shutdown.is_cancelled() {
                    windagent_host_schedules::look_around::tick(&state, &state.maintenance).await;
                    state.memory.tick();
                }
            }
        }
    }
}

/// Removes the folders `/agents/<sid>` of ended sessions from a running shared
/// machine: 7 days after their change set was settled, or sooner when less than
/// 20% of the disk is free. Never starts the machine (Q-G7-18).
pub(super) async fn clean_agent_machine(state: Arc<HostState>) {
    // Do not start the VM service on a machine without a hypervisor.
    if state.vm_core.is_none() && state.vm.probe().reason().is_some() {
        return;
    }
    let clock = windagent_clock::SystemClock::new();
    let mut interval = tokio::time::interval(windagent_host_machines::vm::cleanup::INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    // Bỏ nhịp đầu ngay lúc khởi động để tránh ảnh hưởng tốc độ mở app/test.
    interval.tick().await;
    loop {
        tokio::select! {
            () = state.shutdown.cancelled() => break,
            _ = interval.tick() => {
                if !state.vm_service_live() {
                    continue;
                }
                if let Err(error) =
                    windagent_host_machines::vm::cleanup::run_host_cleanup_pass(&state, windagent_clock::Clock::wall_ms(&clock)).await
                {
                    state.log.log(
                        "agent_vm_cleanup_failed",
                        json!({ "error": error }),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use windagent_types::{SafeU64, SessionId};
    use windagent_vm_api::{VmOrphan, VmOrphanKind};

    use super::*;

    #[test]
    fn orphan_bytes_sums_dry_run_entries() {
        let orphans = vec![
            VmOrphan {
                kind: VmOrphanKind::SessionDir,
                session_id: Some(SessionId::from("s1")),
                pid: None,
                path: Some("/a".to_string()),
                bytes: Some(SafeU64::new(1024)),
                reason: "old".to_string(),
                cleaned: false,
            },
            VmOrphan {
                kind: VmOrphanKind::Process,
                session_id: Some(SessionId::from("s2")),
                pid: Some(SafeU64::new(99)),
                path: None,
                bytes: None,
                reason: "proc".to_string(),
                cleaned: false,
            },
            VmOrphan {
                kind: VmOrphanKind::TempDir,
                session_id: None,
                pid: None,
                path: Some("/tmp/x".to_string()),
                bytes: Some(SafeU64::new(2048)),
                reason: "tmp".to_string(),
                cleaned: false,
            },
        ];
        assert_eq!(orphan_bytes(&orphans), 3072);
    }
}
