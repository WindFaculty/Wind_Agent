//! Các lệnh đời sống máy ảo: xem, tạo, khởi động, dừng, xóa, tài nguyên,
//! mạng, nhật ký, màn hình treo, mồ côi và template GUI.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use windagent_api_v4::error::{ApiError, ErrorCode, ErrorDetails};
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{Cursor, Empty, JobAccepted, SafeU64};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;
use windagent_vm::VmStatus as HostVmStatus;
use windagent_vm::{ShareSpec, VmError, VmSpec, VmState};

use super::super::{Bridge, Result, error, session};
use super::store::{
    CreateError, StandaloneMachine, host_machine, network_name, now, spec_of, standalone_key,
};
use super::{convert, not_session, shared};

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmStatusGet, _, _>(|bridge, params| async move {
        let watermark = bridge
            .hub
            .watermark::<q::VmTopic>(Some(params.vm_id.as_str()));
        let vm = status_of(&bridge, params.vm_id.as_str()).await?;
        bridge.vm.ensure_measured(&bridge, params.vm_id.as_str());
        Ok(q::VmStatusResult { vm, watermark })
    });
    router.handle::<q::VmList, _, _>(|bridge, params| async move { list(&bridge, params).await });
    router
        .handle::<q::VmCreate, _, _>(|bridge, params| async move { create(&bridge, params).await });
    router.handle::<q::VmStart, _, _>(|bridge, params| async move { start(&bridge, params).await });
    router.handle::<q::VmStop, _, _>(|bridge, params| async move { stop(&bridge, params).await });
    router.handle::<q::VmKill, _, _>(|bridge, params| async move { kill(&bridge, params).await });
    router
        .handle::<q::VmDelete, _, _>(|bridge, params| async move { delete(&bridge, params).await });
    router
        .handle::<q::VmResize, _, _>(|bridge, params| async move { resize(&bridge, params).await });
    router.handle::<q::VmResourceGet, _, _>(|bridge, params| async move {
        resource_get(&bridge, params).await
    });
    router.handle::<q::VmResourceSet, _, _>(|bridge, params| async move {
        resource_set(&bridge, params).await
    });
    router.handle::<q::VmNetworkSet, _, _>(|bridge, params| async move {
        network_set(&bridge, params).await
    });
    router
        .handle::<q::VmImport, _, _>(|bridge, params| async move { import(&bridge, params).await });
    router
        .handle::<q::VmExport, _, _>(|bridge, params| async move { export(&bridge, params).await });
}

pub(super) fn vm_error_text(error: VmError) -> ApiError {
    let code = match &error {
        VmError::NotFound(_) => p::ErrorCode::NotFound,
        VmError::InvalidConfig(_) | VmError::Unavailable(_) => p::ErrorCode::InvalidParams,
        VmError::Nvx {
            kind: Some(kind), ..
        } if kind == "timed_out" => p::ErrorCode::Timeout,
        _ => p::ErrorCode::Internal,
    };
    let message = match &error {
        VmError::Unavailable(reason) => format!(
            "Máy ảo chưa chạy được trên máy này: {reason}. Hãy kiểm tra Hypervisor Platform (WHP) và gói máy ảo đã cài."
        ),
        VmError::InvalidConfig(reason) => format!("Cấu hình máy ảo không hợp lệ: {reason}"),
        other => other.to_string(),
    };
    error::from_v3(p::RpcError {
        code: code.rpc_code(),
        message,
        data: code,
    })
}

fn invalid_state(message: &str, state: &str) -> ApiError {
    ApiError::new(ErrorCode::InvalidState, message).with_details(ErrorDetails {
        state: Some(state.to_owned()),
        ..ErrorDetails::default()
    })
}

async fn spec_info(bridge: &Bridge, vm_id: &str) -> convert::SpecInfo {
    let manager = Arc::clone(bridge.state.vm.manager());
    let id = vm_id.to_owned();
    let record = tokio::task::spawn_blocking(move || manager.record(&id).ok().flatten())
        .await
        .ok()
        .flatten();
    record.map_or_else(convert::SpecInfo::default, |record| convert::SpecInfo {
        processors: Some(record.spec.processors),
        memory_mib: Some(record.spec.memory_mib),
        disk_gib: u32::try_from(record.spec.scratch_gib).ok(),
    })
}

