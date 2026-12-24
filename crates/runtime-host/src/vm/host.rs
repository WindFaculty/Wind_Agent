//! Móc nối giữa `vm/` và các lớp bên ngoài (phiên, workspace, chỉ mục, log).
//!
//! Trait hẹp khai ở đây; bản cài cho kiểu thật của host nằm cùng tệp này và
//! sau chuyển sang `wiring.rs` khi `vm/` thành tiến trình riêng.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use futures_util::future::BoxFuture;
use tokio_util::sync::CancellationToken;
use windagent_agent::vm_exec::VmExec;
use windagent_gateway::loopback::{LoopbackLease, LoopbackRun};
use windagent_protocol::v3::{HostSettings, ModelRef, SessionId, TurnId};
use windagent_workspace::Workspace;

use crate::vm::agent::AgentVmService;

/// Phần phiên mà `vm/` nhìn thấy (thay cho `crate::sessions::SessionActor`).
pub trait SessionVmView: Send + Sync {
    fn vm_session_id(&self) -> SessionId;
    fn vm_session_id_str(&self) -> String;
    fn vm_workspace(&self) -> Arc<Workspace>;
    fn vm_workspace_id(&self) -> windagent_protocol::v3::WorkspaceId;
    fn vm_has_exec(&self) -> bool;
    fn vm_set_exec(&self, exec: Arc<dyn VmExec>);
    fn vm_clear_exec(&self);
    fn vm_set_gui_enabled(&self, enabled: bool);
    fn vm_unblock_gui_input(&self);
    fn vm_model_ref_or_auto(&self) -> ModelRef;
    fn vm_host_turn_active(&self) -> bool;
}

impl SessionVmView for crate::sessions::SessionActor {
    fn vm_session_id(&self) -> SessionId {
        self.session.id().clone()
    }

    fn vm_session_id_str(&self) -> String {
        self.session.id().as_str().to_string()
    }

    fn vm_workspace(&self) -> Arc<Workspace> {
        Arc::clone(self.session.workspace())
    }

    fn vm_workspace_id(&self) -> windagent_protocol::v3::WorkspaceId {
        self.workspace_id.clone()
    }

    fn vm_has_exec(&self) -> bool {
        self.session.vm_exec().is_some()
    }

    fn vm_set_exec(&self, exec: Arc<dyn VmExec>) {
        self.session.set_vm_exec(exec);
    }

    fn vm_clear_exec(&self) {
        self.session.clear_vm_exec();
    }

    fn vm_set_gui_enabled(&self, enabled: bool) {
        let _ = self.session.set_gui_enabled(enabled);
    }

    fn vm_unblock_gui_input(&self) {
        self.session.set_gui_input_blocked(None);
    }

    fn vm_model_ref_or_auto(&self) -> ModelRef {
        self.session
            .model_ref()
            .unwrap_or_else(|_| ModelRef::auto())
    }

    fn vm_host_turn_active(&self) -> bool {
        self.session
            .active_turn()
            .ok()
            .flatten()
            .and_then(|tid| self.session.turn(&tid).ok().flatten())
            .is_some_and(|turn| !turn.is_terminal())
    }
}

impl<T: SessionVmView + ?Sized> SessionVmView for Arc<T> {
    fn vm_session_id(&self) -> SessionId {
        (**self).vm_session_id()
    }

    fn vm_session_id_str(&self) -> String {
        (**self).vm_session_id_str()
    }

    fn vm_workspace(&self) -> Arc<Workspace> {
        (**self).vm_workspace()
    }

    fn vm_workspace_id(&self) -> windagent_protocol::v3::WorkspaceId {
        (**self).vm_workspace_id()
    }

    fn vm_has_exec(&self) -> bool {
        (**self).vm_has_exec()
    }

    fn vm_set_exec(&self, exec: Arc<dyn VmExec>) {
        (**self).vm_set_exec(exec);
    }

    fn vm_clear_exec(&self) {
        (**self).vm_clear_exec();
    }

