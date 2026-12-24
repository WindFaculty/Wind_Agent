use super::*;

/// Trạng thái bền của việc cấp màn hình X `:N` theo phiên trong AgentVm.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct GuiDisplayRegistry {
    next_display: u32,
    sessions: HashMap<String, u32>,
}

/// Cầu nối `GuiSessionOps` cho phiên GUI trong máy ảo dùng chung.
pub(super) struct SharedGuiOps {
    service: Arc<AgentVmService>,
    vm: String,
}

impl GuiSessionOps for SharedGuiOps {
    fn service_running<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.service
                .service_running(&self.vm, session_id, name)
                .await
        })
    }

    fn start_service<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.service
                .start_service_with_env(&self.vm, session_id, name, script, &[])
                .await
        })
    }

    fn service_log<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        max_bytes: u32,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            self.service
                .service_log(&self.vm, session_id, name, max_bytes)
                .await
        })
    }

    fn install_script(&self, _session_id: &str, _width: u32, _height: u32) -> Result<(), String> {
        // Script đầy đủ được truyền thẳng cho start_service.
        Ok(())
    }
}

impl AgentVmService {
    /// Cấp màn hình X `:N` bền cho phiên trong AgentVm (mỗi phiên một số,
    /// không trùng giữa các phiên đang sống; giữ nguyên qua lần host khởi
    /// động lại). Trả `N` để dùng `DISPLAY=:N`.
    pub fn ensure_display(&self, vm: &str, session_id: &str) -> Result<u32, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let path = self.display_registry_path(vm)?;
        let mut all = self
            .gui_displays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let registry = all.entry(vm.to_string()).or_insert_with(|| {
            std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<GuiDisplayRegistry>(&bytes).ok())
                .unwrap_or_default()
        });
        if let Some(display) = registry.sessions.get(session_id) {
            return Ok(*display);
        }
        // Các phiên đang sống (đã nạp) không bao giờ trùng số.
        let mut candidate = registry.next_display.max(1);
        while candidate <= 59_000 {
            if !registry.sessions.values().any(|used| *used == candidate) {
                break;
            }
            candidate += 1;
        }
        if candidate > 59_000 {
            return Err("Hết số hiển thị X trống cho máy ảo dùng chung".to_string());
        }
        registry.next_display = candidate + 1;
        registry.sessions.insert(session_id.to_string(), candidate);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "Không tạo được thư mục lưu số hiển thị {}: {error}",
                    parent.display()
                )
            })?;
        }
        let encoded = serde_json::to_vec_pretty(registry)
            .map_err(|error| format!("Không tuần tự hóa được số hiển thị: {error}"))?;
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&tmp, &encoded)
            .map_err(|error| format!("Không ghi được {}: {error}", tmp.display()))?;
        if let Err(rename_err) = std::fs::rename(&tmp, &path) {
            let write = std::fs::write(&path, &encoded);
            let _ = std::fs::remove_file(&tmp);
            write.map_err(|error| {
                format!(
                    "Không lưu được số hiển thị vào {} (rename: {rename_err}): {error}",
                    path.display()
                )
            })?;
        }
        Ok(candidate)
    }

    /// Cổng loopback listener của inlet màn hình dùng chung (firewall mở cổng này).
    #[must_use]
    pub fn screen_inlet_port(&self, vm: &str) -> Option<u16> {
        self.display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .map(|inlet| inlet.port())
    }

    pub(super) async fn ensure_display_inlet(
        &self,
        name: &str,
        preferred: Option<u16>,
    ) -> Result<Arc<DisplayInlet>, String> {
        if let Some(existing) = self
            .display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
        {
            return Ok(existing);
        }
        let inlet = DisplayInlet::bind(Arc::clone(&self.display), preferred)
            .await
            .map_err(|error| {
                format!(
                    "Không mở được cổng inlet màn hình cho máy ảo dùng chung {name} (cổng {preferred:?}): {error}"
                )
            })?;
        self.display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_string(), Arc::clone(&inlet));
        Ok(inlet)
    }

    pub(super) fn drop_display_inlet(&self, name: &str) {
        let inlet = self
            .display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
        drop(inlet);
    }

    /// Trạng thái phiên GUI của một phiên trong máy ảo dùng chung.
    #[must_use]
    pub fn gui_session_state(&self, session_id: &str) -> GuiSessionState {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
            .unwrap_or(GuiSessionState::Off)
    }

    /// Chờ ngắn phiên GUI đang `Starting` chuyển sang trạng thái khác.
    pub async fn wait_gui_session_ready(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> GuiSessionState {
        let deadline = Instant::now() + timeout;
        loop {
            let state = self.gui_session_state(session_id);
            if state != GuiSessionState::Starting || Instant::now() >= deadline {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// `true` khi đã biết máy ảo dùng chung đã cài gói GUI + cua-driver.
    #[must_use]
    pub fn gui_template_ready_known(&self, vm: &str) -> bool {
        matches!(
            self.gui_templates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(vm),
            Some(crate::vm::service::GuiTemplateState::Ready)
        )
    }

    /// Khởi động phiên GUI của một phiên trong máy ảo dùng chung (nền) và
    /// báo guest-runtime bật công cụ GUI khi dịch vụ Ready.
    pub async fn start_gui_session(
        self: &Arc<Self>,
        vm: &str,
        session_id: &str,
        proxy: Option<Arc<crate::vm::session::VmSessionProxy>>,
    ) {
        let display_number = match self.ensure_display(vm, session_id) {
            Ok(display) => display,
            Err(error) => {
                self.set_gui_session_state(
                    session_id,
                    GuiSessionState::Failed {
                        message: format!("không cấp được màn hình X cho phiên: {error}"),
                    },
                );
                return;
            }
        };
        if let Some(proxy) = proxy {
            self.gui_waiting
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(session_id.to_string(), proxy);
        }
        let start = {
            let mut states = self
                .gui_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match states.get(session_id) {
                Some(GuiSessionState::Starting | GuiSessionState::Ready) => false,
                _ => {
                    states.insert(session_id.to_string(), GuiSessionState::Starting);
                    true
                }
            }
        };
        if !start {
            if self.gui_session_state(session_id) == GuiSessionState::Ready {
                self.notify_gui_ready(session_id, display_number).await;
            }
            return;
        }
        let service = Arc::clone(self);
        let vm = vm.to_string();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            {
                let _install_guard = service.gui_install_lock.lock().await;
                if let Err(message) = service.install_shared_gui_on_vm(&vm).await {
                    eprintln!("windagent-runtime-host: phiên GUI của {sid} lỗi: {message}");
                    service.set_gui_session_state(
                        &sid,
                        GuiSessionState::Failed {
                            message: message.clone(),
                        },
                    );
                    service
                        .gui_templates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(
                            vm.clone(),
                            crate::vm::service::GuiTemplateState::Failed { message },
                        );
                    return;
                }
                service
                    .gui_templates
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(vm.clone(), crate::vm::service::GuiTemplateState::Ready);
            }
            let display = format!(":{display_number}");
            let script = windagent_vm::gui_session::gui_service_script_shared(
                &sid,
                &display,
                windagent_vm::gui_session::GUI_SESSION_WIDTH,
                windagent_vm::gui_session::GUI_SESSION_HEIGHT,
            );
            let ops = SharedGuiOps {
                service: Arc::clone(&service),
                vm: vm.clone(),
            };
            let poll = GuiPoll {
                timeout: Duration::from_secs(600),
                interval: GuiPoll::default().interval,
            };
            let state = windagent_vm_service::gui::run_gui_session_with_script(
                &ops,
                &sid,
                windagent_vm::gui_session::GUI_SESSION_WIDTH,
                windagent_vm::gui_session::GUI_SESSION_HEIGHT,
                poll,
                &script,
            )
            .await;
            if let GuiSessionState::Failed { message } = &state {
                eprintln!("windagent-runtime-host: phiên GUI của {sid} lỗi: {message}");
            }
            let ready = state == GuiSessionState::Ready;
            if ready {
                // Báo trước khi nói sẵn sàng: ai chờ xong là dùng được ngay.
                service.notify_gui_ready(&sid, display_number).await;
            }
            service.set_gui_session_state(&sid, state);
            if ready {
                // Phiên có thể vừa nối lại trong lúc báo.
                service.notify_gui_ready(&sid, display_number).await;
            }
        });
    }

    /// Màn hình của các phiên mất theo lần chạy trước của máy: lần mở sau phải
    /// kiểm tra gói cài và dựng lại từ đầu.
    pub(super) fn forget_screens(&self, vm: &str) {
        let sessions: Vec<String> = self
            .gui_displays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .map(|registry| registry.sessions.keys().cloned().collect())
            .unwrap_or_default();
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|session, _| !sessions.contains(session));
        self.gui_templates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(vm);
    }

    async fn notify_gui_ready(&self, session_id: &str, display_number: u32) {
        let waiting = self
            .gui_waiting
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        let Some(proxy) = waiting else {
            return;
        };
        let display = format!(":{display_number}");
        let socket = format!("/agents/{session_id}/run/cua-driver.sock");
        if let Err(error) = proxy.set_gui(true, Some(display), Some(socket)).await {
            eprintln!(
                "windagent-runtime-host: báo bật công cụ GUI cho phiên {session_id} lỗi: {error}"
            );
            return;
        }
        let holder = self.display.lease(session_id);
        if let Err(error) = proxy.set_gui_lease(holder).await {
            eprintln!("windagent-runtime-host: gửi lease GUI cho phiên {session_id} lỗi: {error}");
        }
    }

    pub(crate) fn set_gui_session_state(&self, session_id: &str, state: GuiSessionState) {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), state);
    }

    /// Trạng thái template GUI cho máy ảo dùng chung: kiểm tra marker trong
    /// guest (`/opt/windagent/gui-installed`, chỉ có khi đã cài xong); `build = true` cài nền.
    pub async fn shared_gui_template(
        self: &Arc<Self>,
        vm: &str,
        build: bool,
    ) -> crate::vm::service::GuiTemplateInfo {
        validate_vm_name(vm).ok();
        let known = self
            .gui_templates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .cloned();
        if known.is_none() {
            let mut ready = false;
            if self.guestd.status(vm).connected {
                let script = "cat /opt/windagent/gui-installed 2>/dev/null || true";
                if let Ok(Ok(output)) = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.run_guest_command(vm, script, Duration::from_secs(5)),
                )
                .await
                    && output.exit_code == Some(0)
                    && String::from_utf8_lossy(&output.stdout).trim()
                        == windagent_vm::gui_template::TEMPLATE_VERSION
                {
                    ready = true;
                }
            }
            self.gui_templates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    vm.to_string(),
                    if ready {
                        crate::vm::service::GuiTemplateState::Ready
                    } else {
                        crate::vm::service::GuiTemplateState::Missing
                    },
                );
        }
        if build {
            let mut states = self
                .gui_templates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(
                states.get(vm),
                Some(crate::vm::service::GuiTemplateState::Missing)
                    | Some(crate::vm::service::GuiTemplateState::Failed { .. })
            ) {
                states.insert(
                    vm.to_string(),
                    crate::vm::service::GuiTemplateState::Building {
                        message: "đang cài gói GUI và cua-driver trong máy ảo dùng chung…"
                            .to_string(),
                    },
                );
                drop(states);
                let service = Arc::clone(self);
                let vm_name = vm.to_string();
                tokio::spawn(async move {
                    let _install_guard = service.gui_install_lock.lock().await;
                    let result = async {
                        service.ensure_running(&vm_name).await?;
                        service.install_shared_gui_on_vm(&vm_name).await
                    }
                    .await;
                    let next = match result {
                        Ok(()) => crate::vm::service::GuiTemplateState::Ready,
                        Err(message) => crate::vm::service::GuiTemplateState::Failed { message },
                    };
                    service
                        .gui_templates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(vm_name, next);
                });
            }
        }
        let state = self
            .gui_templates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .cloned()
            .unwrap_or(crate::vm::service::GuiTemplateState::Missing);
        let ready = state == crate::vm::service::GuiTemplateState::Ready;
        let message = match &state {
            crate::vm::service::GuiTemplateState::Building { message }
            | crate::vm::service::GuiTemplateState::Failed { message } => Some(message.clone()),
            _ => None,
        };
        crate::vm::service::GuiTemplateInfo {
            state,
            version: ready.then(|| windagent_vm::gui_template::TEMPLATE_VERSION.to_string()),
            path: ready.then(|| "/opt/windagent/gui-template".to_string()),
            size_bytes: None,
            message,
        }
    }
}