fn vm_network(value: windagent_vm::VmNetworkPreset) -> q::VmNetworkPreset {
    match value {
        windagent_vm::VmNetworkPreset::Default => q::VmNetworkPreset::Default,
        windagent_vm::VmNetworkPreset::ProxyOnly => q::VmNetworkPreset::ProxyOnly,
        windagent_vm::VmNetworkPreset::Offline => q::VmNetworkPreset::Offline,
    }
}

async fn standalone_status(bridge: &Bridge, machine: &StandaloneMachine) -> q::VmStatus {
    let manager = Arc::clone(bridge.state.vm.manager());
    let key = standalone_key(&machine.name);
    let status = tokio::task::spawn_blocking(move || manager.status(&key).ok())
        .await
        .ok()
        .flatten();
    build_standalone_status(bridge, machine, status)
}

fn build_standalone_status(
    bridge: &Bridge,
    machine: &StandaloneMachine,
    status: Option<HostVmStatus>,
) -> q::VmStatus {
    let spec = spec_of(machine);
    let failed = bridge.vm.error(&machine.name).filter(|_| {
        status
            .as_ref()
            .is_none_or(|value| value.state != VmState::Running)
    });
    let (state, pid, cpu, ram, scratch, work, message) = match status {
        Some(status) => {
            let state = match status.state {
                VmState::Running => q::VmState::Running,
                VmState::Error => q::VmState::Error,
                VmState::Creating => q::VmState::Creating,
                VmState::Attaching => q::VmState::Attaching,
                VmState::Stopped | VmState::NotCreated => q::VmState::Stopped,
            };
            let cpu = status
                .cpu_percent
                .map(|percent| (percent.max(0.0) * 100.0) as u32);
            let state = if failed.is_some() {
                q::VmState::Error
            } else {
                state
            };
            let message = status.message.or_else(|| failed.clone());
            (
                state,
                status.pid,
                cpu,
                status.ram_bytes,
                status.scratch_used_bytes,
                status.work_used_bytes,
                message,
            )
        }
        None => (
            if failed.is_some() {
                q::VmState::Error
            } else {
                q::VmState::Stopped
            },
            None,
            None,
            None,
            None,
            None,
            failed.clone(),
        ),
    };
    q::VmStatus {
        vm_id: machine.name.as_str().into(),
        name: Some(machine.name.clone()),
        session_id: None,
        state,
        pid,
        cpu_percent_x100: cpu,
        ram_bytes: ram.map(SafeU64::new),
        cpus: Some(spec.processors),
        memory_mib: Some(SafeU64::new(machine.memory_mib)),
        disk_gib: Some(SafeU64::new(u64::from(machine.disk_gib))),
        scratch_used_bytes: scratch.map(SafeU64::new),
        work_used_bytes: work.map(SafeU64::new),
        network: vm_network(spec.network),
        root: false,
        message,
        conflicts: Vec::new(),
        features: Vec::new(),
    }
}

/// Trạng thái một máy theo `vm_id`; `host` và máy dùng chung không có trạng
/// thái ở đây.
pub(super) async fn status_of(bridge: &Bridge, vm_id: &str) -> Result<q::VmStatus> {
    if vm_id == "host" {
        return Err(error::unsupported(
            "vm_id",
            "Máy của hệ thống không có trạng thái máy ảo; hãy xem số liệu hoặc nhật ký hoạt động.",
        ));
    }
    if let Some(machine) = bridge.vm.machines.find(vm_id) {
        return Ok(standalone_status(bridge, &machine).await);
    }
    if shared::is_machine_name(&bridge.state, vm_id) {
        return Err(error::unsupported(
            "vm_id",
            "Đây là máy ảo dùng chung; hãy xem trạng thái bằng `vm.shared.status`.",
        ));
    }
    let status: p::VmStatusResult = bridge
        .v3("vm/status", &json!({ "session_id": vm_id }))
        .await?;
    let spec = spec_info(bridge, vm_id).await;
    let name = bridge
        .state
        .session(&vm_id.to_owned().into())
        .and_then(|actor| actor.session.title().ok())
        .filter(|title| !title.is_empty() && title != windagent_agent::session::UNTITLED);
    Ok(convert::status(vm_id, Some(vm_id), name, status, spec))
}

