//! Máy ảo dùng chung nhiều agent (ADR-G7-004).

use std::sync::Arc;
use std::time::Duration;

use windagent_types::{ErrorCode, Failure, SafeU64};
use windagent_vm::{AgentVmSpec, VmState};
use windagent_vm_api::{
    AgentVmSessionUsage, AgentVmSetResourcesParams, AgentVmStatusResult, AgentVmTemplateResult,
    AgentVmTemplateState, CleanupCandidate, CleanupReport, GuestFolder, MachineSample,
    SharedMachineSize, shared_machine_name,
};

use crate::service::{VmService, protocol_state};
use crate::shared::{
    AGENT_VM_CLEANUP_DEFAULT_SECS, AgentTemplateInfo, AgentTemplateState, AgentVmStatus,
    plan_session_cleanup,
};

fn rpc_error(message: String) -> Failure {
    let code = if message.contains("không hợp lệ")
        || message.starts_with("Không đủ")
        || message.contains("chỉ nới được")
        || message.contains("không thu nhỏ")
    {
        ErrorCode::InvalidParams
    } else {
        ErrorCode::Internal
    };
    Failure::new(code, message)
}

fn map_template_state(state: &AgentTemplateState) -> AgentVmTemplateState {
    match state {
        AgentTemplateState::Missing => AgentVmTemplateState::Missing,
        AgentTemplateState::Building { .. } => AgentVmTemplateState::Building,
        AgentTemplateState::Ready => AgentVmTemplateState::Ready,
        AgentTemplateState::Failed { .. } => AgentVmTemplateState::Failed,
    }
}

fn status_result(status: AgentVmStatus) -> AgentVmStatusResult {
    let template_state = map_template_state(&status.template.state);
    let template_ready = status.template.state == AgentTemplateState::Ready;
    let sessions = status
        .sessions
        .into_iter()
        .map(|session| AgentVmSessionUsage {
            session_id: session.session_id,
            used_bytes: SafeU64::saturating(session.used_bytes),
        })
        .collect();
    AgentVmStatusResult {
        name: status.name,
        state: protocol_state(status.state),
        pid: status.pid.map(|pid| SafeU64::saturating(u64::from(pid))),
        processors: SafeU64::saturating(u64::from(status.processors)),
        online_processors: status
            .online_processors
            .map(|value| SafeU64::saturating(u64::from(value))),
        memory_mib: SafeU64::saturating(status.memory_mib),
        disk_gib: SafeU64::saturating(status.disk_gib),
        boot_id: status.boot_id,
        uptime_s: status.uptime_s.map(SafeU64::saturating),
        template_state,
        template_ready,
        template_missing: !template_ready,
        template_version: status.template.version,
        disk_total_bytes: status
            .disk
            .as_ref()
            .map(|disk| SafeU64::saturating(disk.total_bytes)),
        disk_free_bytes: status
            .disk
            .as_ref()
            .map(|disk| SafeU64::saturating(disk.free_bytes)),
        mem_total_mib: status.mem_total_mib.map(SafeU64::saturating),
        mem_available_mib: status.mem_available_mib.map(SafeU64::saturating),
        sessions,
        message: status.message,
    }
}

fn template_result(info: AgentTemplateInfo) -> AgentVmTemplateResult {
    AgentVmTemplateResult {
        state: map_template_state(&info.state),
        version: info.version,
        path: info.path,
        size_bytes: info.size_bytes.map(SafeU64::saturating),
        message: info.message,
    }
}

pub async fn status(state: &Arc<VmService>, name: &str) -> Result<AgentVmStatusResult, Failure> {
    let status = state.agent_vm().status(name).await.map_err(rpc_error)?;
    Ok(status_result(status))
}

pub async fn start(
    state: &Arc<VmService>,
    name: &str,
    size: SharedMachineSize,
) -> Result<AgentVmStatusResult, Failure> {
    let usual = state.agent_vm().configured_spec();
    let spec = AgentVmSpec {
        processors: size.processors.unwrap_or(usual.processors),
        memory_mib: size.memory_mib.unwrap_or(usual.memory_mib),
        disk_gib: size.disk_gib.unwrap_or(usual.disk_gib),
    };
    let status = state
        .agent_vm()
        .ensure_running_with_spec(name, spec)
        .await
        .map_err(rpc_error)?;
    state.start_agent_vm_autoscale(name).await;
    Ok(status_result(status))
}

pub async fn stop(
    state: &Arc<VmService>,
    name: &str,
    force: bool,
) -> Result<AgentVmStatusResult, Failure> {
    state.stop_agent_vm_autoscale(name).await;
    let status = state
        .agent_vm()
        .stop(name, force)
        .await
        .map_err(rpc_error)?;
    Ok(status_result(status))
}

pub async fn set_resources(
    state: &Arc<VmService>,
    params: AgentVmSetResourcesParams,
) -> Result<AgentVmStatusResult, Failure> {
    let name = shared_machine_name(params.name.as_deref());
    let processors = match params.processors {
        Some(value) => match u32::try_from(value.get()) {
            Ok(processors) => Some(processors),
            Err(_) => return Err(Failure::from(ErrorCode::InvalidParams)),
        },
        None => None,
    };
    let status = state
        .agent_vm()
        .set_resources(&name, processors, params.memory_mib.map(SafeU64::get))
        .await
        .map_err(rpc_error)?;
    Ok(status_result(status))
}

