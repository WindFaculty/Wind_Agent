use super::*;

/// Kết quả giải quyết xung đột (kèm số mục đã đổi để ghi nhật ký).
pub(super) struct ResolveOutcome {
    pub(super) resolved: bool,
    pub(super) files_changed: u64,
    pub(super) files_deleted: u64,
}

fn resolve_vm_error(error: windagent_vm::VmError) -> Failure {
    let code = match &error {
        windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
        windagent_vm::VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
        _ => ErrorCode::Internal,
    };
    Failure::new(code, error.to_string())
}

impl VmService {
    /// Giải quyết một xung đột đồng bộ (M1/P3): giữ bản guest thì nhập đúng
    /// đường dẫn đó qua ChangeSet; giữ bản host thì chép bản host vào `work\`
    /// (bỏ bản guest). Trả false nếu đường dẫn không còn xung đột/không tìm thấy.
    pub async fn resolve_conflict(
        &self,
        session_id: &str,
        folder: &Arc<dyn VmFolder>,
        path: &str,
        keep_guest: bool,
    ) -> Result<bool, Failure> {
        let started = Instant::now();
        let result = self
            .resolve_conflict_inner(session_id, folder, path, keep_guest)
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
                Some(error.message.to_string()),
            ),
        }
        result.map(|outcome| outcome.resolved)
    }

    pub(super) async fn resolve_conflict_inner(
        &self,
        session_id: &str,
        folder: &Arc<dyn VmFolder>,
        path: &str,
        keep_guest: bool,
    ) -> Result<ResolveOutcome, Failure> {
        if !safe_relative_path(path) {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                format!("đường dẫn xung đột không hợp lệ: {path}"),
            ));
        }
        let lock = self.vm_lock(session_id).await;
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let rel = path.to_string();
        let ws_root = folder.root().to_path_buf();
        let sid_for_mark = sid.clone();
        let folder2 = Arc::clone(folder);
        if keep_guest {
            // Nhập đúng một đường dẫn qua changeset.
            let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, Failure> {
                manager.sync_guest_to_work(&sid).map_err(resolve_vm_error)?;
                let paths = manager.paths(&sid).map_err(resolve_vm_error)?;
                let work_dir = paths.work_dir();
                let src = work_dir.join(&rel);
                let (to_copy, to_delete) = if src.symlink_metadata().is_ok() {
                    (vec![rel.clone()], Vec::new())
                } else {
                    (Vec::new(), vec![rel.clone()])
                };
                build_import(
                    folder2.as_ref(),
                    &work_dir,
                    &to_copy,
                    &to_delete,
                    Vec::new(),
                )
                .map_err(|e| Failure::new(ErrorCode::Internal, e))
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ giải quyết xung đột bị hủy: {e}"),
                )
            })??;
            let ImportBuild {
                changes,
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
            let origin = ChangeOrigin {
                session_id: SessionId::from(session_id),
                call: None,
            };
            folder
                .commit(origin, changes)
                .await
                .map_err(|e| Failure::new(ErrorCode::Internal, e))?;
            let manager2 = Arc::clone(&self.manager);
            tokio::task::spawn_blocking(move || -> Result<(), Failure> {
                manager2
                    .mark_imported(&sid_for_mark, &copied, &deleted)
                    .map_err(resolve_vm_error)
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ đánh dấu giải quyết xung đột bị hủy: {e}"),
                )
            })??;
            Ok(ResolveOutcome {
                resolved: true,
                files_changed,
                files_deleted,
            })
        } else {
            // Giữ bản host: chép workspace → work\ (hoặc xóa work nếu host không có).
            let path_owned = path.to_string();
            let result = tokio::task::spawn_blocking(move || -> Result<Vec<String>, Failure> {
                let paths = manager.paths(&sid).map_err(resolve_vm_error)?;
                if !paths.host_manifest_json().is_file() {
                    return Err(Failure::new(
                        ErrorCode::NotFound,
                        format!(
                            "không tìm thấy dữ liệu máy ảo: {}",
                            paths.host_manifest_json().display()
                        ),
                    ));
                }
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
                            std::fs::remove_file(&dst)
                                .map_err(|e| Failure::new(ErrorCode::Internal, e.to_string()))?;
                        }
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent)
                                .map_err(|e| Failure::new(ErrorCode::Internal, e.to_string()))?;
                        }
                        std::fs::copy(
                            ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                            &dst,
                        )
                        .map_err(|e| Failure::new(ErrorCode::Internal, e.to_string()))?;
                        Ok(vec![path_owned.clone()])
                    }
                    None => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst)
                                .map_err(|e| Failure::new(ErrorCode::Internal, e.to_string()))?;
                        }
                        Ok(Vec::new())
                    }
                }
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ giữ bản host bị hủy: {e}"),
                )
            })??;
            let files_changed = result.len() as u64;
            let files_deleted = u64::from(result.is_empty());
            let manager2 = Arc::clone(&self.manager);
            let sid2 = session_id.to_string();
            let rel2 = path.to_string();
            tokio::task::spawn_blocking(move || -> Result<(), Failure> {
                if result.is_empty() {
                    manager2
                        .mark_imported(&sid2, &[], &[rel2])
                        .map_err(resolve_vm_error)
                } else {
                    manager2
                        .mark_imported(&sid2, &result, &[])
                        .map_err(resolve_vm_error)
                }
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ đánh dấu giữ bản host bị hủy: {e}"),
                )
            })??;
            Ok(ResolveOutcome {
                resolved: true,
                files_changed,
                files_deleted,
            })
        }
    }
}
