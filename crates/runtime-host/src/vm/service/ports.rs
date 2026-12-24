use super::*;

/// Địa chỉ gateway nhìn từ guest (lưới 10.0.0.2/24, gateway là .1; cổng được
/// mở duy nhất qua host-loopback outbound + `--gw-except-ports`, P8 T3).
pub const GUEST_GATEWAY_HOST: &str = "10.0.0.1";

impl VmService {
    /// Đóng màn hình của phiên dưới khóa thao tác màn hình (khi VM
    /// dừng/kill/đổi mạng): relay, viewer, guest và lease đều được dọn.
    pub async fn close_display(&self, session_id: &str) {
        let _guard = self.display.lock_ops(session_id).await;
        self.display.close_locked(session_id).await;
    }

    /// Lưu lease gateway cho phiên, thu hồi lease cũ tường minh (M4).
    /// Token của guest vẫn đi qua gateway của host (TokenEntry gắn
    /// session/model thật) nên mọi cuộc gọi model từ guest đều bị tính
    /// ngân sách/usage của phiên như cuộc gọi loopback thông thường —
    /// không có đường bypass.
    pub(super) async fn store_lease(&self, session_id: &str, lease: LoopbackLease) {
        let old = self.leases.lock().await.remove(session_id);
        if let Some(old) = old {
            old.release().await;
        }
        self.leases
            .lock()
            .await
            .insert(session_id.to_string(), lease);
    }

    pub(super) async fn write_gateway_file(&self, session_id: &SessionId) {
        // Đồng bộ ở đây: thư mục work nhỏ, gọi từ đường async nhưng rẻ.
        let Ok(paths) = self.manager.paths(session_id.as_str()) else {
            return;
        };
        // Thư mục phiên phải là riêng tư TRƯỚC khi tạo bất kỳ thư mục con nào
        // bằng create_dir_all (ACL kế thừa làm nvx từ chối VmDir — đo thật E2E).
        if paths.create_dirs().is_err() {
            return;
        }
        let dir = paths.work_dir().join(".windagent");
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        // Chờ lock lease thay vì bỏ ghi khi lock đang bận (R1).
        let lease_info = {
            let map = self.leases.lock().await;
            map.get(session_id.as_str())
                .map(|lease| (lease.port(), lease.token().to_string()))
        };
        if let Some((port, token)) = lease_info {
            let body = serde_json::json!({
                "base_url": format!("http://{GUEST_GATEWAY_HOST}:{port}"),
                "token": token,
                "note": "Gateway loopback của host; khóa API thật không nằm trong máy ảo.",
            });
            let _ = std::fs::write(
                dir.join("gateway.json"),
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            );
        }
    }

    pub(super) async fn start_quota_watch(
        self: &Arc<Self>,
        session_id: &str,
        limit_mib: u64,
        host: std::sync::Weak<Machines>,
    ) {
        let sid = session_id.to_string();
        let manager = Arc::clone(&self.manager);
        let guestd = self.guestd.clone();
        let service = Arc::downgrade(self);
        let token = CancellationToken::new();
        {
            let mut map = self.quota_tasks.lock().await;
            if let Some(old) = map.insert(sid.clone(), token.clone()) {
                old.cancel();
            }
        }
        let limit_bytes = limit_mib * 1024 * 1024;
        let notices = Arc::clone(&self.notices);
        tokio::spawn(async move {
            let mut warned = false;
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                let sid2 = sid.clone();
                let mgr = Arc::clone(&manager);
                let decision =
                    tokio::task::spawn_blocking(move || mgr.quota(&sid2, limit_bytes)).await;
                let decision = match decision {
                    Ok(Ok(d)) => d,
                    _ => continue,
                };
                match decision {
                    QuotaDecision::Exceeded(used) => {
                        eprintln!(
                            "windagent-runtime-host: VM {sid} vượt hạn work {used} > {limit_bytes} byte — kill máy ảo"
                        );
                        // M3: báo rõ cho exec kế tiếp + vm/status thay vì lỗi khó hiểu.
                        notices.lock().await.insert(
                            sid.clone(),
                            format!(
                                "Máy ảo đã bị dừng do vượt hạn dung lượng thư mục chia sẻ (đã dùng {used} byte, hạn {limit_bytes} byte). Hãy xóa bớt tệp trong máy ảo hoặc tăng hạn mức rồi tạo lại phiên."
                            ),
                        );
                        if let Some(service) = service.upgrade() {
                            service.note_intentional_stop(&sid);
                        }
                        let sid3 = sid.clone();
                        let _ = tokio::task::spawn_blocking(move || manager.kill(&sid3)).await;
                        if let Some(service) = service.upgrade() {
                            service.close_display(&sid).await;
                            if let Some(host) = host.upgrade()
                                && let Some(actor) =
                                    host.session_actor(&SessionId::from(sid.as_str()))
                            {
                                actor.vm_unblock_gui_input();
                            }
                            service.close_all_terminals(&sid).await;
                        }
                        guestd.unregister_session(&sid).await;
                        break;
                    }
                    QuotaDecision::Warn(used) => {
                        if !warned {
                            warned = true;
                            eprintln!(
                                "windagent-runtime-host: VM {sid} dung lượng work đã dùng {used}/{limit_bytes} byte"
                            );
                        }
                    }
                    QuotaDecision::Within => warned = false,
                }
            }
        });
    }
}
