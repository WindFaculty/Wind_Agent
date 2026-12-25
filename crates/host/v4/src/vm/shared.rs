//! Máy ảo dùng chung nhiều phiên: `vm.shared.*`, và phần của `vm.*` khi
//! `vm_id` là tên của nó.

use std::sync::Arc;
use std::time::Duration;

use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::system::Progress;
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::{SafeU64, SessionId};
use windagent_rpc::Router;
use windagent_vm_api::{AgentVmTemplateState, VmGuiTemplateState, shared_machine_name};

use super::super::{Bridge, Result, error};
use super::convert;
use super::core::invalid_state;
use windagent_host_base::base::Base;
use windagent_host_machines::vm::ops as vm_ops;

pub(super) const TITLE: &str = "Máy ảo dùng chung";

pub fn name(bridge: &Bridge) -> String {
    let settings = bridge.state.settings_snapshot();
    let configured = settings
        .agent_vm
        .as_ref()
        .and_then(|cfg| cfg.vm_name.as_deref());
    shared_machine_name(configured)
}

pub fn is_machine_name(state: &Base, vm_id: &str) -> bool {
    let settings = state.settings_snapshot();
    let configured = settings
        .agent_vm
        .as_ref()
        .and_then(|cfg| cfg.vm_name.as_deref());
    shared_machine_name(configured) == vm_id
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
    let status: windagent_vm_api::AgentVmStatusResult = vm_ops::shared::status(
        &bridge.state,
        windagent_vm_api::AgentVmStatusParams {
            name: Some(name.to_owned()),
        },
    )
    .await
    .map_err(error::from_failure)?;
    Ok(convert::shared(status))
}

pub(super) async fn status(bridge: &Bridge, name: &str) -> Result<q::VmStatus> {
    Ok(machine(bridge, &read(bridge, name).await?))
}

pub(super) async fn start(bridge: &Bridge, name: &str) -> Result<q::VmStatus> {
    if read(bridge, name).await?.state == q::VmState::Running {
        return Err(invalid_state("Máy đang chạy.", "running"));
    }
    let params = windagent_vm_api::AgentVmStartParams {
        name: Some(name.to_owned()),
        processors: None,
        memory_mib: None,
        disk_gib: None,
    };
    changed(bridge, vm_ops::shared::start(&bridge.state, params).await)
}

pub(super) async fn stop(bridge: &Bridge, name: &str, force: bool) -> Result<q::VmStatus> {
    let state = read(bridge, name).await?.state;
    let already_stopped = if force {
        matches!(state, q::VmState::Stopped | q::VmState::NotCreated)
    } else {
        state != q::VmState::Running
    };
    if already_stopped {
        return Err(invalid_state("Máy đã tắt.", "stopped"));
    }
    let params = windagent_vm_api::AgentVmStopParams {
        name: Some(name.to_owned()),
        force,
    };
    changed(bridge, vm_ops::shared::stop(&bridge.state, params).await)
}

pub(super) async fn resize(
    bridge: &Bridge,
    name: &str,
    processors: Option<u32>,
    memory_mib: Option<u64>,
) -> Result<q::VmStatus> {
    let params = windagent_vm_api::AgentVmSetResourcesParams {
        name: Some(name.to_owned()),
        processors: processors.map(convert::wide),
        memory_mib: memory_mib.map(windagent_types::SafeU64::saturating),
    };
    changed(
        bridge,
        vm_ops::shared::set_resources(&bridge.state, params).await,
    )
}

fn changed(
    bridge: &Bridge,
    result: std::result::Result<windagent_vm_api::AgentVmStatusResult, windagent_types::Failure>,
) -> Result<q::VmStatus> {
    let result = result.map_err(error::from_failure)?;
    let vm = convert::shared(result);
    bridge.vm.publish_shared(bridge, &vm);
    Ok(machine(bridge, &vm))
}

