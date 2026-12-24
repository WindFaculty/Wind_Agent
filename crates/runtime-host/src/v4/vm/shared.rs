//! Máy ảo dùng chung nhiều phiên: `vm.shared.*`, và phần của `vm.*` khi
//! `vm_id` là tên của nó.

use std::sync::Arc;

use serde_json::json;
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{SafeU64, SessionId};
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::super::{Bridge, Result, error};
use super::convert;
use super::core::invalid_state;
use crate::base::Base;

pub(super) const TITLE: &str = "Máy ảo dùng chung";

pub(crate) fn name(bridge: &Bridge) -> String {
    let settings = bridge.state.settings_snapshot();
    let configured = settings
        .agent_vm
        .as_ref()
        .and_then(|cfg| cfg.vm_name.as_deref());
    windagent_vm_service::shared::AgentVmService::resolve_name(configured)
}

pub(crate) fn is_machine_name(state: &Base, vm_id: &str) -> bool {
    let settings = state.settings_snapshot();
    let configured = settings
        .agent_vm
        .as_ref()
        .and_then(|cfg| cfg.vm_name.as_deref());
    windagent_vm_service::shared::AgentVmService::resolve_name(configured) == vm_id
}

/// Máy dùng chung như một máy trong `vm.list`.
pub(super) fn machine(bridge: &Bridge, vm: &q::SharedVmStatus) -> q::VmStatus {
    let running = vm.state == q::VmState::Running;
    let sample = bridge.vm.metrics.history(&vm.name, None).last().copied();
    let cpu = sample.filter(|_| running).and_then(|s| s.cpu_ratio);
    let used = |total: Option<SafeU64>, free: Option<SafeU64>| {
        Some(total?.get().saturating_sub(free?.get()))
    };
    q::VmStatus {
        vm_id: vm.name.as_str().into(),
        name: Some(TITLE.to_owned()),
        session_id: None,
        state: vm.state,
        pid: vm.pid,
        cpu_percent_x100: cpu.map(|ratio| (ratio.clamp(0.0, 1.0) * 10_000.0) as u32),
        ram_bytes: used(vm.mem_total_mib, vm.mem_available_mib)
            .map(|mib| SafeU64::saturating(mib.saturating_mul(1024 * 1024))),
        cpus: Some(vm.processors),
        memory_mib: Some(vm.memory_mib),
        disk_gib: Some(SafeU64::new(u64::from(vm.disk_gib))),
        scratch_used_bytes: used(vm.disk_total_bytes, vm.disk_free_bytes).map(SafeU64::saturating),
        work_used_bytes: None,
        network: q::VmNetworkPreset::Default,
        root: true,
        message: vm.message.clone(),
        conflicts: Vec::new(),
        features: [q::VmFeatureName::Display, q::VmFeatureName::GuiTools]
            .map(|name| q::VmFeature {
                name,
                supported: true,
                active: running,
                limitation: None,
            })
            .into(),
    }
}

async fn read(bridge: &Bridge, name: &str) -> Result<q::SharedVmStatus> {
    let status: p::AgentVmStatusResult = bridge
        .v3("agent_vm/status", &json!({ "name": name }))
        .await?;
    Ok(convert::shared(status))
}

pub(super) async fn status(bridge: &Bridge, name: &str) -> Result<q::VmStatus> {
    Ok(machine(bridge, &read(bridge, name).await?))
}

pub(super) async fn start(bridge: &Bridge, name: &str) -> Result<q::VmStatus> {
    if read(bridge, name).await?.state == q::VmState::Running {
        return Err(invalid_state("Máy đang chạy.", "running"));
    }
    change(bridge, "agent_vm/start", json!({ "name": name })).await
}

pub(super) async fn stop(bridge: &Bridge, name: &str, force: bool) -> Result<q::VmStatus> {
    if read(bridge, name).await?.state != q::VmState::Running {
        return Err(invalid_state("Máy đã tắt.", "stopped"));
    }
    change(
        bridge,
        "agent_vm/stop",
        json!({ "name": name, "force": force }),
    )
    .await
}

pub(super) async fn resize(
    bridge: &Bridge,
    name: &str,
    processors: Option<u32>,
    memory_mib: Option<u64>,
) -> Result<q::VmStatus> {
    change(
        bridge,
        "agent_vm/set_resources",
        json!({ "name": name, "processors": processors, "memory_mib": memory_mib }),
    )
    .await
}