struct ListRow {
    vm_id: String,
    title: Option<String>,
    updated_ms: u64,
    machine: Option<StandaloneMachine>,
}

struct Candidate {
    id: String,
    title: Option<String>,
    updated: u64,
    log_path: Option<String>,
}

async fn list(bridge: &Bridge, params: q::VmListParams) -> Result<q::VmListResult> {
    let watermark = bridge.hub.watermark::<q::VmsTopic>(None);
    let cursor = params
        .cursor
        .as_ref()
        .map(|cursor| parse_cursor(cursor.as_str()))
        .transpose()?;
    let mut rows: Vec<ListRow> = Vec::new();
    let mut seen = HashSet::new();
    if params.workspace_id.is_none() {
        for machine in bridge.vm.machines.all() {
            seen.insert(machine.name.clone());
            rows.push(ListRow {
                vm_id: machine.name.clone(),
                title: Some(machine.name.clone()),
                updated_ms: machine.updated_ms,
                machine: Some(machine),
            });
        }
    }
    let mut candidates: Vec<Candidate> = Vec::new();
    for record in bridge.state.records() {
        let workspace = record.workspace_id.clone();
        let ws = workspace.clone();
        let sessions = bridge
            .state
            .index
            .reader(move |reader| reader.sessions(&ws))
            .await
            .map_err(error::from_code)?;
        for row in sessions {
            if row.parent_session_id.is_some() {
                continue;
            }
            if let Some(filter) = &params.workspace_id
                && filter.0 != workspace.0
            {
                continue;
            }
            let title = (!row.title.is_empty() && row.title != windagent_agent::session::UNTITLED)
                .then_some(row.title);
            candidates.push(Candidate {
                id: row.id.0,
                title,
                updated: u64::try_from(row.updated).unwrap_or(0),
                log_path: Some(row.log_path),
            });
        }
    }
    let loaded: HashSet<String> = super::loaded_vm_sessions(bridge)
        .into_iter()
        .map(|(id, _, _)| id)
        .collect();
    let manager = Arc::clone(bridge.state.vm.manager());
    let filtered = tokio::task::spawn_blocking(move || {
        let mut kept = Vec::new();
        for candidate in candidates {
            let loaded_here = loaded.contains(&candidate.id);
            let proxy = candidate
                .log_path
                .as_deref()
                .is_some_and(|path| crate::vm_session::has_proxy_metadata(Path::new(path)));
            let has_record =
                !loaded_here && !proxy && manager.record(&candidate.id).ok().flatten().is_some();
            if loaded_here || proxy || has_record {
                kept.push(candidate);
            }
        }
        kept
    })
    .await
    .map_err(error::internal)?;
    for candidate in filtered {
        if !seen.insert(candidate.id.clone()) {
            continue;
        }
        rows.push(ListRow {
            vm_id: candidate.id,
            title: candidate.title,
            updated_ms: candidate.updated,
            machine: None,
        });
    }
    for (id, title, updated) in super::loaded_vm_sessions(bridge) {
        if !seen.insert(id.clone()) {
            continue;
        }
        let workspace = bridge
            .state
            .session(&id.to_owned().into())
            .map(|actor| actor.workspace_id.0.clone())
            .unwrap_or_default();
        if let Some(filter) = &params.workspace_id
            && filter.0 != workspace
        {
            continue;
        }
        rows.push(ListRow {
            vm_id: id,
            title,
            updated_ms: updated,
            machine: None,
        });
    }
    rows.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| b.vm_id.cmp(&a.vm_id))
    });
    if let Some((at, id)) = cursor {
        rows.retain(|row| row.updated_ms < at || (row.updated_ms == at && row.vm_id < id));
    }
    let limit = session::page_size(params.limit);
    let has_more = rows.len() > limit;
    rows.truncate(limit);
    let mut items = Vec::new();
    for row in &rows {
        let vm = match &row.machine {
            Some(machine) => standalone_status(bridge, machine).await,
            None => match status_of(bridge, &row.vm_id).await {
                Ok(status) => status,
                Err(_) => continue,
            },
        };
        items.push(q::VmSummary {
            title: row.title.clone(),
            updated_ms: SafeU64::new(row.updated_ms),
            vm,
        });
    }
    let next_cursor = if has_more {
        rows.last()
            .map(|row| Cursor::from(format!("{}|{}", row.updated_ms, row.vm_id)))
    } else {
        None
    };
    Ok(q::VmListResult {
        items,
        host: host_machine(&bridge.state),
        next_cursor,
        watermark,
    })
}

