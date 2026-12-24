//! Removes the folders of ended sessions from the running shared machine. The
//! service has the rules; which sessions ended is known here.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use windagent_types::SessionId;
use windagent_vm::VmState;
use windagent_vm_service::shared::{
    AgentVmDiskUsage, CleanupCandidate, SessionChangeSetState, plan_session_cleanup,
};
use windagent_workspace::review::ReviewState;

use super::Machines;
use super::session::VmSessionManager;

/// Một ChangeSet đang mở trong workspace của host.
struct OpenChangeset {
    session_id: String,
    pending: bool,
    created_ms: i64,
}

/// Ảnh chụp chỉ mục dùng khi dọn phiên.
struct IndexCleanupSnapshot {
    pending: HashSet<String>,
    settled: HashMap<String, i64>,
    sessions_info: HashMap<String, (i64, bool)>,
}

/// Thực thi một lượt dọn Q-G7-18 khi `AgentVm` đang chạy.
pub async fn run_host_cleanup_pass(state: &Machines, now_ms: i64) -> Result<u64, String> {
    let settings = state.settings_snapshot();
    let vm_name = VmSessionManager::default_vm_name(&settings);
    let agent_vm = state.vm.agent_vm();
    let status = agent_vm.status(&vm_name).await?;
    if status.state != VmState::Running {
        return Ok(0);
    }
    let disk = agent_vm.disk_usage(&vm_name).await?;
    if disk.sessions.is_empty() {
        return Ok(0);
    }
    let mtimes = agent_vm.session_mtimes(&vm_name).await.unwrap_or_default();
    let candidates = collect_host_cleanup_candidates(state, &disk, &mtimes).await;
    let plan = plan_session_cleanup(&candidates, disk.total_bytes, disk.free_bytes, now_ms);
    if plan.to_remove.is_empty() {
        return Ok(0);
    }
    let removed = agent_vm
        .cleanup_finished_sessions(&vm_name, &plan.to_remove)
        .await?;
    if removed > 0 {
        state.log.log(
            "agent_vm_cleanup",
            serde_json::json!({
                "vm": vm_name,
                "removed": removed,
                "early_low_disk": plan.early_low_disk,
                "sessions": plan.to_remove,
            }),
        );
    }
    Ok(removed)
}