pub async fn resize_disk(
    state: &Arc<VmService>,
    name: &str,
    disk_gib: u64,
) -> Result<AgentVmStatusResult, Failure> {
    let status = state
        .agent_vm()
        .resize_disk(name, disk_gib)
        .await
        .map_err(rpc_error)?;
    Ok(status_result(status))
}

pub async fn build_template(state: &VmService) -> AgentVmTemplateResult {
    template_result(state.agent_vm().build_template().await)
}

pub async fn cleanup(
    state: &VmService,
    name: &str,
    older_than_s: Option<u64>,
) -> Result<u64, Failure> {
    let age = Duration::from_secs(older_than_s.unwrap_or(AGENT_VM_CLEANUP_DEFAULT_SECS));
    let removed = state.agent_vm().cleanup_finished(name, age).await;
    removed.map_err(rpc_error)
}

/// Folders in a running machine; `None` when it does not run.
pub async fn folders(state: &VmService, vm: &str) -> Result<Option<Vec<GuestFolder>>, String> {
    let agent_vm = state.agent_vm();
    if agent_vm.status(vm).await?.state != VmState::Running {
        return Ok(None);
    }
    let disk = agent_vm.disk_usage(vm).await?;
    if disk.sessions.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let times = agent_vm.session_mtimes(vm).await.unwrap_or_default();
    let folder = |session: crate::shared::AgentVmSessionUsage| GuestFolder {
        modified_ms: times.get(&session.session_id).copied(),
        session_id: session.session_id.into(),
        used_bytes: session.used_bytes,
    };
    Ok(Some(disk.sessions.into_iter().map(folder).collect()))
}

/// Removes the folders whose time has come (Q-G7-18).
pub async fn cleanup_folders(
    state: &VmService,
    vm: &str,
    candidates: &[CleanupCandidate],
    now_ms: i64,
) -> Result<CleanupReport, String> {
    let agent_vm = state.agent_vm();
    let disk = agent_vm.disk_usage(vm).await?;
    let plan = plan_session_cleanup(candidates, disk.total_bytes, disk.free_bytes, now_ms);
    let removed = agent_vm
        .cleanup_finished_sessions(vm, &plan.to_remove)
        .await?;
    Ok(CleanupReport {
        removed,
        early_low_disk: plan.early_low_disk,
        sessions: plan.to_remove,
    })
}

/// `None` while the machine does not run.
pub async fn sample(state: &VmService, vm: &str) -> Result<Option<MachineSample>, String> {
    const MIB: u64 = 1 << 20;
    let status = state.agent_vm().status(vm).await?;
    if status.state != VmState::Running {
        return Ok(None);
    }
    let process = super::own::process_sample(status.pid);
    let used_mib = status
        .mem_total_mib
        .zip(status.mem_available_mib)
        .map(|(total, available)| total.saturating_sub(available));
    Ok(Some(MachineSample {
        cpu_time: process.map(|(cpu_time, _)| cpu_time),
        processors: status.processors.max(1),
        memory_used_bytes: used_mib
            .map(|mib| mib.saturating_mul(MIB))
            .or(process.map(|(_, memory)| memory)),
        memory_total_bytes: status.memory_mib.max(1) * MIB,
        disk_used_bytes: status
            .disk
            .as_ref()
            .map(|disk| disk.total_bytes.saturating_sub(disk.free_bytes)),
        disk_total_bytes: status.disk.as_ref().map(|disk| disk.total_bytes),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_vm_api::VmState as ProtocolVmState;

    #[test]
    fn status_result_giu_template_va_phien() {
        let status = AgentVmStatus {
            name: "default".to_string(),
            state: VmState::Running,
            pid: Some(42),
            processors: 2,
            online_processors: Some(2),
            cpu_percent: None,
            memory_mib: 4096,
            disk_gib: 32,
            boot_id: Some("boot-1".to_string()),
            uptime_s: Some(12),
            template: AgentTemplateInfo {
                state: AgentTemplateState::Missing,
                version: None,
                path: None,
                size_bytes: None,
                message: None,
            },
            disk: Some(crate::shared::AgentVmDiskUsage {
                total_bytes: 1000,
                free_bytes: 800,
                sessions: vec![crate::shared::AgentVmSessionUsage {
                    session_id: "s1".to_string(),
                    used_bytes: 200,
                }],
            }),
            mem_total_mib: Some(4096),
            mem_available_mib: Some(2048),
            sessions: vec![crate::shared::AgentVmSessionUsage {
                session_id: "s1".to_string(),
                used_bytes: 200,
            }],
            message: None,
        };
        let result = status_result(status);
        assert_eq!(result.state, ProtocolVmState::Running);
        assert_eq!(result.template_state, AgentVmTemplateState::Missing);
        assert!(result.template_missing);
        assert!(!result.template_ready);
        assert_eq!(result.disk_total_bytes.map(SafeU64::get), Some(1000));
        assert_eq!(result.sessions.len(), 1);
        assert_eq!(result.sessions[0].session_id, "s1");
        let value = serde_json::to_value(result).expect("value");
        assert_eq!(value["name"], "default");
        assert_eq!(value["template_state"], "missing");
    }
}
