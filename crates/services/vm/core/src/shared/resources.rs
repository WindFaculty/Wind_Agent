use super::*;

impl AgentVmService {
    /// Đổi vCPU/RAM của AgentVm: hotplug khi máy ảo đang chạy (vCPU online
    /// và RAM trong capacity đã trữ lúc boot); vượt giới hạn cần boot lại
    /// (không làm mất dữ liệu đĩa).
    pub async fn set_resources(
        &self,
        name: &str,
        processors: Option<u32>,
        memory_mib: Option<u64>,
    ) -> Result<AgentVmStatus, Failure> {
        validate_vm_name(name)
            .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
        if let Some(processors) = processors {
            let candidate = AgentVmSpec {
                processors,
                ..AgentVmSpec::default()
            };
            candidate.validate().map_err(|error| {
                Failure::new(
                    ErrorCode::InvalidParams,
                    format!("cấu hình vCPU không hợp lệ: {error}"),
                )
            })?;
        }
        if let Some(memory_mib) = memory_mib {
            let candidate = AgentVmSpec {
                memory_mib,
                ..AgentVmSpec::default()
            };
            candidate.validate().map_err(|error| {
                Failure::new(
                    ErrorCode::InvalidParams,
                    format!("cấu hình RAM không hợp lệ: {error}"),
                )
            })?;
        }
        if processors.is_none() && memory_mib.is_none() {
            return self.status_unlocked(name).await;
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
                format!("Máy ảo dùng chung {name} chưa từng được tạo; hãy khởi động trước khi đổi tài nguyên"),
            )
        })?;
        let running = status.state == VmState::Running;
        let mut spec = record.spec.clone();
        let capacity = spec
            .memory_capacity_mib
            .unwrap_or(spec.memory_mib)
            .max(spec.memory_mib);
        let mut new_processors = None;
        let mut new_memory = None;
        let mut new_capacity = None;
        let mut reboot = false;
        if let Some(processors) = processors {
            self.set_vcpu_request(
                name,
                running,
                &mut spec,
                processors,
                &mut new_processors,
                &mut reboot,
            )
            .await?;
        }
        if let Some(memory_mib) = memory_mib {
            self.set_memory_request(
                name,
                running,
                capacity,
                &mut spec,
                memory_mib,
                &mut new_memory,
                &mut new_capacity,
                &mut reboot,
            )
            .await?;
        }
        if new_processors.is_some() || new_memory.is_some() || new_capacity.is_some() {
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || {
                manager.set_agent_resources(&vm_name, new_processors, new_memory, new_capacity)
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ lưu tài nguyên máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| {
                vm_failure(
                    &e,
                    format!("Không lưu được tài nguyên máy ảo dùng chung {name}: {e}"),
                )
            })?;
            if new_processors.is_some() {
                let manager = Arc::clone(&self.manager);
                let vm_name = name.to_string();
                tokio::task::spawn_blocking(move || manager.set_online_processors(&vm_name, None))
                    .await
                    .map_err(|e| {
                        Failure::new(
                            ErrorCode::Internal,
                            format!("tác vụ lưu số vCPU bị hủy: {e}"),
                        )
                    })?
                    .map_err(|e| vm_failure(&e, e.to_string()))?;
            }
        }
        if reboot && running {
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
                        format!(
                            "Không dừng được máy ảo dùng chung {name} trước khi đổi tài nguyên: {e}"
                        ),
                    )
                })?;
            self.guestd.unregister_session(name).await;
            remove_guestd_token(&self.manager, name);
            self.boot_vm(name, None).await?;
            self.clear_intentional_stop(name);
        }
        self.status_unlocked(name).await
    }

    /// Một ảnh chụp tải/tài nguyên của AgentVm cho vòng tự co giãn.
    pub(crate) async fn autoscale_snapshot(
        &self,
        vm: &str,
    ) -> Result<AgentVmAutoscaleSnapshot, String> {
        validate_vm_name(vm)?;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager.record(&vm_name).map_err(|e| e.to_string())?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|error| format!("tác vụ lấy mẫu AgentVm bị hủy: {error}"))??;
        let running = status.state == VmState::Running;
        let (autoscale_cpu, autoscale_memory) = self.autoscale_flags();
        let configured = self.configured_spec();
        let spec = record.as_ref().map(|record| &record.spec);
        let possible = spec
            .map(|spec| spec.processors)
            .unwrap_or_else(|| self.effective_max_vcpu(configured.processors))
            .max(1);
        let boot_mib = spec
            .map(|spec| spec.memory_mib)
            .unwrap_or(configured.memory_mib);
        let mut online = spec
            .and_then(|spec| spec.online_processors)
            .unwrap_or(possible)
            .clamp(1, possible);
        let mut mem_total_kib = None;
        let mut mem_available_kib = None;
        if running
            && self.guestd.status(vm).connected
            && let Ok(Ok(info)) =
                tokio::time::timeout(Duration::from_secs(2), self.guestd.health(vm)).await
        {
            online = info.online_cpus.clamp(1, possible);
            mem_total_kib = Some(info.mem_total_kib);
            mem_available_kib = Some(info.mem_available_kib);
        }
        let (current_memory_mib, capacity_memory_mib) = match self.memory_state_mib(vm).await? {
            Some((current, capacity, _boot)) => (current, capacity),
            None => (boot_mib, self.effective_memory_capacity_mib(boot_mib)),
        };
        Ok(AgentVmAutoscaleSnapshot {
            running,
            autoscale_cpu,
            autoscale_memory,
            cpu_percent: status.cpu_percent,
            online_processors: online,
            possible_processors: possible,
            mem_total_kib,
            mem_available_kib,
            current_memory_mib,
            capacity_memory_mib,
        })
    }

    /// Trạng thái RAM của AgentVm: `(hiện dùng MiB, capacity MiB, RAM boot MiB)`.
    pub async fn memory_state_mib(&self, vm: &str) -> Result<Option<(u64, u64, u64)>, String> {
        validate_vm_name(vm)?;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<(u64, u64, u64)>, String> {
            let Some(record) = manager.record(&vm_name).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let boot = record.spec.memory_mib;
            let record_capacity = record.spec.memory_capacity_mib.unwrap_or(boot).max(boot);
            let state = manager.query_memory(&vm_name, Duration::from_secs(5)).ok();
            let (current, capacity) = match state {
                Some(state) => (
                    state.active_bytes.saturating_add(state.plugged_bytes) >> 20,
                    (state.capacity_bytes >> 20).max(boot),
                ),
                None => (boot, record_capacity),
            };
            Ok(Some((current, capacity, boot)))
        })
        .await
        .map_err(|error| format!("tác vụ đọc RAM AgentVm bị hủy: {error}"))?
    }

    /// Cắm nóng số vCPU online của AgentVm trong possible đã boot (không boot lại).
    pub async fn apply_online_processors(&self, vm: &str, online: u32) -> Result<(), String> {
        validate_vm_name(vm)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        let (possible, running) =
            tokio::task::spawn_blocking(move || -> Result<(u32, bool), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager
                    .record(&vm_name)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("Máy ảo dùng chung {vm_name} chưa có bản ghi"))?;
                Ok((
                    record.spec.processors.max(1),
                    status.state == VmState::Running,
                ))
            })
            .await
            .map_err(|error| format!("tác vụ đọc possible vCPU AgentVm bị hủy: {error}"))??;
        if !running {
            return Err(format!(
                "Máy ảo dùng chung {vm} chưa chạy nên không cắm nóng được vCPU"
            ));
        }
        if online == 0 || online > possible {
            return Err(format!(
                "Số vCPU online {online} ngoài khoảng 1..={possible} của máy ảo dùng chung {vm}"
            ));
        }
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            manager
                .set_resources(&vm_name, Some(online), Duration::from_secs(10))
                .map_err(|error| format!("Không đổi được vCPU online {vm_name}: {error}"))?;
            let stored = (online < possible).then_some(online);
            manager
                .set_online_processors(&vm_name, stored)
                .map_err(|error| format!("Không lưu được số vCPU online {vm_name}: {error}"))?;
            Ok(())
        })
        .await
        .map_err(|error| format!("tác vụ đổi vCPU online AgentVm bị hủy: {error}"))?
    }

    /// Đổi tổng RAM guest (MiB) của AgentVm khi đang chạy trong capacity (hotplug).
    pub async fn apply_memory_mib(&self, vm: &str, total_mib: u64) -> Result<(), String> {
        validate_vm_name(vm)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
            if status.state != VmState::Running {
                return Err(format!(
                    "Máy ảo dùng chung {vm_name} chưa chạy nên không đổi được RAM"
                ));
            }
            manager
                .set_memory(&vm_name, total_mib, Duration::from_secs(120))
                .map_err(|error| {
                    format!(
                        "Không đổi được RAM máy ảo dùng chung {vm_name} sang {total_mib} MiB: {error}"
                    )
                })?;
            Ok(())
        })
        .await
        .map_err(|error| format!("tác vụ đổi RAM AgentVm bị hủy: {error}"))?
    }

    /// Tổng/còn trống của filesystem chứa `/agents` (`df -B1`) và dung lượng
    /// từng phiên (`du -sb /agents/*`); cache 10 giây theo máy ảo.
    pub async fn disk_usage(&self, vm: &str) -> Result<AgentVmDiskUsage, String> {
        validate_vm_name(vm)?;
        if let Some(usage) = self.cached_disk_usage(vm) {
            return Ok(usage);
        }
        self.disk_usage_fresh(vm).await
    }

    pub(super) fn cached_disk_usage(&self, vm: &str) -> Option<AgentVmDiskUsage> {
        let cache = self
            .disk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (sampled_at, usage) = cache.get(vm)?;
        (sampled_at.elapsed() < AGENT_DISK_CACHE_TTL).then(|| usage.clone())
    }

    pub(super) async fn disk_usage_fresh(&self, vm: &str) -> Result<AgentVmDiskUsage, String> {
        let output = self
            .run_guest_command(vm, &disk_usage_script(), AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được dung lượng đĩa trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let usage = parse_disk_usage_output(&stdout)?;
        self.disk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(vm.to_string(), (Instant::now(), usage.clone()));
        Ok(usage)
    }

    pub(super) async fn read_meminfo(
        &self,
        vm: &str,
    ) -> Result<(Option<u64>, Option<u64>), String> {
        let output = self
            .run_guest_command(
                vm,
                "grep -E '^(MemTotal|MemAvailable):' /proc/meminfo",
                Duration::from_secs(30),
            )
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được /proc/meminfo trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok((
            parse_meminfo_field(&text, "MemTotal"),
            parse_meminfo_field(&text, "MemAvailable"),
        ))
    }

    /// Trạng thái template nền "agent base"; tự cập nhật nếu ảnh đã có sẵn.
    #[must_use]
    pub fn template_info(&self) -> AgentTemplateInfo {
        let mut state = self
            .template_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, AgentTemplateState::Missing)
            && windagent_vm::agent_template::template_ready(&self.root)
        {
            *state = AgentTemplateState::Ready;
        }
        match state.clone() {
            AgentTemplateState::Missing => AgentTemplateInfo {
                state: AgentTemplateState::Missing,
                version: None,
                path: None,
                size_bytes: None,
                message: None,
            },
            AgentTemplateState::Building { message } | AgentTemplateState::Failed { message } => {
                AgentTemplateInfo {
                    state: state.clone(),
                    version: None,
                    path: None,
                    size_bytes: None,
                    message: Some(message),
                }
            }
            AgentTemplateState::Ready => {
                let manifest = windagent_vm::agent_template::read_manifest(&self.root);
                let path = windagent_vm::agent_template::template_path(&self.root);
                let size_bytes = manifest
                    .as_ref()
                    .map(|manifest| manifest.size_bytes)
                    .or_else(|| std::fs::metadata(&path).ok().map(|meta| meta.len()));
                let version = manifest
                    .map(|manifest| manifest.version)
                    .unwrap_or_else(|| windagent_vm::agent_template::TEMPLATE_VERSION.to_string());
                AgentTemplateInfo {
                    state: AgentTemplateState::Ready,
                    version: Some(version),
                    path: Some(path.display().to_string()),
                    size_bytes,
                    message: None,
                }
            }
        }
    }

    /// Bắt đầu build template nền "agent base" ở nền (một lần tại một thời
    /// điểm). Không bao giờ tự chạy khi boot; chỉ qua thao tác tường minh này.
    pub async fn build_template(self: &Arc<Self>) -> AgentTemplateInfo {
        {
            let mut state = self
                .template_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if windagent_vm::agent_template::template_ready(&self.root) {
                *state = AgentTemplateState::Ready;
            }
            if matches!(
                *state,
                AgentTemplateState::Missing | AgentTemplateState::Failed { .. }
            ) {
                *state = AgentTemplateState::Building {
                    message: "đang chuẩn bị máy ảo tạm…".to_string(),
                };
                drop(state);
                let root = self.root.clone();
                let state = Arc::clone(&self.template_state);
                tokio::spawn(async move {
                    let state_progress = Arc::clone(&state);
                    let result = tokio::task::spawn_blocking(move || {
                        let manager = VmManager::new(root);
                        let progress = |message: &str| {
                            let mut guard = state_progress
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if matches!(*guard, AgentTemplateState::Building { .. }) {
                                *guard = AgentTemplateState::Building {
                                    message: message.to_string(),
                                };
                            }
                        };
                        windagent_vm::agent_template::build_template(&manager, &progress)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    })
                    .await;
                    let next = match result {
                        Ok(Ok(())) => AgentTemplateState::Ready,
                        Ok(Err(message)) => AgentTemplateState::Failed { message },
                        Err(error) => AgentTemplateState::Failed {
                            message: format!("tác vụ build template nền bị hủy: {error}"),
                        },
                    };
                    *state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
                });
            }
        }
        self.template_info()
    }
}

