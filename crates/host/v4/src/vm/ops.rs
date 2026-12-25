//! Lệnh, tiến trình, terminal, số liệu và nhật ký hoạt động của máy ảo.

use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::Empty;
use windagent_rpc::Router;

use super::super::{Bridge, Result, error};
use super::{convert, not_session, shared};
use windagent_host_machines::vm::ops as vm_ops;

pub fn register(router: &mut Router<Bridge>) {
    router.handle::<q::VmExecList, _, _>(|bridge, params| async move {
        let watermark = bridge
            .hub
            .watermark::<q::VmTopic>(Some(params.vm_id.as_str()));
        if shared::is_machine_name(&bridge.state, &params.vm_id.0) {
            // Agent chạy ngay trong máy dùng chung, nên host không giữ lệnh nào
            // của nó; các lệnh đã xong nằm trong nhật ký hoạt động.
            return Ok(q::VmExecListResult {
                items: Vec::new(),
                watermark,
            });
        }
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmExecListResult = vm_ops::exec::exec_list(
            &bridge.state,
            windagent_vm_api::VmExecListParams {
                session_id: params.vm_id.as_str().into(),
            },
        )
        .await
        .map_err(error::from_failure)?;
        let vm_id = params.vm_id.0;
        Ok(q::VmExecListResult {
            items: result
                .execs
                .into_iter()
                .filter(super::typed_by_agent)
                .map(|exec| convert::exec(&vm_id, exec))
                .collect(),
            watermark,
        })
    });
    router.handle::<q::VmExecOutput, _, _>(|bridge, params| async move {
        let watermark = bridge
            .hub
            .watermark::<q::VmTopic>(Some(params.vm_id.as_str()));
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmExecOutputResult = vm_ops::exec::exec_output(
            &bridge.state,
            windagent_vm_api::VmExecOutputParams {
                session_id: params.vm_id.as_str().into(),
                exec_id: params.exec_id.0,
                max_bytes: params.max_bytes.map(convert::wide),
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmExecOutputResult {
            output: q::VmText {
                text: result.text,
                truncated: result.truncated,
            },
            state: match result.state {
                windagent_vm_api::VmExecState::Running => q::VmExecState::Running,
                windagent_vm_api::VmExecState::Exited => q::VmExecState::Exited,
            },
            exit_code: result.exit_code,
            watermark,
        })
    });
    router.handle::<q::VmExecStdin, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmExecStdinResult = vm_ops::exec::exec_stdin(
            &bridge.state,
            windagent_vm_api::VmExecStdinParams {
                session_id: params.vm_id.as_str().into(),
                exec_id: params.exec_id.0,
                data: params.data,
                close: params.close,
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmExecStdinResult {
            accepted_bytes: super::super::convert::num(result.accepted_bytes),
            stdin_open: result.stdin_open,
        })
    });
    router.handle::<q::VmExecCancel, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmExecCancelResult = vm_ops::exec::exec_cancel(
            &bridge.state,
            windagent_vm_api::VmExecCancelParams {
                session_id: params.vm_id.as_str().into(),
                exec_id: params.exec_id.0,
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmExecCancelResult {
            cancelled: result.cancelled,
        })
    });
    router.handle::<q::VmExecForget, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result = vm_ops::exec::exec_forget(
            &bridge.state,
            windagent_vm_api::VmExecForgetParams {
                session_id: params.vm_id.as_str().into(),
                exec_id: params.exec_id.0,
            },
        )
        .await
        .map_err(error::from_failure)?;
        if !result.forgotten {
            return Err(error::from_code(windagent_types::ErrorCode::NotFound));
        }
        Ok(Empty {})
    });
    register_terminals(router);
    router.handle::<q::VmProcessList, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmProcessesResult = vm_ops::exec::processes(
            &bridge.state,
            windagent_vm_api::VmProcessesParams {
                session_id: params.vm_id.as_str().into(),
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmProcessListResult {
            items: result.processes.into_iter().map(convert::process).collect(),
            sampled_ms: super::super::convert::num(result.sampled_ms),
            busy: result.busy,
        })
    });
}

fn register_terminals(router: &mut Router<Bridge>) {
    router.handle::<q::VmTerminalOpen, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmTerminalOpenResult = vm_ops::exec::terminal_open(
            &bridge.state,
            windagent_vm_api::VmTerminalOpenParams {
                session_id: params.vm_id.as_str().into(),
                cols: convert::wide(params.cols),
                rows: convert::wide(params.rows),
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmTerminal {
            terminal_id: result.terminal_id.into(),
            stream: None,
        })
    });
    router.handle::<q::VmTerminalRead, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmTerminalReadResult = vm_ops::exec::terminal_read(
            &bridge.state,
            windagent_vm_api::VmTerminalReadParams {
                session_id: params.vm_id.as_str().into(),
                terminal_id: params.terminal_id.0,
                offset: super::super::convert::domain_num(params.offset),
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmTerminalReadResult {
            data_base64: result.data_base64,
            next_offset: super::super::convert::num(result.next_offset),
            exited: result.exited,
            exit_code: result.exit_code,
        })
    });
    router.handle::<q::VmTerminalWrite, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: windagent_vm_api::VmTerminalWriteResult = vm_ops::exec::terminal_write(
            &bridge.state,
            windagent_vm_api::VmTerminalWriteParams {
                session_id: params.vm_id.as_str().into(),
                terminal_id: params.terminal_id.0,
                data_base64: params.data_base64,
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(q::VmInputResult {
            accepted_bytes: super::super::convert::num(result.accepted_bytes),
        })
    });
    router.handle::<q::VmTerminalResize, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        vm_ops::exec::terminal_resize(
            &bridge.state,
            windagent_vm_api::VmTerminalResizeParams {
                session_id: params.vm_id.as_str().into(),
                terminal_id: params.terminal_id.0,
                cols: convert::wide(params.cols),
                rows: convert::wide(params.rows),
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(Empty {})
    });
    router.handle::<q::VmTerminalClose, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        vm_ops::exec::terminal_close(
            &bridge.state,
            windagent_vm_api::VmTerminalCloseParams {
                session_id: params.vm_id.as_str().into(),
                terminal_id: params.terminal_id.0,
            },
        )
        .await
        .map_err(error::from_failure)?;
        Ok(Empty {})
    });
    router.handle::<q::VmActivityList, _, _>(|bridge, params| async move {
        super::activity_list(&bridge, params).await
    });
    router.handle::<q::VmMetricsGet, _, _>(|bridge, params| async move {
        Ok(super::metrics_get(&bridge, params.vm_id))
    });
}

/// Các lệnh trên chỉ có với máy ảo của một phiên.
fn session_machine(bridge: &Bridge, vm_id: &str) -> Result<()> {
    if vm_id == "host" || bridge.vm.machines.contains(vm_id) {
        return Err(not_session());
    }
    if shared::is_machine_name(&bridge.state, vm_id) {
        return Err(error::unsupported(
            "vm_id",
            "Lệnh, tiến trình và terminal trong máy ảo dùng chung thuộc về từng phiên; hãy dùng mã phiên.",
        ));
    }
    if bridge.state.session(&vm_id.to_owned().into()).is_none()
        && bridge.state.vm.record(vm_id).is_none()
    {
        return Err(error::from_code(windagent_types::ErrorCode::NotFound));
    }
    Ok(())
}
