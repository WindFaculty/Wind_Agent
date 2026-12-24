use super::*;

pub(super) async fn autoscale_loop(
    service: Arc<VmService>,
    manager: Arc<VmManager>,
    session_id: String,
    token: CancellationToken,
) {
    let mut policy = AutoscaleState::default();
    let mut memory_policy = MemoryAutoscaleState::default();
    let mut last_error: Option<String> = None;
    let mut last_memory_error: Option<String> = None;
    loop {
        tokio::select! {
            () = token.cancelled() => break,
            () = tokio::time::sleep(AUTOSCALE_SAMPLE_INTERVAL) => {}
        }
        // Giữ resource lock trọn vòng mẫu + áp dụng để thao tác tay/stop
        // không xen ngang giữa query và cắm/nạp RAM; kiểm hủy lại sau khi
        // lấy khóa (stop_autoscale_and_lock đã hủy token rồi chờ khóa này).
        let resource_lock = service.resource_lock(&session_id).await;
        let _resource_guard = resource_lock.lock().await;
        if token.is_cancelled() {
            break;
        }
        let mgr = Arc::clone(&manager);
        let sid = session_id.clone();
        let sampled = tokio::task::spawn_blocking(move || {
            let status = mgr.status(&sid).map_err(|e| e.to_string())?;
            let spec = mgr.record(&sid).ok().flatten().map(|record| record.spec);
            let memory = if spec.as_ref().is_some_and(|spec| spec.autoscale_memory) {
                mgr.query_memory(&sid, Duration::from_secs(5)).ok()
            } else {
                None
            };
            Ok::<_, String>((status, spec, memory))
        })
        .await;
        let (status, spec, memory) = match sampled {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                let message = format!("đọc trạng thái VM {session_id} lỗi: {error}");
                if last_error.as_deref() != Some(message.as_str()) {
                    eprintln!("windagent-runtime-host: {message}");
                    last_error = Some(message);
                }
                continue;
            }
            Err(error) => {
                let message = format!("tác vụ tự co giãn VM {session_id} bị hủy: {error}");
                if last_error.as_deref() != Some(message.as_str()) {
                    eprintln!("windagent-runtime-host: {message}");
                    last_error = Some(message);
                }
                continue;
            }
        };
        last_error = None;
        if status.state != VmState::Running {
            break;
        }
        let Some(spec) = spec else {
            break;
        };
        autoscale_cpu_step(&service, &session_id, &status, &spec, &mut policy).await;
        if !spec.autoscale_memory {
            memory_policy = MemoryAutoscaleState::default();
            continue;
        }
        autoscale_memory_step_for(
            &service,
            &manager,
            &session_id,
            memory,
            &mut memory_policy,
            &mut last_memory_error,
        )
        .await;
    }
}

async fn autoscale_cpu_step(
    service: &VmService,
    session_id: &str,
    status: &windagent_vm::VmStatus,
    spec: &VmSpec,
    policy: &mut AutoscaleState,
) {
    if spec.autoscale_cpu {
        let possible = spec.processors.max(1);
        let online = spec
            .online_processors
            .unwrap_or(possible)
            .clamp(1, possible);
        if let Some(cpu_percent) = status.cpu_percent {
            let utilization = (cpu_percent / f64::from(online)).max(0.0);
            let (next_state, decision) =
                autoscale_step(policy, utilization, online, possible, Instant::now());
            *policy = next_state;
            if let Some(next_online) = decision {
                match service
                    .apply_resource_routed(
                        session_id,
                        Some(next_online),
                        None,
                        VM_RESOURCES_LOCK_WAIT,
                    )
                    .await
                {
                    Ok(state) => eprintln!(
                        "windagent-runtime-host: VM {session_id} tự co giãn vCPU {online} -> {} (mức dùng {utilization:.0}%)",
                        state.online_cpus
                    ),
                    Err(error) => eprintln!(
                        "windagent-runtime-host: VM {session_id} đổi vCPU tự động sang {next_online} lỗi ({:?}): {}",
                        error.code, error.message
                    ),
                }
            }
        } else {
            *policy = AutoscaleState::default();
        }
    } else {
        *policy = AutoscaleState::default();
    }
}

