//! Lệnh, tiến trình, terminal, số liệu và nhật ký hoạt động của máy ảo.

use serde_json::json;
use windagent_api_v4::ns::vm as q;
use windagent_api_v4::value::Empty;
use windagent_protocol::v3 as p;
use windagent_rpc::Router;

use super::super::{Bridge, Result, error};
use super::{convert, not_session, shared};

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
        let result: p::VmExecListResult = bridge
            .v3("vm/exec_list", &json!({ "session_id": params.vm_id.0 }))
            .await?;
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
        let result: p::VmExecOutputResult = bridge
            .v3(
                "vm/exec_output",
                &json!({
                    "session_id": params.vm_id.0,
                    "exec_id": params.exec_id.0,
                    "max_bytes": params.max_bytes.map(u64::from),
                }),
            )
            .await?;
        Ok(q::VmExecOutputResult {
            output: q::VmText {
                text: result.text,
                truncated: result.truncated,
            },
            state: match result.state {
                p::VmExecState::Running => q::VmExecState::Running,
                p::VmExecState::Exited => q::VmExecState::Exited,
            },
            exit_code: result.exit_code,
            watermark,
        })
    });
    router.handle::<q::VmExecStdin, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmExecStdinResult = bridge
            .v3(
                "vm/exec_stdin",
                &json!({
                    "session_id": params.vm_id.0,
                    "exec_id": params.exec_id.0,
                    "data": params.data,
                    "close": params.close,
                }),
            )
            .await?;
        Ok(q::VmExecStdinResult {
            accepted_bytes: super::super::convert::num(result.accepted_bytes),
            stdin_open: result.stdin_open,
        })
    });
    router.handle::<q::VmExecCancel, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmExecCancelResult = bridge
            .v3(
                "vm/exec_cancel",
                &json!({ "session_id": params.vm_id.0, "exec_id": params.exec_id.0 }),
            )
            .await?;
        Ok(q::VmExecCancelResult {
            cancelled: result.cancelled,
        })
    });
    router.handle::<q::VmExecForget, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        bridge
            .v3::<_, p::VmExecForgetResult>(
                "vm/exec_forget",
                &json!({ "session_id": params.vm_id.0, "exec_id": params.exec_id.0 }),
            )
            .await?;
        Ok(Empty {})
    });
    register_terminals(router);
    router.handle::<q::VmProcessList, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmProcessesResult = bridge
            .v3("vm/processes", &json!({ "session_id": params.vm_id.0 }))
            .await?;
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
        let result: p::VmTerminalOpenResult = bridge
            .v3(
                "vm/terminal_open",
                &json!({
                    "session_id": params.vm_id.0,
                    "cols": params.cols,
                    "rows": params.rows,
                }),
            )
            .await?;
        Ok(q::VmTerminal {
            terminal_id: result.terminal_id.into(),
            stream: None,
        })
    });
    router.handle::<q::VmTerminalRead, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmTerminalReadResult = bridge
            .v3(
                "vm/terminal_read",
                &json!({
                    "session_id": params.vm_id.0,
                    "terminal_id": params.terminal_id.0,
                    "offset": params.offset.get(),
                }),
            )
            .await?;
        Ok(q::VmTerminalReadResult {
            data_base64: result.data_base64,
            next_offset: super::super::convert::num(result.next_offset),
            exited: result.exited,
            exit_code: result.exit_code,
        })
    });
    router.handle::<q::VmTerminalWrite, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        let result: p::VmTerminalWriteResult = bridge
            .v3(
                "vm/terminal_write",
                &json!({
                    "session_id": params.vm_id.0,
                    "terminal_id": params.terminal_id.0,
                    "data_base64": params.data_base64,
                }),
            )
            .await?;
        Ok(q::VmInputResult {
            accepted_bytes: super::super::convert::num(result.accepted_bytes),
        })
    });
    router.handle::<q::VmTerminalResize, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        bridge
            .v3::<_, p::VmTerminalResizeResult>(
                "vm/terminal_resize",
                &json!({
                    "session_id": params.vm_id.0,
                    "terminal_id": params.terminal_id.0,
                    "cols": params.cols,
                    "rows": params.rows,
                }),
            )
            .await?;
        Ok(Empty {})
    });
    router.handle::<q::VmTerminalClose, _, _>(|bridge, params| async move {
        session_machine(&bridge, &params.vm_id.0)?;
        bridge
            .v3::<_, p::VmTerminalCloseResult>(
                "vm/terminal_close",
                &json!({
                    "session_id": params.vm_id.0,
                    "terminal_id": params.terminal_id.0,
                }),
            )
            .await?;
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
        && bridge
            .state
            .vm
            .manager()
            .record(vm_id)
            .ok()
            .flatten()
            .is_none()
    {
        return Err(error::from_code(p::ErrorCode::NotFound));
    }
    Ok(())
}
