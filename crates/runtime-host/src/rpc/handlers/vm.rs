//! `vm/*` handlers (G6 đợt V3): bảng điều khiển máy ảo của phiên.
//! Mọi thao tác chạm nvx đều chạy trong `spawn_blocking` vì API nvx đồng bộ.

use std::sync::Arc;
use std::time::Duration;

use crate::ports::vm::folder;
use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    AgentVmSettings, ErrorCode, RpcError, SessionId, VM_DELETE, VM_EXPORT, VM_IMPORT, VM_KILL,
    VM_LIST, VM_LOG, VM_RESIZE, VM_RESOLVE_CONFLICT, VM_RESOURCES, VM_RESOURCES_SET,
    VM_SET_NETWORK, VM_STATUS, VM_STOP, VmConflictChoice, VmDeleteParams, VmDeleteResult,
    VmExportParams, VmExportResult, VmFeature, VmImportParams, VmImportResult, VmKillParams,
    VmKillResult, VmListParams, VmListResult, VmLogParams, VmLogResult, VmResizeParams,
    VmResizeResult, VmResolveConflictParams, VmResolveConflictResult, VmResourcesParams,
    VmResourcesResult, VmResourcesSetParams, VmSessionSummary, VmSetNetworkParams,
    VmSetNetworkResult, VmStatusParams, VmStatusResult, VmStopParams, VmStopResult,
};
use windagent_vm::{VmManager, VmStatus};

use super::{
    HandlerResult, HostContext, parse, require_session, require_workspace, safe, to_value,
};
use crate::rpc::Router;
use crate::sessions::SessionActor;
use windagent_session_store::index::IndexReader;
use windagent_vm_service::service::{VmOperationError, protocol_preset, protocol_state};

pub(crate) fn register(router: &mut Router) {
    router.register(VM_STATUS, "vm", |ctx, params| Box::pin(status(ctx, params)));
    router.register(VM_STOP, "vm", |ctx, params| Box::pin(stop(ctx, params)));
    router.register(VM_KILL, "vm", |ctx, params| Box::pin(kill(ctx, params)));
    router.register(VM_RESIZE, "vm", |ctx, params| Box::pin(resize(ctx, params)));
    router.register(VM_RESOURCES, "vm", |ctx, params| {
        Box::pin(resources(ctx, params))
    });
    router.register_detailed(VM_RESOURCES_SET, "vm", |ctx, params| {
        Box::pin(resources_set(ctx, params))
    });
    router.register(VM_SET_NETWORK, "vm", |ctx, params| {
        Box::pin(set_network(ctx, params))
    });
    router.register(VM_IMPORT, "vm", |ctx, params| Box::pin(import(ctx, params)));
    router.register(VM_EXPORT, "vm", |ctx, params| Box::pin(export(ctx, params)));
    router.register(VM_DELETE, "vm", |ctx, params| Box::pin(delete(ctx, params)));
    router.register(VM_LOG, "vm", |ctx, params| Box::pin(log(ctx, params)));
    router.register(VM_RESOLVE_CONFLICT, "vm", |ctx, params| {
        Box::pin(resolve_conflict(ctx, params))
    });
    router.register(VM_LIST, "vm", |ctx, params| Box::pin(list(ctx, params)));
}

fn manager(state: &crate::vm::Machines) -> Arc<VmManager> {
    Arc::clone(state.vm.manager())
}

fn status_result(
    session_id: &windagent_protocol::v3::SessionId,
    st: &VmStatus,
    features: Vec<VmFeature>,
) -> VmStatusResult {
    VmStatusResult {
        session_id: session_id.clone(),
        state: protocol_state(st.state),
        pid: st.pid.map(|p| safe(u64::from(p))),
        cpu_percent_x100: st.cpu_percent.map(|c| safe((c.max(0.0) * 100.0) as u64)),
        ram_bytes: st.ram_bytes.map(safe),
        scratch_used_bytes: st.scratch_used_bytes.map(safe),
        work_used_bytes: st.work_used_bytes.map(safe),
        preset: protocol_preset(st.preset),
        root: st.root,
        message: st.message.clone(),
        conflicts: Vec::new(),
        features,
    }
}

