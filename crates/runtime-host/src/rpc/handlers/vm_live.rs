//! G6 V6 · Theo dõi và can thiệp lệnh trong máy ảo: `vm/exec_list`,
//! `vm/exec_cancel`, `vm/exec_stdin`, `vm/processes`, `vm/console`.
//! Khung do lead tạo; phần thân do đợt V6-A hiện thực.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, RpcError, SafeU64, SessionId, VM_CONSOLE, VM_EXEC_CANCEL, VM_EXEC_FORGET,
    VM_EXEC_LIST, VM_EXEC_OUTPUT, VM_EXEC_STDIN, VM_PROCESSES, VM_TERMINAL_CLOSE, VM_TERMINAL_OPEN,
    VM_TERMINAL_READ, VM_TERMINAL_RESIZE, VM_TERMINAL_WRITE, VmConsoleParams, VmConsoleResult,
    VmExecCancelParams, VmExecCancelResult, VmExecForgetParams, VmExecForgetResult,
    VmExecListParams, VmExecListResult, VmExecOutputParams, VmExecStdinParams, VmExecStdinResult,
    VmProcess, VmProcessesParams, VmProcessesResult, VmTerminalCloseParams, VmTerminalCloseResult,
    VmTerminalOpenParams, VmTerminalOpenResult, VmTerminalReadParams, VmTerminalReadResult,
    VmTerminalResizeParams, VmTerminalResizeResult, VmTerminalWriteParams, VmTerminalWriteResult,
};

use super::{HandlerResult, HostContext, parse, require_session, safe, to_value};
use crate::actors::SessionActor;
use crate::rpc::Router;
use crate::state::HostState;
use crate::vm::VmOperationError;

/// Mặc định / tối đa của đuôi console (`vm/console`).
const CONSOLE_DEFAULT_BYTES: u64 = 64 * 1024;
/// Khung RPC tối đa 1 MiB và văn bản có thể phình khi escape JSON, nên giới
/// hạn thấp hơn nhiều để phản hồi luôn vừa khung.
const CONSOLE_MAX_BYTES: u64 = 128 * 1024;
/// Mặc định / tối đa của đuôi output lệnh (`vm/exec_output`).
const EXEC_OUTPUT_DEFAULT_BYTES: u64 = 64 * 1024;
const EXEC_OUTPUT_MAX_BYTES: u64 = 128 * 1024;

pub(crate) fn register(router: &mut Router) {
    router.register(VM_EXEC_LIST, "vm", |ctx, params| {
        Box::pin(exec_list(ctx, params))
    });
    router.register(VM_EXEC_CANCEL, "vm", |ctx, params| {
        Box::pin(exec_cancel(ctx, params))
    });
    router.register(VM_EXEC_STDIN, "vm", |ctx, params| {
        Box::pin(exec_stdin(ctx, params))
    });
    router.register_detailed(VM_EXEC_OUTPUT, "vm", |ctx, params| {
        Box::pin(exec_output(ctx, params))
    });
    router.register_detailed(VM_EXEC_FORGET, "vm", |ctx, params| {
        Box::pin(exec_forget(ctx, params))
    });
    router.register_detailed(VM_TERMINAL_OPEN, "vm", |ctx, params| {
        Box::pin(terminal_open(ctx, params))
    });
    router.register_detailed(VM_TERMINAL_READ, "vm", |ctx, params| {
        Box::pin(terminal_read(ctx, params))
    });
    router.register_detailed(VM_TERMINAL_WRITE, "vm", |ctx, params| {
        Box::pin(terminal_write(ctx, params))
    });
    router.register_detailed(VM_TERMINAL_RESIZE, "vm", |ctx, params| {
        Box::pin(terminal_resize(ctx, params))
    });
    router.register_detailed(VM_TERMINAL_CLOSE, "vm", |ctx, params| {
        Box::pin(terminal_close(ctx, params))
    });
    router.register(VM_PROCESSES, "vm", |ctx, params| {
        Box::pin(processes(ctx, params))
    });
    router.register(VM_CONSOLE, "vm", |ctx, params| {
        Box::pin(console(ctx, params))
    });
}

/// Phiên sở hữu máy ảo mà `actor` dùng: sub-agent dùng chung VM của phiên
/// cha nên đi ngược chuỗi `parent_session_id` tới phiên gốc.
async fn vm_owner(state: &Arc<HostState>, actor: &SessionActor) -> Result<SessionId, ErrorCode> {
    let mut current = require_session(state, actor.session.id()).await?;
    let mut owner = current.session.id().clone();
    for _ in 0..8 {
        let parent = match current.session.parent_session_id() {
            Ok(Some(parent)) => parent,
            _ => break,
        };
        owner = parent.clone();
        current = require_session(state, &parent).await?;
    }
    Ok(owner)
}

