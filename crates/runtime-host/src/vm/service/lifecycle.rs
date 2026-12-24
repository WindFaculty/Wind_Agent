use super::*;

/// Mã các phiên còn sống dùng cho dọn máy ảo mồ côi: mọi phiên đang nạp
/// trong bộ nhớ (bất kể có VM hay không, gồm cả phiên đang gắn VM), phiên
/// còn log trong store trên đĩa, và phiên trong chỉ mục nếu đã sẵn sàng.
pub async fn live_session_ids(state: &Machines) -> std::collections::HashSet<String> {
    state.collect_live_session_ids().await
}

pub(super) fn workspace_root_of(
    state: &dyn TurnHost,
    actor: &dyn SessionVmView,
) -> Option<PathBuf> {
    state.host_workspace_root(&actor.vm_workspace_id())
}

impl VmService {
    /// Quét máy ảo mồ côi một lần khi host khởi động: chỉ liệt kê (dry-run),
    /// không xóa gì tự động; ghi log tóm tắt.
    pub async fn sweep_orphans_dry_run(
        self: &Arc<Self>,
        live_session_ids: &std::collections::HashSet<String>,
    ) {
        let manager = Arc::clone(&self.manager);
        let live = live_session_ids.clone();
        let result =
            tokio::task::spawn_blocking(move || manager.find_orphans(&live, &[], false)).await;
        match result {
            Ok(Ok(orphans)) if orphans.is_empty() => {
                eprintln!(
                    "windagent-runtime-host: quét máy ảo mồ côi khi khởi động (dry-run): không có mục nào"
                );
            }
            Ok(Ok(orphans)) => {
                let bytes: u64 = orphans.iter().filter_map(|orphan| orphan.bytes).sum();
                let summary = orphans
                    .iter()
                    .map(|orphan| {
                        let label = orphan
                            .session_id
                            .clone()
                            .unwrap_or_else(|| match orphan.pid {
                                Some(pid) => format!("pid {pid}"),
                                None => "mục".to_string(),
                            });
                        format!("{:?} {} ({})", orphan.kind, label, orphan.reason)
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                eprintln!(
                    "windagent-runtime-host: quét máy ảo mồ côi khi khởi động (dry-run): {} mục, ~{} MiB — {}",
                    orphans.len(),
                    bytes >> 20,
                    summary
                );
            }
            Ok(Err(error)) => {
                eprintln!("windagent-runtime-host: quét máy ảo mồ côi khi khởi động lỗi: {error}");
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ quét máy ảo mồ côi khi khởi động bị hủy: {error}"
                );
            }
        }
    }

    /// Danh sách tiến trình trong guest cho `vm/processes`. Guest chỉ chạy
    /// một execution một lúc và mở phiên điều khiển thứ hai có thể kết thúc
    /// lệnh đang chạy (nvx `4.4.3 Session Semantics`), nên chỉ probe khi lấy
    /// được ngay khóa VM (không có exec hay đồng bộ nào đang chạy) và giữ khóa
    /// suốt lần probe. Khóa đang bận → `Ok(None)`.
    pub async fn probe_processes(
        &self,
        session_id: &str,
    ) -> Result<Option<Vec<windagent_vm::ProcessInfo>>, windagent_vm::VmError> {
        let lock = self.vm_lock(session_id).await;
        let Ok(_guard) = lock.try_lock() else {
            return Ok(None);
        };
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        tokio::task::spawn_blocking(move || manager.probe_processes(&sid))
            .await
            .map_err(|e| windagent_vm::VmError::Nvx {
                kind: None,
                message: format!("tác vụ probe tiến trình bị hủy: {e}"),
            })?
            .map(Some)
    }

    /// Đặc tả hiệu lực cho một phiên: ghi đè của phiên thắng cấu hình host.
    #[must_use]
    pub fn effective_spec(host: Option<&VmSettings>, session: Option<&VmSettings>) -> VmSpec {
        let s = session.or(host).cloned().unwrap_or_default();
        let memory_mib = align_memory_up_mib(s.ram_mib.get().max(512));
        let memory_capacity_mib =
            align_memory_up_mib(s.ram_max_mib.map(|v| v.get()).unwrap_or_else(|| {
                default_memory_capacity_mib(memory_mib, host_total_memory_mib())
            }))
            .max(memory_mib);
        VmSpec {
            processors: u32::try_from(s.processors.get()).unwrap_or(2).clamp(1, 64),
            memory_mib,
            scratch_gib: s.scratch_gib.get().max(1),
            root_workload: s.root_workload,
            network: map_preset(s.network),
            gateway_port: None,
            proxy_port: None,
            work_quota_mib: s.work_quota_mib.map(|v| v.get()),
            scratch_template: s.scratch_template.clone().map(PathBuf::from),
            online_processors: None,
            autoscale_cpu: true,
            autoscale_memory: true,
            memory_capacity_mib: Some(memory_capacity_mib),
            screen_port: None,
            guestd_port: None,
            gui: s.gui,
        }
    }

    /// Gắn backend máy ảo vào một phiên vừa tạo (đợt V2 + cổng gateway V4).
    /// Kiểm tra WHP/gói tại đây để `session/new` lỗi sớm và rõ ràng; việc
    /// boot VM diễn ra lười ở lần exec đầu tiên.
    pub async fn attach_session(
        self: &Arc<Self>,
        state: &Arc<Machines>,
        actor: &dyn SessionVmView,
        session_vm: Option<&VmSettings>,
        model_ref: &ModelRef,
    ) -> Result<(), ErrorCode> {
        match self.manager.probe() {
            windagent_vm::runtime::ProbeResult::Available => {}
            windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
                eprintln!("windagent-runtime-host: máy ảo không khả dụng: {reason}");
                return Err(ErrorCode::Internal);
            }
        }
        let settings = state.host_settings();
        let mut spec = Self::effective_spec(settings.vm.as_ref(), session_vm);
        let session_id = actor.vm_session_id();
        let saved_record = self.manager.record(session_id.as_str()).ok().flatten();
        // Chỉ tái dùng token guestd đã lưu khi VM đã chạy TRƯỚC lần gắn này
        // (daemon cũ còn sống sau khi host khởi động lại). VM vừa dừng/boot
        // lại thì cấp token mới để không chờ 15 s daemon không tồn tại.
        let vm_was_running = self
            .manager
            .status(session_id.as_str())
            .map(|status| status.state == VmState::Running)
            .unwrap_or(false);
        let root_workload = saved_record
            .as_ref()
            .map(|record| record.spec.root_workload)
            .unwrap_or(spec.root_workload);
        let preferred_screen_port = saved_record
            .as_ref()
            .and_then(|record| record.spec.screen_port);
        let screen_port = match self
            .display
            .bind_session(session_id.as_str(), preferred_screen_port, root_workload)
            .await
        {
            Ok(port) => port,
            Err(error) => {
                eprintln!("windagent-runtime-host: cấp cổng màn hình VM lỗi: {error}");
                return Err(ErrorCode::Internal);
            }
        };
        spec.screen_port = Some(screen_port);
        self.display.set_network(session_id.as_str(), spec.network);
        if let Some(record) = saved_record.as_ref()
            && record.spec.screen_port != Some(screen_port)
            && let Err(error) = self
                .manager
                .set_screen_port(session_id.as_str(), screen_port)
        {
            eprintln!("windagent-runtime-host: lưu cổng màn hình VM lỗi: {error}");
        }
        self.attach_guestd_binding(
            session_id.as_str(),
            &mut spec,
            saved_record.as_ref(),
            vm_was_running,
        )
        .await;
        // Cổng gateway của phiên: token loopback chỉ cấp cho guest này; khóa
        // thật không rời host. Cổng được mở xuyên host-loopback qua preset.
        let turn_id = TurnId::from(format!("vm-gateway-{}", session_id.as_str()));
        match state
            .host_acquire_lease(
                session_id.clone(),
                turn_id,
                model_ref.clone(),
                state.host_cancel_token(),
            )
            .await
        {
            Ok(lease) => {
                spec.gateway_port = Some(lease.port());
                self.store_lease(session_id.as_str(), lease).await;
            }
            Err(e) => {
                self.display.unregister_session(session_id.as_str()).await;
                self.guestd.unregister_session(session_id.as_str()).await;
                self.reset_guestd_state(session_id.as_str());
                eprintln!("windagent-runtime-host: cấp cổng gateway VM lỗi: {e}");
                return Err(ErrorCode::Internal);
            }
        }
        actor.vm_set_exec(Arc::new(VmSessionExec {
            service: Arc::clone(self),
            session_id: session_id.as_str().to_string(),
            workspace: actor.vm_workspace(),
            spec: spec.clone(),
        }));
        self.attached_specs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.as_str().to_string(), spec.clone());
        actor.vm_set_gui_enabled(spec.gui);
        self.write_gateway_file(&session_id).await;
        if let Some(limit_mib) = spec.work_quota_mib {
            self.start_quota_watch(session_id.as_str(), limit_mib, Arc::downgrade(state))
                .await;
        }
        Ok(())
    }

    /// Ghi nhận một lệnh dừng máy ảo có chủ đích; bộ theo dõi sự kiện sẽ bỏ
    /// qua thông báo "tắt đột ngột" cho lần chuyển trạng thái kế tiếp.
    pub fn note_intentional_stop(&self, session_id: &str) {
        self.intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_owned(), now_epoch_ms());
    }

    pub fn clear_intentional_stop(&self, session_id: &str) {
        self.intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Lấy cờ dừng có chủ đích nếu còn mới (trong 30 giây).
    pub fn take_intentional_stop(&self, session_id: &str) -> bool {
        let Some(at) = self
            .intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id)
        else {
            return false;
        };
        now_epoch_ms().saturating_sub(at) <= 180_000
    }

    /// Khởi động (hoặc gắn lại) máy ảo riêng của một phiên cho `vm.start`.
    pub async fn start_session_machine(
        self: &Arc<Self>,
        state: &Machines,
        actor: &dyn SessionVmView,
    ) -> Result<(), ErrorCode> {
        let sid = actor.vm_session_id_str();
        if !actor.vm_has_exec() {
            return Err(ErrorCode::InvalidParams);
        }
        let spec = self
            .attached_specs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&sid)
            .cloned()
            .or_else(|| self.manager.record(&sid).ok().flatten().map(|r| r.spec));
        let Some(spec) = spec else {
            return Err(ErrorCode::InvalidParams);
        };
        let Some(workspace_root) = state.host_workspace_root(&actor.vm_workspace_id()) else {
            return Err(ErrorCode::NotFound);
        };
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        self.ensure_running(&sid, &workspace_root, &spec)
            .await
            .map_err(|reason| {
                eprintln!("windagent-runtime-host: khởi động máy ảo phiên {sid} lỗi: {reason}");
                ErrorCode::Internal
            })?;
        self.start_autoscale_watch(&sid).await;
        self.clear_intentional_stop(&sid);
        Ok(())
    }

    /// Sau khi một phiên cũ được nạp lại (ensure_session): nếu đã có bản
    /// ghi máy ảo thì gắn lại backend (máy ảo đang sống không bị boot lại).
    pub async fn attach_loaded_session(
        self: &Arc<Self>,
        state: &Arc<Machines>,
        actor: &dyn SessionVmView,
    ) {
        let sid = actor.vm_session_id_str();
        let has_record = tokio::task::spawn_blocking({
            let manager = Arc::clone(&self.manager);
            move || manager.record(&sid).ok().flatten().is_some()
        })
        .await
        .unwrap_or(false);
        if !has_record {
            return;
        }
        let model_ref = actor.vm_model_ref_or_auto();
        if let Err(code) = self.attach_session(state, actor, None, &model_ref).await {
            eprintln!(
                "windagent-runtime-host: gắn lại VM cho phiên {} lỗi ({code:?}); phiên chạy chế độ host",
                actor.vm_session_id_str()
            );
            actor.vm_clear_exec();
            actor.vm_set_gui_enabled(false);
        } else {
            self.start_autoscale_watch(&actor.vm_session_id_str()).await;
        }
    }

    /// Hủy autoscale rồi chờ vòng hiện tại của nó xong (qua resource lock)
    /// trước khi stop/resize/xóa phiên tiếp tục.
    pub async fn stop_autoscale_and_lock(
        &self,
        session_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.stop_autoscale(session_id).await;
        self.close_all_terminals(session_id).await;
        self.guestd.unregister_session(session_id).await;
        self.reset_guestd_state(session_id);
        self.lock_resources(session_id).await
    }

    /// Đảm bảo VM đang chạy trước lần exec: staged workspace vào `work\`
    /// lần đầu, rồi `ensure_vm` (gắn lại nếu sống, boot nếu chưa). Khi chưa
    /// có bản ghi, dùng đặc tả ở `fallback_spec` (kèm cổng gateway đã cấp).
    pub(super) async fn ensure_running(
        self: &Arc<Self>,
        session_id: &str,
        workspace_root: &Path,
        fallback_spec: &VmSpec,
    ) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let fallback = fallback_spec.clone();
        let (was_running, mut spec) =
            tokio::task::spawn_blocking(move || -> Result<(bool, VmSpec), String> {
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let record = manager.record(&sid).map_err(|e| e.to_string())?;
                let status = manager.status(&sid).map_err(|e| e.to_string())?;
                let spec = record.map(|record| record.spec).unwrap_or(fallback);
                if status.state == VmState::Running {
                    return Ok((true, spec));
                }
                let work = paths.work_dir();
                let staged = work.join(".git").exists() || work.join(".windagent-synced").exists();
                if !staged {
                    // Thư mục phiên phải được tạo RIÊNG TƯ trước khi chép staged:
                    // nvx từ chối VmDir kế thừa ACE từ cha (đo thật qua E2E).
                    paths.create_dirs().map_err(|e| e.to_string())?;
                    mirror_tree(&ws_root, &work, true)?;
                    // Cơ sở manifest cho hợp nhất ba chiều + diff không-dùng-git (C1/H1).
                    manager
                        .stage_manifest(&sid, &ws_root)
                        .map_err(|e| e.to_string())?;
                }
                Ok((false, spec))
            })
            .await
            .map_err(|e| format!("tác vụ máy ảo bị hủy: {e}"))??;
        // Cổng guestd phải vào đặc tả TRƯỚC khi boot (firewall preset Default
        // chỉ mở đúng cổng đó); VM đang chạy thì bind lại đúng cổng đã lưu.
        let guestd_bound = self
            .prepare_guestd_binding(session_id, &mut spec, was_running)
            .await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let spec_for_boot = spec.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
            let shares = vec![ShareSpec::new(paths.work_dir(), GUEST_WORK_TARGET)];
            manager
                .ensure_vm(&sid, &spec_for_boot, &shares)
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| format!("tác vụ máy ảo bị hủy: {e}"))??;
        if !was_running {
            self.reset_gui_session(session_id);
        }
        // Chạy phiên GUI trong nền sau khi VM boot/gắn lại xong: không làm
        // chậm lệnh đầu tiên của agent.
        self.ensure_gui_session(session_id).await;
        if guestd_bound && spec.network == VmNetworkPreset::Default {
            self.ensure_guestd_service(session_id, &spec).await;
        }
        Ok(())
    }

    /// Xóa máy ảo của một phiên bị xóa hẳn: thu hồi tài nguyên theo phiên
    /// (`cleanup_session`: quota watcher, lease gateway, notices và khóa
    /// exec), rồi — khi còn bản ghi máy ảo — kill tiến trình OpenVMM và gỡ
    /// toàn bộ thư mục máy ảo của phiên qua `VmManager::delete(.., true)`.
    /// Lỗi chỉ ghi log để xóa phiên không thất bại vì dọn VM.
    pub async fn delete_session_vm(&self, session_id: &str) {
        self.note_intentional_stop(session_id);
        self.cleanup_session(session_id).await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result = tokio::task::spawn_blocking(move || -> Result<bool, windagent_vm::VmError> {
            if manager.record(&sid)?.is_some() {
                manager.delete(&sid, true)?;
                Ok(true)
            } else {
                Ok(false)
            }
        })
        .await;
        match result {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                eprintln!("windagent-runtime-host: xóa máy ảo của phiên {session_id} lỗi: {e}");
            }
            Err(e) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ xóa máy ảo của phiên {session_id} bị hủy: {e}"
                );
            }
        }
    }

    /// Dọn tài nguyên theo phiên khi xóa phiên/VM: hủy quota watcher, thu
    /// hồi token gateway.
    pub async fn cleanup_session(&self, session_id: &str) {
        self.display.unregister_session(session_id).await;
        self.reset_gui_session(session_id);
        self.close_all_terminals(session_id).await;
        self.guestd.unregister_session(session_id).await;
        self.reset_guestd_state(session_id);
        remove_guestd_token(&self.manager, session_id);
        if let Some(token) = self.quota_tasks.lock().await.remove(session_id) {
            token.cancel();
        }
        self.stop_autoscale(session_id).await;
        let lock = self.resource_lock(session_id).await;
        let guard = lock.lock().await;
        self.notices.lock().await.remove(session_id);
        // P4: gỡ cả mục khóa exec để map không rò rỉ theo thời gian.
        self.exec_locks.lock().await.remove(session_id);
        self.sync_logs.clear(session_id);
        self.sync_states.lock().await.remove(session_id);
        if let Some(lease) = self.leases.lock().await.remove(session_id) {
            lease.release().await;
        }
        drop(guard);
        drop(lock);
        self.resource_locks.lock().await.remove(session_id);
    }

    /// Trạng thái máy ảo của các phiên ứng viên, giữ nguyên thứ tự (khung
    /// "Máy ảo" của thanh hoạt động). Một phiên được coi là chạy trong máy ảo
    /// khi backend VM đang gắn trong bộ nhớ (`attached`, kể cả máy ảo chưa
    /// boot) hoặc đã có bản ghi `vm.json` trên đĩa; phiên khác bị bỏ qua.
    /// Không boot gì; lỗi đọc trạng thái thành mục `Error` có thông điệp.
    pub async fn list_sessions(&self, candidates: Vec<(String, bool)>) -> Vec<VmStatus> {
        let manager = Arc::clone(&self.manager);
        let statuses = tokio::task::spawn_blocking(move || {
            candidates
                .into_iter()
                .filter_map(|(sid, attached)| {
                    let has_record = manager.record(&sid).ok().flatten().is_some();
                    if !attached && !has_record {
                        return None;
                    }
                    Some(manager.status(&sid).unwrap_or_else(|e| VmStatus {
                        session_id: sid.clone(),
                        state: VmState::Error,
                        pid: None,
                        cpu_percent: None,
                        ram_bytes: None,
                        scratch_used_bytes: None,
                        work_used_bytes: None,
                        preset: VmNetworkPreset::Default,
                        root: false,
                        message: Some(e.to_string()),
                    }))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let notices = self.notices.lock().await;
        statuses
            .into_iter()
            .map(|mut st| {
                if let Some(notice) = notices.get(&st.session_id) {
                    st.message = Some(match st.message.take() {
                        Some(existing) => format!("{notice} ({existing})"),
                        None => notice.clone(),
                    });
                }
                st
            })
            .collect()
    }

    /// Thông báo nghiệp vụ hiện tại của phiên (quota kill…), nếu có.
    pub async fn notice(&self, session_id: &str) -> Option<String> {
        self.notices.lock().await.get(session_id).cloned()
    }
}
