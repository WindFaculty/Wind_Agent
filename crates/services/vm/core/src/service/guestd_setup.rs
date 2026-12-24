use super::*;

/// Trạng thái đồng bộ/khả dụng guestd của một phiên (bộ nhớ host).
#[derive(Debug, Clone, Default)]
pub(super) struct GuestdSessionState {
    pub(super) watch_id: Option<String>,
    pub(super) boot_id: Option<String>,
    /// Lý do tiếng Việt gần nhất khi guestd không bật/chưa nối.
    pub(super) reason: Option<String>,
    /// Đã thử và lỗi trong lần chạy VM hiện tại: fallback tới lần boot sau.
    pub(super) failed_for_run: bool,
    /// Listener dùng token đã lưu của phiên (VM có thể đang chạy daemon cũ):
    /// chờ daemon tự nối lại trước khi quyết định dừng/chạy lại dịch vụ.
    pub(super) reused_token: bool,
}

impl VmService {
    pub(super) fn guestd_state(&self, session_id: &str) -> GuestdSessionState {
        self.guestd_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    pub(super) fn update_guestd_state(
        &self,
        session_id: &str,
        update: impl FnOnce(&mut GuestdSessionState),
    ) {
        let mut sessions = self
            .guestd_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        update(sessions.entry(session_id.to_string()).or_default());
    }

    pub(super) fn reset_guestd_state(&self, session_id: &str) {
        self.guestd_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Daemon guestd của phiên đang nối với host.
    pub fn guestd_connected(&self, session_id: &str) -> bool {
        self.guestd.status(session_id).connected
    }

    /// Trạng thái đầu vào tính năng guestd: `(connected, lý do)`; `None` khi
    /// chưa bật được (thiếu binary). Preset chặn mạng do `vm_features` báo.
    pub(super) fn guestd_feature_state(
        &self,
        session_id: &str,
        spec: &VmSpec,
    ) -> (Option<bool>, Option<String>) {
        if spec.network != VmNetworkPreset::Default {
            return (None, None);
        }
        if !spec.root_workload {
            return (None, Some(GUESTD_NEEDS_ROOT.to_string()));
        }
        if self.guestd_connected(session_id) {
            return (Some(true), None);
        }
        match guestd_binary_path(self.manager.root()) {
            Err(reason) => (None, Some(reason)),
            Ok(_) => (Some(false), self.guestd_state(session_id).reason),
        }
    }

    /// Cấp listener guestd cho phiên: chỉ dùng lại token đã lưu khi VM ĐÃ đang
    /// chạy trước lần gắn này (`reuse_saved_token = true`, cần daemon cũ nối
    /// lại được sau host restart); VM vừa boot mới luôn nhận token mới. Token
    /// luôn được lưu vào `<session_dir>/guestd.token` (ghi nguyên tử, không log).
    pub(super) async fn bind_guestd_session(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
        reuse_saved_token: bool,
    ) -> std::io::Result<GuestdBinding> {
        if let Some(existing) = self.guestd.binding(session_id) {
            return Ok(existing);
        }
        if reuse_saved_token
            && let Some(port) = preferred_port
            && let Some(token) = read_guestd_token(&self.manager, session_id)
        {
            match self.guestd.bind_session_with(session_id, port, token).await {
                Ok(binding) => {
                    self.update_guestd_state(session_id, |state| state.reused_token = true);
                    if let Err(error) =
                        write_guestd_token(&self.manager, session_id, &binding.token)
                    {
                        eprintln!(
                            "windagent-runtime-host: lưu token guestd cho {session_id} lỗi: {error}"
                        );
                    }
                    return Ok(binding);
                }
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    eprintln!(
                        "windagent-runtime-host: token guestd đã lưu của phiên {session_id} không hợp lệ; cấp token mới"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        let binding = self
            .guestd
            .bind_session_at(session_id, preferred_port)
            .await?;
        self.update_guestd_state(session_id, |state| state.reused_token = false);
        if let Err(error) = write_guestd_token(&self.manager, session_id, &binding.token) {
            eprintln!("windagent-runtime-host: lưu token guestd cho {session_id} lỗi: {error}");
        }
        Ok(binding)
    }

    /// Chờ daemon cũ tự nối lại (token đã lưu) trong `timeout`. Trả `false`
    /// ngay nếu listener không dùng token tái sử dụng; hết hạn thì để caller
    /// quay về đường dừng/chạy lại dịch vụ.
    pub(super) async fn wait_guestd_reused_token(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> bool {
        if !self.guestd_state(session_id).reused_token {
            return false;
        }
        match self.guestd.wait_connected(session_id, timeout).await {
            Ok(()) => {
                self.update_guestd_state(session_id, |state| {
                    state.reason = None;
                    state.failed_for_run = false;
                });
                true
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: daemon guestd của {session_id} chưa tự nối lại trong {} giây: {error}; khởi động lại dịch vụ",
                    timeout.as_secs()
                );
                self.update_guestd_state(session_id, |state| state.reused_token = false);
                false
            }
        }
    }

    /// Cấp listener guestd khi gắn phiên: phiên mới lấy cổng động; phiên đã
    /// có bản ghi dùng đúng cổng đã lưu (VM đang chạy sau khi host khởi động
    /// lại phải trùng cổng mà chính sách mạng đã mở). Lỗi → fallback, không
    /// làm hỏng `attach_session`.
    pub(super) async fn attach_guestd_binding(
        &self,
        session_id: &str,
        spec: &mut VmSpec,
        saved: Option<&windagent_vm::VmSessionRecord>,
        was_running: bool,
    ) {
        if spec.network != VmNetworkPreset::Default {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some("Preset mạng này chặn kênh daemon guest".to_string());
            });
            return;
        }
        if !spec.root_workload {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(GUESTD_NEEDS_ROOT.to_string());
            });
            return;
        }
        if let Err(reason) = guestd_binary_path(self.manager.root()) {
            self.update_guestd_state(session_id, |state| state.reason = Some(reason));
            return;
        }
        let preferred = saved.and_then(|record| record.spec.guestd_port);
        // Bản ghi cũ chưa có cổng guestd: để ensure_running quyết định theo
        // trạng thái chạy (VM đang chạy không mở được cổng mới ngoài firewall).
        if saved.is_some() && preferred.is_none() {
            return;
        }
        match self
            .bind_guestd_session(session_id, preferred, was_running)
            .await
        {
            Ok(binding) => {
                spec.guestd_port = Some(binding.port);
                if let Some(record) = saved
                    && record.spec.guestd_port != Some(binding.port)
                    && let Err(error) = self.manager.set_guestd_port(session_id, binding.port)
                {
                    eprintln!("windagent-runtime-host: lưu cổng guestd VM lỗi: {error}");
                }
                self.update_guestd_state(session_id, |state| state.reason = None);
            }
            Err(error) => {
                let message = format!("Không cấp được cổng daemon guest: {error}");
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| state.reason = Some(message));
            }
        }
    }