fn vm_error(e: windagent_vm::VmError) -> ErrorCode {
    eprintln!("windagent-runtime-host: thao tác VM lỗi: {e}");
    match e {
        windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
        windagent_vm::VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
        _ => ErrorCode::Internal,
    }
}

/// Đóng màn hình máy ảo và gỡ chặn điều khiển GUI khi VM dừng/bị kill/đổi
/// mạng: relay và lease không được sống tiếp với một VM đã ngừng.
async fn close_display_and_unblock(
    state: &crate::vm::Machines,
    actor: &SessionActor,
    session_id: &str,
) {
    state.vm.close_display(session_id).await;
    actor.session.set_gui_input_blocked(None);
}

fn vm_operation_rpc_error(error: VmOperationError) -> RpcError {
    eprintln!(
        "windagent-runtime-host: thao tác tài nguyên VM lỗi ({}): {}",
        error.code.as_str(),
        error.message
    );
    RpcError {
        code: error.code.rpc_code(),
        message: error.message,
        data: error.code,
    }
}

async fn shared_vm_status_result(
    state: &crate::vm::Machines,
    session_id: &SessionId,
    vm_name: &str,
    gui_enabled: bool,
) -> Result<VmStatusResult, ErrorCode> {
    let agent_vm = state.vm.agent_vm();
    let status = agent_vm
        .status(vm_name)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    let work_used = status
        .sessions
        .iter()
        .find(|entry| entry.session_id == session_id.as_str())
        .map(|entry| safe(entry.used_bytes));
    let running = status.state == windagent_vm::VmState::Running;
    let gui_session = if running {
        agent_vm.gui_session_state(session_id.as_str())
    } else {
        windagent_vm_service::gui::GuiSessionState::Off
    };
    let inputs = windagent_vm_service::features::FeatureInputs {
        state: status.state,
        root: true,
        processors: status.processors,
        memory_mib: status.memory_mib,
        memory_capacity_mib: Some(windagent_vm_service::shared::agent_memory_capacity_mib(
            status.memory_mib,
        )),
        gui: gui_enabled,
        gui_template_ready: agent_vm.gui_template_ready_known(vm_name)
            || matches!(
                gui_session,
                windagent_vm_service::gui::GuiSessionState::Starting
                    | windagent_vm_service::gui::GuiSessionState::Ready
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
    let features = windagent_vm_service::features::vm_features(&inputs);
    Ok(VmStatusResult {
        session_id: session_id.clone(),
        state: protocol_state(status.state),
        pid: status.pid.map(|p| safe(u64::from(p))),
        cpu_percent_x100: status
            .cpu_percent
            .map(|cpu| safe((cpu.max(0.0) * 100.0) as u64)),
        ram_bytes: status
            .mem_total_mib
            .map(|mib| safe(mib.saturating_mul(1024 * 1024))),
        scratch_used_bytes: status
            .disk
            .as_ref()
            .map(|disk| safe(disk.total_bytes.saturating_sub(disk.free_bytes))),
        work_used_bytes: work_used,
        preset: windagent_protocol::v3::VmNetworkPreset::Default,
        root: true,
        message: status.message,
        conflicts: Vec::new(),
        features,
    })
}

async fn status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmStatusParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(proxy) = state.vm_sessions.get(&params.session_id).await {
        return to_value(
            shared_vm_status_result(
                state,
                &params.session_id,
                proxy.vm_name(),
                proxy.gui_enabled(),
            )
            .await?,
        );
    }
    if let Ok(Some(meta)) = crate::vm::session::read_proxy_metadata(actor.session.log_path()) {
        return to_value(
            shared_vm_status_result(state, &params.session_id, &meta.vm_name, meta.gui_enabled)
                .await?,
        );
    }
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let sid2 = sid.clone();
    let (st, conflicts) = tokio::task::spawn_blocking(move || {
        let st = mgr.status(&sid2)?;
        let conflicts = mgr.manifest_conflicts(&sid2);
        Ok::<_, windagent_vm::VmError>((st, conflicts))
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    let features = state.vm.session_features(&sid, &st);
    let mut result = status_result(&params.session_id, &st, features);
    result.conflicts = conflicts;
    if let Some(notice) = state.vm.notice(params.session_id.as_str()).await {
        result.message = Some(match result.message {
            Some(existing) => format!("{notice} ({existing})"),
            None => notice,
        });
    }
    to_value(result)
}

async fn shared_kill_session(
    state: &crate::vm::Machines,
    session_id: &SessionId,
    vm_name: &str,
) -> Result<windagent_protocol::v3::VmState, ErrorCode> {
    state
        .vm
        .agent_vm()
        .kill_session(vm_name, session_id.as_str())
        .await
        .map_err(|error| {
            eprintln!(
                "windagent-runtime-host: kill phiên {session_id} trong máy ảo dùng chung {vm_name} lỗi: {error}"
            );
            ErrorCode::Internal
        })?;
    state.vm.close_all_terminals(session_id.as_str()).await;
    let status = state
        .vm
        .agent_vm()
        .status(vm_name)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    Ok(protocol_state(status.state))
}

async fn stop(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmStopParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        // Máy ảo dùng chung không dừng theo một phiên: chỉ kill tiến trình phiên đó.
        state.vm.note_intentional_stop(params.session_id.as_str());
        let session_state = shared_kill_session(state, &params.session_id, &vm_name).await?;
        return to_value(VmStopResult {
            session_id: params.session_id,
            state: session_state,
        });
    }
    let _resources = state
        .vm
        .stop_autoscale_and_lock(params.session_id.as_str())
        .await;
    state.vm.note_intentional_stop(params.session_id.as_str());
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let force = params.force;
    let st = tokio::task::spawn_blocking(move || {
        if force {
            mgr.kill(&sid)
        } else {
            mgr.stop(&sid, Duration::from_secs(120))
        }
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    close_display_and_unblock(state, &actor, params.session_id.as_str()).await;
    to_value(VmStopResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn kill(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmKillParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        state.vm.note_intentional_stop(params.session_id.as_str());
        let session_state = shared_kill_session(state, &params.session_id, &vm_name).await?;
        return to_value(VmKillResult {
            session_id: params.session_id,
            state: session_state,
        });
    }
    let _resources = state
        .vm
        .stop_autoscale_and_lock(params.session_id.as_str())
        .await;
    state.vm.note_intentional_stop(params.session_id.as_str());
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let st = tokio::task::spawn_blocking(move || mgr.kill(&sid))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    close_display_and_unblock(state, &actor, params.session_id.as_str()).await;
    to_value(VmKillResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn resize(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmResizeParams = parse(params)?;
    let state = ctx.state();
    let _actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let vcpu = params.vcpu.get();
    let ram_mib = params.ram_mib.get();
    state.vm.note_intentional_stop(params.session_id.as_str());
    let st = {
        let _resources = state
            .vm
            .stop_autoscale_and_lock(params.session_id.as_str())
            .await;
        tokio::task::spawn_blocking(move || {
            let record = mgr.record(&sid)?.ok_or_else(|| {
                windagent_vm::VmError::NotFound(std::path::PathBuf::from("vm.json"))
            })?;
            let mut spec = record.spec;
            spec.processors = u32::try_from(vcpu).unwrap_or(2);
            spec.memory_mib = ram_mib;
            // Đổi cấu hình khởi động lại với đủ một lượt vCPU mới online.
            spec.online_processors = None;
            mgr.resize(&sid, &spec)
        })
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?
    };
    if st.state == windagent_vm::VmState::Running {
        state
            .vm
            .start_autoscale_watch(params.session_id.as_str())
            .await;
    }
    to_value(VmResizeResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

/// Đọc trạng thái tài nguyên trực tiếp: spec phiên cho max/autoscale và guest
/// agent cho vCPU online/RAM khi máy ảo đang chạy.
async fn resources_view(
    state: &crate::vm::Machines,
    session_id: &SessionId,
) -> Result<VmResourcesResult, ErrorCode> {
    let mgr = manager(state);
    let sid = session_id.as_str().to_string();
    let (status, record) = tokio::task::spawn_blocking(move || {
        let status = mgr.status(&sid)?;
        let record = mgr.record(&sid)?;
        Ok::<_, windagent_vm::VmError>((status, record))
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    let spec = record.map(|record| record.spec).unwrap_or_default();
    let running = status.state == windagent_vm::VmState::Running;
    let mem_min_mib = spec.memory_mib;
    let mem_capacity_mib = spec
        .memory_capacity_mib
        .unwrap_or(mem_min_mib)
        .max(mem_min_mib);
    let mut result = VmResourcesResult {
        session_id: session_id.clone(),
        running,
        online_vcpu: None,
        max_vcpu: safe(u64::from(spec.processors)),
        mem_total_mib: None,
        mem_available_mib: None,
        mem_target_mib: safe(mem_min_mib),
        mem_min_mib: safe(mem_min_mib),
        mem_capacity_mib: safe(mem_capacity_mib),
        autoscale_cpu: spec.autoscale_cpu,
        autoscale_memory: spec.autoscale_memory,
        disk_total_bytes: None,
        disk_free_bytes: None,
        session_usage: None,
    };
    if running {
        let live = state.vm.set_resources(session_id.as_str(), None).await?;
        result.online_vcpu = Some(safe(u64::from(live.online_cpus)));
        result.mem_total_mib = Some(safe(live.mem_total_kib / 1024));
        result.mem_available_mib = Some(safe(live.mem_available_kib / 1024));
        if mem_capacity_mib > mem_min_mib {
            let mgr = manager(state);
            let sid = session_id.as_str().to_string();
            if let Ok(Ok(memory)) =
                tokio::task::spawn_blocking(move || mgr.query_memory(&sid, Duration::from_secs(5)))
                    .await
            {
                result.mem_target_mib = safe((memory.active_bytes + memory.plugged_bytes) >> 20);
            }
        }
    }
    Ok(result)
}

/// Tài nguyên máy ảo dùng chung cho `vm/resources` (G7 P9b): vCPU online/
/// possible, RAM, đĩa của AgentVm và mức dùng cgroup của phiên.
async fn shared_resources_view(
    state: &crate::vm::Machines,
    session_id: &SessionId,
    vm_name: &str,
) -> Result<VmResourcesResult, ErrorCode> {
    let agent_vm = state.vm.agent_vm();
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
        online_vcpu: status.online_processors.map(|value| safe(u64::from(value))),
        max_vcpu: safe(u64::from(status.processors)),
        mem_total_mib: status.mem_total_mib.map(safe),
        mem_available_mib: status.mem_available_mib.map(safe),
        mem_target_mib: safe(mem_target_mib),
        mem_min_mib: safe(mem_min_mib),
        mem_capacity_mib: safe(mem_capacity_mib),
        autoscale_cpu,
        autoscale_memory,
        disk_total_bytes: status.disk.as_ref().map(|disk| safe(disk.total_bytes)),
        disk_free_bytes: status.disk.as_ref().map(|disk| safe(disk.free_bytes)),
        session_usage,
    })
}

fn shared_resource_rpc_error(message: String) -> RpcError {
    let code = if message.contains("MEMORY_HOTREMOVE")
        || message.contains("không hợp lệ")
        || message.contains("ngoài khoảng")
        || message.contains("chưa chạy")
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

/// Bật/tắt tự co giãn của AgentVm: lưu bền vào `HostSettings.agent_vm` và
/// cập nhật cờ trong bộ nhớ cho vòng tự co giãn đang chạy.
pub(crate) async fn persist_agent_vm_autoscale(
    state: &crate::vm::Machines,
    cpu: Option<bool>,
    memory: Option<bool>,
) -> Result<(), ErrorCode> {
    state.vm.agent_vm().set_autoscale_flags(cpu, memory);
    if cpu.is_none() && memory.is_none() {
        return Ok(());
    }
    let _guard = state.settings_lock.lock().await;
    let mut settings = state.settings_snapshot();
    let cfg = settings
        .agent_vm
        .get_or_insert_with(AgentVmSettings::default);
    if let Some(value) = cpu {
        cfg.autoscale_cpu = value;
    }
    if let Some(value) = memory {
        cfg.autoscale_memory = value;
    }
    crate::base::settings::save_settings(&state.profile_root, &settings)
        .map_err(|_| ErrorCode::Internal)?;
    if let Ok(mut slot) = state.settings.write() {
        *slot = settings;
    }
    Ok(())
}

async fn shared_resources_set(
    state: &crate::vm::Machines,
    params: &VmResourcesSetParams,
    vm_name: &str,
) -> Result<Value, RpcError> {
    let agent_vm = state.vm.agent_vm();
    if let Some(vcpu) = params.vcpu {
        let status = agent_vm
            .status(vm_name)
            .await
            .map_err(|_| RpcError::from_code(ErrorCode::Internal))?;
        let max = u64::from(status.processors.max(1));
        let value = vcpu.get();
        if value == 0 || value > max {
            return Err(RpcError::from_code(ErrorCode::InvalidParams));
        }
        let online =
            u32::try_from(value).map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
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
            .map_err(|message| RpcError {
                code: ErrorCode::Internal.rpc_code(),
                message,
                data: ErrorCode::Internal,
            })?;
    }
    persist_agent_vm_autoscale(state, params.autoscale_cpu, params.autoscale_memory)
        .await
        .map_err(RpcError::from_code)?;
    let result = shared_resources_view(state, &params.session_id, vm_name)
        .await
        .map_err(RpcError::from_code)?;
    to_value(result).map_err(RpcError::from_code)
}

async fn resources(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmResourcesParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        let result = shared_resources_view(state, &params.session_id, &vm_name).await?;
        return to_value(result);
    }
    let result = resources_view(state, &params.session_id).await?;
    to_value(result)
}

async fn resources_set(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmResourcesSetParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        return shared_resources_set(state, &params, &vm_name).await;
    }
    let sid = params.session_id.as_str();
    let mgr = manager(state);
    let sid_owned = sid.to_string();
    let record = tokio::task::spawn_blocking(move || mgr.record(&sid_owned))
        .await
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))?
        .map_err(|error| RpcError::from_code(vm_error(error)))?;
    let spec = record.map(|record| record.spec).unwrap_or_default();
    if let Some(vcpu) = params.vcpu {
        let value = vcpu.get();
        if value == 0 || value > u64::from(spec.processors) {
            return Err(RpcError::from_code(ErrorCode::InvalidParams));
        }
        let vcpu =
            u32::try_from(value).map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
        state
            .vm
            .set_resources(sid, Some(vcpu))
            .await
            .map_err(RpcError::from_code)?;
    }
    let mut autoscale_memory = params.autoscale_memory;
    if let Some(memory_mib) = params.memory_mib {
        state
            .vm
            .set_memory(sid, memory_mib.get())
            .await
            .map_err(vm_operation_rpc_error)?;
        // Đổi RAM bằng tay là ghi đè có chủ đích: tắt tự co giãn RAM như vCPU.
        if autoscale_memory.is_none() {
            autoscale_memory = Some(false);
        }
    }
    if let Some(enabled) = autoscale_memory {
        let mgr = manager(state);
        let sid = sid.to_string();
        tokio::task::spawn_blocking(move || mgr.set_autoscale_memory(&sid, enabled))
            .await
            .map_err(|_| RpcError::from_code(ErrorCode::Internal))?
            .map_err(|error| RpcError::from_code(vm_error(error)))?;
    }
    if let Some(enabled) = params.autoscale_cpu {
        let mgr = manager(state);
        let sid = sid.to_string();
        tokio::task::spawn_blocking(move || mgr.set_autoscale_cpu(&sid, enabled))
            .await
            .map_err(|_| RpcError::from_code(ErrorCode::Internal))?
            .map_err(|error| RpcError::from_code(vm_error(error)))?;
    }
    let result = resources_view(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    to_value(result).map_err(RpcError::from_code)
}

async fn set_network(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmSetNetworkParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let preset = match params.preset {
        windagent_protocol::v3::VmNetworkPreset::Default => windagent_vm::VmNetworkPreset::Default,
        windagent_protocol::v3::VmNetworkPreset::ProxyOnly => {
            windagent_vm::VmNetworkPreset::ProxyOnly
        }
        windagent_protocol::v3::VmNetworkPreset::Offline => windagent_vm::VmNetworkPreset::Offline,
    };
    // P1: cổng phải trong 1..=65535 (không cắt bit âm thầm). Cổng gateway
    // của phiên không đến từ client — giữ nguyên cổng lease đã cấp (None).
    let proxy_port = match params.proxy_port {
        Some(v) => {
            let p = v.get();
            if !(1..=65535).contains(&p) {
                return Err(ErrorCode::InvalidParams);
            }
            Some(p as u16)
        }
        None => None,
    };
    state.vm.note_intentional_stop(params.session_id.as_str());
    let st = {
        let _resources = state
            .vm
            .stop_autoscale_and_lock(params.session_id.as_str())
            .await;
        tokio::task::spawn_blocking(move || mgr.set_network(&sid, preset, None, proxy_port))
            .await
            .map_err(|_| ErrorCode::Internal)?
            .map_err(vm_error)?
    };
    state
        .vm
        .display()
        .set_network(params.session_id.as_str(), preset);
    close_display_and_unblock(state, &actor, params.session_id.as_str()).await;
    if st.state == windagent_vm::VmState::Running {
        state
            .vm
            .start_autoscale_watch(params.session_id.as_str())
            .await;
    }
    to_value(VmSetNetworkResult {
        session_id: params.session_id,
        state: protocol_state(st.state),
    })
}

async fn export(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmExportParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if crate::vm::session::shared_vm_name(state, &actor)
        .await
        .is_some()
    {
        // Phiên dùng chung không có thư mục `work\` trung gian: đếm thay đổi
        // hiện có từ `changes/export` của guest (không nhập, không ghi gì).
        let changed = match state.vm_sessions.get(&params.session_id).await {
            Some(proxy) => proxy
                .preview_changes()
                .await
                .map(|files| files.len() as u64)
                .map_err(|error| {
                    eprintln!(
                        "windagent-runtime-host: liệt kê thay đổi phiên dùng chung {} lỗi: {error}",
                        params.session_id
                    );
                    ErrorCode::Internal
                })?,
            None => 0,
        };
        return to_value(VmExportResult {
            session_id: params.session_id,
            files_changed: safe(changed),
        });
    }
    let changed = state
        .vm
        .export_to_work(params.session_id.as_str())
        .await
        .map_err(vm_error)?;
    to_value(VmExportResult {
        session_id: params.session_id,
        files_changed: safe(changed),
    })
}

async fn import(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmImportParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let shared = state
        .vm_sessions
        .connected(state, &actor)
        .await
        .map_err(|e| import_failed(&state.log, params.session_id.as_str(), &e))?;
    if let Some(proxy) = shared {
        let report = proxy
            .import_changes(None)
            .await
            .map_err(|e| import_failed(&state.log, params.session_id.as_str(), &e))?;
        let mut conflicts: Vec<String> = Vec::new();
        for (path, reason) in &report.conflicts {
            state.log.log(
                "vm_import_conflict",
                serde_json::json!({"session_id": params.session_id, "path": path, "reason": import_reason(reason)}),
            );
            conflicts.push(path.clone());
        }
        for (path, reason) in &report.rejected {
            state.log.log(
                "vm_import_rejected",
                serde_json::json!({"session_id": params.session_id, "path": path, "reason": import_reason(reason)}),
            );
            conflicts.push(path.clone());
        }
        actor.index_now().await;
        return to_value(VmImportResult {
            session_id: params.session_id,
            files_changed: safe(report.applied.len() as u64),
            files_deleted: safe(report.deleted.len() as u64),
            conflicts,
        });
    }
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    let report = state
        .vm
        .import_from_work(params.session_id.as_str(), &folder(&ws.workspace))
        .await
        .map_err(|e| import_failed(&state.log, params.session_id.as_str(), &e))?;
    for (path, reason) in report.reasons {
        state.log.log(
            "vm_import_conflict",
            serde_json::json!({"session_id": params.session_id, "path": path, "reason": import_reason(&reason)}),
        );
    }
    to_value(VmImportResult {
        session_id: params.session_id,
        files_changed: safe(report.copied),
        files_deleted: safe(report.deleted),
        conflicts: report.conflicts,
    })
}

fn import_failed(log: &windagent_log::HostLog, session_id: &str, reason: &str) -> ErrorCode {
    log.log(
        "vm_import_failed",
        serde_json::json!({"method": VM_IMPORT, "session_id": session_id, "reason": import_reason(reason)}),
    );
    ErrorCode::Internal
}

fn import_reason(reason: &str) -> &str {
    &reason[..reason.floor_char_boundary(2048)]
}

async fn resolve_conflict(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmResolveConflictParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let ws = state
        .workspace(&actor.workspace_id)
        .ok_or(ErrorCode::NotFound)?;
    let keep_guest = params.keep == VmConflictChoice::Guest;
    let resolved = state
        .vm
        .resolve_conflict(
            params.session_id.as_str(),
            &folder(&ws.workspace),
            &params.path,
            keep_guest,
        )
        .await
        .map_err(|e| {
            eprintln!("windagent-runtime-host: giải quyết xung đột VM lỗi: {e}");
            ErrorCode::Internal
        })?;
    to_value(VmResolveConflictResult {
        session_id: params.session_id,
        path: params.path,
        resolved,
    })
}

async fn delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmDeleteParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        state
            .vm_sessions
            .close_session(&params.session_id, true)
            .await;
        state
            .vm
            .agent_vm()
            .detach_session(&vm_name, params.session_id.as_str(), params.delete_data)
            .await
            .map_err(|error| {
                eprintln!(
                    "windagent-runtime-host: gỡ phiên {} khỏi máy ảo dùng chung {vm_name} lỗi: {error}",
                    params.session_id
                );
                ErrorCode::Internal
            })?;
        actor.session.set_gui_input_blocked(None);
        let status = state
            .vm
            .agent_vm()
            .status(&vm_name)
            .await
            .map_err(|_| ErrorCode::Internal)?;
        return to_value(VmDeleteResult {
            ok: true,
            state: protocol_state(status.state),
        });
    }
    state.vm.note_intentional_stop(params.session_id.as_str());
    state.vm.cleanup_session(params.session_id.as_str()).await;
    actor.session.set_gui_input_blocked(None);
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let delete_data = params.delete_data;
    let st = tokio::task::spawn_blocking(move || mgr.delete(&sid, delete_data))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmDeleteResult {
        ok: true,
        state: protocol_state(st.state),
    })
}

async fn log(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmLogParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let tail = params.tail_lines.map(|v| v.get()).unwrap_or(200) as usize;
    if let Some(vm_name) = crate::vm::session::shared_vm_name(state, &actor).await {
        let lines = state
            .vm
            .agent_vm()
            .journal_tail(&vm_name, params.session_id.as_str(), tail)
            .await
            .map_err(|error| {
                eprintln!(
                    "windagent-runtime-host: đọc nhật ký phiên dùng chung {} lỗi: {error}",
                    params.session_id
                );
                ErrorCode::Internal
            })?;
        return to_value(VmLogResult { lines });
    }
    let mgr = manager(state);
    let sid = params.session_id.as_str().to_string();
    let lines = tokio::task::spawn_blocking(move || mgr.log_tail(&sid, tail))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmLogResult { lines })
}

/// `vm/list`: các phiên gốc của workspace đang chạy trong máy ảo, mới cập
/// nhật trước, kèm trạng thái máy ảo (không boot gì).
async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmListParams = parse(params)?;
    let state = ctx.state();
    let _workspace = require_workspace(state, &params.workspace_id).await?;
    let loaded: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| {
            sessions
                .values()
                .filter(|actor| actor.workspace_id == params.workspace_id)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for actor in &loaded {
        actor.index_now().await;
    }
    let workspace_id = params.workspace_id.clone();
    let rows = state
        .index
        .reader(move |reader: &IndexReader| reader.sessions(&workspace_id))
        .await?;
    let attached = |id: &SessionId| {
        loaded
            .iter()
            .any(|actor| actor.session.id() == id && actor.session.vm_exec().is_some())
    };
    let mut entries: Vec<(SessionId, Option<String>, u64, String)> = Vec::new();
    let mut candidates = Vec::new();
    let mut shared_rows: Vec<(SessionId, Option<String>, u64, String, bool)> = Vec::new();
    for row in rows {
        if row.parent_session_id.is_some() {
            continue;
        }
        if let Ok(Some(meta)) =
            crate::vm::session::read_proxy_metadata(std::path::Path::new(&row.log_path))
        {
            shared_rows.push((
                row.id,
                (!row.title.is_empty()).then_some(row.title),
                row.updated.max(0) as u64,
                meta.vm_name,
                meta.gui_enabled,
            ));
            continue;
        }
        candidates.push((row.id.as_str().to_string(), attached(&row.id)));
        entries.push((
            row.id,
            (!row.title.is_empty()).then_some(row.title),
            row.updated.max(0) as u64,
            row.log_path,
        ));
    }
    let statuses = state.vm.list_sessions(candidates).await;
    let mut sessions: Vec<VmSessionSummary> = statuses
        .iter()
        .filter_map(|st| {
            let (session_id, title, updated, _) = entries
                .iter()
                .find(|(id, _, _, _)| id.as_str() == st.session_id)?;
            Some(VmSessionSummary {
                session_id: session_id.clone(),
                title: title.clone(),
                updated_ms: safe(*updated),
                status: status_result(
                    session_id,
                    st,
                    state.vm.session_features(st.session_id.as_str(), st),
                ),
            })
        })
        .collect();
    for (session_id, title, updated, vm_name, gui_enabled) in shared_rows {
        if let Ok(status) = shared_vm_status_result(state, &session_id, &vm_name, gui_enabled).await
        {
            sessions.push(VmSessionSummary {
                session_id,
                title,
                updated_ms: safe(updated),
                status,
            });
        }
    }
    sessions.sort_by_key(|b| std::cmp::Reverse(b.updated_ms.get()));
    to_value(VmListResult { sessions })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_loi_ghi_log_gioi_han_2_kib_giu_ma_internal() {
        let tmp = tempfile::tempdir().expect("tmp");
        let log = windagent_log::HostLog::new(tmp.path().to_owned());
        let prefix = "import_plan: host-manifest.json";
        let reason = format!("{prefix}{}ỗ", " ".repeat(2047 - prefix.len()));
        assert!(matches!(
            import_failed(&log, "s1", &reason),
            ErrorCode::Internal
        ));
        let file = std::fs::read_dir(tmp.path())
            .expect("logs")
            .next()
            .expect("log")
            .expect("file");
        let entry: Value =
            serde_json::from_slice(&std::fs::read(file.path()).expect("read")).expect("json");
        assert_eq!(entry["event"], "vm_import_failed");
        assert_eq!(entry["method"], VM_IMPORT);
        assert_eq!(entry["reason"], &reason[..2047]);
    }
}
