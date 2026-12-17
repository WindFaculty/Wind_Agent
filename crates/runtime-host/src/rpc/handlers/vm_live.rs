//! G6 V6 · Theo dõi và can thiệp lệnh trong máy ảo: `vm/exec_list`,
//! `vm/exec_cancel`, `vm/exec_stdin`, `vm/processes`, `vm/console`.
//! Khung do lead tạo; phần thân do đợt V6-A hiện thực.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, SessionId, VM_CONSOLE, VM_EXEC_CANCEL, VM_EXEC_LIST, VM_EXEC_STDIN, VM_PROCESSES,
    VmConsoleParams, VmConsoleResult, VmExecCancelParams, VmExecCancelResult, VmExecListParams,
    VmExecListResult, VmExecStdinParams, VmExecStdinResult, VmProcess, VmProcessesParams,
    VmProcessesResult,
};

use super::{HandlerResult, HostContext, parse, require_session, safe, to_value};
use crate::actors::SessionActor;
use crate::rpc::Router;
use crate::state::HostState;

/// Mặc định / tối đa của đuôi console (`vm/console`).
const CONSOLE_DEFAULT_BYTES: u64 = 64 * 1024;
/// Khung RPC tối đa 1 MiB và văn bản có thể phình khi escape JSON, nên giới
/// hạn thấp hơn nhiều để phản hồi luôn vừa khung.
const CONSOLE_MAX_BYTES: u64 = 128 * 1024;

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
    let execs = state.vm.list_execs(owner.as_str());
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