    /// Cấp listener guestd + đưa cổng vào đặc tả trước khi boot VM (hoặc gắn
    /// lại VM đang chạy). Trả `true` nếu phiên có listener guestd để dùng.
    pub(super) async fn prepare_guestd_binding(
        &self,
        session_id: &str,
        spec: &mut VmSpec,
        was_running: bool,
    ) -> bool {
        if !was_running {
            self.update_guestd_state(session_id, |state| {
                state.failed_for_run = false;
                state.reused_token = false;
            });
        }
        if spec.network != VmNetworkPreset::Default {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some("Preset mạng này chặn kênh daemon guest".to_string());
            });
            return false;
        }
        if !spec.root_workload {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(GUESTD_NEEDS_ROOT.to_string());
                state.failed_for_run = true;
            });
            return false;
        }
        if self.guestd_state(session_id).failed_for_run && !self.guestd_connected(session_id) {
            return false;
        }
        if let Err(reason) = guestd_binary_path(self.manager.root()) {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(reason);
                state.failed_for_run = true;
            });
            return false;
        }
        let preferred = if was_running {
            match spec.guestd_port {
                Some(port) => Some(port),
                None => {
                    let message = "Máy ảo đang chạy chưa có cổng daemon guest; hãy khởi động lại máy ảo để bật".to_string();
                    self.update_guestd_state(session_id, |state| {
                        state.reason = Some(message);
                        state.failed_for_run = true;
                    });
                    return false;
                }
            }
        } else {
            spec.guestd_port
        };
        match self
            .bind_guestd_session(session_id, preferred, was_running)
            .await
        {
            Ok(binding) => {
                if spec.guestd_port != Some(binding.port) {
                    spec.guestd_port = Some(binding.port);
                    if let Err(error) = self.manager.set_guestd_port(session_id, binding.port) {
                        eprintln!("windagent-runtime-host: lưu cổng guestd VM lỗi: {error}");
                    }
                }
                self.update_guestd_state(session_id, |state| state.reason = None);
                true
            }
            Err(error) => {
                let message = format!("Không cấp được cổng daemon guest: {error}");
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(message);
                    state.failed_for_run = true;
                });
                false
            }
        }
    }

    /// Bật theo dõi thay đổi `/tmp/work` trong guest dưới giao thức guestd.
    /// Trả `true` nếu vừa bật watch mới (cần đồng bộ nền một lần).
    pub(super) async fn start_guestd_watch(&self, session_id: &str) -> Result<bool, String> {
        let boot_id = self.guestd.status(session_id).boot_id;
        let state = self.guestd_state(session_id);
        if state.watch_id.is_some() && state.boot_id.is_some() && state.boot_id == boot_id {
            return Ok(false);
        }
        if let Some(old) = state.watch_id {
            let _ = self.guestd.watch_stop(session_id, &old).await;
        }
        let excludes: Vec<String> = GUESTD_WATCH_EXCLUDES
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let watch_id = self
            .guestd
            .watch_start(session_id, "/tmp/work", &excludes)
            .await
            .map_err(|error| error.to_string())?;
        self.update_guestd_state(session_id, |state| {
            state.watch_id = Some(watch_id);
            state.boot_id = boot_id;
        });
        Ok(true)
    }

    pub(super) async fn restart_guestd_watch(&self, session_id: &str) {
        let old = self.guestd_state(session_id).watch_id;
        self.update_guestd_state(session_id, |state| {
            state.watch_id = None;
            state.boot_id = None;
        });
        if let Some(old) = old {
            let _ = self.guestd.watch_stop(session_id, &old).await;
        }
        if let Err(error) = self.start_guestd_watch(session_id).await {
            eprintln!(
                "windagent-runtime-host: bật lại theo dõi thay đổi guestd cho {session_id} lỗi: {error}"
            );
        }
    }

    /// Chạy một script shell ngắn trong guest qua `hub.spawn` (không dùng exec
    /// nvx để không đụng slot exec đang được agent chiếm), chờ exit 0.
    pub(super) async fn run_guestd_script(
        &self,
        session_id: &str,
        command: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        let request_id = new_guestd_request_id();
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let request = SpawnRequest {
            request_id,
            command: command.to_string(),
            cwd: "/".to_string(),
            env: guestd_spawn_env(false),
            stdin: false,
            pty: None,
            timeout_ms: Some(timeout_ms),
            tag: Some("sync".to_string()),
        };
        let mut handle = self
            .guestd
            .spawn(session_id, request)
            .await
            .map_err(guestd_spawn_error)?;
        let mut stderr = Vec::new();
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Output {
                    stream: Stream::Stderr,
                    data,
                    ..
                }) => {
                    let room = 16 * 1024usize.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&data[..data.len().min(room)]);
                }
                Some(ExecEvent::Output { .. }) => {}
                Some(ExecEvent::Exit(exit)) if exit.code == Some(0) => return Ok(()),
                Some(ExecEvent::Exit(exit)) => {
                    return Err(format!(
                        "lệnh đồng bộ trong máy ảo lỗi (mã {:?}): {}",
                        exit.code,
                        String::from_utf8_lossy(&stderr)
                    ));
                }
                Some(ExecEvent::Lost { reason }) => {
                    return Err(format!(
                        "mất kết nối daemon guest khi chạy lệnh đồng bộ: {reason}"
                    ));
                }
                None => {
                    return Err("mất kết nối daemon guest khi chạy lệnh đồng bộ".to_string());
                }
            }
        }
    }

    /// Chép binary guestd vào share, bật dịch vụ nvx `guestd` nếu chưa chạy,
    /// chờ daemon nối về (có hạn) rồi bật watch + đồng bộ nền. Gọi khi đang
    /// giữ khóa VM.
    pub(super) async fn ensure_guestd_service(&self, session_id: &str, spec: &VmSpec) {
        if !spec.root_workload {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(GUESTD_NEEDS_ROOT.to_string());
                state.failed_for_run = true;
            });
            return;
        }
        if self.adopt_connected_guestd(session_id).await {
            return;
        }
        if self.guestd_state(session_id).failed_for_run {
            return;
        }
        // Gắn lại VM đang chạy sau khi host khởi động lại: daemon cũ mang
        // token đã lưu nên có thể chỉ đang chờ nối lại. Chờ trước khi dừng/
        // chạy lại dịch vụ để không giết các lệnh đang chạy trong guest.
        if self
            .wait_guestd_reused_token(session_id, GUESTD_REATTACH_TIMEOUT)
            .await
        {
            self.start_guestd_watch_and_baseline(session_id).await;
            return;
        }
        let source = match guestd_binary_path(self.manager.root()) {
            Ok(path) => path,
            Err(reason) => {
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(reason);
                    state.failed_for_run = true;
                });
                return;
            }
        };
        let binding = match self
            .bind_guestd_session(session_id, spec.guestd_port, false)
            .await
        {
            Ok(binding) => binding,
            Err(error) => {
                let message = format!("Không cấp được cổng daemon guest: {error}");
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(message);
                    state.failed_for_run = true;
                });
                return;
            }
        };
        if self
            .start_guestd_service(session_id, &binding, source)
            .await
        {
            self.start_guestd_watch_and_baseline(session_id).await;
        }
    }

    /// Nếu daemon guestd đã kết nối thì dùng ngay: xóa lý do lỗi cũ và bật
    /// watch + baseline. Trả `false` khi chưa kết nối.
    pub(super) async fn adopt_connected_guestd(&self, session_id: &str) -> bool {
        if !self.guestd_connected(session_id) {
            return false;
        }
        self.update_guestd_state(session_id, |state| {
            state.reason = None;
            state.failed_for_run = false;
        });
        self.start_guestd_watch_and_baseline(session_id).await;
        true
    }

    /// Bật watch nếu chưa có cho lần kết nối/boot này; nếu vừa bật watch mới
    /// thì đồng bộ đầy đủ một lần cả hai chiều bằng rsync qua hub.spawn.
    pub(super) async fn start_guestd_watch_and_baseline(&self, session_id: &str) {
        let started_watch = match self.start_guestd_watch(session_id).await {
            Ok(started) => started,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: bật theo dõi thay đổi guestd cho {session_id} lỗi: {error}"
                );
                return;
            }
        };
        if !started_watch {
            return;
        }
        // Chỉ đẩy work→guest khi đã kéo được guest→work: đẩy khi kéo lỗi sẽ
        // ghi đè bản guest chưa kịp về host.
        let synced = match self.full_sync_guest_to_work_guestd(session_id).await {
            Ok(_) => self
                .run_guestd_script(
                    session_id,
                    &sync_work_to_guest_script(),
                    Duration::from_secs(600),
                )
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        };
        if let Err(error) = synced {
            eprintln!("windagent-runtime-host: đồng bộ nền guestd cho {session_id} lỗi: {error}");
            self.update_guestd_state(session_id, |state| {
                state.watch_id = None;
                state.boot_id = None;
            });
        }
    }
    async fn start_guestd_service(
        &self,
        session_id: &str,
        binding: &GuestdBinding,
        source: std::path::PathBuf,
    ) -> bool {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let install = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let paths = manager.paths(&sid).map_err(|error| error.to_string())?;
            install_guestd_binary(&paths.work_dir(), &source)
        })
        .await;
        let install = match install {
            Ok(inner) => inner,
            Err(error) => Err(format!("tác vụ chép binary guestd bị hủy: {error}")),
        };
        if let Err(error) = install {
            let message =
                format!("Không chép được binary windagent-guestd vào thư mục chia sẻ: {error}");
            eprintln!("windagent-runtime-host: {message}");
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(message);
                state.failed_for_run = true;
            });
            return false;
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let running = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let reply = manager
                .apply_service_request(&sid, &ServiceRequest::List, VM_RESOURCES_OP_TIMEOUT)
                .map_err(|error| error.to_string())?;
            match reply {
                ServiceReply::States(states) => Ok(states
                    .iter()
                    .any(|state| state.name == GUESTD_SERVICE_NAME && state.running)),
                _ => Err("guest trả lời danh sách dịch vụ không hợp lệ".to_string()),
            }
        })
        .await;
        let was_running = match running {
            Ok(Ok(running)) => running,
            Ok(Err(error)) => {
                eprintln!(
                    "windagent-runtime-host: kiểm tra dịch vụ guestd cho {session_id} lỗi: {error}"
                );
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(format!("Không kiểm tra được dịch vụ guestd: {error}"));
                    state.failed_for_run = true;
                });
                return false;
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ kiểm tra dịch vụ guestd cho {session_id} bị hủy: {error}"
                );
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some("tác vụ kiểm tra dịch vụ guestd bị hủy".to_string());
                    state.failed_for_run = true;
                });
                return false;
            }
        };
        // Daemon có thể nối lại ngay sau hạn chờ (trong lúc kiểm tra dịch vụ):
        // dùng luôn kết nối đó thay vì dừng rồi chạy lại dịch vụ.
        if self.adopt_connected_guestd(session_id).await {
            return false;
        }
        if was_running {
            // Daemon đang chạy có thể mang token cũ của host trước (gắn lại
            // VM sau khi host khởi động lại): dừng để khởi động lại với token
            // hiện tại của listener vừa bind.
            let manager = Arc::clone(&self.manager);
            let sid = session_id.to_string();
            let stopped = tokio::task::spawn_blocking(move || {
                manager.stop_service(&sid, GUESTD_SERVICE_NAME)
            })
            .await;
            if let Ok(Err(error)) = stopped {
                eprintln!(
                    "windagent-runtime-host: dừng dịch vụ guestd cũ cho {session_id} lỗi (bỏ qua): {error}"
                );
            }
        }
        let script = guestd_service_command(binding.port, &binding.token, session_id);
        let safe_script = redact_guestd_secret(&script, &binding.token);
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let started = tokio::task::spawn_blocking(move || {
            manager.start_service(&sid, GUESTD_SERVICE_NAME, &script)
        })
        .await;
        let failure = match started {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(format!("tác vụ dịch vụ VM bị hủy: {error}")),
        };
        if let Some(error) = failure {
            eprintln!(
                "windagent-runtime-host: khởi động dịch vụ guestd cho {session_id} lỗi: {error} (lệnh đã che token: {safe_script})"
            );
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(format!("Không khởi động được dịch vụ guestd: {error}"));
                state.failed_for_run = true;
            });
            return false;
        }
        match self
            .guestd
            .wait_connected(session_id, GUESTD_CONNECT_TIMEOUT)
            .await
        {
            Ok(()) => {
                self.update_guestd_state(session_id, |state| {
                    state.reason = None;
                    state.failed_for_run = false;
                });
            }
            Err(error) => {
                let message = format!(
                    "Daemon guest chưa nối về host trong {} giây: {error}",
                    GUESTD_CONNECT_TIMEOUT.as_secs()
                );
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(message);
                    state.failed_for_run = true;
                });
                return false;
            }
        }
        true
    }
}
