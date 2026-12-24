use super::*;

/// Thời hạn dùng lại kết quả xem trước thay đổi khi seq chưa đổi.
pub(super) const PREVIEW_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(30);

impl VmSessionProxy {
    /// Lấy thay đổi từ máy ảo về workspace host bằng `changes/export` →
    /// `GuestExportData::from_rpc` → `import_guest_changes_with_origin` tạo
    /// ChangeSet chờ duyệt (Q-G7-14).
    pub async fn import_changes(
        &self,
        turn_id: Option<TurnId>,
    ) -> Result<GuestImportReport, String> {
        let _guard = self.import_lock.lock().await;
        let client = self.active_rpc().await?;
        let base = self.pack_manifest();
        let export_id = uuid::Uuid::new_v4().to_string();

        self.export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(export_id.clone(), Vec::new());

        let export_res: Result<GuestChangesExportResult, String> = client
            .call(
                METHOD_CHANGES_EXPORT,
                &GuestChangesExportParams {
                    base_files: base.to_base_files(),
                    chunk_bytes: None,
                    export_id: Some(export_id.clone()),
                },
                RPC_EXPORT_TIMEOUT,
            )
            .await;

        let chunks = self
            .export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&export_id)
            .unwrap_or_default();

        let export_res = export_res?;
        let data = GuestExportData::from_rpc(export_res, chunks);
        let report = import_guest_changes_with_origin(
            &self.workspace,
            GuestImportOrigin {
                session_id: Some(self.session_id.clone()),
                turn_id,
                tool_call_id: None,
            },
            &base,
            &data,
        )
        .await
        .map_err(|error| format!("Nhập thay đổi từ máy ảo thất bại: {error}"))?;

        if let Some(changeset_id) = &report.changeset_id
            && let Some(stored) = self.workspace.changeset(changeset_id)
        {
            let _ = self.session.record_changeset(&stored.changeset).await;
            let _ = self.session.flush().await;
        }

        let updated_base = report.updated_base.clone();
        self.update_meta(|meta| {
            meta.pack_manifest = updated_base;
        })?;

        Ok(report)
    }

    /// Danh sách thay đổi của `/agents/<sid>/work` so với mốc `pack_manifest`
    /// bằng `changes/export` (không nhập, không tạo ChangeSet) cho `vm/changes`.
    pub async fn preview_changes(&self) -> Result<Vec<VmFileChange>, String> {
        // UI poll vài giây một lần; `changes/export` đẩy toàn bộ nội dung tệp
        // đổi qua stdout nên chỉ gọi lại khi agent có sự kiện mới hoặc kết quả
        // cũ quá TTL (bắt sửa đổi từ terminal không sinh sự kiện).
        let seq = self.last_acked_seq();
        if let Some((cached_seq, at, changes)) = self
            .preview_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            && *cached_seq == seq
            && at.elapsed() < PREVIEW_CACHE_TTL
        {
            return Ok(changes.clone());
        }
        let changes = self.preview_changes_uncached().await?;
        *self
            .preview_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((seq, std::time::Instant::now(), changes.clone()));
        Ok(changes)
    }

    pub(super) async fn preview_changes_uncached(&self) -> Result<Vec<VmFileChange>, String> {
        let client = self.active_rpc().await?;
        let base = self.pack_manifest();
        let export_id = uuid::Uuid::new_v4().to_string();
        self.export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(export_id.clone(), Vec::new());
        let res: Result<GuestChangesExportResult, String> = client
            .call(
                METHOD_CHANGES_EXPORT,
                &GuestChangesExportParams {
                    base_files: base.to_base_files(),
                    chunk_bytes: None,
                    export_id: Some(export_id.clone()),
                },
                RPC_EXPORT_TIMEOUT,
            )
            .await;
        self.export_chunks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&export_id);
        let res = res?;
        Ok(entries_to_file_changes(&res.entries))
    }

    /// Đóng phiên tường minh: gửi `shutdown{graceful}` → `detach_session`
    /// (giữ thư mục `/agents/<sid>` để `cleanup_finished` dọn sau theo Q-G7-18)
    /// → thu hồi lease gateway.
    pub async fn close(&self, graceful: bool) -> Result<(), String> {
        let stopped = self.stop(graceful).await;
        let _ = self.update_meta(|meta| meta.closed = true);
        stopped
    }

    /// Tắt tiến trình guest nhưng giữ phiên để chạy tiếp về sau.
    pub async fn stop(&self, graceful: bool) -> Result<(), String> {
        let client = self.rpc.lock().await.take();
        if let Some(client) = client {
            let _ = client
                .call::<_, GuestShutdownResult>(
                    METHOD_SHUTDOWN,
                    &GuestShutdownParams { graceful },
                    RPC_SHUTDOWN_TIMEOUT,
                )
                .await;
            client.disconnect().await;
        }
        self.end_open_turns().await;
        let detach_res = self
            .transport
            .detach_session(self.session_id.as_str(), false)
            .await;
        if let Some(lease) = self.lease.lock().await.take() {
            lease.release().await;
        }
        let _ = self.update_meta(|meta| meta.exec_id = None);
        detach_res
    }

    /// Ngắt kết nối phía host khi ứng dụng đóng mà KHÔNG dừng `guest-runtime`
    /// hay lượt đang chạy trong máy ảo (REQ-G7-011).
    pub async fn detach_host_only(&self) {
        if let Some(client) = self.rpc.lock().await.take() {
            client.disconnect().await;
        }
        // Không gọi `shutdown`, không gọi `detach_session`: tiến trình trong guest
        // tiếp tục chạy tới xong và chờ host mở lại gắn lại.
        drop(self.lease.lock().await.take());
    }
}
