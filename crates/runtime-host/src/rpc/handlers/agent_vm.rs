//! P3 · RPC `agent_vm/*`: máy ảo dùng chung nhiều agent (ADR-G7-004).

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    AGENT_VM_BUILD_TEMPLATE, AGENT_VM_CLEANUP, AGENT_VM_RESIZE_DISK, AGENT_VM_SET_RESOURCES,
    AGENT_VM_START, AGENT_VM_STATUS, AGENT_VM_STOP, AgentVmBuildTemplateParams,
    AgentVmCleanupParams, AgentVmCleanupResult, AgentVmResizeDiskParams, AgentVmSessionUsage,
    AgentVmSetResourcesParams, AgentVmStartParams, AgentVmStatusParams, AgentVmStatusResult,
    AgentVmStopParams, AgentVmTemplateResult, AgentVmTemplateState, ErrorCode, RpcError, SafeU64,
};
use windagent_vm::AgentVmSpec;

use super::{HostContext, parse, safe, to_value};
use crate::rpc::Router;
use windagent_vm_service::service::protocol_state;
use windagent_vm_service::shared::{
    AGENT_VM_CLEANUP_DEFAULT_SECS, AgentTemplateInfo, AgentTemplateState, AgentVmService,
    AgentVmStatus,
};

pub(crate) fn register(router: &mut Router) {
    router.register_detailed(AGENT_VM_STATUS, "vm", |ctx, params| {
        Box::pin(status(ctx, params))
    });
    router.register_detailed(AGENT_VM_START, "vm", |ctx, params| {
        Box::pin(start(ctx, params))
    });
    router.register_detailed(AGENT_VM_STOP, "vm", |ctx, params| {
        Box::pin(stop(ctx, params))
    });
    router.register_detailed(AGENT_VM_SET_RESOURCES, "vm", |ctx, params| {
        Box::pin(set_resources(ctx, params))
    });
    router.register_detailed(AGENT_VM_RESIZE_DISK, "vm", |ctx, params| {
        Box::pin(resize_disk(ctx, params))
    });
    router.register_detailed(AGENT_VM_BUILD_TEMPLATE, "vm", |ctx, params| {
        Box::pin(build_template(ctx, params))
    });
    router.register_detailed(AGENT_VM_CLEANUP, "vm", |ctx, params| {
        Box::pin(cleanup(ctx, params))
    });
}

fn rpc_error(message: String) -> RpcError {
    let code = if message.contains("không hợp lệ")
        || message.starts_with("Không đủ")
        || message.contains("chỉ nới được")
        || message.contains("không thu nhỏ")
    {
        ErrorCode::InvalidParams
    } else {
        ErrorCode::Internal
    };
    RpcError {
        code: code.rpc_code(),
        message,
        data: code,
    }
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
            used_bytes: safe(session.used_bytes),
        })
        .collect();
    AgentVmStatusResult {
        name: status.name,
        state: protocol_state(status.state),
        pid: status.pid.map(|pid| safe(u64::from(pid))),
        processors: safe(u64::from(status.processors)),
        online_processors: status.online_processors.map(|value| safe(u64::from(value))),
        memory_mib: safe(status.memory_mib),
        disk_gib: safe(status.disk_gib),
        boot_id: status.boot_id,
        uptime_s: status.uptime_s.map(safe),
        template_state,
        template_ready,
        template_missing: !template_ready,
        template_version: status.template.version,
        disk_total_bytes: status.disk.as_ref().map(|disk| safe(disk.total_bytes)),
        disk_free_bytes: status.disk.as_ref().map(|disk| safe(disk.free_bytes)),
        mem_total_mib: status.mem_total_mib.map(safe),
        mem_available_mib: status.mem_available_mib.map(safe),
        sessions,
        message: status.message,
    }
}

fn template_result(info: AgentTemplateInfo) -> AgentVmTemplateResult {
    AgentVmTemplateResult {
        state: map_template_state(&info.state),
        version: info.version,
        path: info.path,
        size_bytes: info.size_bytes.map(safe),
        message: info.message,
    }
}