    fn vm_set_gui_enabled(&self, enabled: bool) {
        (**self).vm_set_gui_enabled(enabled);
    }

    fn vm_unblock_gui_input(&self) {
        (**self).vm_unblock_gui_input();
    }

    fn vm_model_ref_or_auto(&self) -> ModelRef {
        (**self).vm_model_ref_or_auto()
    }

    fn vm_host_turn_active(&self) -> bool {
        (**self).vm_host_turn_active()
    }
}

/// Phần trạng thái host mà đồng bộ lượt / gắn phiên cần.
pub trait TurnHost: Send + Sync {
    fn host_settings(&self) -> HostSettings;
    fn host_workspace_root(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<PathBuf>;
    fn host_workspace_revision(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<u64>;
    fn host_acquire_lease<'a>(
        &'a self,
        session_id: SessionId,
        turn_id: TurnId,
        model: ModelRef,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LoopbackLease, String>>;
    fn host_cancel_token(&self) -> CancellationToken;
}

impl TurnHost for crate::sessions::Sessions {
    fn host_settings(&self) -> HostSettings {
        self.settings_snapshot()
    }

    fn host_workspace_root(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<PathBuf> {
        self.workspace(id)
            .map(|ws| ws.workspace.root().to_path_buf())
    }

    fn host_workspace_revision(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<u64> {
        self.workspace(id).map(|ws| ws.workspace.revision())
    }

    fn host_acquire_lease<'a>(
        &'a self,
        session_id: SessionId,
        turn_id: TurnId,
        model: ModelRef,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LoopbackLease, String>> {
        let loopback = Arc::clone(&self.loopback);
        Box::pin(async move {
            loopback
                .acquire(LoopbackRun {
                    session_id,
                    turn_id,
                    model,
                    cancel,
                })
                .await
                .map_err(|error| error.to_string())
        })
    }

    fn host_cancel_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }
}

impl TurnHost for crate::vm::Machines {
    fn host_settings(&self) -> HostSettings {
        let sessions: &crate::sessions::Sessions = self;
        sessions.host_settings()
    }

    fn host_workspace_root(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<PathBuf> {
        let sessions: &crate::sessions::Sessions = self;
        sessions.host_workspace_root(id)
    }

    fn host_workspace_revision(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<u64> {
        let sessions: &crate::sessions::Sessions = self;
        sessions.host_workspace_revision(id)
    }

    fn host_acquire_lease<'a>(
        &'a self,
        session_id: SessionId,
        turn_id: TurnId,
        model: ModelRef,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LoopbackLease, String>> {
        let sessions: &'a crate::sessions::Sessions = self;
        sessions.host_acquire_lease(session_id, turn_id, model, cancel)
    }

    fn host_cancel_token(&self) -> CancellationToken {
        let sessions: &crate::sessions::Sessions = self;
        sessions.host_cancel_token()
    }
}

impl<T: TurnHost + ?Sized> TurnHost for Arc<T> {
    fn host_settings(&self) -> HostSettings {
        (**self).host_settings()
    }

    fn host_workspace_root(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<PathBuf> {
        (**self).host_workspace_root(id)
    }

    fn host_workspace_revision(&self, id: &windagent_protocol::v3::WorkspaceId) -> Option<u64> {
        (**self).host_workspace_revision(id)
    }

    fn host_acquire_lease<'a>(
        &'a self,
        session_id: SessionId,
        turn_id: TurnId,
        model: ModelRef,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<LoopbackLease, String>> {
        (**self).host_acquire_lease(session_id, turn_id, model, cancel)
    }

    fn host_cancel_token(&self) -> CancellationToken {
        (**self).host_cancel_token()
    }
}

/// Tra cứu phiên đang mở theo mã (cho vòng quota).
pub trait SessionDirectory: Send + Sync {
    fn session_actor(&self, id: &SessionId) -> Option<Arc<dyn SessionVmView>>;
}

impl SessionDirectory for crate::sessions::Sessions {
    fn session_actor(&self, id: &SessionId) -> Option<Arc<dyn SessionVmView>> {
        self.session(id)
            .map(|actor| actor as Arc<dyn SessionVmView>)
    }
}

impl SessionDirectory for crate::vm::Machines {
    fn session_actor(&self, id: &SessionId) -> Option<Arc<dyn SessionVmView>> {
        let sessions: &crate::sessions::Sessions = self;
        sessions.session_actor(id)
    }
}

/// Đồng hồ cho lượt dọn định kỳ (chỉ cần giờ tường).
pub trait CleanupClock: Send + Sync {
    fn wall_ms(&self) -> i64;
}

impl<T: crate::base::clock::Clock + ?Sized> CleanupClock for T {
    fn wall_ms(&self) -> i64 {
        crate::base::clock::Clock::wall_ms(self)
    }
}

/// Một ChangeSet đang mở trong workspace của host (dùng khi dọn phiên).
pub struct OpenChangeset {
    pub session_id: String,
    pub pending: bool,
    pub created_ms: i64,
}

/// Ảnh chụp chỉ mục dùng khi dọn phiên.
pub struct IndexCleanupSnapshot {
    pub pending: HashSet<String>,
    pub settled: HashMap<String, i64>,
    pub sessions_info: HashMap<String, (i64, bool)>,
}

/// Phần trạng thái host mà lượt dọn phiên Q-G7-18 cần.
pub trait CleanupHost: Send + Sync {
    fn cleanup_settings(&self) -> HostSettings;
    fn cleanup_agent_vm(&self) -> Arc<AgentVmService>;
    fn cleanup_log(&self, event: &str, fields: serde_json::Value);
    fn cleanup_open_changesets(&self) -> Vec<OpenChangeset>;
    fn cleanup_index_snapshot<'a>(
        &'a self,
        sids: Vec<String>,
    ) -> BoxFuture<'a, Option<IndexCleanupSnapshot>>;
    fn cleanup_proxy_loaded<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, bool>;
    fn cleanup_host_turn_active(&self, id: &SessionId) -> bool;
}

impl CleanupHost for crate::vm::Machines {
    fn cleanup_settings(&self) -> HostSettings {
        self.settings_snapshot()
    }

    fn cleanup_agent_vm(&self) -> Arc<AgentVmService> {
        Arc::clone(self.vm.agent_vm())
    }

    fn cleanup_log(&self, event: &str, fields: serde_json::Value) {
        self.log.log(event, fields);
    }

    fn cleanup_open_changesets(&self) -> Vec<OpenChangeset> {
        let mut out = Vec::new();
        let workspaces: Vec<Arc<crate::sessions::WorkspaceActor>> = self
            .workspaces
            .read()
            .map(|map| map.values().cloned().collect())
            .unwrap_or_default();
        for ws in workspaces {
            for stored in ws.workspace.changesets() {
                let Some(sid) = stored.changeset.session_id.as_ref() else {
                    continue;
                };
                let pending = stored.files.iter().any(|file| {
                    matches!(
                        file.state,
                        windagent_workspace::review::ReviewState::Unreviewed
                            | windagent_workspace::review::ReviewState::Conflict
                    )
                });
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

    fn cleanup_index_snapshot<'a>(
        &'a self,
        sids: Vec<String>,
    ) -> BoxFuture<'a, Option<IndexCleanupSnapshot>> {
        let index = Arc::clone(&self.index);
        Box::pin(async move {
            index.try_access().await.as_ref()?;
            index
                .reader(move |reader| {
                    let mut pending = std::collections::HashSet::new();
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
                        let turn_running = turns.iter().any(|turn| {
                            matches!(turn.state.as_str(), "running" | "pending" | "queued")
                        });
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
        })
    }

    fn cleanup_proxy_loaded<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, bool> {
        Box::pin(async move { self.vm_sessions.is_loaded(id).await })
    }

    fn cleanup_host_turn_active(&self, id: &SessionId) -> bool {
        self.session(id)
            .is_some_and(|actor| actor.vm_host_turn_active())
    }
}

impl<T: CleanupHost + ?Sized> CleanupHost for Arc<T> {
    fn cleanup_settings(&self) -> HostSettings {
        (**self).cleanup_settings()
    }

    fn cleanup_agent_vm(&self) -> Arc<AgentVmService> {
        (**self).cleanup_agent_vm()
    }

    fn cleanup_log(&self, event: &str, fields: serde_json::Value) {
        (**self).cleanup_log(event, fields);
    }

    fn cleanup_open_changesets(&self) -> Vec<OpenChangeset> {
        (**self).cleanup_open_changesets()
    }

    fn cleanup_index_snapshot<'a>(
        &'a self,
        sids: Vec<String>,
    ) -> BoxFuture<'a, Option<IndexCleanupSnapshot>> {
        (**self).cleanup_index_snapshot(sids)
    }

    fn cleanup_proxy_loaded<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, bool> {
        (**self).cleanup_proxy_loaded(id)
    }

    fn cleanup_host_turn_active(&self, id: &SessionId) -> bool {
        (**self).cleanup_host_turn_active(id)
    }
}

/// Danh sách mã phiên còn sống cho dọn máy ảo mồ côi (bộ nhớ + log + chỉ mục).
pub trait LiveSessions: Send + Sync {
    fn collect_live_session_ids<'a>(&'a self) -> BoxFuture<'a, HashSet<String>>;
}

impl LiveSessions for crate::vm::Machines {
    fn collect_live_session_ids<'a>(&'a self) -> BoxFuture<'a, HashSet<String>> {
        Box::pin(async move {
            let mut ids = HashSet::new();
            if let Ok(sessions) = self.sessions.read() {
                for (id, actor) in sessions.iter() {
                    ids.insert(id.as_str().to_string());
                    if actor.vm_has_exec() {
                        ids.insert(id.as_str().to_string());
                    }
                }
            }
            let sessions_dir = self.profile_root.sessions_dir();
            let from_logs =
                tokio::task::spawn_blocking(move || session_ids_from_logs(&sessions_dir))
                    .await
                    .unwrap_or_default();
            ids.extend(from_logs);
            if let Some(access) = self.index.try_access().await {
                let mut workspaces: Vec<windagent_protocol::v3::WorkspaceId> = self
                    .records()
                    .into_iter()
                    .map(|record| record.workspace_id)
                    .collect();
                if let Ok(loaded) = self.workspaces.read() {
                    for id in loaded.keys() {
                        if !workspaces.contains(id) {
                            workspaces.push(id.clone());
                        }
                    }
                }
                if !workspaces.is_empty() {
                    let path = access.path.clone();
                    let from_index = tokio::task::spawn_blocking(move || {
                        let Ok(reader) = windagent_store::index::IndexReader::open(&path) else {
                            return Vec::new();
                        };
                        let mut found = Vec::new();
                        for workspace in workspaces {
                            if let Ok(rows) = reader.sessions(&workspace) {
                                found.extend(
                                    rows.into_iter().map(|row| row.id.as_str().to_string()),
                                );
                            }
                        }
                        found
                    })
                    .await
                    .unwrap_or_default();
                    ids.extend(from_index);
                }
            }
            ids
        })
    }
}

impl<T: LiveSessions + ?Sized> LiveSessions for Arc<T> {
    fn collect_live_session_ids<'a>(&'a self) -> BoxFuture<'a, HashSet<String>> {
        (**self).collect_live_session_ids()
    }
}

/// Quét thư mục log phiên của store (`sessions/<yyyy>/<id>.jsonl`), không
/// đi theo liên kết tượng trưng/reparse point.
fn session_ids_from_logs(dir: &std::path::Path) -> Vec<String> {
    let mut ids = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if windagent_vm::winproc::is_link_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if windagent_vm::paths::valid_session_id(stem) {
                ids.push(stem.to_string());
            }
        }
    }
    ids
}