async fn change(bridge: &Bridge, method: &str, params: serde_json::Value) -> Result<q::VmStatus> {
    let result: p::AgentVmStatusResult = bridge.v3(method, &params).await?;
    let vm = convert::shared(result);
    bridge.vm.publish_shared(bridge, &vm);
    Ok(machine(bridge, &vm))
}

pub(super) async fn resources(bridge: &Bridge, name: &str) -> Result<q::VmResources> {
    let vm = read(bridge, name).await?;
    let (autoscale_cpu, autoscale_memory) = bridge.state.vm.agent_vm().autoscale_flags();
    let capacity = windagent_vm_service::shared::agent_memory_capacity_mib(vm.memory_mib.get());
    Ok(q::VmResources {
        vm_id: vm.name.as_str().into(),
        running: vm.state == q::VmState::Running,
        online_vcpu: vm.online_processors,
        max_vcpu: vm.processors,
        mem_total_mib: vm.mem_total_mib,
        mem_available_mib: vm.mem_available_mib,
        mem_target_mib: vm.mem_total_mib.unwrap_or(vm.memory_mib),
        mem_min_mib: vm.memory_mib,
        mem_capacity_mib: SafeU64::saturating(capacity),
        autoscale_cpu,
        autoscale_memory,
        disk_total_bytes: vm.disk_total_bytes,
        disk_free_bytes: vm.disk_free_bytes,
        session_usage: None,
    })
}

/// Phiên có màn hình được hỏi tới. Mỗi phiên trong máy dùng chung có một màn
/// hình riêng nên phải nói rõ phiên nào.
pub(super) async fn screen_owner(
    bridge: &Bridge,
    name: &str,
    session_id: Option<SessionId>,
) -> Result<SessionId> {
    let Some(session_id) = session_id else {
        return Err(error::invalid(
            "session_id",
            "Mỗi phiên trong máy ảo dùng chung có một màn hình riêng; hãy chọn phiên.",
        ));
    };
    let actor = crate::rpc::handlers::require_session(&bridge.state, &session_id.0.clone().into())
        .await
        .map_err(error::from_code)?;
    match crate::vm::session::shared_vm_name(&bridge.state, &actor).await {
        Some(vm_name) if vm_name == name => Ok(session_id),
        _ => Err(error::invalid(
            "session_id",
            "Phiên này không chạy trong máy ảo dùng chung.",
        )),
    }
}

/// Màn hình cần gói giao diện đã cài trong máy. Chưa có thì bắt đầu cài và nói
/// ngay, thay vì để người xem chờ một màn hình trống.
pub(super) async fn require_desktop(bridge: &Bridge, name: &str) -> Result<()> {
    use windagent_vm_service::service::GuiTemplateState;
    if read(bridge, name).await?.state != q::VmState::Running {
        return Err(invalid_state("Máy ảo dùng chung đang tắt.", "stopped"));
    }
    let agent_vm = bridge.state.vm.agent_vm();
    match agent_vm.shared_gui_template(name, false).await.state {
        GuiTemplateState::Ready => Ok(()),
        GuiTemplateState::Building { .. } => Err(invalid_state(INSTALLING, "building")),
        GuiTemplateState::Missing => {
            agent_vm.shared_gui_template(name, true).await;
            Err(invalid_state(INSTALLING, "building"))
        }
        GuiTemplateState::Failed { message } => {
            agent_vm.shared_gui_template(name, true).await;
            Err(invalid_state(
                &format!(
                    "Lần cài màn hình trước bị lỗi: {message}. Đang cài lại; hãy mở lại sau vài phút."
                ),
                "building",
            ))
        }
    }
}