fn parse_cursor(cursor: &str) -> Result<(u64, String)> {
    let (at, id) = cursor.split_once('|').ok_or_else(session::bad_cursor)?;
    let at = at.parse::<u64>().map_err(|_| session::bad_cursor())?;
    Ok((at, id.to_owned()))
}

fn validate_values(vcpus: u32, memory_mib: u64, disk_gib: Option<u32>) -> Result<()> {
    if !matches!(vcpus, 1 | 2 | 4 | 8) {
        return Err(error::invalid("vcpus", "Số nhân chỉ nhận 1, 2, 4 hoặc 8."));
    }
    if memory_mib < 512 {
        return Err(error::invalid("memory_mib", "Cần ít nhất 512 MiB RAM."));
    }
    if !memory_mib.is_multiple_of(128) {
        return Err(error::invalid("memory_mib", "RAM phải là bội của 128 MiB."));
    }
    if let Some(disk_gib) = disk_gib
        && !(1..=1024).contains(&disk_gib)
    {
        return Err(error::invalid("disk_gib", "Đĩa phải từ 1 đến 1024 GiB."));
    }
    Ok(())
}

async fn create(bridge: &Bridge, params: q::VmCreateParams) -> Result<q::VmStatus> {
    let name = params.name.trim().to_owned();
    if name.is_empty() || name == "host" {
        return Err(error::invalid(
            "name",
            "Tên máy phải khác rỗng và không được là `host`.",
        ));
    }
    validate_values(params.vcpus, params.memory_mib.get(), Some(params.disk_gib))?;
    let machine = StandaloneMachine {
        name: name.clone(),
        vcpus: params.vcpus,
        memory_mib: params.memory_mib.get(),
        disk_gib: params.disk_gib,
        network: "default".to_owned(),
        updated_ms: now(),
    };
    let machines = Arc::clone(&bridge.vm.machines);
    let state = Arc::clone(&bridge.state);
    let conflict_name = name.clone();
    let machine_for_insert = machine.clone();
    let result = tokio::task::spawn_blocking(move || {
        machines.create(machine_for_insert, || {
            if shared::is_machine_name(&state, &conflict_name) {
                return true;
            }
            let session_machine =
                state
                    .session(&conflict_name.clone().into())
                    .is_some_and(|actor| {
                        actor.session.vm_exec().is_some()
                            || crate::vm_session::has_proxy_metadata(Path::new(
                                actor.session.log_path(),
                            ))
                    });
            if session_machine {
                return true;
            }
            state
                .vm
                .manager()
                .record(&conflict_name)
                .ok()
                .flatten()
                .is_some()
        })
    })
    .await
    .map_err(error::internal)?;
    match result {
        Ok(()) => {}
        Err(CreateError::Exists) => {
            return Err(ApiError::new(
                ErrorCode::AlreadyExists,
                "Đã có máy cùng tên.",
            ));
        }
        Err(CreateError::Storage(cause)) => return Err(error::internal(cause)),
    }
    bridge.vm.ensure_measured(bridge, &name);
    let status = standalone_status(bridge, &machine).await;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

async fn start(bridge: &Arc<Bridge>, params: q::VmIdParams) -> Result<q::VmStatus> {
    let vm_id = params.vm_id.0;
    let _busy = bridge.vm.begin(&vm_id);
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        return start_standalone(bridge, machine).await;
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    let actor = crate::rpc::handlers::require_session(&bridge.state, &vm_id.clone().into())
        .await
        .map_err(error::from_code)?;
    if crate::vm_session::has_proxy_metadata(actor.session.log_path()) {
        return Err(error::unsupported(
            "vm_id",
            "Phiên này chạy trong máy ảo dùng chung; hãy khởi động máy ảo bằng `vm.shared.start`.",
        ));
    }
    let started = bridge
        .state
        .vm
        .start_session_machine(&bridge.state, &actor)
        .await;
    match started {
        Ok(()) => {}
        Err(code) => {
            let status = status_of(bridge, &vm_id).await.ok();
            let fake =
                status.unwrap_or_else(|| failed_status(&vm_id, "Máy ảo không khởi động được."));
            super::machine_failed(bridge, &fake, "Máy ảo không khởi động được.");
            return Err(error::from_code(code));
        }
    }
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.ensure_measured(bridge, &vm_id);
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

fn failed_status(vm_id: &str, message: &str) -> q::VmStatus {
    q::VmStatus {
        vm_id: vm_id.into(),
        name: None,
        session_id: Some(vm_id.into()),
        state: q::VmState::Error,
        pid: None,
        cpu_percent_x100: None,
        ram_bytes: None,
        cpus: None,
        memory_mib: None,
        disk_gib: None,
        scratch_used_bytes: None,
        work_used_bytes: None,
        network: q::VmNetworkPreset::Default,
        root: false,
        message: Some(message.to_owned()),
        conflicts: Vec::new(),
        features: Vec::new(),
    }
}

async fn start_standalone(bridge: &Arc<Bridge>, machine: StandaloneMachine) -> Result<q::VmStatus> {
    let status = standalone_status(bridge, &machine).await;
    if status.state == q::VmState::Running {
        return Err(invalid_state("Máy đang chạy.", "running"));
    }
    let key = standalone_key(&machine.name);
    let spec: VmSpec = spec_of(&machine);
    let manager = Arc::clone(bridge.state.vm.manager());
    let key_for_boot = key.clone();
    let boot = tokio::task::spawn_blocking(move || -> std::result::Result<(), VmError> {
        let paths = manager.paths(&key_for_boot)?;
        let shares = vec![ShareSpec::new(paths.work_dir(), "/work")];
        manager.ensure_vm(&key_for_boot, &spec, &shares).map(|_| ())
    })
    .await
    .map_err(error::internal)?;
    if let Err(cause) = boot {
        let message = cause.to_string();
        bridge.vm.set_error(&machine.name, message);
        let failed = standalone_status(bridge, &machine).await;
        bridge.vm.publish_status(bridge, &failed);
        super::machine_failed(bridge, &failed, "Máy ảo không khởi động được.");
        return Err(vm_error_text(cause));
    }
    bridge.vm.clear_error(&machine.name);
    bridge.vm.ensure_measured(bridge, &machine.name);
    let status = standalone_status(bridge, &machine).await;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

async fn stop(bridge: &Arc<Bridge>, params: q::VmIdParams) -> Result<q::VmStatus> {
    let vm_id = params.vm_id.0;
    let _busy = bridge.vm.begin(&vm_id);
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        let status = standalone_status(bridge, &machine).await;
        if status.state != q::VmState::Running {
            return Err(invalid_state("Máy đã tắt.", "stopped"));
        }
        let key = standalone_key(&vm_id);
        let manager = Arc::clone(bridge.state.vm.manager());
        tokio::task::spawn_blocking(move || manager.stop(&key, Duration::from_secs(30)))
            .await
            .map_err(error::internal)?
            .map_err(vm_error_text)?;
        let status = standalone_status(bridge, &machine).await;
        bridge.vm.publish_status(bridge, &status);
        return Ok(status);
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    let _: p::VmStopResult = bridge
        .v3("vm/stop", &json!({ "session_id": vm_id, "force": false }))
        .await?;
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

async fn kill(bridge: &Arc<Bridge>, params: q::VmIdParams) -> Result<q::VmStatus> {
    let vm_id = params.vm_id.0;
    let _busy = bridge.vm.begin(&vm_id);
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        let key = standalone_key(&vm_id);
        let manager = Arc::clone(bridge.state.vm.manager());
        tokio::task::spawn_blocking(move || manager.kill(&key))
            .await
            .map_err(error::internal)?
            .map_err(vm_error_text)?;
        let status = standalone_status(bridge, &machine).await;
        bridge.vm.publish_status(bridge, &status);
        return Ok(status);
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    bridge
        .v3::<_, p::VmKillResult>("vm/kill", &json!({ "session_id": vm_id }))
        .await?;
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

async fn delete(bridge: &Arc<Bridge>, params: q::VmDeleteParams) -> Result<Empty> {
    let vm_id = params.vm_id.0;
    let _busy = bridge.vm.begin(&vm_id);
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        let key = standalone_key(&vm_id);
        let manager = Arc::clone(bridge.state.vm.manager());
        let delete_data = params.delete_data;
        tokio::task::spawn_blocking(move || manager.delete(&key, delete_data))
            .await
            .map_err(error::internal)?
            .map_err(vm_error_text)?;
        bridge.vm.machines.remove(&vm_id).map_err(error::internal)?;
        bridge.vm.metrics.remove(&vm_id);
        bridge.vm.forget_measured(&vm_id);
        bridge.vm.clear_error(&vm_id);
        bridge.vm.publish_deleted(bridge, &vm_id);
        let _ = machine;
        return Ok(Empty {});
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    bridge
        .v3::<_, Value>(
            "vm/delete",
            &json!({ "session_id": vm_id, "delete_data": params.delete_data }),
        )
        .await?;
    bridge.settled().await;
    bridge.vm.metrics.remove(&vm_id);
    bridge.vm.forget_measured(&vm_id);
    bridge.vm.publish_deleted(bridge, &vm_id);
    Ok(Empty {})
}

async fn resize(bridge: &Arc<Bridge>, params: q::VmResizeParams) -> Result<q::VmStatus> {
    let vm_id = params.vm_id.0;
    let _busy = bridge.vm.begin(&vm_id);
    if let Some(mut machine) = bridge.vm.machines.find(&vm_id) {
        validate_values(params.vcpu, params.ram_mib.get(), None)?;
        let status = standalone_status(bridge, &machine).await;
        if status.state == q::VmState::Running {
            return Err(invalid_state(
                "Hãy dừng máy trước khi đổi số nhân hoặc RAM.",
                "running",
            ));
        }
        machine.vcpus = params.vcpu;
        machine.memory_mib = params.ram_mib.get();
        machine.updated_ms = now();
        let updated = machine.clone();
        bridge
            .vm
            .machines
            .upsert(machine)
            .map_err(error::internal)?;
        let status = standalone_status(bridge, &updated).await;
        bridge.vm.publish_status(bridge, &status);
        return Ok(status);
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    bridge
        .v3::<_, p::VmResizeResult>(
            "vm/resize",
            &json!({
                "session_id": vm_id,
                "vcpu": params.vcpu,
                "ram_mib": params.ram_mib.get(),
            }),
        )
        .await?;
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

async fn standalone_resources(bridge: &Bridge, machine: &StandaloneMachine) -> q::VmResources {
    let status = standalone_status(bridge, machine).await;
    let running = status.state == q::VmState::Running;
    q::VmResources {
        vm_id: machine.name.as_str().into(),
        running,
        online_vcpu: running.then_some(machine.vcpus),
        max_vcpu: machine.vcpus,
        mem_total_mib: None,
        mem_available_mib: None,
        mem_target_mib: SafeU64::new(machine.memory_mib),
        mem_min_mib: SafeU64::new(machine.memory_mib),
        mem_capacity_mib: SafeU64::new(machine.memory_mib),
        autoscale_cpu: true,
        autoscale_memory: true,
        disk_total_bytes: None,
        disk_free_bytes: None,
        session_usage: None,
    }
}

async fn resource_get(bridge: &Bridge, params: q::VmIdParams) -> Result<q::VmResources> {
    let vm_id = params.vm_id.0;
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        return Ok(standalone_resources(bridge, &machine).await);
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    let result: p::VmResourcesResult = bridge
        .v3("vm/resources", &json!({ "session_id": vm_id }))
        .await?;
    Ok(convert::resources(&vm_id, result))
}

async fn resource_set(bridge: &Bridge, params: q::VmResourceSetParams) -> Result<q::VmResources> {
    let vm_id = params.vm_id.0;
    if let Some(mut machine) = bridge.vm.machines.find(&vm_id) {
        let status = standalone_status(bridge, &machine).await;
        if status.state == q::VmState::Running {
            return Err(invalid_state(
                "Hãy dừng máy trước khi đổi số nhân hoặc RAM.",
                "running",
            ));
        }
        let vcpus = params.vcpu.unwrap_or(machine.vcpus);
        let memory = params.memory_mib.map_or(machine.memory_mib, |v| v.get());
        validate_values(vcpus, memory, None)?;
        machine.vcpus = vcpus;
        machine.memory_mib = memory;
        machine.updated_ms = now();
        bridge
            .vm
            .machines
            .upsert(machine.clone())
            .map_err(error::internal)?;
        return Ok(standalone_resources(bridge, &machine).await);
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    let session_id = params
        .session_id
        .as_ref()
        .map_or_else(|| vm_id.clone(), |id| id.0.clone());
    let result: p::VmResourcesResult = bridge
        .v3(
            "vm/resources_set",
            &json!({
                "session_id": session_id,
                "vcpu": params.vcpu,
                "memory_mib": params.memory_mib.map(|v| v.get()),
                "autoscale_cpu": params.autoscale_cpu,
                "autoscale_memory": params.autoscale_memory,
                "session_cpu_limit_percent": params.session_cpu_limit_percent,
                "session_memory_limit_mib": params.session_memory_limit_mib.map(|v| v.get()),
            }),
        )
        .await?;
    let resources = convert::resources(&vm_id, result);
    bridge.hub.publish::<q::VmTopic>(
        Some(&vm_id),
        &q::VmEvent::ResourceUpdated(resources.clone()),
    );
    Ok(resources)
}

async fn network_set(bridge: &Bridge, params: q::VmNetworkSetParams) -> Result<q::VmStatus> {
    let vm_id = params.vm_id.0;
    if let Some(mut machine) = bridge.vm.machines.find(&vm_id) {
        machine.network = network_name(params.preset).to_owned();
        machine.updated_ms = now();
        bridge
            .vm
            .machines
            .upsert(machine.clone())
            .map_err(error::internal)?;
        let status = standalone_status(bridge, &machine).await;
        bridge.vm.publish_status(bridge, &status);
        return Ok(status);
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    bridge
        .v3::<_, p::VmSetNetworkResult>(
            "vm/set_network",
            &json!({
                "session_id": vm_id,
                "preset": convert::v3_network(params.preset),
                "proxy_port": params.proxy_port,
            }),
        )
        .await?;
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

fn job_vm_id(bridge: &Bridge, vm_id: &str) -> Result<String> {
    if vm_id == "host" || bridge.vm.machines.contains(vm_id) {
        return Err(not_session());
    }
    Ok(vm_id.to_owned())
}

async fn import(bridge: &Arc<Bridge>, params: q::VmIdParams) -> Result<JobAccepted> {
    let vm_id = job_vm_id(bridge, &params.vm_id.0)?;
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(
        jobs.start::<q::VmImport, _, _>("Nhập thay đổi từ máy ảo", move |_handle| async move {
            let params = json!({ "session_id": vm_id });
            let result: p::VmImportResult = worker.v3("vm/import", &params).await?;
            Ok(q::VmImportResult {
                files_changed: u32::try_from(result.files_changed.get()).unwrap_or(u32::MAX),
                files_deleted: u32::try_from(result.files_deleted.get()).unwrap_or(u32::MAX),
                conflicts: result.conflicts,
            })
        }),
    )
}

async fn export(bridge: &Arc<Bridge>, params: q::VmIdParams) -> Result<JobAccepted> {
    let vm_id = job_vm_id(bridge, &params.vm_id.0)?;
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(jobs.start::<q::VmExport, _, _>(
        "Xuất thay đổi ra thư mục làm việc",
        move |_handle| async move {
            let params = json!({ "session_id": vm_id });
            let result: p::VmExportResult = worker.v3("vm/export", &params).await?;
            Ok(q::VmExportResult {
                files_changed: u32::try_from(result.files_changed.get()).unwrap_or(u32::MAX),
            })
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn machine_sizes_are_checked_the_same_everywhere() {
        assert!(validate_values(2, 1024, Some(8)).is_ok());
        for vcpus in [0, 3, 5] {
            assert!(validate_values(vcpus, 1024, None).is_err(), "{vcpus}");
        }
        for memory in [0, 511, 1000, 513] {
            assert!(validate_values(2, memory, None).is_err(), "{memory}");
        }
        assert!(validate_values(2, 1024, Some(0)).is_err());
        assert!(validate_values(2, 1024, Some(2048)).is_err());
    }
}
