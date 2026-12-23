//! Máy ảo dùng chung nhiều phiên (`vm.shared.*`).

use std::sync::Arc;

use serde_json::json;
use windagent_api_v4::ns::vm as q;
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::super::Bridge;
use super::convert;

pub(crate) fn name(bridge: &Bridge) -> String {
    let settings = bridge.state.settings_snapshot();
    let configured = settings
        .agent_vm
        .as_ref()
        .and_then(|cfg| cfg.vm_name.as_deref());
    crate::agent_vm::AgentVmService::resolve_name(configured)
}

pub(crate) fn is_machine_name(state: &crate::state::HostState, vm_id: &str) -> bool {
    let settings = state.settings_snapshot();
    let configured = settings
        .agent_vm
        .as_ref()
        .and_then(|cfg| cfg.vm_name.as_deref());
    crate::agent_vm::AgentVmService::resolve_name(configured) == vm_id
}

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmSharedStatus, _, _>(|bridge, params| async move {
        let name = crate::agent_vm::AgentVmService::resolve_name(params.name.as_deref());
        let watermark = bridge.hub.watermark::<q::VmTopic>(Some(&name));
        let result: p::AgentVmStatusResult = bridge
            .v3("agent_vm/status", &json!({ "name": params.name }))
            .await?;
        let vm = convert::shared(result);
        bridge.vm.publish_shared(&bridge, &vm);
        Ok(q::SharedVmStatusResult { vm, watermark })
    });
    router.handle::<q::VmSharedStart, _, _>(|bridge, params| async move {
        let name = crate::agent_vm::AgentVmService::resolve_name(params.name.as_deref());
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedStart, _, _>(
            "Khởi động máy ảo dùng chung",
            move |mut handle| async move {
                let params = json!({
                    "name": params.name,
                    "processors": params.processors,
                    "memory_mib": params.memory_mib,
                    "disk_gib": params.disk_gib,
                });
                let call = async {
                    let _: p::AgentVmStatusResult = worker.v3("agent_vm/start", &params).await?;
                    if let Ok(status) = worker
                        .v3::<_, p::AgentVmStatusResult>(
                            "agent_vm/status",
                            &json!({ "name": name }),
                        )
                        .await
                    {
                        let vm = convert::shared(status);
                        worker.vm.publish_shared(&worker, &vm);
                    }
                    Ok(q::VmSharedStartResult { name })
                };
                tokio::select! {
                    done = call => done,
                    () = handle.cancelled() => Ok(q::VmSharedStartResult {
                        name: String::new(),
                    }),
                }
            },
        ))
    });
    router.handle::<q::VmSharedStop, _, _>(|bridge, params| async move {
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
            move |mut handle| async move {
                let call = async {
                    let _: p::AgentVmStatusResult = worker
                        .v3(
                            "agent_vm/resize_disk",
                            &json!({ "name": name, "disk_gib": disk_gib }),
                        )
                        .await?;
                    refresh(&worker, name.clone()).await;
                    Ok(q::VmSharedDiskResizeResult { disk_gib })
                };
                tokio::select! {
                    done = call => done,
                    () = handle.cancelled() => Ok(q::VmSharedDiskResizeResult { disk_gib: 0 }),
                }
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
            move |mut handle| async move {
                let call = async {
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
                };
                tokio::select! {
                    done = call => done,
                    () = handle.cancelled() => Ok(q::VmSharedTemplateBuildResult {
                        version: String::new(),
                        path: String::new(),
                        size_bytes: windagent_api_v4::value::SafeU64::new(0),
                    }),
                }
            },
        ))
    });
    router.handle::<q::VmSharedCleanup, _, _>(|bridge, params| async move {
        let worker = Arc::clone(&bridge);
        Ok(bridge.jobs.start::<q::VmSharedCleanup, _, _>(
            "Dọn thư mục phiên cũ trong máy ảo dùng chung",
            move |mut handle| async move {
                let call = async {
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
                };
                tokio::select! {
                    done = call => done,
                    () = handle.cancelled() => Ok(q::VmSharedCleanupResult { removed: 0 }),
                }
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
