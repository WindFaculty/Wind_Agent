use super::*;

impl VmService {
    /// Đồng bộ toàn cây guest → `work\` qua hub.spawn (đường overflow/lỗi
    /// watch/baseline) và đếm thay đổi đúng như đường cũ.
    pub(super) async fn full_sync_guest_to_work_guestd(
        &self,
        session_id: &str,
    ) -> Result<SyncOutcome, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before = tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, None))
            .await
            .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
            .map_err(|error| error.to_string())?;
        self.run_guestd_script(
            session_id,
            &sync_guest_to_work_script(),
            Duration::from_secs(600),
        )
        .await?;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before_after = before.clone();
        let after =
            tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, Some(&before_after)))
                .await
                .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
                .map_err(|error| error.to_string())?;
        let mut files_changed = 0u64;
        let mut files_deleted = 0u64;
        for change in windagent_vm::manifest::diff_trees(&before, &after) {
            match change.kind {
                WorkChangeKind::Deleted => files_deleted += 1,
                WorkChangeKind::Added | WorkChangeKind::Modified => files_changed += 1,
            }
        }
        Ok(SyncOutcome {
            files_changed,
            files_deleted,
            conflicts: Vec::new(),
        })
    }

    /// Chạy `SyncCopy` theo lô ≤ `MAX_DIRTY_PATHS`; lỗi từng mục làm lỗi cả lần.
    pub(super) async fn guestd_sync_copy_batched(
        &self,
        session_id: &str,
        src_root: &str,
        dst_root: &str,
        paths: &[String],
        delete: &[String],
    ) -> Result<SyncCopyResult, String> {
        if paths.is_empty() && delete.is_empty() {
            return Ok(SyncCopyResult::default());
        }
        let path_batches: Vec<Vec<String>> = if paths.is_empty() {
            Vec::new()
        } else {
            paths
                .chunks(MAX_DIRTY_PATHS.max(1))
                .map(|chunk| chunk.to_vec())
                .collect()
        };
        let delete_batches: Vec<Vec<String>> = if delete.is_empty() {
            Vec::new()
        } else {
            delete
                .chunks(MAX_DIRTY_PATHS.max(1))
                .map(|chunk| chunk.to_vec())
                .collect()
        };
        let batch_count = path_batches.len().max(delete_batches.len()).max(1);
        let mut total = SyncCopyResult::default();
        for index in 0..batch_count {
            let request = SyncCopyRequest {
                src_root: src_root.to_string(),
                dst_root: dst_root.to_string(),
                paths: path_batches.get(index).cloned().unwrap_or_default(),
                delete: delete_batches.get(index).cloned().unwrap_or_default(),
            };
            let result = self
                .guestd
                .sync_copy(session_id, request)
                .await
                .map_err(|error| format!("SyncCopy qua daemon guest lỗi: {error}"))?;
            total.copied = total.copied.saturating_add(result.copied);
            total.deleted = total.deleted.saturating_add(result.deleted);
            if !result.errors.is_empty() {
                let detail = result
                    .errors
                    .iter()
                    .take(5)
                    .map(|(path, error)| format!("{path}: {error}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!(
                    "SyncCopy qua daemon guest có {} mục lỗi: {detail}",
                    result.errors.len()
                ));
            }
            total.errors.extend(result.errors);
        }
        Ok(total)
    }

    /// Đẩy các đường dẫn guest báo đổi từ `/tmp/work` về `/work` và đếm thay
    /// đổi ở `work\` (cùng cách đếm `work_tree_sig` trước/sau).
    pub(super) async fn apply_guestd_paths_to_work(
        &self,
        session_id: &str,
        paths: &[String],
    ) -> Result<SyncOutcome, String> {
        if paths.is_empty() {
            return Ok(SyncOutcome::default());
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before = tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, None))
            .await
            .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
            .map_err(|error| error.to_string())?;
        self.guestd_sync_copy_batched(session_id, "/tmp/work", "/work", paths, &[])
            .await?;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before_after = before.clone();
        let after =
            tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, Some(&before_after)))
                .await
                .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
                .map_err(|error| error.to_string())?;
        let mut files_changed = 0u64;
        let mut files_deleted = 0u64;
        for change in windagent_vm::manifest::diff_trees(&before, &after) {
            match change.kind {
                WorkChangeKind::Deleted => files_deleted += 1,
                WorkChangeKind::Added | WorkChangeKind::Modified => files_changed += 1,
            }
        }
        Ok(SyncOutcome {
            files_changed,
            files_deleted,
            conflicts: Vec::new(),
        })
    }

    /// Kéo thay đổi guest về `work\` theo đường tăng dần (DrainChanges +
    /// SyncCopy); overflow/lỗi watch/thiếu watch → rsync toàn cây qua
    /// hub.spawn rồi bật lại watch.
    pub(super) async fn pull_guest_changes_guestd(
        &self,
        session_id: &str,
    ) -> Result<SyncOutcome, String> {
        let status = self.guestd.status(session_id);
        if !status.connected {
            return Err("daemon guest chưa kết nối về host".to_string());
        }
        let state = self.guestd_state(session_id);
        let watch_valid =
            state.watch_id.is_some() && state.boot_id.is_some() && state.boot_id == status.boot_id;
        if !watch_valid {
            if let Err(error) = self.start_guestd_watch(session_id).await {
                eprintln!(
                    "windagent-runtime-host: bật theo dõi thay đổi guestd cho {session_id} lỗi: {error}"
                );
                return self.full_sync_guest_to_work_guestd(session_id).await;
            }
            // Nền ban đầu: đồng bộ đầy đủ một lần sau WatchStart.
            return self.full_sync_guest_to_work_guestd(session_id).await;
        }
        let watch_id = state.watch_id.unwrap_or_default();
        // Watch mới được bật TRƯỚC khi rsync toàn cây: thay đổi phát sinh trong
        // lúc rsync nằm trong watch mới, không mất cùng watch cũ.
        match self.guestd.drain_changes(session_id, &watch_id).await {
            Ok((paths, false)) => match self.apply_guestd_paths_to_work(session_id, &paths).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    // Tập dirty đã bị drain: copy lỗi thì phải đồng bộ toàn cây,
                    // nếu không các đường dẫn này không bao giờ về work.
                    eprintln!(
                        "windagent-runtime-host: SyncCopy guestd cho {session_id} lỗi: {error}; đồng bộ toàn cây"
                    );
                    self.restart_guestd_watch(session_id).await;
                    self.full_sync_guest_to_work_guestd(session_id).await
                }
            },
            Ok((_, true)) => {
                self.restart_guestd_watch(session_id).await;
                self.full_sync_guest_to_work_guestd(session_id).await
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: DrainChanges guestd cho {session_id} lỗi: {error}; đồng bộ toàn cây"
                );
                self.restart_guestd_watch(session_id).await;
                self.full_sync_guest_to_work_guestd(session_id).await
            }
        }
    }

    /// Đồng bộ đầu lượt qua guestd: kéo guest→work trước (bất biến không đẩy
    /// đè đường dẫn guest đã đổi), hợp nhất ba chiều rồi đẩy tăng dần các
    /// đường dẫn vừa đổi sang `/tmp/work`.
    pub(super) async fn sync_host_to_vm_guestd_inner(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Result<SyncOutcome, String> {
        let _ = self.pull_guest_changes_guestd(session_id).await?;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let report =
            tokio::task::spawn_blocking(move || manager.merge_host_into_work(&sid, &ws_root))
                .await
                .map_err(|error| format!("tác vụ đồng bộ vào VM bị hủy: {error}"))?
                .map_err(|error| error.to_string())?;
        let outcome = SyncOutcome {
            files_changed: report.copied_to_work.len() as u64,
            files_deleted: report.deleted_from_work.len() as u64,
            conflicts: report.conflicts.clone(),
        };
        let mut pushed = Ok(SyncCopyResult::default());
        if !report.copied_to_work.is_empty() {
            pushed = self
                .guestd_sync_copy_batched(
                    session_id,
                    "/work",
                    "/tmp/work",
                    &report.copied_to_work,
                    &[],
                )
                .await;
        }
        if pushed.is_ok() && !report.deleted_from_work.is_empty() {
            pushed = self
                .guestd_sync_copy_batched(
                    session_id,
                    "/work",
                    "/tmp/work",
                    &report.deleted_from_work,
                    &[],
                )
                .await;
        }
        if let Err(error) = pushed {
            // Manifest đã ghi base mới: đẩy tăng dần lỗi thì phải đẩy toàn cây
            // (rsync không xóa), nếu không guest giữ bản cũ mãi.
            eprintln!(
                "windagent-runtime-host: đẩy tăng dần vào guest cho {session_id} lỗi: {error}; đẩy toàn cây"
            );
            self.run_guestd_script(
                session_id,
                &sync_work_to_guest_script(),
                Duration::from_secs(600),
            )
            .await?;
            if !report.deleted_from_work.is_empty() {
                self.guestd_sync_copy_batched(
                    session_id,
                    "/work",
                    "/tmp/work",
                    &report.deleted_from_work,
                    &[],
                )
                .await?;
            }
        }
        Ok(outcome)
    }

    pub(super) async fn sync_host_to_vm_guestd(
        &self,
        session_id: &str,
        workspace_root: &Path,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let result = self
            .sync_host_to_vm_guestd_inner(session_id, workspace_root)
            .await;
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    pub(super) async fn sync_vm_to_work_guestd(
        &self,
        session_id: &str,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let result = self.pull_guest_changes_guestd(session_id).await;
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }
}