async fn collect_host_cleanup_candidates(
    state: &Machines,
    disk: &AgentVmDiskUsage,
    mtimes: &HashMap<String, i64>,
) -> Vec<CleanupCandidate> {
    // 1. Gom trạng thái ChangeSet từ các workspace đang mở trong bộ nhớ.
    let mut mem_pending: HashSet<String> = HashSet::new();
    let mut mem_settled: HashMap<String, i64> = HashMap::new();
    for changeset in open_changesets(state) {
        if changeset.pending {
            mem_pending.insert(changeset.session_id);
        } else {
            let ts = changeset.created_ms;
            mem_settled
                .entry(changeset.session_id)
                .and_modify(|cur| *cur = (*cur).max(ts))
                .or_insert(ts);
        }
    }

    // 2. Đọc SQLite index (nếu đã sẵn sàng) để lấy ChangeSet và mốc cập nhật phiên bền vững.
    let sids: Vec<String> = disk
        .sessions
        .iter()
        .map(|entry| entry.session_id.clone())
        .collect();
    let index_snapshot = index_snapshot(state, sids).await;

    let mut candidates = Vec::with_capacity(disk.sessions.len());
    for entry in &disk.sessions {
        let sid = &entry.session_id;
        let session_id = SessionId::from(sid.clone());
        let proxy_loaded = state.vm_sessions.is_loaded(&session_id).await;
        let active_host_turn = host_turn_active(state, &session_id);
        let (idx_updated, idx_running) = index_snapshot
            .as_ref()
            .and_then(|snap| snap.sessions_info.get(sid).copied())
            .unwrap_or((0, false));
        let running = proxy_loaded || active_host_turn || idx_running;

        let is_pending = mem_pending.contains(sid)
            || index_snapshot
                .as_ref()
                .is_some_and(|snap| snap.pending.contains(sid));
        let settled_ts = match (
            mem_settled.get(sid).copied(),
            index_snapshot
                .as_ref()
                .and_then(|snap| snap.settled.get(sid).copied()),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let finished_at_ms = match (
            (idx_updated > 0).then_some(idx_updated),
            mtimes.get(sid).copied(),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let changeset = if is_pending {
            SessionChangeSetState::PendingReview
        } else if let Some(cs_created) = settled_ts {
            // `sessions.updated` được cập nhật khi `changeset/review` ghi sự kiện duyệt.
            let settled_at_ms = finished_at_ms.map_or(cs_created, |upd| upd.max(cs_created));
            SessionChangeSetState::Settled { settled_at_ms }
        } else {
            SessionChangeSetState::None
        };
        candidates.push(CleanupCandidate {
            session_id: sid.clone(),
            running,
            finished_at_ms,
            changeset,
            used_bytes: entry.used_bytes,
        });
    }
    candidates
}

fn open_changesets(state: &Machines) -> Vec<OpenChangeset> {
    let mut out = Vec::new();
    let workspaces: Vec<Arc<windagent_host_sessions::sessions::WorkspaceActor>> = state
        .workspaces
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for ws in workspaces {
        for stored in ws.workspace.changesets() {
            let Some(sid) = stored.changeset.session_id.as_ref() else {
                continue;
            };
            let pending = stored
                .files
                .iter()
                .any(|file| matches!(file.state, ReviewState::Unreviewed | ReviewState::Conflict));
            let created_ms = i64::try_from(stored.changeset.created_ms).unwrap_or(0);
            out.push(OpenChangeset {
                session_id: sid.as_str().to_string(),
                pending,
                created_ms,
            });
        }
    }
    out
}

async fn index_snapshot(state: &Machines, sids: Vec<String>) -> Option<IndexCleanupSnapshot> {
    let index = Arc::clone(&state.index);
    index.try_access().await.as_ref()?;
    index
        .reader(move |reader| {
            let mut pending = HashSet::new();
            for pending_state in ["unreviewed", "partial", "conflict"] {
                for row in reader.changesets_by_state(pending_state)? {
                    if let Some(sid) = row.session_id {
                        pending.insert(sid.as_str().to_string());
                    }
                }
            }
            let mut settled: HashMap<String, i64> = HashMap::new();
            for settled_state in ["kept", "reverted"] {
                for row in reader.changesets_by_state(settled_state)? {
                    if let Some(sid) = row.session_id {
                        let key = sid.as_str().to_string();
                        settled
                            .entry(key)
                            .and_modify(|cur| *cur = (*cur).max(row.created))
                            .or_insert(row.created);
                    }
                }
            }
            let mut sessions_info: HashMap<String, (i64, bool)> = HashMap::new();
            for sid in sids {
                let id = SessionId::from(sid.clone());
                let session_row = reader.session(&id)?;
                let turns = reader.turns(&id)?;
                let turn_running = turns
                    .iter()
                    .any(|turn| matches!(turn.state.as_str(), "running" | "pending" | "queued"));
                if let Some(row) = session_row {
                    sessions_info.insert(sid, (row.updated, turn_running));
                } else if turn_running {
                    sessions_info.insert(sid, (0, true));
                }
            }
            Ok(IndexCleanupSnapshot {
                pending,
                settled,
                sessions_info,
            })
        })
        .await
        .ok()
}

fn host_turn_active(state: &Machines, id: &SessionId) -> bool {
    state.session(id).is_some_and(|actor| {
        actor
            .session
            .active_turn()
            .ok()
            .flatten()
            .and_then(|turn| actor.session.turn(&turn).ok().flatten())
            .is_some_and(|turn| !turn.is_terminal())
    })
}