fn status_value(status: AgentVmStatus) -> Result<Value, ErrorCode> {
    to_value(status_result(status))
}

async fn status(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AgentVmStatusParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let name = AgentVmService::resolve_name(params.name.as_deref());
    let status = state.vm.agent_vm().status(&name).await.map_err(rpc_error)?;
    status_value(status).map_err(RpcError::from_code)
}

async fn start(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AgentVmStartParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let name = AgentVmService::resolve_name(params.name.as_deref());
    let defaults = state.settings_snapshot().agent_vm.unwrap_or_default();
    let spec = AgentVmSpec {
        processors: params
            .processors
            .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX))
            .unwrap_or_else(|| u32::try_from(defaults.processors.get()).unwrap_or(2)),
        memory_mib: params
            .memory_mib
            .map(|value| value.get())
            .unwrap_or_else(|| defaults.memory_mib.get()),
        disk_gib: params
            .disk_gib
            .map(|value| value.get())
            .unwrap_or_else(|| defaults.disk_gib.get()),
    };
    let status = state
        .vm
        .agent_vm()
        .ensure_running_with_spec(&name, spec)
        .await
        .map_err(rpc_error)?;
    state.vm.start_agent_vm_autoscale(&name).await;
    status_value(status).map_err(RpcError::from_code)
}

async fn stop(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AgentVmStopParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let name = AgentVmService::resolve_name(params.name.as_deref());
    state.vm.stop_agent_vm_autoscale(&name).await;
    let status = state
        .vm
        .agent_vm()
        .stop(&name, params.force)
        .await
        .map_err(rpc_error)?;
    status_value(status).map_err(RpcError::from_code)
}

async fn set_resources(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AgentVmSetResourcesParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let name = AgentVmService::resolve_name(params.name.as_deref());
    let processors = match params.processors {
        Some(value) => match u32::try_from(value.get()) {
            Ok(processors) => Some(processors),
            Err(_) => return Err(RpcError::from_code(ErrorCode::InvalidParams)),
        },
        None => None,
    };
    let status = state
        .vm
        .agent_vm()
        .set_resources(&name, processors, params.memory_mib.map(SafeU64::get))
        .await
        .map_err(rpc_error)?;
    status_value(status).map_err(RpcError::from_code)
}

async fn resize_disk(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AgentVmResizeDiskParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let name = AgentVmService::resolve_name(params.name.as_deref());
    let status = state
        .vm
        .agent_vm()
        .resize_disk(&name, params.disk_gib.get())
        .await
        .map_err(rpc_error)?;
    status_value(status).map_err(RpcError::from_code)
}

async fn build_template(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let _: AgentVmBuildTemplateParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let info = state.vm.agent_vm().build_template().await;
    to_value(template_result(info)).map_err(RpcError::from_code)
}

async fn cleanup(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: AgentVmCleanupParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let name = AgentVmService::resolve_name(params.name.as_deref());
    let seconds = params
        .older_than_s
        .map(SafeU64::get)
        .unwrap_or(AGENT_VM_CLEANUP_DEFAULT_SECS);
    let removed = state
        .vm
        .agent_vm()
        .cleanup_finished(&name, Duration::from_secs(seconds))
        .await
        .map_err(rpc_error)?;
    to_value(AgentVmCleanupResult {
        removed: safe(removed),
    })
    .map_err(RpcError::from_code)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_protocol::v3::VmState as ProtocolVmState;
    use windagent_vm::VmState;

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
            disk: Some(windagent_vm_service::shared::AgentVmDiskUsage {
                total_bytes: 1000,
                free_bytes: 800,
                sessions: vec![windagent_vm_service::shared::AgentVmSessionUsage {
                    session_id: "s1".to_string(),
                    used_bytes: 200,
                }],
            }),
            mem_total_mib: Some(4096),
            mem_available_mib: Some(2048),
            sessions: vec![windagent_vm_service::shared::AgentVmSessionUsage {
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
