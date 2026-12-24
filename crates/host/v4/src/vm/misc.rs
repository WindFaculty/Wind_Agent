//! Nhật ký, console treo, máy ảo mồ côi và template GUI của máy ảo.

use std::sync::Arc;

use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::Empty;
use windagent_rpc::Router;
use windagent_vm::VmManager;

use super::super::{Bridge, Result, error};
use super::convert;
use super::core::vm_error_text;
use super::shared;
use super::store::standalone_key;
use windagent_host_machines::vm::ops as vm_ops;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmLog, _, _>(|bridge, params| async move { log(&bridge, params).await });
    router.handle::<q::VmConsole, _, _>(
        |bridge, params| async move { console(&bridge, params).await },
    );
    router.handle::<q::VmOrphanList, _, _>(|bridge, params| async move {
        orphans(&bridge, params, false).await.map(|(list, _)| list)
    });
    router.handle::<q::VmOrphanClean, _, _>(|bridge, params| async move {
        orphans(&bridge, params, true).await.map(|(_, clean)| clean)
    });
    router.handle::<q::VmGuiTemplate, _, _>(|bridge, params| async move {
        gui_template(&bridge, params).await
    });
}

async fn log(bridge: &Bridge, params: q::VmLogParams) -> Result<q::VmLogResult> {
    let vm_id = params.vm_id.0;
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        let key = standalone_key(&machine.name);
        let manager: Arc<VmManager> = Arc::clone(bridge.state.vm.manager());
        let tail = params.tail_lines.map(|n| n as usize).unwrap_or(200);
        let lines = tokio::task::spawn_blocking(move || manager.log_tail(&key, tail))
            .await
            .map_err(error::internal)?
            .map_err(vm_error_text)?;
        return Ok(q::VmLogResult { lines });
    }
    if vm_id == "host" || shared::is_machine_name(&bridge.state, &vm_id) {
        return Err(error::unsupported(
            "vm_id",
            "Máy này không có nhật ký máy ảo.",
        ));
    }
    let result: windagent_vm_api::VmLogResult = vm_ops::machine::log(
        &bridge.state,
        windagent_vm_api::VmLogParams {
            session_id: vm_id.as_str().into(),
            tail_lines: params.tail_lines.map(convert::wide),
        },
    )
    .await
    .map_err(error::from_failure)?;
    Ok(q::VmLogResult {
        lines: result.lines,
    })
}

async fn console(bridge: &Bridge, params: q::VmConsoleParams) -> Result<q::VmText> {
    let vm_id = params.vm_id.0;
    let max_bytes = params
        .max_bytes
        .map(u64::from)
        .unwrap_or(64 * 1024)
        .min(128 * 1024) as usize;
    if let Some(machine) = bridge.vm.machines.find(&vm_id) {
        let key = standalone_key(&machine.name);
        let manager: Arc<VmManager> = Arc::clone(bridge.state.vm.manager());
        let (text, truncated) =
            tokio::task::spawn_blocking(move || manager.console_tail(&key, max_bytes))
                .await
                .map_err(error::internal)?
                .map_err(vm_error_text)?;
        return Ok(q::VmText { text, truncated });
    }
    if vm_id == "host" {
        return Err(error::unsupported(
            "vm_id",
            "Máy của hệ thống không có console máy ảo.",
        ));
    }
    if shared::is_machine_name(&bridge.state, &vm_id) {
        let agent_vm = bridge.state.vm.agent_vm();
        let (text, truncated) = agent_vm
            .console_tail(&vm_id, max_bytes)
            .await
            .map_err(error::internal)?;
        return Ok(q::VmText { text, truncated });
    }
    let result: windagent_vm_api::VmConsoleResult = vm_ops::exec::console(
        &bridge.state,
        windagent_vm_api::VmConsoleParams {
            session_id: vm_id.as_str().into(),
            max_bytes: Some(windagent_types::SafeU64::saturating(max_bytes as u64)),
        },
    )
    .await
    .map_err(error::from_failure)?;
    Ok(q::VmText {
        text: result.text,
        truncated: result.truncated,
    })
}

async fn orphans(
    bridge: &Bridge,
    _params: Empty,
    apply: bool,
) -> Result<(q::VmOrphanListResult, q::VmOrphanCleanResult)> {
    let result: windagent_vm_api::VmOrphansResult =
        vm_ops::upkeep::orphans(&bridge.state, windagent_vm_api::VmOrphansParams { apply })
            .await
            .map_err(error::from_failure)?;
    let items: Vec<q::VmOrphan> = result.orphans.into_iter().map(convert::orphan).collect();
    Ok((
        q::VmOrphanListResult {
            items: items.clone(),
        },
        q::VmOrphanCleanResult {
            items,
            freed_bytes: super::super::convert::num(result.freed_bytes),
        },
    ))
}

async fn gui_template(bridge: &Bridge, params: q::VmGuiTemplateParams) -> Result<q::VmTemplate> {
    let result: windagent_vm_api::VmGuiTemplateResult = vm_ops::upkeep::gui_template(
        &bridge.state,
        windagent_vm_api::VmGuiTemplateParams {
            build: params.build,
        },
    )
    .await
    .map_err(error::from_failure)?;
    let template = convert::template_from_gui(result);
    bridge.vm.publish_template(bridge, &template);
    Ok(template)
}