fn vm_error(error: windagent_vm::VmError) -> ErrorCode {
    eprintln!("windagent-runtime-host: thao tác VM lỗi: {error}");
    match error {
        windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
        windagent_vm::VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
        _ => ErrorCode::Internal,
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

async fn exec_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmExecListParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let execs = state.vm.list_execs_all(owner.as_str()).await;
    to_value(VmExecListResult { execs })
}

async fn exec_cancel(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmExecCancelParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let cancelled = state
        .vm
        .cancel_exec(owner.as_str(), &params.exec_id)
        .await?;
    to_value(VmExecCancelResult { cancelled })
}

async fn exec_stdin(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmExecStdinParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let (accepted_bytes, stdin_open) = state
        .vm
        .exec_stdin(owner.as_str(), &params.exec_id, params.data, params.close)
        .await?;
    to_value(VmExecStdinResult {
        accepted_bytes: safe(accepted_bytes),
        stdin_open,
    })
}

fn vm_operation_rpc_error(error: VmOperationError) -> RpcError {
    eprintln!(
        "windagent-runtime-host: thao tác lệnh/terminal VM lỗi ({}): {}",
        error.code.as_str(),
        error.message
    );
    RpcError {
        code: error.code.rpc_code(),
        message: error.message,
        data: error.code,
    }
}

fn invalid_dimension(value: SafeU64) -> Option<u16> {
    u16::try_from(value.get())
        .ok()
        .filter(|dimension| *dimension > 0)
}

fn dimension_error() -> RpcError {
    vm_operation_rpc_error(VmOperationError::new(
        ErrorCode::InvalidParams,
        "Kích thước terminal không hợp lệ.",
    ))
}

async fn exec_output(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmExecOutputParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    let max_bytes = params
        .max_bytes
        .map(|value| value.get())
        .unwrap_or(EXEC_OUTPUT_DEFAULT_BYTES)
        .min(EXEC_OUTPUT_MAX_BYTES) as usize;
    let result = state
        .vm
        .exec_output(owner.as_str(), &params.exec_id, max_bytes)
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(result).map_err(RpcError::from_code)
}

async fn exec_forget(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmExecForgetParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    let forgotten = state
        .vm
        .exec_forget(owner.as_str(), &params.exec_id)
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(VmExecForgetResult { forgotten }).map_err(RpcError::from_code)
}

async fn terminal_open(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmTerminalOpenParams = parse(params).map_err(RpcError::from_code)?;
    let cols = invalid_dimension(params.cols).ok_or_else(dimension_error)?;
    let rows = invalid_dimension(params.rows).ok_or_else(dimension_error)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    let terminal_id = state
        .vm
        .terminal_open(owner.as_str(), cols, rows)
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(VmTerminalOpenResult { terminal_id }).map_err(RpcError::from_code)
}

async fn terminal_read(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmTerminalReadParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    let chunk = state
        .vm
        .terminal_read(owner.as_str(), &params.terminal_id, params.offset.get())
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(VmTerminalReadResult {
        data_base64: encode_base64(&chunk.data),
        next_offset: SafeU64::saturating(chunk.next_offset),
        exited: chunk.exited,
        exit_code: chunk.exit_code,
    })
    .map_err(RpcError::from_code)
}

async fn terminal_write(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmTerminalWriteParams = parse(params).map_err(RpcError::from_code)?;
    let data = decode_base64(&params.data_base64).map_err(|_| {
        vm_operation_rpc_error(VmOperationError::new(
            ErrorCode::InvalidParams,
            "Dữ liệu terminal không phải base64 hợp lệ.",
        ))
    })?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    state
        .vm
        .terminal_write(owner.as_str(), &params.terminal_id, &data)
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(VmTerminalWriteResult {
        accepted_bytes: SafeU64::saturating(data.len() as u64),
    })
    .map_err(RpcError::from_code)
}

async fn terminal_resize(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmTerminalResizeParams = parse(params).map_err(RpcError::from_code)?;
    let cols = invalid_dimension(params.cols).ok_or_else(dimension_error)?;
    let rows = invalid_dimension(params.rows).ok_or_else(dimension_error)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    state
        .vm
        .terminal_resize(owner.as_str(), &params.terminal_id, cols, rows)
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(VmTerminalResizeResult {
        cols: SafeU64::new(u64::from(cols)),
        rows: SafeU64::new(u64::from(rows)),
    })
    .map_err(RpcError::from_code)
}

async fn terminal_close(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: VmTerminalCloseParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let owner = vm_owner(state, &actor).await.map_err(RpcError::from_code)?;
    state
        .vm
        .terminal_close(owner.as_str(), &params.terminal_id)
        .await
        .map_err(vm_operation_rpc_error)?;
    to_value(VmTerminalCloseResult {
        terminal_id: params.terminal_id,
    })
    .map_err(RpcError::from_code)
}

/// Base64 chuẩn RFC 4648 (có padding) cho dữ liệu terminal.
fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn decode_base64(input: &str) -> Result<Vec<u8>, ()> {
    if !input.len().is_multiple_of(4) {
        return Err(());
    }
    let mut out = Vec::with_capacity(input.len() / 4 * 3);
    for chunk in input.as_bytes().chunks(4) {
        let mut padding = 0usize;
        while padding < 4 && chunk[3 - padding] == b'=' {
            padding += 1;
        }
        if padding > 2 {
            return Err(());
        }
        let symbols = 4 - padding;
        let mut values = [0u8; 4];
        for (index, byte) in chunk.iter().take(symbols).enumerate() {
            values[index] = match *byte {
                b'A'..=b'Z' => byte - b'A',
                b'a'..=b'z' => byte - b'a' + 26,
                b'0'..=b'9' => byte - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => return Err(()),
            };
        }
        let triple = (u32::from(values[0]) << 18)
            | (u32::from(values[1]) << 12)
            | (u32::from(values[2]) << 6)
            | u32::from(values[3]);
        out.push(((triple >> 16) & 0xff) as u8);
        if padding < 2 {
            out.push(((triple >> 8) & 0xff) as u8);
        }
        if padding == 0 {
            out.push((triple & 0xff) as u8);
        }
    }
    Ok(out)
}

async fn processes(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmProcessesParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let sampled_ms = now_epoch_ms();
    let Some(rows) = state
        .vm
        .probe_processes(owner.as_str())
        .await
        .map_err(vm_error)?
    else {
        return to_value(VmProcessesResult {
            processes: Vec::new(),
            sampled_ms: safe(sampled_ms),
            busy: true,
        });
    };
    let processes = rows
        .into_iter()
        .map(|row| VmProcess {
            pid: safe(u64::from(row.pid)),
            ppid: row.ppid.map(|value| safe(u64::from(value))),
            user: row.user,
            cpu_percent_x100: row.cpu_percent_x100.map(safe),
            rss_bytes: row.rss_bytes.map(safe),
            elapsed_s: row.elapsed_s.map(safe),
            command: row.command,
        })
        .collect();
    to_value(VmProcessesResult {
        processes,
        sampled_ms: safe(sampled_ms),
        busy: false,
    })
}

async fn console(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: VmConsoleParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let mgr = Arc::clone(state.vm.manager());
    let sid = owner.as_str().to_string();
    let max_bytes = params
        .max_bytes
        .map(|value| value.get())
        .unwrap_or(CONSOLE_DEFAULT_BYTES)
        .min(CONSOLE_MAX_BYTES) as usize;
    let (text, truncated) = tokio::task::spawn_blocking(move || mgr.console_tail(&sid, max_bytes))
        .await
        .map_err(|_| ErrorCode::Internal)?
        .map_err(vm_error)?;
    to_value(VmConsoleResult { text, truncated })
}

#[cfg(test)]
mod tests {
    use super::{decode_base64, encode_base64, invalid_dimension};
    use windagent_protocol::v3::SafeU64;

    #[test]
    fn base64_terminal_roundtrip_va_tu_choi_du_lieu_hong() {
        for input in [
            b"".as_slice(),
            b"a",
            b"ab",
            b"abc",
            &[0u8, 255, 128, 1, 2, 3],
            b"echo $((40+2))\r\n",
        ] {
            let encoded = encode_base64(input);
            assert_eq!(decode_base64(&encoded).expect("giải mã"), input);
        }
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(decode_base64("aGVsbG8=").expect("hello"), b"hello");
        for bad in ["abc", "aGVs bG8=", "TQ=A", "====", "a===", "!!!!"] {
            assert!(decode_base64(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn kich_thuoc_terminal_chi_nhan_1_den_u16_max() {
        assert_eq!(invalid_dimension(SafeU64::new(1)), Some(1));
        assert_eq!(invalid_dimension(SafeU64::new(80)), Some(80));
        assert_eq!(invalid_dimension(SafeU64::new(0)), None);
        assert_eq!(invalid_dimension(SafeU64::new(70_000)), None);
    }
}
