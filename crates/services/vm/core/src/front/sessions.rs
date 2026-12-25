//! Một phiên trong máy ảo dùng chung: trạng thái, tài nguyên và cách dừng nó.

use windagent_types::{ErrorCode, Failure, SafeU64, SessionId};
use windagent_vm_api::{VmResourcesResult, VmResourcesSetParams, VmState, VmStatusResult};

use crate::service::{VmService, protocol_state};

pub async fn status(
    state: &VmService,
    vm_name: &str,
    session_id: &SessionId,
    gui_enabled: bool,
) -> Result<VmStatusResult, Failure> {
    let agent_vm = state.agent_vm();
    let status = agent_vm
        .status(vm_name)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    let work_used = status
        .sessions
        .iter()
        .find(|entry| entry.session_id == session_id.as_str())
        .map(|entry| SafeU64::saturating(entry.used_bytes));
    let running = status.state == windagent_vm::VmState::Running;
    let gui_session = if running {
        agent_vm.gui_session_state(session_id.as_str())
    } else {
        crate::gui::GuiSessionState::Off
    };
    let inputs = crate::features::FeatureInputs {
        state: status.state,
        root: true,
        processors: status.processors,
        memory_mib: status.memory_mib,
        memory_capacity_mib: Some(windagent_vm::memory::agent_memory_capacity_mib(
            status.memory_mib,
        )),
        gui: gui_enabled,
        gui_template_ready: agent_vm.gui_template_ready_known(vm_name)
            || matches!(
                gui_session,
                crate::gui::GuiSessionState::Starting | crate::gui::GuiSessionState::Ready
            ),
        gui_session,
        display_connected: agent_vm
            .display()
            .status(session_id.as_str())
            .guest_connected,
        guestd: Some(agent_vm.guestd_connected(vm_name)),
        guestd_limitation: None,
        network: windagent_vm::VmNetworkPreset::Default,
    };
    let features = crate::features::vm_features(&inputs);
    Ok(VmStatusResult {
        session_id: session_id.clone(),
        state: protocol_state(status.state),
        pid: status.pid.map(|p| SafeU64::saturating(u64::from(p))),
        cpu_percent_x100: status
            .cpu_percent
            .map(|cpu| SafeU64::saturating((cpu.max(0.0) * 100.0) as u64)),
        ram_bytes: status
            .mem_total_mib
            .map(|mib| SafeU64::saturating(mib.saturating_mul(1024 * 1024))),
        scratch_used_bytes: status
            .disk
            .as_ref()
            .map(|disk| SafeU64::saturating(disk.total_bytes.saturating_sub(disk.free_bytes))),
        work_used_bytes: work_used,
        preset: windagent_vm_api::VmNetworkPreset::Default,
        root: true,
        message: status.message,
        conflicts: Vec::new(),
        features,
    })
}

pub async fn kill(
    state: &VmService,
    vm_name: &str,
    session_id: &SessionId,
) -> Result<VmState, String> {
    // Máy ảo dùng chung không dừng theo một phiên: chỉ kill tiến trình phiên đó.
    state.note_intentional_stop(session_id.as_str());
    let agent_vm = state.agent_vm();
    agent_vm.kill_session(vm_name, session_id.as_str()).await?;
    state.close_all_terminals(session_id.as_str()).await;
    Ok(protocol_state(
        agent_vm
            .status(vm_name)
            .await
            .map_err(|error| error.to_string())?
            .state,
    ))
}

/// Tài nguyên máy ảo dùng chung cho `vm/resources` (G7 P9b): vCPU online/
/// possible, RAM, đĩa của AgentVm và mức dùng cgroup của phiên.
pub async fn resources(
    state: &VmService,
    vm_name: &str,
    session_id: &SessionId,
) -> Result<VmResourcesResult, Failure> {
    let agent_vm = state.agent_vm();
    let status = agent_vm
        .status(vm_name)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    let running = status.state == windagent_vm::VmState::Running;
    let mem_min_mib = status.memory_mib;
    let (current_mib, capacity_mib) = match agent_vm.memory_state_mib(vm_name).await {
        Ok(Some((current, capacity, _boot))) => (current, capacity),
        _ => (mem_min_mib, mem_min_mib),
    };
    let mem_capacity_mib = capacity_mib.max(mem_min_mib);
    let mem_target_mib = current_mib.clamp(mem_min_mib, mem_capacity_mib);
    let (autoscale_cpu, autoscale_memory) = agent_vm.autoscale_flags();
    let session_usage = if running {
        agent_vm
            .session_usage(vm_name, session_id.as_str())
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    Ok(VmResourcesResult {
        session_id: session_id.clone(),
        running,
        online_vcpu: status
            .online_processors
            .map(|value| SafeU64::saturating(u64::from(value))),
        max_vcpu: SafeU64::saturating(u64::from(status.processors)),
        mem_total_mib: status.mem_total_mib.map(SafeU64::saturating),
        mem_available_mib: status.mem_available_mib.map(SafeU64::saturating),
        mem_target_mib: SafeU64::saturating(mem_target_mib),
        mem_min_mib: SafeU64::saturating(mem_min_mib),
        mem_capacity_mib: SafeU64::saturating(mem_capacity_mib),
        autoscale_cpu,
        autoscale_memory,
        disk_total_bytes: status
            .disk
            .as_ref()
            .map(|disk| SafeU64::saturating(disk.total_bytes)),
        disk_free_bytes: status
            .disk
            .as_ref()
            .map(|disk| SafeU64::saturating(disk.free_bytes)),
        session_usage,
    })
}

fn shared_resource_rpc_error(message: String) -> Failure {
    let code = if message.contains("MEMORY_HOTREMOVE")
        || message.contains("không hợp lệ")
        || message.contains("ngoài khoảng")
        || message.contains("chưa chạy")
    {
        ErrorCode::InvalidParams
    } else {
        ErrorCode::Internal
    };
    Failure::new(code, message)
}

pub async fn set_resources(
    state: &VmService,
    vm_name: &str,
    params: &VmResourcesSetParams,
) -> Result<(), Failure> {
    let agent_vm = state.agent_vm();
    if let Some(vcpu) = params.vcpu {
        let status = agent_vm
            .status(vm_name)
            .await
            .map_err(|_| Failure::from(ErrorCode::Internal))?;
        let max = u64::from(status.processors.max(1));
        let value = vcpu.get();
        if value == 0 || value > max {
            return Err(Failure::from(ErrorCode::InvalidParams));
        }
        let online = u32::try_from(value).map_err(|_| Failure::from(ErrorCode::InvalidParams))?;
        agent_vm
            .apply_online_processors(vm_name, online)
            .await
            .map_err(shared_resource_rpc_error)?;
    }
    if let Some(memory_mib) = params.memory_mib {
        agent_vm
            .apply_memory_mib(vm_name, memory_mib.get())
            .await
            .map_err(shared_resource_rpc_error)?;
    }
    if params.session_cpu_limit_percent.is_some() || params.session_memory_limit_mib.is_some() {
        agent_vm
            .set_session_limits(
                vm_name,
                params.session_id.as_str(),
                params.session_cpu_limit_percent.map(|value| value.get()),
                params.session_memory_limit_mib.map(|value| value.get()),
            )
            .await
            .map_err(|message| Failure::new(ErrorCode::Internal, message))?;
    }
    Ok(())
}
