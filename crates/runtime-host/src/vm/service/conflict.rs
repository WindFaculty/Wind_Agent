use super::*;

/// Kết quả giải quyết xung đột (kèm số mục đã đổi để ghi nhật ký).
pub(super) struct ResolveOutcome {
    pub(super) resolved: bool,
    pub(super) files_changed: u64,
    pub(super) files_deleted: u64,
}

impl VmService {
    /// Giải quyết một xung đột đồng bộ (M1/P3): giữ bản guest thì nhập đúng
    /// đường dẫn đó qua ChangeSet; giữ bản host thì chép bản host vào `work\`
    /// (bỏ bản guest). Trả false nếu đường dẫn không còn xung đột/không tìm thấy.
    pub async fn resolve_conflict(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        path: &str,
        keep_guest: bool,
    ) -> Result<bool, String> {
        let started = Instant::now();
        let result = self
            .resolve_conflict_inner(session_id, workspace, path, keep_guest)
            .await;
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::Resolve,
                VmSyncTrigger::User,
                outcome.files_changed,
                outcome.files_deleted,
                Vec::new(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::Resolve,
                VmSyncTrigger::User,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|outcome| outcome.resolved)
    }

    pub(super) async fn resolve_conflict_inner(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        path: &str,
        keep_guest: bool,
    ) -> Result<ResolveOutcome, String> {
        if !safe_relative_path(path) {
            return Err(format!("đường dẫn xung đột không hợp lệ: {path}"));
        }
        let lock = self.vm_lock(session_id).await;
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let rel = path.to_string();
        let ws_root = workspace.root().to_path_buf();
        let sid_for_mark = sid.clone();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_clone = Arc::clone(workspace);
        if keep_guest {
            // Nhập đúng một đường dẫn qua changeset.
            let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
                manager
                    .sync_guest_to_work(&sid)
                    .map_err(|e| e.to_string())?;
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let work_dir = paths.work_dir();
                let src = work_dir.join(&rel);
                let (to_copy, to_delete) = if src.symlink_metadata().is_ok() {
                    (vec![rel.clone()], Vec::new())
                } else {
                    (Vec::new(), vec![rel.clone()])
                };
                build_import_draft(
                    &ws_clone,
                    sid_typed,
                    &work_dir,
                    &to_copy,
                    &to_delete,
                    Vec::new(),
                )
            })
            .await
            .map_err(|e| format!("tác vụ giải quyết xung đột bị hủy: {e}"))??;
            let ImportBuild {
                draft,
                copied,
                deleted,
                ..
            } = built;
            if copied.is_empty() && deleted.is_empty() {
                return Ok(ResolveOutcome {
                    resolved: false,
                    files_changed: 0,
                    files_deleted: 0,
                });
            }
            let files_changed = copied.len() as u64;
            let files_deleted = deleted.len() as u64;
            let changeset = draft.build().map_err(|e| e.to_string())?;
            workspace
                .commit(changeset)
                .await
                .map_err(|e| e.to_string())?;
            let manager2 = Arc::clone(&self.manager);
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                manager2
                    .mark_imported(&sid_for_mark, &copied, &deleted)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("tác vụ đánh dấu giải quyết xung đột bị hủy: {e}"))??;
            Ok(ResolveOutcome {
                resolved: true,
                files_changed,
                files_deleted,
            })
        } else {
            // Giữ bản host: chép workspace → work\ (hoặc xóa work nếu host không có).
            let path_owned = path.to_string();
            let result = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let work_dir = paths.work_dir();
                let host_now = windagent_vm::manifest::file_sig(
                    &ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                );
                let dst = work_dir.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR));
                match host_now {
                    Some(_) => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst).map_err(|e| e.to_string())?;
                        }
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        std::fs::copy(
                            ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                            &dst,
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(vec![path_owned.clone()])
                    }
                    None => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst).map_err(|e| e.to_string())?;
                        }
                        Ok(Vec::new())
                    }
                }
            })
            .await
            .map_err(|e| format!("tác vụ giữ bản host bị hủy: {e}"))??;
            let files_changed = result.len() as u64;
            let files_deleted = u64::from(result.is_empty());
            let manager2 = Arc::clone(&self.manager);
            let sid2 = session_id.to_string();
            let rel2 = path.to_string();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                if result.is_empty() {
                    manager2
                        .mark_imported(&sid2, &[], &[rel2])
                        .map_err(|e| e.to_string())
                } else {
                    manager2
                        .mark_imported(&sid2, &result, &[])
                        .map_err(|e| e.to_string())
                }
            })
            .await
            .map_err(|e| format!("tác vụ đánh dấu giữ bản host bị hủy: {e}"))??;
            Ok(ResolveOutcome {
                resolved: true,
                files_changed,
                files_deleted,
            })
        }
    }
}
