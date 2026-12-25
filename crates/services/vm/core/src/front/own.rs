//! Máy ảo riêng của một phiên: trạng thái, dừng, tài nguyên, mạng, nhật ký.
//! Mọi thao tác chạm nvx đều chạy trong `spawn_blocking` vì API nvx đồng bộ.

use std::sync::Arc;
use std::time::Duration;

use windagent_types::{ErrorCode, Failure, SafeU64, SessionId};
use windagent_vm::{ShareSpec, VmError, VmSpec, VmStatus};
use windagent_vm_api::{
    MachineSample, MachineSpec, VmConsoleResult, VmFeature, VmLogResult, VmProcess, VmResizeParams,
    VmResourcesResult, VmResourcesSetParams, VmSetNetworkParams, VmState, VmStatusResult,
};

use crate::service::{VmOperationError, VmService, map_preset, protocol_preset, protocol_state};

fn status_result(
    session_id: &windagent_types::SessionId,
    st: &VmStatus,
    features: Vec<VmFeature>,
) -> VmStatusResult {
    VmStatusResult {
        session_id: session_id.clone(),
        state: protocol_state(st.state),
        pid: st.pid.map(|p| SafeU64::saturating(u64::from(p))),
        cpu_percent_x100: st
            .cpu_percent
            .map(|c| SafeU64::saturating((c.max(0.0) * 100.0) as u64)),
        ram_bytes: st.ram_bytes.map(SafeU64::saturating),
        scratch_used_bytes: st.scratch_used_bytes.map(SafeU64::saturating),
        work_used_bytes: st.work_used_bytes.map(SafeU64::saturating),
        preset: protocol_preset(st.preset),
        root: st.root,
        message: st.message.clone(),
        conflicts: Vec::new(),
        features,
    }
}

pub(super) fn vm_error(error: VmError) -> Failure {
    eprintln!("windagent-runtime-host: thao tác VM lỗi: {error}");
    let code = match &error {
        VmError::NotFound(_) => ErrorCode::NotFound,
        VmError::InvalidConfig(_) | VmError::Unavailable(_) => ErrorCode::InvalidParams,
        VmError::Conflict(_) => ErrorCode::LifecycleConflict,
        VmError::Nvx {
            kind: Some(kind), ..
        } if kind == "timed_out" => ErrorCode::Timeout,
        _ => ErrorCode::Internal,
    };
    let message = match &error {
        VmError::Unavailable(reason) => format!(
            "Máy ảo chưa chạy được trên máy này: {reason}. Hãy kiểm tra Hypervisor Platform (WHP) và gói máy ảo đã cài."
        ),
        VmError::InvalidConfig(reason) => format!("Cấu hình máy ảo không hợp lệ: {reason}"),
        other => other.to_string(),
    };
    Failure::new(code, message)
}

pub(super) fn operation_error(error: VmOperationError) -> Failure {
    eprintln!(
        "windagent-runtime-host: thao tác tài nguyên VM lỗi ({}): {}",
        error.code.as_str(),
        error.message
    );
    Failure::new(error.code, error.message)
}