impl AgentVmService {
    async fn set_vcpu_request(
        &self,
        name: &str,
        running: bool,
        spec: &mut windagent_vm::VmSpec,
        processors: u32,
        new_processors: &mut Option<u32>,
        reboot: &mut bool,
    ) -> Result<(), Failure> {
        let candidate = AgentVmSpec {
            processors,
            memory_mib: spec.memory_mib,
            disk_gib: spec.scratch_gib,
        };
        candidate.validate().map_err(|error| {
            Failure::new(
                ErrorCode::InvalidParams,
                format!("cấu hình vCPU không hợp lệ: {error}"),
            )
        })?;
        if processors > spec.processors {
            // Vượt số vCPU tối đa đã boot: cần boot lại để cấm nóng mức mới.
            spec.processors = processors;
            spec.online_processors = None;
            *new_processors = Some(processors);
            *reboot |= running;
        } else if running {
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || {
                manager.set_resources(&vm_name, Some(processors), Duration::from_secs(10))
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ đổi vCPU máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| {
                vm_failure(
                    &e,
                    format!("Không đổi được vCPU máy ảo dùng chung {name}: {e}"),
                )
            })?;
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            let online = if processors < spec.processors {
                Some(processors)
            } else {
                None
            };
            tokio::task::spawn_blocking(move || manager.set_online_processors(&vm_name, online))
                .await
                .map_err(|e| {
                    Failure::new(
                        ErrorCode::Internal,
                        format!("tác vụ lưu số vCPU bị hủy: {e}"),
                    )
                })?
                .map_err(|e| vm_failure(&e, e.to_string()))?;
            spec.online_processors = online;
        } else {
            let online = if processors < spec.processors {
                Some(processors)
            } else {
                None
            };
            spec.online_processors = online;
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || manager.set_online_processors(&vm_name, online))
                .await
                .map_err(|e| {
                    Failure::new(
                        ErrorCode::Internal,
                        format!("tác vụ lưu số vCPU bị hủy: {e}"),
                    )
                })?
                .map_err(|e| vm_failure(&e, e.to_string()))?;
        }

        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn set_memory_request(
        &self,
        name: &str,
        running: bool,
        capacity: u64,
        spec: &mut windagent_vm::VmSpec,
        memory_mib: u64,
        new_memory: &mut Option<u64>,
        new_capacity: &mut Option<u64>,
        reboot: &mut bool,
    ) -> Result<(), Failure> {
        let candidate = AgentVmSpec {
            processors: spec.processors,
            memory_mib,
            disk_gib: spec.scratch_gib,
        };
        candidate.validate().map_err(|error| {
            Failure::new(
                ErrorCode::InvalidParams,
                format!("cấu hình RAM không hợp lệ: {error}"),
            )
        })?;
        if running && memory_mib <= capacity {
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || {
                manager.set_memory(&vm_name, memory_mib, Duration::from_secs(120))
            })
            .await
            .map_err(|e| {
                Failure::new(
                    ErrorCode::Internal,
                    format!("tác vụ đổi RAM máy ảo dùng chung bị hủy: {e}"),
                )
            })?
            .map_err(|e| {
                vm_failure(
                    &e,
                    format!("Không đổi được RAM máy ảo dùng chung {name}: {e}"),
                )
            })?;
        } else if memory_mib > capacity {
            let wanted = agent_memory_capacity_mib(memory_mib).max(memory_mib);
            spec.memory_capacity_mib = Some(wanted);
            *new_capacity = Some(wanted);
            *reboot |= running;
        }
        spec.memory_mib = memory_mib;
        *new_memory = Some(memory_mib);

        Ok(())
    }
}