async fn autoscale_memory_step_for(
    service: &VmService,
    manager: &Arc<VmManager>,
    session_id: &str,
    memory: Option<MemoryState>,
    memory_policy: &mut MemoryAutoscaleState,
    last_memory_error: &mut Option<String>,
) {
    let Some(memory_state) = memory else {
        *memory_policy = MemoryAutoscaleState::default();
        return;
    };
    let live = match service
        .apply_resource_routed(session_id, None, None, VM_RESOURCES_LOCK_WAIT)
        .await
    {
        Ok(live) => {
            *last_memory_error = None;
            live
        }
        Err(error) => {
            let message = format!(
                "VM {session_id} không đọc được RAM guest cho tự co giãn ({:?}): {}",
                error.code, error.message
            );
            if last_memory_error.as_deref() != Some(message.as_str()) {
                eprintln!("windagent-runtime-host: {message}");
                *last_memory_error = Some(message);
            }
            *memory_policy = MemoryAutoscaleState::default();
            return;
        }
    };
    if live.mem_total_kib == 0 {
        *memory_policy = MemoryAutoscaleState::default();
        return;
    }
    let percent = 100.0 * live.mem_available_kib as f64 / live.mem_total_kib as f64;
    let current_mib = memory_state
        .active_bytes
        .saturating_add(memory_state.plugged_bytes)
        >> 20;
    let capacity_mib = memory_state.capacity_bytes >> 20;
    let (next_state, decision) = memory_autoscale_step(
        memory_policy,
        percent,
        current_mib,
        capacity_mib,
        Instant::now(),
    );
    *memory_policy = next_state;
    if let Some(next_mib) = decision {
        // Kiểm soát nạp: chỉ tăng khi host còn đủ RAM sau khi cấp thêm;
        // thiếu thì bỏ lượt tăng (không lỗi).
        let extra_mib = next_mib.saturating_sub(current_mib);
        let admission = {
            let mgr = Arc::clone(manager);
            let sid = session_id.to_string();
            tokio::task::spawn_blocking(move || {
                let running = mgr.running_usages(Some(&sid));
                admission_decision(
                    host_memory(),
                    &running,
                    VmRequest {
                        memory_mib: extra_mib,
                        vcpus: 0,
                    },
                    AdmissionPolicy::from_env(),
                )
            })
            .await
        };
        match admission {
            Ok(Ok(())) => match service.set_memory_under_lock(session_id, next_mib).await {
                Ok(()) => eprintln!(
                    "windagent-runtime-host: VM {session_id} tự tăng RAM {current_mib} -> {next_mib} MiB (còn trống {percent:.0}%)"
                ),
                Err(error) => eprintln!(
                    "windagent-runtime-host: VM {session_id} tăng RAM tự động sang {next_mib} MiB lỗi ({:?}): {}",
                    error.code, error.message
                ),
            },
            Ok(Err(refusal)) => eprintln!(
                "windagent-runtime-host: VM {session_id} bỏ lượt tự tăng RAM {current_mib} -> {next_mib} MiB: {}",
                refusal.message
            ),
            Err(error) => eprintln!(
                "windagent-runtime-host: VM {session_id} kiểm soát nạp RAM tự động bị hủy: {error}"
            ),
        }
    }
}

/// Cầu nối vòng tự co giãn AgentVm tới `VmService` qua Weak (không giữ
/// service sống mãi khi host đóng).
pub(super) struct WeakAgentVmAutoscaleOps {
    service: std::sync::Weak<VmService>,
    vm_name: String,
}

impl AgentVmAutoscaleOps for WeakAgentVmAutoscaleOps {
    fn snapshot(&self) -> BoxFuture<'_, Result<AgentVmAutoscaleSnapshot, String>> {
        Box::pin(async move {
            let Some(service) = self.service.upgrade() else {
                return Ok(AgentVmAutoscaleSnapshot::default());
            };
            service.agent_vm.autoscale_snapshot(&self.vm_name).await
        })
    }

    fn set_online_cpus(&self, online: u32) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let Some(service) = self.service.upgrade() else {
                return Err("VmService đã đóng".to_string());
            };
            service
                .agent_vm
                .apply_online_processors(&self.vm_name, online)
                .await
        })
    }

    fn set_memory_mib(&self, total_mib: u64) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let Some(service) = self.service.upgrade() else {
                return Err("VmService đã đóng".to_string());
            };
            service
                .agent_vm
                .apply_memory_mib(&self.vm_name, total_mib)
                .await
        })
    }
}