pub(super) async fn resources(bridge: &Bridge, name: &str) -> Result<q::VmResources> {
    let vm = read(bridge, name).await?;
    let settings = bridge
        .state
        .settings_snapshot()
        .agent_vm
        .unwrap_or_default();
    let capacity = windagent_vm::memory::agent_memory_capacity_mib(vm.memory_mib.get());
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
        autoscale_cpu: settings.autoscale_cpu,
        autoscale_memory: settings.autoscale_memory,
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
    let actor = bridge
        .state
        .open_session(&session_id.0.clone().into())
        .await
        .map_err(error::from_code)?;
    match windagent_host_machines::vm::session::shared_vm_name(&bridge.state, &actor).await {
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
    if read(bridge, name).await?.state != q::VmState::Running {
        return Err(invalid_state("Máy ảo dùng chung đang tắt.", "stopped"));
    }
    let shared = &bridge.state.vm.shared;
    let template = shared.gui_template(name.to_owned(), false).await;
    let template = template.map_err(error::from_failure)?;
    let refusal = match template.state {
        VmGuiTemplateState::Ready => return Ok(()),
        VmGuiTemplateState::Building => return Err(invalid_state(INSTALLING, "building")),
        VmGuiTemplateState::Missing => invalid_state(INSTALLING, "building"),
        VmGuiTemplateState::Failed => invalid_state(
            &format!(
                "Lần cài màn hình trước bị lỗi: {}. Đang cài lại; hãy mở lại sau vài phút.",
                template.message.unwrap_or_default()
            ),
            "building",
        ),
    };
    let building = shared.gui_template(name.to_owned(), true).await;
    building.map_err(error::from_failure)?;
    Err(refusal)
}

const INSTALLING: &str =
    "Máy ảo dùng chung đang cài gói màn hình, chỉ cần một lần. Hãy mở lại sau vài phút.";

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmSharedStatus, _, _>(|bridge, params| async move {
        let name = shared_machine_name(params.name.as_deref());
        let watermark = bridge.hub.watermark::<q::VmTopic>(Some(&name));
        let result: windagent_vm_api::AgentVmStatusResult = vm_ops::shared::status(
            &bridge.state,
            windagent_vm_api::AgentVmStatusParams { name: params.name },
        )
        .await
        .map_err(error::from_failure)?;
        let vm = convert::shared(result);
        bridge.vm.publish_shared(&bridge, &vm);
        Ok(q::SharedVmStatusResult { vm, watermark })
    });
    router.handle::<q::VmSharedStart, _, _>(|bridge, params| async move {
        let name = shared_machine_name(params.name.as_deref());
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedStart, _, _>(
            "Khởi động máy ảo dùng chung",
            move |_handle| async move {
                let _busy = worker.vm.begin(&name);
                let _: windagent_vm_api::AgentVmStatusResult = vm_ops::shared::start(
                    &worker.state,
                    windagent_vm_api::AgentVmStartParams {
                        name: params.name,
                        processors: params.processors.map(convert::wide),
                        memory_mib: params.memory_mib.map(super::super::convert::domain_num),
                        disk_gib: params.disk_gib.map(convert::wide),
                    },
                )
                .await
                .map_err(error::from_failure)?;
                refresh(&worker, Some(name.clone())).await;
                Ok(q::VmSharedStartResult { name })
            },
        ))
    });
    router.handle::<q::VmSharedStop, _, _>(|bridge, params| async move {
        let name = shared_machine_name(params.name.as_deref());
        let _busy = bridge.vm.begin(&name);
        let result: windagent_vm_api::AgentVmStatusResult = vm_ops::shared::stop(
            &bridge.state,
            windagent_vm_api::AgentVmStopParams {
                name: params.name,
                force: params.force,
            },
        )
        .await
        .map_err(error::from_failure)?;
        let vm = convert::shared(result);
        bridge.vm.publish_shared(&bridge, &vm);
        Ok(vm)
    });
    router.handle::<q::VmSharedResourceSet, _, _>(|bridge, params| async move {
        let name = shared_machine_name(params.name.as_deref());
        let _busy = bridge.vm.begin(&name);
        let result: windagent_vm_api::AgentVmStatusResult = vm_ops::shared::set_resources(
            &bridge.state,
            windagent_vm_api::AgentVmSetResourcesParams {
                name: params.name,
                processors: params.processors.map(convert::wide),
                memory_mib: params.memory_mib.map(super::super::convert::domain_num),
            },
        )
        .await
        .map_err(error::from_failure)?;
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
                let resolved = shared_machine_name(name.as_deref());
                let _busy = worker.vm.begin(&resolved);
                let _: windagent_vm_api::AgentVmStatusResult = vm_ops::shared::resize_disk(
                    &worker.state,
                    windagent_vm_api::AgentVmResizeDiskParams {
                        name: name.clone(),
                        disk_gib: convert::wide(disk_gib),
                    },
                )
                .await
                .map_err(error::from_failure)?;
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
            move |handle| async move {
                let mut result: windagent_vm_api::AgentVmTemplateResult =
                    vm_ops::shared::build_template(
                        &worker.state,
                        windagent_vm_api::AgentVmBuildTemplateParams {},
                    )
                    .await
                    .map_err(error::from_failure)?;
                let mut last_label: Option<String> = None;
                loop {
                    match result.state {
                        AgentVmTemplateState::Ready => {
                            return Ok(q::VmSharedTemplateBuildResult {
                                version: result.version.unwrap_or_default(),
                                path: result.path.unwrap_or_default(),
                                size_bytes: result
                                    .size_bytes
                                    .map(super::super::convert::num)
                                    .unwrap_or_default(),
                            });
                        }
                        AgentVmTemplateState::Failed => {
                            let message = result
                                .message
                                .filter(|msg| !msg.is_empty())
                                .unwrap_or_else(|| {
                                    "Dựng template nền máy ảo dùng chung thất bại.".to_owned()
                                });
                            return Err(ApiError::new(ErrorCode::Internal, message));
                        }
                        AgentVmTemplateState::Building => {
                            if result.message != last_label {
                                last_label = result.message.clone();
                                handle.progress(Progress {
                                    done: SafeU64::new(0),
                                    total: None,
                                    label: result.message,
                                });
                            }
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            result = vm_ops::shared::template_status(&worker.state)
                                .await
                                .map_err(error::from_failure)?;
                        }
                        AgentVmTemplateState::Missing => {
                            return Err(ApiError::new(
                                ErrorCode::Internal,
                                "Template nền máy ảo dùng chung không còn ở trạng thái dựng.",
                            ));
                        }
                    }
                }
            },
        ))
    });
    router.handle::<q::VmSharedCleanup, _, _>(|bridge, params| async move {
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedCleanup, _, _>(
            "Dọn thư mục phiên cũ trong máy ảo dùng chung",
            move |_handle| async move {
                let result: windagent_vm_api::AgentVmCleanupResult = vm_ops::shared::cleanup(
                    &worker.state,
                    windagent_vm_api::AgentVmCleanupParams {
                        name: params.name,
                        older_than_s: params.older_than_s.map(super::super::convert::domain_num),
                    },
                )
                .await
                .map_err(error::from_failure)?;
                Ok(q::VmSharedCleanupResult {
                    removed: u32::try_from(result.removed.get()).unwrap_or(u32::MAX),
                })
            },
        ))
    });
}

async fn refresh(worker: &Bridge, name: Option<String>) {
    if let Ok(status) = vm_ops::shared::status(
        &worker.state,
        windagent_vm_api::AgentVmStatusParams { name },
    )
    .await
    {
        let vm = convert::shared(status);
        worker.vm.publish_shared(worker, &vm);
    }
}
