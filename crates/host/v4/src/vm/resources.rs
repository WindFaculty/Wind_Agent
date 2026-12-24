//! Tài nguyên, mạng và cỡ máy của máy ảo đứng riêng.

use std::sync::Arc;

use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::SafeU64;
use windagent_rpc::Router;

use super::super::{Bridge, Result, error};
use super::core::{invalid_state, standalone_status, status_of};
use super::store::{StandaloneMachine, network_name, now};
use super::{convert, not_session, shared};
use windagent_host_machines::vm::ops as vm_ops;

pub fn register(router: &mut Router<Bridge>) {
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
}

pub(super) fn validate_values(vcpus: u32, memory_mib: u64, disk_gib: Option<u32>) -> Result<()> {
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

pub(super) async fn resize(bridge: &Arc<Bridge>, params: q::VmResizeParams) -> Result<q::VmStatus> {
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
    if shared::is_machine_name(&bridge.state, &vm_id) {
        validate_values(params.vcpu, params.ram_mib.get(), None)?;
        return shared::resize(
            bridge,
            &vm_id,
            Some(params.vcpu),
            Some(params.ram_mib.get()),
        )
        .await;
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    vm_ops::machine::resize(
        &bridge.state,
        windagent_vm_api::VmResizeParams {
            session_id: vm_id.as_str().into(),
            vcpu: convert::wide(params.vcpu),
            ram_mib: super::super::convert::domain_num(params.ram_mib),
        },
    )
    .await
    .map_err(error::from_failure)?;
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}

pub(super) async fn standalone_resources(
    bridge: &Bridge,
    machine: &StandaloneMachine,
) -> q::VmResources {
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

pub(super) async fn resource_get(bridge: &Bridge, params: q::VmIdParams) -> Result<q::VmResources> {
    let vm_id = params.vm_id.0;
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        return Ok(standalone_resources(bridge, &machine).await);
    }
    if shared::is_machine_name(&bridge.state, &vm_id) {
        return shared::resources(bridge, &vm_id).await;
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    let result: windagent_vm_api::VmResourcesResult = vm_ops::machine::resources(
        &bridge.state,
        windagent_vm_api::VmResourcesParams {
            session_id: vm_id.as_str().into(),
        },
    )
    .await
    .map_err(error::from_failure)?;
    Ok(convert::resources(&vm_id, result))
}

pub(super) async fn resource_set(
    bridge: &Bridge,
    params: q::VmResourceSetParams,
) -> Result<q::VmResources> {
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
    if params.session_id.is_none() && shared::is_machine_name(&bridge.state, &vm_id) {
        vm_ops::machine::persist_agent_vm_autoscale(
            &bridge.state,
            params.autoscale_cpu,
            params.autoscale_memory,
        )
        .await
        .map_err(error::from_code)?;
        if params.vcpu.is_some() || params.memory_mib.is_some() {
            let memory = params.memory_mib.map(|value| value.get());
            shared::resize(bridge, &vm_id, params.vcpu, memory).await?;
        }
        let resources = shared::resources(bridge, &vm_id).await?;
        bridge.hub.publish::<q::VmTopic>(
            Some(&vm_id),
            &q::VmEvent::ResourceUpdated(resources.clone()),
        );
        return Ok(resources);
    }
    let session_id = params
        .session_id
        .as_ref()
        .map_or_else(|| vm_id.clone(), |id| id.0.clone());
    let result: windagent_vm_api::VmResourcesResult = vm_ops::machine::resources_set(
        &bridge.state,
        windagent_vm_api::VmResourcesSetParams {
            session_id: session_id.as_str().into(),
            vcpu: params.vcpu.map(convert::wide),
            memory_mib: params.memory_mib.map(super::super::convert::domain_num),
            autoscale_cpu: params.autoscale_cpu,
            autoscale_memory: params.autoscale_memory,
            session_cpu_limit_percent: params.session_cpu_limit_percent.map(convert::wide),
            session_memory_limit_mib: params
                .session_memory_limit_mib
                .map(super::super::convert::domain_num),
        },
    )
    .await
    .map_err(error::from_failure)?;
    let resources = convert::resources(&vm_id, result);
    bridge.hub.publish::<q::VmTopic>(
        Some(&vm_id),
        &q::VmEvent::ResourceUpdated(resources.clone()),
    );
    Ok(resources)
}

pub(super) async fn network_set(
    bridge: &Bridge,
    params: q::VmNetworkSetParams,
) -> Result<q::VmStatus> {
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
    if shared::is_machine_name(&bridge.state, &vm_id) {
        return Err(error::unsupported(
            "preset",
            "Máy ảo dùng chung luôn có Internet và chặn mạng nội bộ; hãy dùng máy riêng để đổi mạng.",
        ));
    }
    if vm_id == "host" {
        return Err(not_session());
    }
    vm_ops::machine::set_network(
        &bridge.state,
        windagent_vm_api::VmSetNetworkParams {
            session_id: vm_id.as_str().into(),
            preset: convert::domain_network(params.preset),
            proxy_port: params.proxy_port.map(convert::wide),
        },
    )
    .await
    .map_err(error::from_failure)?;
    bridge.settled().await;
    let status = status_of(bridge, &vm_id).await?;
    bridge.vm.publish_status(bridge, &status);
    Ok(status)
}
