use super::*;

pub(super) fn agent_spec_from_record(record: &VmSessionRecord) -> AgentVmSpec {
    AgentVmSpec {
        processors: record.spec.processors,
        memory_mib: record.spec.memory_mib,
        disk_gib: record.spec.scratch_gib,
    }
}

impl AgentVmService {
    /// Đóng toàn bộ listener phía host (guestd + cầu gateway) khi host thoát
    /// mà KHÔNG dừng tiến trình OpenVMM đang chạy (REQ-G7-011).
    pub async fn disconnect_all(&self) {
        self.guestd.unregister_all().await;
        let bridges: Vec<Arc<GatewayBridge>> = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, bridge)| bridge)
            .collect();
        for bridge in bridges {
            bridge.shutdown_sync();
        }
        let inlets: Vec<Arc<DisplayInlet>> = self
            .display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, inlet)| inlet)
            .collect();
        drop(inlets);
    }

    pub(super) async fn status_unlocked(&self, name: &str) -> Result<AgentVmStatus, Failure> {
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), Failure> {
                let status = manager
                    .status(&vm_name)
                    .map_err(|e| vm_failure(&e, e.to_string()))?;
                let record = manager
                    .record(&vm_name)
                    .map_err(|e| vm_failure(&e, e.to_string()))?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|e| {
            Failure::new(
                ErrorCode::Internal,
                format!("tác vụ đọc trạng thái máy ảo dùng chung bị hủy: {e}"),
            )
        })??;
        let spec = record
            .as_ref()
            .map(agent_spec_from_record)
            .unwrap_or_else(|| self.configured_spec());
        let template = self.template_info();
        let guestd_status = self.guestd.status(name);
        let mut online_processors = None;
        let mut uptime_s = None;
        let mut mem_total_mib = None;
        let mut mem_available_mib = None;
        if guestd_status.connected
            && let Ok(Ok(info)) =
                tokio::time::timeout(Duration::from_secs(2), self.guestd.health(name)).await
        {
            online_processors = Some(info.online_cpus);
            uptime_s = Some(info.uptime_ms / 1000);
            mem_total_mib = Some(info.mem_total_kib / 1024);
            mem_available_mib = Some(info.mem_available_kib / 1024);
        }
        let disk = if status.state == VmState::Running && guestd_status.connected {
            self.disk_usage(name).await.ok()
        } else {
            None
        };
        let sessions = disk
            .as_ref()
            .map(|disk| disk.sessions.clone())
            .unwrap_or_default();
        Ok(AgentVmStatus {
            name: name.to_string(),
            state: status.state,
            pid: status.pid,
            processors: spec.processors,
            online_processors,
            cpu_percent: status.cpu_percent,
            memory_mib: spec.memory_mib,
            disk_gib: spec.disk_gib,
            boot_id: guestd_status.boot_id,
            uptime_s,
            template,
            disk,
            mem_total_mib,
            mem_available_mib,
            sessions,
            message: status.message,
        })
    }

    /// Boot hoặc gắn lại AgentVm `name` (mặc định dùng spec trong
    /// `HostSettings.agent_vm` nếu chưa có bản ghi).
    pub async fn ensure_running(&self, name: &str) -> Result<AgentVmStatus, Failure> {
        self.ensure_running_inner(name, None).await
    }

    /// Như [`Self::ensure_running`] nhưng cho phép chỉ định spec khi tạo mới
    /// (bản ghi đã có vẫn dùng spec đã lưu; đổi tài nguyên qua `set_resources`
    /// / `resize_disk`).
    pub async fn ensure_running_with_spec(
        &self,
        name: &str,
        spec: AgentVmSpec,
    ) -> Result<AgentVmStatus, Failure> {
        self.ensure_running_inner(name, Some(spec)).await
    }

    pub(super) async fn ensure_running_inner(
        &self,
        name: &str,
        explicit_spec: Option<AgentVmSpec>,
    ) -> Result<AgentVmStatus, Failure> {
        validate_vm_name(name)
            .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let status = tokio::task::spawn_blocking(move || manager.status(&vm_name))
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ kiểm tra máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| vm_failure(&e, e.to_string()))?;
        if status.state == VmState::Running {
            self.ensure_guestd_reattach(name)
                .await
                .map_err(|message| Failure::new(ErrorCode::Internal, message))?;
        } else {
            self.boot_vm(name, explicit_spec).await?;
        }
        self.status_unlocked(name).await
    }

    pub(super) async fn boot_vm(
        &self,
        name: &str,
        explicit_spec: Option<AgentVmSpec>,
    ) -> Result<(), Failure> {
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let record = tokio::task::spawn_blocking(move || manager.record(&vm_name))
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ đọc bản ghi máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| vm_failure(&e, e.to_string()))?;
        let spec = match record.as_ref() {
            Some(record) => agent_spec_from_record(record),
            None => explicit_spec.unwrap_or_else(|| self.configured_spec()),
        };
        let preferred_screen = record.as_ref().and_then(|record| record.spec.screen_port);
        spec.validate().map_err(|error| {
            Failure::new(
                ErrorCode::InvalidParams,
                format!("cấu hình máy ảo dùng chung {name} không hợp lệ: {error}"),
            )
        })?;
        // Trần vCPU có thể cắm nóng (`agent_vm.max_vcpu`): boot đủ possible,
        // chỉ online số vCPU cấu hình để autoscale còn chỗ tăng không boot lại.
        let possible = self.effective_max_vcpu(spec.processors);
        if possible != spec.processors {
            let candidate = AgentVmSpec {
                processors: possible,
                memory_mib: spec.memory_mib,
                disk_gib: spec.disk_gib,
            };
            candidate.validate().map_err(|error| {
                Failure::new(
                    ErrorCode::InvalidParams,
                    format!("cấu hình vCPU tối đa máy ảo dùng chung {name} không hợp lệ: {error}"),
                )
            })?;
        }
        let recorded_online = record
            .as_ref()
            .and_then(|record| record.spec.online_processors);
        let desired_online = recorded_online
            .unwrap_or(spec.processors)
            .clamp(1, possible);
        self.guestd.unregister_session(name).await;
        self.drop_gateway_bridge(name);
        self.drop_display_inlet(name);
        self.clear_disk_cache(name);
        self.forget_screens(name);
        let binding = self.guestd.bind_session(name).await.map_err(|error| {
            Failure::new(
                ErrorCode::Internal,
                format!("Không cấp được cổng daemon guest cho máy ảo {name}: {error}"),
            )
        })?;
        let gateway_bridge = self
            .ensure_gateway_bridge(name, None)
            .await
            .map_err(|message| Failure::new(ErrorCode::Internal, message))?;
        let display_inlet = self
            .ensure_display_inlet(name, preferred_screen)
            .await
            .map_err(|message| Failure::new(ErrorCode::Internal, message))?;
        write_guestd_token(&self.manager, name, &binding.token)
            .map_err(|message| Failure::new(ErrorCode::Internal, message))?;
        let mut vm_spec = spec.vm_spec();
        vm_spec.processors = possible;
        vm_spec.online_processors = (desired_online < possible).then_some(desired_online);
        vm_spec.memory_capacity_mib = Some(self.effective_memory_capacity_mib(spec.memory_mib));
        vm_spec.guestd_port = Some(binding.port);
        vm_spec.gateway_port = Some(gateway_bridge.port());
        vm_spec.screen_port = Some(display_inlet.port());
        vm_spec.scratch_template = windagent_vm::agent_template::template_for(&self.root);
        let paths = self
            .manager
            .paths(name)
            .map_err(|e| vm_failure(&e, e.to_string()))?;
        let shares = vec![ShareSpec::new(paths.work_dir(), GUEST_WORK_TARGET)];
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let boot_spec = vm_spec.clone();
        tokio::task::spawn_blocking(move || manager.ensure_vm(&vm_name, &boot_spec, &shares))
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ boot máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| {
                vm_failure(&e, format!("Không boot được máy ảo dùng chung {name}: {e}"))
            })?;

        // Chỉ binary guestd nằm trong share `.windagent/bin` (như G6); host
        // không đọc nội dung nào khác guest ghi vào `work\`.
        let manager = Arc::clone(&self.manager);
        let root = self.root.clone();
        let vm_name = name.to_string();
        let installed = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let source = guestd_binary_path(&root)?;
            let paths = manager.paths(&vm_name).map_err(|e| e.to_string())?;
            install_guestd_binary(&paths.work_dir(), &source)
        })
        .await
        .map_err(|e| {
            Failure::new(
                ErrorCode::Internal,
                format!("tác vụ chép binary guestd bị hủy: {e}"),
            )
        })?;
        if let Err(error) = installed {
            return Err(Failure::new(
                ErrorCode::Internal,
                format!(
                    "Không chép được binary windagent-guestd vào máy ảo dùng chung {name}: {error}"
                ),
            ));
        }

        let script = guestd_service_command(binding.port, &binding.token, name);
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        tokio::task::spawn_blocking(move || {
            manager.start_service(&vm_name, GUESTD_SERVICE_NAME, &script)
        })
        .await
        .map_err(|e| {
            Failure::new(
                ErrorCode::Internal,
                format!("tác vụ khởi động dịch vụ guestd bị hủy: {e}"),
            )
        })?
        .map_err(|e| {
            vm_failure(
                &e,
                format!("Không khởi động được dịch vụ guestd cho máy ảo dùng chung {name}: {e}"),
            )
        })?;
        self.guestd
            .wait_connected(name, GUESTD_CONNECT_TIMEOUT.max(AGENT_GUESTD_WAIT))
            .await
            .map_err(|error| {
                Failure::new(
                    ErrorCode::Internal,
                    format!(
                        "Daemon guest cho máy ảo dùng chung {name} chưa nối về host trong {} giây: {error}",
                        GUESTD_CONNECT_TIMEOUT.max(AGENT_GUESTD_WAIT).as_secs()
                    ),
                )
            })?;
        Ok(())
    }

    /// Gắn lại daemon guestd của VM còn sống sau khi host khởi động lại
    /// (dùng token/cổng đã lưu, không boot lại máy ảo). Nếu daemon cũ không
    /// tự nối lại trong hạn thì chạy lại dịch vụ guestd — vẫn không boot lại
    /// máy ảo.
    pub(super) async fn ensure_guestd_reattach(&self, name: &str) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let record = tokio::task::spawn_blocking(move || manager.record(&vm_name))
            .await
            .map_err(|e| format!("tác vụ đọc bản ghi máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!("Máy ảo dùng chung {name} đang chạy nhưng chưa có bản ghi vm.json")
            })?;
        if let Some(gw_port) = record.spec.gateway_port {
            self.ensure_gateway_bridge(name, Some(gw_port)).await?;
        }
        if let Some(screen_port) = record.spec.screen_port {
            self.ensure_display_inlet(name, Some(screen_port)).await?;
        }
        if self.guestd.status(name).connected {
            return Ok(());
        }
        let port = record.spec.guestd_port.ok_or_else(|| {
            format!("Máy ảo dùng chung {name} đang chạy nhưng chưa lưu cổng guestd để gắn lại")
        })?;
        if self.guestd.binding(name).is_none() {
            let token = read_guestd_token(&self.manager, name).ok_or_else(|| {
                format!("Máy ảo dùng chung {name} đang chạy nhưng thiếu token guestd đã lưu")
            })?;
            self.guestd
                .bind_session_with(name, port, token)
                .await
                .map_err(|error| {
                    format!(
                        "Không bind lại được listener guestd cho máy ảo dùng chung {name} (cổng {port}): {error}"
                    )
                })?;
        }
        if self
            .guestd
            .wait_connected(name, GUESTD_REATTACH_TIMEOUT)
            .await
            .is_ok()
        {
            return Ok(());
        }
        eprintln!(
            "windagent-runtime-host: guestd của máy ảo dùng chung {name} chưa tự nối lại trong {} giây; khởi động lại dịch vụ guestd (không boot lại máy ảo)",
            GUESTD_REATTACH_TIMEOUT.as_secs()
        );
        let binding = self
            .guestd
            .binding(name)
            .ok_or_else(|| format!("Chưa có binding guestd cho máy ảo dùng chung {name}"))?;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let stopped = tokio::task::spawn_blocking(move || {
            let _ = manager.stop_service(&vm_name, GUESTD_SERVICE_NAME);
        })
        .await;
        if let Err(error) = stopped {
            eprintln!(
                "windagent-runtime-host: tác vụ dừng dịch vụ guestd cũ của {name} bị hủy: {error}"
            );
        }
        let manager = Arc::clone(&self.manager);
        let root = self.root.clone();
        let vm_name = name.to_string();
        let installed = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let source = guestd_binary_path(&root)?;
            let paths = manager.paths(&vm_name).map_err(|e| e.to_string())?;
            install_guestd_binary(&paths.work_dir(), &source)
        })
        .await
        .map_err(|e| format!("tác vụ chép binary guestd bị hủy: {e}"))?;
        installed?;
        let script = guestd_service_command(binding.port, &binding.token, name);
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        tokio::task::spawn_blocking(move || {
            manager.start_service(&vm_name, GUESTD_SERVICE_NAME, &script)
        })
        .await
        .map_err(|e| format!("tác vụ khởi động lại dịch vụ guestd bị hủy: {e}"))?
        .map_err(|e| {
            format!("Không khởi động lại được dịch vụ guestd cho máy ảo dùng chung {name}: {e}")
        })?;
        self.guestd
            .wait_connected(name, GUESTD_CONNECT_TIMEOUT.max(AGENT_GUESTD_WAIT))
            .await
            .map_err(|error| {
                format!(
                    "Daemon guest cho máy ảo dùng chung {name} chưa nối lại sau khi chạy lại dịch vụ: {error}"
                )
            })?;
        Ok(())
    }

    /// Dừng máy ảo dùng chung (êm hoặc kill cứng). Không xóa dữ liệu đĩa.
    pub async fn stop(&self, name: &str, force: bool) -> Result<AgentVmStatus, Failure> {
        validate_vm_name(name)
            .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let running = tokio::task::spawn_blocking(move || manager.status(&vm_name))
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ kiểm tra máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| vm_failure(&e, e.to_string()))?;
        if running.state == VmState::Running
            || (force && !matches!(running.state, VmState::NotCreated | VmState::Stopped))
        {
            self.note_intentional_stop(name);
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || {
                if force {
                    manager.kill(&vm_name)
                } else {
                    manager.stop(&vm_name, Duration::from_secs(120))
                }
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ dừng máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| {
                vm_failure(&e, format!("Không dừng được máy ảo dùng chung {name}: {e}"))
            })?;
        }
        self.guestd.unregister_session(name).await;
        self.drop_gateway_bridge(name);
        self.drop_display_inlet(name);
        remove_guestd_token(&self.manager, name);
        self.clear_disk_cache(name);
        self.status_unlocked(name).await
    }

    /// Nới tệp đĩa cố định của AgentVm (dừng máy ảo → nới tệp → boot lại
    /// nếu trước đó đang chạy). `nvx-init` tự nới filesystem ext4 tới hết tệp
    /// scratch lúc boot nên không cần `resize2fs` trong guest.
    pub async fn resize_disk(&self, name: &str, disk_gib: u64) -> Result<AgentVmStatus, Failure> {
        validate_vm_name(name)
            .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
        if disk_gib == 0 || disk_gib > 1024 {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                format!("kích thước đĩa không hợp lệ: {disk_gib} GiB (chỉ nhận 1..=1024)"),
            ));
        }
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), Failure> {
                let status = manager
                    .status(&vm_name)
                    .map_err(|e| vm_failure(&e, e.to_string()))?;
                let record = manager
                    .record(&vm_name)
                    .map_err(|e| vm_failure(&e, e.to_string()))?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|e| {
            Failure::new(
                ErrorCode::Internal,
                format!("tác vụ đọc trạng thái máy ảo dùng chung bị hủy: {e}"),
            )
        })??;
        let record = record.ok_or_else(|| {
            Failure::new(
                ErrorCode::NotFound,
                format!("Máy ảo dùng chung {name} chưa từng được tạo; hãy khởi động trước khi đổi dung lượng đĩa"),
            )
        })?;
        let current = record.spec.scratch_gib;
        if disk_gib < current {
            return Err(Failure::new(
                ErrorCode::InvalidParams,
                format!(
                    "Không thu nhỏ được đĩa máy ảo dùng chung {name}: hiện {current} GiB, yêu cầu {disk_gib} GiB (chỉ nới được)"
                ),
            ));
        }
        if disk_gib == current {
            return self.status_unlocked(name).await;
        }
        let paths = self
            .manager
            .paths(name)
            .map_err(|e| vm_failure(&e, e.to_string()))?;
        if !paths.scratch_img().is_file() {
            return Err(Failure::new(
                ErrorCode::NotFound,
                format!(
                    "Không tìm thấy tệp đĩa {} của máy ảo dùng chung {name}",
                    paths.scratch_img().display()
                ),
            ));
        }
        let was_running = status.state == VmState::Running;
        if was_running {
            self.note_intentional_stop(name);
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || manager.stop(&vm_name, Duration::from_secs(120)))
                .await
                .map_err(|e| {
                    Failure::new(
                        ErrorCode::Internal,
                        format!("tác vụ dừng máy ảo dùng chung bị hủy: {e}"),
                    )
                })?
                .map_err(|e| {
                    vm_failure(
                        &e,
                        format!("Không dừng được máy ảo dùng chung {name} trước khi nới đĩa: {e}"),
                    )
                })?;
            self.guestd.unregister_session(name).await;
            remove_guestd_token(&self.manager, name);
        }
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), Failure> {
            manager
                .grow_scratch(&vm_name, disk_gib)
                .map_err(|e| vm_failure(&e, e.to_string()))?;
            manager
                .set_scratch_gib(&vm_name, disk_gib)
                .map_err(|e| vm_failure(&e, e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| {
            Failure::new(
                ErrorCode::Internal,
                format!("tác vụ nới đĩa máy ảo dùng chung bị hủy: {e}"),
            )
        })??;
        self.clear_disk_cache(name);
        if was_running {
            self.boot_vm(name, None).await?;
            self.clear_intentional_stop(name);
        }
        self.status_unlocked(name).await
    }

    /// Đọc mục tiêu symlink `/opt/windagent/bin/<name>` trong guest (trả `None`
    /// nếu chưa cài hoặc chưa chạy được) để chỉ `upgrade_binary` khi khác phiên bản.
    pub async fn installed_binary_target(
        &self,
        vm: &str,
        name: &str,
    ) -> Result<Option<String>, String> {
        validate_vm_name(vm)?;
        validate_binary_name(name)?;
        let link = shell_quote(&format!("/opt/windagent/bin/{name}"));
        let script = format!("if [ -x {link} ] && [ -L {link} ]; then readlink {link}; fi");
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(15))
            .await?;
        if output.exit_code != Some(0) {
            return Ok(None);
        }
        let target = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!target.is_empty()).then_some(target))
    }

    /// Đưa binary mới vào `/opt/windagent/bin/<name>.<sha8>` bằng stream qua
    /// stdin của một exec guestd rồi cập nhật symlink `/opt/windagent/bin/<name>`;
    /// KHÔNG khởi động lại máy ảo. Trả đường dẫn symlink trong guest.
    pub async fn upgrade_binary(
        &self,
        vm: &str,
        name: &str,
        host_path: &Path,
    ) -> Result<String, String> {
        validate_vm_name(vm)?;
        validate_binary_name(name)?;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let path = host_path.to_path_buf();
        let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path))
            .await
            .map_err(|e| format!("tác vụ đọc binary nguồn bị hủy: {e}"))?
            .map_err(|e| format!("Không đọc được binary nguồn {}: {e}", host_path.display()))?;
        let sha = sha256_hex(&bytes);
        let sha8 = sha.get(..8).unwrap_or("00000000").to_string();
        let version_file = format!("{name}.{sha8}");
        let target = format!("/opt/windagent/bin/{version_file}");
        let link = format!("/opt/windagent/bin/{name}");
        let script = build_upgrade_script(&version_file, &target, &link);
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command: script,
            cwd: "/".to_string(),
            env: guestd_spawn_env(false),
            stdin: true,
            pty: None,
            timeout_ms: Some(600_000),
            tag: Some(format!("agent-vm-upgrade:{name}")),
        };
        let mut handle = self
            .guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)?;
        let exec_id = handle.exec_id.clone();
        if bytes.is_empty() {
            self.guestd
                .write_stdin(vm, &exec_id, &[], true)
                .await
                .map_err(|error| {
                    format!("Ghi binary {name} vào máy ảo dùng chung thất bại: {error}")
                })?;
        } else {
            let mut offset = 0usize;
            while offset < bytes.len() {
                let end = (offset + MAX_GUESTD_INPUT_BYTES).min(bytes.len());
                let close = end == bytes.len();
                self.guestd
                    .write_stdin_waiting(vm, &exec_id, &bytes[offset..end], close)
                    .await
                    .map_err(|error| {
                        format!("Ghi binary {name} vào máy ảo dùng chung thất bại: {error}")
                    })?;
                offset = end;
            }
        }
        let mut stderr = Vec::new();
        let exit = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match handle.next_event().await {
                    Some(ExecEvent::Output {
                        stream: Stream::Stderr,
                        data,
                        ..
                    }) => push_capped(&mut stderr, &data, 16 * 1024),
                    Some(ExecEvent::Output { .. }) => {}
                    Some(ExecEvent::Exit(exit)) => return Ok(exit),
                    Some(ExecEvent::Lost { reason }) => {
                        return Err(format!(
                            "Mất kết nối daemon guest khi nâng cấp binary {name}: {reason}"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "Mất kết nối daemon guest khi nâng cấp binary {name}"
                        ));
                    }
                }
            }
        })
        .await
        .map_err(|_| {
            format!("Quá hạn chờ nâng cấp binary {name} trong máy ảo dùng chung {vm}")
        })??;
        if exit.code != Some(0) {
            return Err(format!(
                "Nâng cấp binary {name} trong máy ảo dùng chung {vm} lỗi (mã {:?}): {}",
                exit.code,
                stderr_tail(&stderr)
            ));
        }
        Ok(link)
    }
}