pub async fn status(state: &VmService, session_id: &SessionId) -> Result<VmStatusResult, Failure> {
    let mgr = Arc::clone(state.manager());
    let sid = session_id.as_str().to_string();
    let sid2 = sid.clone();
    let (st, conflicts) = tokio::task::spawn_blocking(move || {
        let st = mgr.status(&sid2)?;
        let conflicts = mgr.manifest_conflicts(&sid2);
        Ok::<_, windagent_vm::VmError>((st, conflicts))
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    let features = state.session_features(&sid, &st);
    let mut result = status_result(session_id, &st, features);
    result.conflicts = conflicts;
    if let Some(notice) = state.notice(session_id.as_str()).await {
        result.message = Some(match result.message {
            Some(existing) => format!("{notice} ({existing})"),
            None => notice,
        });
    }
    Ok(result)
}

pub async fn stop(
    state: &VmService,
    session_id: &SessionId,
    force: bool,
    timeout: Option<Duration>,
) -> Result<VmState, Failure> {
    let _resources = state.stop_autoscale_and_lock(session_id.as_str()).await;
    state.note_intentional_stop(session_id.as_str());
    let mgr = Arc::clone(state.manager());
    let sid = session_id.as_str().to_string();
    let timeout = timeout.unwrap_or(Duration::from_secs(120));
    let st = tokio::task::spawn_blocking(move || {
        if force {
            mgr.kill(&sid)
        } else {
            mgr.stop(&sid, timeout)
        }
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)?;
    state.close_display(session_id.as_str()).await;
    Ok(protocol_state(st.state))
}

pub async fn resize(state: &Arc<VmService>, params: VmResizeParams) -> Result<VmState, Failure> {
    let mgr = Arc::clone(state.manager());
    let sid = params.session_id.as_str().to_string();
    let vcpu = params.vcpu.get();
    let ram_mib = params.ram_mib.get();
    state.note_intentional_stop(params.session_id.as_str());
    let st = {
        let _resources = state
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
            .start_autoscale_watch(params.session_id.as_str())
            .await;
    }
    Ok(protocol_state(st.state))
}

/// Đọc trạng thái tài nguyên trực tiếp: spec phiên cho max/autoscale và guest
/// agent cho vCPU online/RAM khi máy ảo đang chạy.
pub async fn resources(
    state: &VmService,
    session_id: &SessionId,
) -> Result<VmResourcesResult, Failure> {
    let mgr = Arc::clone(state.manager());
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
        max_vcpu: SafeU64::saturating(u64::from(spec.processors)),
        mem_total_mib: None,
        mem_available_mib: None,
        mem_target_mib: SafeU64::saturating(mem_min_mib),
        mem_min_mib: SafeU64::saturating(mem_min_mib),
        mem_capacity_mib: SafeU64::saturating(mem_capacity_mib),
        autoscale_cpu: spec.autoscale_cpu,
        autoscale_memory: spec.autoscale_memory,
        disk_total_bytes: None,
        disk_free_bytes: None,
        session_usage: None,
    };
    if running {
        let live = state.set_resources(session_id.as_str(), None).await?;
        result.online_vcpu = Some(SafeU64::saturating(u64::from(live.online_cpus)));
        result.mem_total_mib = Some(SafeU64::saturating(live.mem_total_kib / 1024));
        result.mem_available_mib = Some(SafeU64::saturating(live.mem_available_kib / 1024));
        if mem_capacity_mib > mem_min_mib {
            let mgr = Arc::clone(state.manager());
            let sid = session_id.as_str().to_string();
            if let Ok(Ok(memory)) =
                tokio::task::spawn_blocking(move || mgr.query_memory(&sid, Duration::from_secs(5)))
                    .await
            {
                result.mem_target_mib =
                    SafeU64::saturating((memory.active_bytes + memory.plugged_bytes) >> 20);
            }
        }
    }
    Ok(result)
}

pub async fn set_resources(
    state: &VmService,
    params: VmResourcesSetParams,
) -> Result<VmResourcesResult, Failure> {
    let sid = params.session_id.as_str();
    let mgr = Arc::clone(state.manager());
    let sid_owned = sid.to_string();
    let record = tokio::task::spawn_blocking(move || mgr.record(&sid_owned))
        .await
        .map_err(|_| Failure::from(ErrorCode::Internal))?
        .map_err(vm_error)?;
    let spec = record.map(|record| record.spec).unwrap_or_default();
    if let Some(vcpu) = params.vcpu {
        let value = vcpu.get();
        if value == 0 || value > u64::from(spec.processors) {
            return Err(Failure::from(ErrorCode::InvalidParams));
        }
        let vcpu = u32::try_from(value).map_err(|_| Failure::from(ErrorCode::InvalidParams))?;
        state.set_resources(sid, Some(vcpu)).await?;
    }
    let mut autoscale_memory = params.autoscale_memory;
    if let Some(memory_mib) = params.memory_mib {
        state
            .set_memory(sid, memory_mib.get())
            .await
            .map_err(operation_error)?;
        // Đổi RAM bằng tay là ghi đè có chủ đích: tắt tự co giãn RAM như vCPU.
        if autoscale_memory.is_none() {
            autoscale_memory = Some(false);
        }
    }
    if let Some(enabled) = autoscale_memory {
        let mgr = Arc::clone(state.manager());
        let sid = sid.to_string();
        tokio::task::spawn_blocking(move || mgr.set_autoscale_memory(&sid, enabled))
            .await
            .map_err(|_| Failure::from(ErrorCode::Internal))?
            .map_err(vm_error)?;
    }
    if let Some(enabled) = params.autoscale_cpu {
        let mgr = Arc::clone(state.manager());
        let sid = sid.to_string();
        tokio::task::spawn_blocking(move || mgr.set_autoscale_cpu(&sid, enabled))
            .await
            .map_err(|_| Failure::from(ErrorCode::Internal))?
            .map_err(vm_error)?;
    }
    let result = resources(state, &params.session_id).await?;
    Ok(result)
}

pub async fn set_network(
    state: &Arc<VmService>,
    params: VmSetNetworkParams,
) -> Result<VmState, Failure> {
    let mgr = Arc::clone(state.manager());
    let sid = params.session_id.as_str().to_string();
    let preset = map_preset(params.preset);
    // P1: cổng phải trong 1..=65535 (không cắt bit âm thầm). Cổng gateway
    // của phiên không đến từ client — giữ nguyên cổng lease đã cấp (None).
    let proxy_port = match params.proxy_port {
        Some(v) => {
            let p = v.get();
            if !(1..=65535).contains(&p) {
                return Err(ErrorCode::InvalidParams.into());
            }
            Some(p as u16)
        }
        None => None,
    };
    state.note_intentional_stop(params.session_id.as_str());
    let st = {
        let _resources = state
            .stop_autoscale_and_lock(params.session_id.as_str())
            .await;
        tokio::task::spawn_blocking(move || mgr.set_network(&sid, preset, None, proxy_port))
            .await
            .map_err(|_| ErrorCode::Internal)?
            .map_err(vm_error)?
    };
    state
        .display()
        .set_network(params.session_id.as_str(), preset);
    state.close_display(params.session_id.as_str()).await;
    if st.state == windagent_vm::VmState::Running {
        state
            .start_autoscale_watch(params.session_id.as_str())
            .await;
    }
    Ok(protocol_state(st.state))
}

pub async fn delete(
    state: &VmService,
    session_id: &SessionId,
    delete_data: bool,
) -> Result<VmState, Failure> {
    state.note_intentional_stop(session_id.as_str());
    state.cleanup_session(session_id.as_str()).await;
    let mgr = Arc::clone(state.manager());
    let sid = session_id.as_str().to_string();
    let st = tokio::task::spawn_blocking(move || mgr.delete(&sid, delete_data))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    Ok(protocol_state(st.state))
}

pub async fn log(
    state: &VmService,
    session_id: &SessionId,
    tail: usize,
) -> Result<VmLogResult, Failure> {
    let mgr = Arc::clone(state.manager());
    let sid = session_id.as_str().to_string();
    let lines = tokio::task::spawn_blocking(move || mgr.log_tail(&sid, tail))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    Ok(VmLogResult { lines })
}

pub async fn console(
    state: &VmService,
    session_id: &SessionId,
    max_bytes: usize,
) -> Result<VmConsoleResult, Failure> {
    let mgr = Arc::clone(state.manager());
    let sid = session_id.as_str().to_string();
    let (text, truncated) = tokio::task::spawn_blocking(move || mgr.console_tail(&sid, max_bytes))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    Ok(VmConsoleResult { text, truncated })
}

pub async fn processes(
    state: &VmService,
    session_id: &SessionId,
) -> Result<Option<Vec<VmProcess>>, Failure> {
    let rows = state.probe_processes(session_id.as_str()).await;
    let Some(rows) = rows.map_err(vm_error)? else {
        return Ok(None);
    };
    let process = |row: windagent_vm::ProcessInfo| VmProcess {
        pid: SafeU64::saturating(u64::from(row.pid)),
        ppid: row.ppid.map(|value| SafeU64::saturating(u64::from(value))),
        user: row.user,
        cpu_percent_x100: row.cpu_percent_x100.map(SafeU64::saturating),
        rss_bytes: row.rss_bytes.map(SafeU64::saturating),
        elapsed_s: row.elapsed_s.map(SafeU64::saturating),
        command: row.command,
    };
    Ok(Some(rows.into_iter().map(process).collect()))
}

/// Processor time and memory of the process of a machine.
pub(super) fn process_sample(pid: Option<u32>) -> Option<(Duration, u64)> {
    let sample = windagent_vm::winproc::ProcHandle::open(pid?)?.sample()?;
    let cpu_time = Duration::from_nanos(sample.cpu_100ns.saturating_mul(100));
    Some((cpu_time, sample.ws_bytes))
}

pub async fn sample(state: &VmService, machine: &SessionId) -> Option<MachineSample> {
    let manager = Arc::clone(state.manager());
    let id = machine.as_str().to_string();
    tokio::task::spawn_blocking(move || {
        let record = manager.record(&id).ok().flatten();
        let spec = record.map(|record| record.spec).unwrap_or_default();
        let status = manager.status(&id).ok()?;
        if status.state != windagent_vm::VmState::Running {
            return None;
        }
        let process = process_sample(status.pid);
        Some(MachineSample {
            cpu_time: process.map(|(cpu_time, _)| cpu_time),
            processors: spec.processors.max(1),
            memory_used_bytes: status.ram_bytes.or(process.map(|(_, memory)| memory)),
            memory_total_bytes: spec.memory_mib.max(1) << 20,
            disk_used_bytes: status.scratch_used_bytes,
            disk_total_bytes: Some(manager.disk_total_bytes(&id, &spec)),
        })
    })
    .await
    .ok()
    .flatten()
}

/// Starts a machine without a session. The message is ready for the user.
pub async fn boot(
    state: &VmService,
    machine: &SessionId,
    spec: MachineSpec,
) -> Result<(), Failure> {
    let manager = Arc::clone(state.manager());
    let key = machine.as_str().to_string();
    let spec = VmSpec {
        processors: spec.processors,
        memory_mib: spec.memory_mib,
        scratch_gib: spec.disk_gib,
        network: map_preset(spec.network),
        gui: false,
        ..VmSpec::default()
    };
    tokio::task::spawn_blocking(move || {
        let shares = [ShareSpec::new(manager.paths(&key)?.work_dir(), "/work")];
        manager.ensure_vm(&key, &spec, &shares).map(drop)
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .map_err(vm_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vm_error_preserves_timeout_and_detailed_messages() {
        let timeout = vm_error(VmError::Nvx {
            kind: Some("timed_out".to_string()),
            message: "agent did not respond".to_string(),
        });
        assert_eq!(timeout.code, ErrorCode::Timeout);
        assert!(timeout.message.contains("agent did not respond"));

        let unavailable = vm_error(VmError::unavailable("WHP off"));
        assert_eq!(unavailable.code, ErrorCode::InvalidParams);
        assert!(unavailable.message.contains("WHP off"));
        assert!(unavailable.message.contains("Hypervisor Platform"));

        let invalid = vm_error(VmError::invalid("bad ram"));
        assert_eq!(invalid.code, ErrorCode::InvalidParams);
        assert!(invalid.message.contains("bad ram"));

        let missing = vm_error(VmError::NotFound(std::path::PathBuf::from("saved-vm.json")));
        assert_eq!(missing.code, ErrorCode::NotFound);

        let conflict = vm_error(VmError::conflict("máy chạy gói cũ"));
        assert_eq!(conflict.code, ErrorCode::LifecycleConflict);
        assert_eq!(&*conflict.message, "máy chạy gói cũ");
    }
}
