//! RPC `agent_vm/*`: máy ảo dùng chung nhiều agent (ADR-G7-004).

use std::sync::Arc;

use windagent_types::{ErrorCode, Failure, SafeU64};
use windagent_vm_api::{
    AgentVmBuildTemplateParams, AgentVmCleanupParams, AgentVmCleanupResult,
    AgentVmResizeDiskParams, AgentVmSetResourcesParams, AgentVmStartParams, AgentVmStatusParams,
    AgentVmStatusResult, AgentVmStopParams, AgentVmTemplateResult, SharedMachineSize,
    shared_machine_name,
};

use crate::vm::Machines;

pub async fn status(
    state: &Arc<Machines>,
    params: AgentVmStatusParams,
) -> Result<AgentVmStatusResult, Failure> {
    let name = shared_machine_name(params.name.as_deref());
    state.vm.shared.status(name).await
}

pub async fn start(
    state: &Arc<Machines>,
    params: AgentVmStartParams,
) -> Result<AgentVmStatusResult, Failure> {
    let name = shared_machine_name(params.name.as_deref());
    let processors = match params.processors {
        Some(count) => Some(u32::try_from(count.get()).map_err(|_| ErrorCode::InvalidParams)?),
        None => None,
    };
    let defaults = state.settings_snapshot().agent_vm.unwrap_or_default();
    let size = SharedMachineSize {
        processors: processors.or_else(|| u32::try_from(defaults.processors.get()).ok()),
        memory_mib: Some(params.memory_mib.unwrap_or(defaults.memory_mib).get()),
        disk_gib: Some(params.disk_gib.unwrap_or(defaults.disk_gib).get()),
    };
    state.vm.shared.start(name, size).await
}

pub async fn stop(
    state: &Arc<Machines>,
    params: AgentVmStopParams,
) -> Result<AgentVmStatusResult, Failure> {
    let name = shared_machine_name(params.name.as_deref());
    state.vm.shared.stop(name, params.force).await
}

pub async fn set_resources(
    state: &Arc<Machines>,
    params: AgentVmSetResourcesParams,
) -> Result<AgentVmStatusResult, Failure> {
    state.vm.shared.resize(params).await
}

pub async fn resize_disk(
    state: &Arc<Machines>,
    params: AgentVmResizeDiskParams,
) -> Result<AgentVmStatusResult, Failure> {
    let name = shared_machine_name(params.name.as_deref());
    let disk_gib = params.disk_gib.get();
    state.vm.shared.resize_disk(name, disk_gib).await
}

pub async fn build_template(
    state: &Arc<Machines>,
    _params: AgentVmBuildTemplateParams,
) -> Result<AgentVmTemplateResult, Failure> {
    state.vm.shared.build_template().await
}

pub async fn template_status(state: &Arc<Machines>) -> Result<AgentVmTemplateResult, Failure> {
    state.vm.shared.template_status().await
}

pub async fn cleanup(
    state: &Arc<Machines>,
    params: AgentVmCleanupParams,
) -> Result<AgentVmCleanupResult, Failure> {
    let name = shared_machine_name(params.name.as_deref());
    let older_than_s = params.older_than_s.map(SafeU64::get);
    let removed = state.vm.shared.cleanup(name, older_than_s).await?;
    Ok(AgentVmCleanupResult {
        removed: SafeU64::saturating(removed),
    })
}