const INSTALLING: &str =
    "Máy ảo dùng chung đang cài gói màn hình, chỉ cần một lần. Hãy mở lại sau vài phút.";

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmSharedStatus, _, _>(|bridge, params| async move {
        let name =
            windagent_vm_service::shared::AgentVmService::resolve_name(params.name.as_deref());
        let watermark = bridge.hub.watermark::<q::VmTopic>(Some(&name));
        let result: p::AgentVmStatusResult = bridge
            .v3("agent_vm/status", &json!({ "name": params.name }))
            .await?;
        let vm = convert::shared(result);
        bridge.vm.publish_shared(&bridge, &vm);
        Ok(q::SharedVmStatusResult { vm, watermark })
    });
    router.handle::<q::VmSharedStart, _, _>(|bridge, params| async move {
        let name =
            windagent_vm_service::shared::AgentVmService::resolve_name(params.name.as_deref());
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedStart, _, _>(
            "Khởi động máy ảo dùng chung",
            move |_handle| async move {
                let _busy = worker.vm.begin(&name);
                let params = json!({
                    "name": params.name,
                    "processors": params.processors,
                    "memory_mib": params.memory_mib,
                    "disk_gib": params.disk_gib,
                });
                let _: p::AgentVmStatusResult = worker.v3("agent_vm/start", &params).await?;
                refresh(&worker, Some(name.clone())).await;
                Ok(q::VmSharedStartResult { name })
            },
        ))
    });
    router.handle::<q::VmSharedStop, _, _>(|bridge, params| async move {
        let name =
            windagent_vm_service::shared::AgentVmService::resolve_name(params.name.as_deref());
        let _busy = bridge.vm.begin(&name);
        let result: p::AgentVmStatusResult = bridge
            .v3(
                "agent_vm/stop",
                &json!({ "name": params.name, "force": params.force }),
            )
            .await?;
        let vm = convert::shared(result);
        bridge.vm.publish_shared(&bridge, &vm);
        Ok(vm)
    });
    router.handle::<q::VmSharedResourceSet, _, _>(|bridge, params| async move {
        let name =
            windagent_vm_service::shared::AgentVmService::resolve_name(params.name.as_deref());
        let _busy = bridge.vm.begin(&name);
        let result: p::AgentVmStatusResult = bridge
            .v3(
                "agent_vm/set_resources",
                &json!({
                    "name": params.name,
                    "processors": params.processors,
                    "memory_mib": params.memory_mib,
                }),
            )
            .await?;
        let vm = convert::shared(result);
        bridge.vm.publish_shared(&bridge, &vm);
        Ok(vm)
    });
    router.handle::<q::VmSharedDiskResize, _, _>(|bridge, params| async move {
        let disk_gib = params.disk_gib;
        let name = params.name.clone();
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedDiskResize, _, _>(
            "Nới đĩa máy ảo dùng chung",
            move |_handle| async move {
                let resolved =
                    windagent_vm_service::shared::AgentVmService::resolve_name(name.as_deref());
                let _busy = worker.vm.begin(&resolved);
                let _: p::AgentVmStatusResult = worker
                    .v3(
                        "agent_vm/resize_disk",
                        &json!({ "name": name, "disk_gib": disk_gib }),
                    )
                    .await?;
                refresh(&worker, name.clone()).await;
                Ok(q::VmSharedDiskResizeResult { disk_gib })
            },
        ))
    });
    register_templates(router);
}

fn register_templates(router: &mut Router<Bridge>) {
    router.handle::<q::VmSharedTemplateBuild, _, _>(|bridge, _params| async move {
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedTemplateBuild, _, _>(
            "Dựng template nền máy ảo dùng chung",
            move |_handle| async move {
                let result: p::AgentVmTemplateResult =
                    worker.v3("agent_vm/build_template", &json!({})).await?;
                Ok(q::VmSharedTemplateBuildResult {
                    version: result.version.unwrap_or_default(),
                    path: result.path.unwrap_or_default(),
                    size_bytes: result
                        .size_bytes
                        .map(super::super::convert::num)
                        .unwrap_or_default(),
                })
            },
        ))
    });
    router.handle::<q::VmSharedCleanup, _, _>(|bridge, params| async move {
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedCleanup, _, _>(
            "Dọn thư mục phiên cũ trong máy ảo dùng chung",
            move |_handle| async move {
                let result: p::AgentVmCleanupResult = worker
                    .v3(
                        "agent_vm/cleanup",
                        &json!({
                            "name": params.name,
                            "older_than_s": params.older_than_s.map(|v| v.get()),
                        }),
                    )
                    .await?;
                Ok(q::VmSharedCleanupResult {
                    removed: u32::try_from(result.removed.get()).unwrap_or(u32::MAX),
                })
            },
        ))
    });
}

async fn refresh(worker: &Bridge, name: Option<String>) {
    if let Ok(status) = worker
        .v3::<_, p::AgentVmStatusResult>("agent_vm/status", &json!({ "name": name }))
        .await
    {
        let vm = convert::shared(status);
        worker.vm.publish_shared(worker, &vm);
    }
}