impl VmService {
    /// Bật vòng tự co giãn vCPU cho phiên nếu VM đang chạy và chưa có vòng nào.
    pub async fn start_autoscale_watch(self: &Arc<Self>, session_id: &str) {
        {
            let tasks = self.autoscale_tasks.lock().await;
            if let Some((_, token)) = tasks.get(session_id)
                && !token.is_cancelled()
            {
                return;
            }
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let running = tokio::task::spawn_blocking(move || {
            manager
                .status(&sid)
                .map(|status| status.state == VmState::Running)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if !running {
            return;
        }
        let id = self.next_autoscale_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = CancellationToken::new();
        {
            let mut tasks = self.autoscale_tasks.lock().await;
            if let Some((_, existing)) = tasks.get(session_id)
                && !existing.is_cancelled()
            {
                return;
            }
            if let Some((_, old)) = tasks.insert(session_id.to_string(), (id, token.clone())) {
                old.cancel();
            }
        }
        let service = Arc::clone(self);
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            autoscale_loop(Arc::clone(&service), manager, sid.clone(), token).await;
            let mut tasks = service.autoscale_tasks.lock().await;
            if let Some((stored_id, _)) = tasks.get(&sid)
                && *stored_id == id
            {
                tasks.remove(&sid);
            }
        });
    }

    /// Dừng vòng tự co giãn vCPU của phiên (khi VM dừng/xóa).
    pub async fn stop_autoscale(&self, session_id: &str) {
        if let Some((_, token)) = self.autoscale_tasks.lock().await.get(session_id) {
            token.cancel();
        }
    }

    /// Bật vòng tự co giãn tài nguyên cho AgentVm dùng chung nếu máy ảo đang
    /// chạy và chưa có vòng nào (G7 P9b). Vòng đọc tổng tải máy ảo, cắm nóng
    /// vCPU online/RAM theo cấu hình `agent_vm.autoscale_*` mà không boot lại.
    pub async fn start_agent_vm_autoscale(self: &Arc<Self>, vm_name: &str) {
        let running = self
            .agent_vm
            .status(vm_name)
            .await
            .map(|status| status.state == VmState::Running)
            .unwrap_or(false);
        if !running {
            return;
        }
        {
            let tasks = self.agent_autoscale_tasks.lock().await;
            if let Some((_, token)) = tasks.get(vm_name)
                && !token.is_cancelled()
            {
                return;
            }
        }
        let id = self.next_autoscale_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = CancellationToken::new();
        {
            let mut tasks = self.agent_autoscale_tasks.lock().await;
            if let Some((_, existing)) = tasks.get(vm_name)
                && !existing.is_cancelled()
            {
                return;
            }
            if let Some((_, old)) = tasks.insert(vm_name.to_string(), (id, token.clone())) {
                old.cancel();
            }
        }
        let weak = Arc::downgrade(self);
        let vm = vm_name.to_string();
        tokio::spawn(async move {
            let ops: Arc<dyn AgentVmAutoscaleOps> = Arc::new(WeakAgentVmAutoscaleOps {
                service: weak.clone(),
                vm_name: vm.clone(),
            });
            agent_vm_autoscale_loop(ops, token).await;
            if let Some(service) = weak.upgrade() {
                let mut tasks = service.agent_autoscale_tasks.lock().await;
                if let Some((stored_id, _)) = tasks.get(&vm)
                    && *stored_id == id
                {
                    tasks.remove(&vm);
                }
            }
        });
    }

    /// Dừng vòng tự co giãn tài nguyên của AgentVm (khi dừng máy ảo).
    pub async fn stop_agent_vm_autoscale(&self, vm_name: &str) {
        if let Some((_, token)) = self.agent_autoscale_tasks.lock().await.get(vm_name) {
            token.cancel();
        }
    }
}
