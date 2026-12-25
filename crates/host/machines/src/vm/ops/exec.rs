//! G6 V6 · Theo dõi và can thiệp lệnh trong máy ảo: `vm/exec_list`,
//! `vm/exec_cancel`, `vm/exec_stdin`, `vm/processes`, `vm/console`.
//! Khung do lead tạo; phần thân do đợt V6-A hiện thực.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;
use windagent_agent_context::untrusted::strip_untrusted;
use windagent_agent_context::verification;
use windagent_disk::Sha256Hex;
use windagent_session_api::log::{StoredEvent, ToolCallRecorded};
use windagent_session_api::{ToolKind, ToolStatus};
use windagent_session_store::read_log;
use windagent_tools_exec::output::{printed, strip_ansi};
use windagent_types::{ContentRef, ErrorCode, Failure, SafeU64, SessionId, ToolCallId};
use windagent_vm_api::{
    TerminalSize, VmConsoleParams, VmConsoleResult, VmExecCancelParams, VmExecCancelResult,
    VmExecForgetParams, VmExecForgetResult, VmExecInfo, VmExecListParams, VmExecListResult,
    VmExecOutputParams, VmExecOutputResult, VmExecState, VmExecStdinParams, VmExecStdinResult,
    VmProcessesParams, VmProcessesResult, VmTerminalCloseParams, VmTerminalCloseResult,
    VmTerminalOpenParams, VmTerminalOpenResult, VmTerminalReadParams, VmTerminalReadResult,
    VmTerminalResizeParams, VmTerminalResizeResult, VmTerminalWriteParams, VmTerminalWriteResult,
};

use super::logged;
use crate::vm::Machines;
use crate::vm::session::shared_vm_name_for_session;
use windagent_host_sessions::sessions::SessionActor;
use windagent_text::decode_base64;

/// Mặc định / tối đa của đuôi console (`vm/console`).
const CONSOLE_DEFAULT_BYTES: u64 = 64 * 1024;
/// Khung RPC tối đa 1 MiB và văn bản có thể phình khi escape JSON, nên giới
/// hạn thấp hơn nhiều để phản hồi luôn vừa khung.
const CONSOLE_MAX_BYTES: u64 = 128 * 1024;
/// Mặc định / tối đa của đuôi output lệnh (`vm/exec_output`).
const EXEC_OUTPUT_DEFAULT_BYTES: u64 = 64 * 1024;
const EXEC_OUTPUT_MAX_BYTES: u64 = 128 * 1024;

/// Phiên sở hữu máy ảo mà `actor` dùng: sub-agent dùng chung VM của phiên
/// cha nên đi ngược chuỗi `parent_session_id` tới phiên gốc.
async fn vm_owner(state: &Arc<Machines>, actor: &SessionActor) -> Result<SessionId, ErrorCode> {
    let mut current = state.open_session(actor.session.id()).await?;
    let mut owner = current.session.id().clone();
    for _ in 0..8 {
        let parent = match current.session.parent_session_id() {
            Ok(Some(parent)) => parent,
            _ => break,
        };
        owner = parent.clone();
        current = state.open_session(&parent).await?;
    }
    Ok(owner)
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Nhật ký event của phiên gốc (dùng cho `vm/exec_*` của phiên dùng chung).
fn owner_log_path(
    state: &windagent_host_sessions::sessions::Sessions,
    actor: &SessionActor,
    owner: &SessionId,
) -> Option<PathBuf> {
    if actor.session.id() == owner {
        return Some(actor.session.log_path().to_path_buf());
    }
    state
        .session(owner)
        .map(|owner_actor| owner_actor.session.log_path().to_path_buf())
}

struct SharedToolExec {
    tool_call_id: ToolCallId,
    command: String,
    started_ms: u64,
    status: ToolStatus,
    /// Raw output while the command runs, then the first characters of what
    /// the tool answered the model.
    output_preview: Option<String>,
    /// Everything the command printed, once it ended.
    content_ref: Option<ContentRef>,
}

impl SharedToolExec {
    fn state(&self) -> (VmExecState, Option<i32>) {
        let (state, assumed) = shared_exec_state(self.status);
        let told = self
            .output_preview
            .as_deref()
            .and_then(verification::parse_exit_code)
            .and_then(|code| i32::try_from(code).ok());
        (state, told.filter(|_| assumed.is_some()).or(assumed))
    }

    /// The tail of what the command printed. `full` is what `content_ref`
    /// names; without it an ended command has only its preview.
    fn output(&self, full: Option<&[u8]>, max_bytes: usize) -> VmExecOutputResult {
        let (state, exit_code) = self.state();
        let preview = self.output_preview.as_deref().unwrap_or_default();
        let raw = full.map(String::from_utf8_lossy);
        let printed = match &raw {
            Some(raw) => strip_ansi(raw),
            None if state == VmExecState::Running => Cow::Borrowed(preview),
            None => printed(strip_untrusted(preview)),
        };
        let cut = raw.is_none() && self.content_ref.is_some() && preview.ends_with('…');
        let (text, truncated) = truncate_tail(&printed, max_bytes);
        VmExecOutputResult {
            text,
            truncated: truncated || cut,
            state,
            exit_code,
        }
    }
}

fn command_from_args_preview(preview: &str) -> String {
    if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(preview)
        && let Some(Value::String(command)) = map.get("command")
    {
        return command.clone();
    }
    preview.to_string()
}

/// Khóa đọc-sửa-ghi tệp danh sách `exec_id` đã bỏ cạnh nhật ký phiên.
static FORGOTTEN_EXECS_LOCK: Mutex<()> = Mutex::new(());

/// Đường dẫn tệp lưu các `exec_id` đã bỏ cạnh event log `<sid>.jsonl`.
fn forgotten_execs_path_for(log_path: &Path) -> PathBuf {
    let mut name = log_path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "session.jsonl".to_string());
    if let Some(stem) = name.strip_suffix(".jsonl") {
        name = format!("{stem}.vm_forgotten_execs.json");
    } else {
        name.push_str(".vm_forgotten_execs.json");
    }
    log_path.with_file_name(name)
}

fn read_forgotten_execs(log_path: &Path) -> HashSet<String> {
    let path = forgotten_execs_path_for(log_path);
    let Ok(bytes) = std::fs::read(&path) else {
        return HashSet::new();
    };
    serde_json::from_slice::<Vec<String>>(&bytes)
        .unwrap_or_default()
        .into_iter()
        .collect()
}

/// Dựng danh sách lệnh agent trong phiên dùng chung từ event log host:
/// mỗi `ToolCall` kiểu Exec/`run_command` kèm trạng thái + output mới nhất từ
/// `ToolCallUpdate` (delta output đã được gương trong `session/update`), lọc
/// bỏ các lệnh người dùng đã gọi `vm.exec.forget`.
fn shared_tool_execs(log_path: &Path) -> Vec<SharedToolExec> {
    let Ok(read) = read_log(log_path) else {
        return Vec::new();
    };
    let forgotten = read_forgotten_execs(log_path);
    let mut order: Vec<ToolCallId> = Vec::new();
    let mut calls: HashMap<ToolCallId, SharedToolExec> = HashMap::new();
    for record in read.events {
        match record.event {
            StoredEvent::ToolCall(ToolCallRecorded {
                tool_call_id,
                tool,
                kind,
                args_preview,
                ..
            }) => {
                if kind != ToolKind::Exec && tool != "run_command" {
                    continue;
                }
                if !calls.contains_key(&tool_call_id) {
                    order.push(tool_call_id.clone());
                }
                calls.insert(
                    tool_call_id.clone(),
                    SharedToolExec {
                        tool_call_id,
                        command: command_from_args_preview(&args_preview),
                        started_ms: u64::try_from(record.ts).unwrap_or(0),
                        status: ToolStatus::Pending,
                        output_preview: None,
                        content_ref: None,
                    },
                );
            }
            StoredEvent::ToolCallUpdate(update) => {
                if let Some(exec) = calls.get_mut(&update.tool_call_id) {
                    exec.status = update.status;
                    if update.output_preview.is_some() {
                        exec.output_preview = update.output_preview;
                    }
                    if update.content_ref.is_some() {
                        exec.content_ref = update.content_ref;
                    }
                }
            }
            _ => {}
        }
    }
    let mut list: Vec<SharedToolExec> = order
        .into_iter()
        .filter(|id| !forgotten.contains(id.as_str()))
        .filter_map(|id| calls.remove(&id))
        .collect();
    list.sort_by_key(|exec| exec.started_ms);
    if list.len() > 32 {
        list.drain(..list.len() - 32);
    }
    list
}

fn forget_shared_exec(log_path: &Path, exec_id: &str) -> Result<bool, Failure> {
    let _guard = FORGOTTEN_EXECS_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let execs = shared_tool_execs(log_path);
    let Some(exec) = execs
        .iter()
        .find(|exec| exec.tool_call_id.as_str() == exec_id)
    else {
        return Err(Failure::new(
            ErrorCode::NotFound,
            "Không tìm thấy lệnh trong máy ảo.",
        ));
    };
    let (state, _) = exec.state();
    if state == VmExecState::Running {
        return Err(Failure::new(
            ErrorCode::LifecycleConflict,
            "Lệnh đang chạy, chỉ bỏ được lệnh đã kết thúc.",
        ));
    }
    let mut forgotten: BTreeSet<String> = read_forgotten_execs(log_path).into_iter().collect();
    forgotten.insert(exec_id.to_string());
    let path = forgotten_execs_path_for(log_path);
    let encoded = serde_json::to_vec_pretty(&forgotten).map_err(|error| {
        Failure::new(
            ErrorCode::Internal,
            format!("Không tuần tự hóa danh sách lệnh đã bỏ: {error}"),
        )
    })?;
    windagent_disk::write_atomic(&path, &encoded).map_err(|error| {
        eprintln!(
            "windagent-runtime-host: ghi danh sách lệnh đã bỏ {} lỗi: {error}",
            path.display()
        );
        Failure::from(ErrorCode::Internal)
    })?;
    Ok(true)
}

fn shared_exec_state(status: ToolStatus) -> (VmExecState, Option<i32>) {
    match status {
        ToolStatus::Pending | ToolStatus::Running => (VmExecState::Running, None),
        ToolStatus::Completed => (VmExecState::Exited, Some(0)),
        ToolStatus::Failed => (VmExecState::Exited, Some(1)),
        ToolStatus::Denied | ToolStatus::Cancelled => (VmExecState::Exited, None),
    }
}

fn shared_exec_info(exec: &SharedToolExec, owner: &SessionId) -> VmExecInfo {
    let (state, exit_code) = exec.state();
    VmExecInfo {
        exec_id: exec.tool_call_id.as_str().to_string(),
        session_id: owner.clone(),
        tool_call_id: Some(exec.tool_call_id.clone()),
        command: exec.command.clone(),
        cwd_guest: format!("/agents/{}/work", owner.as_str()),
        started_ms: SafeU64::saturating(exec.started_ms),
        stdin_open: false,
        state,
        exit_code,
        detached: false,
    }
}

fn truncate_tail(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut start = text.len().saturating_sub(max_bytes);
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    (text[start..].to_string(), true)
}

async fn shared_exec_output(
    state: &Machines,
    owner: &SessionId,
    log_path: PathBuf,
    exec_id: String,
    max_bytes: usize,
) -> Result<VmExecOutputResult, Failure> {
    let exec = tokio::task::spawn_blocking(move || {
        shared_tool_execs(&log_path)
            .into_iter()
            .find(|exec| exec.tool_call_id.as_str() == exec_id)
    })
    .await
    .map_err(|_| ErrorCode::Internal)?
    .ok_or(ErrorCode::NotFound)?;
    // The copy the session makes on its own may still be on its way.
    if let Some(content_ref) = &exec.content_ref
        && let Some(proxy) = state.vm_sessions.get(owner).await
        && let Err(error) = proxy.fetch_content(content_ref).await
    {
        eprintln!("windagent-runtime-host: vm/exec_output {owner}: {error}");
    }
    let objects = state.objects.clone();
    tokio::task::spawn_blocking(move || {
        let hash = exec
            .content_ref
            .as_ref()
            .and_then(|content_ref| Sha256Hex::parse(content_ref.as_str()).ok());
        let full = hash.and_then(|hash| objects.get(&hash).ok());
        exec.output(full.as_deref(), max_bytes)
    })
    .await
    .map_err(|_| ErrorCode::Internal.into())
}

async fn shared_exec_known(
    state: &windagent_host_sessions::sessions::Sessions,
    actor: &SessionActor,
    owner: &SessionId,
    exec_id: &str,
) -> Result<bool, ErrorCode> {
    let Some(log_path) = owner_log_path(state, actor, owner) else {
        return Ok(false);
    };
    let exec_id = exec_id.to_string();
    let exists = tokio::task::spawn_blocking(move || {
        shared_tool_execs(&log_path)
            .iter()
            .any(|exec| exec.tool_call_id.as_str() == exec_id)
    })
    .await
    .map_err(|_| ErrorCode::Internal)?;
    Ok(exists)
}

pub async fn exec_list(
    state: &Arc<Machines>,
    params: VmExecListParams,
) -> Result<VmExecListResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    if shared_vm_name_for_session(state, &owner).await.is_some() {
        let Some(log_path) = owner_log_path(state, &actor, &owner) else {
            return Ok(VmExecListResult { execs: Vec::new() });
        };
        let execs = tokio::task::spawn_blocking(move || {
            shared_tool_execs(&log_path)
                .iter()
                .map(|exec| shared_exec_info(exec, &owner))
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|_| ErrorCode::Internal)?;
        return Ok(VmExecListResult { execs });
    }
    let execs = state.vm.own.execs(owner).await?;
    Ok(VmExecListResult { execs })
}

pub async fn exec_cancel(
    state: &Arc<Machines>,
    params: VmExecCancelParams,
) -> Result<VmExecCancelResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    if shared_vm_name_for_session(state, &owner).await.is_some() {
        if !shared_exec_known(state, &actor, &owner, &params.exec_id).await? {
            return Err(ErrorCode::NotFound.into());
        }
        // Guest-runtime chưa có RPC hủy riêng một tool; hủy cả lượt qua `session/cancel`.
        return Ok(VmExecCancelResult { cancelled: false });
    }
    let cancelled = state.vm.own.exec_cancel(owner, params.exec_id).await?;
    Ok(VmExecCancelResult { cancelled })
}

pub async fn exec_stdin(
    state: &Arc<Machines>,
    params: VmExecStdinParams,
) -> Result<VmExecStdinResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    if shared_vm_name_for_session(state, &owner).await.is_some() {
        if !shared_exec_known(state, &actor, &owner, &params.exec_id).await? {
            return Err(ErrorCode::NotFound.into());
        }
        return Ok(VmExecStdinResult {
            accepted_bytes: SafeU64::new(0),
            stdin_open: false,
        });
    }
    let session_id = owner;
    state
        .vm
        .own
        .exec_stdin(VmExecStdinParams {
            session_id,
            ..params
        })
        .await
}

fn dimension(value: SafeU64) -> Option<u16> {
    u16::try_from(value.get())
        .ok()
        .filter(|dimension| *dimension > 0)
}

fn terminal_size(cols: SafeU64, rows: SafeU64) -> Result<TerminalSize, Failure> {
    match (dimension(cols), dimension(rows)) {
        (Some(cols), Some(rows)) => Ok(TerminalSize { cols, rows }),
        _ => Err(Failure::new(
            ErrorCode::InvalidParams,
            "Kích thước terminal không hợp lệ.",
        )),
    }
}

pub async fn exec_output(
    state: &Arc<Machines>,
    params: VmExecOutputParams,
) -> Result<VmExecOutputResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let max_bytes = params
        .max_bytes
        .map(|value| value.get())
        .unwrap_or(EXEC_OUTPUT_DEFAULT_BYTES)
        .min(EXEC_OUTPUT_MAX_BYTES);
    if shared_vm_name_for_session(state, &owner).await.is_some() {
        let Some(log_path) = owner_log_path(state, &actor, &owner) else {
            return Err(Failure::from(ErrorCode::NotFound));
        };
        let max_bytes = max_bytes as usize;
        return shared_exec_output(state, &owner, log_path, params.exec_id, max_bytes).await;
    }
    let output = state.vm.own.exec_output(owner, params.exec_id, max_bytes);
    output.await
}

pub async fn exec_forget(
    state: &Arc<Machines>,
    params: VmExecForgetParams,
) -> Result<VmExecForgetResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    if shared_vm_name_for_session(state, &owner).await.is_some() {
        let Some(log_path) = owner_log_path(state, &actor, &owner) else {
            return Err(Failure::new(
                ErrorCode::NotFound,
                "Không tìm thấy lệnh trong máy ảo.",
            ));
        };
        let exec_id = params.exec_id;
        let forgotten =
            tokio::task::spawn_blocking(move || forget_shared_exec(&log_path, &exec_id))
                .await
                .map_err(|_| Failure::from(ErrorCode::Internal))??;
        return Ok(VmExecForgetResult { forgotten });
    }
    let forgotten = state.vm.own.exec_forget(owner, params.exec_id).await?;
    Ok(VmExecForgetResult { forgotten })
}

pub async fn terminal_open(
    state: &Arc<Machines>,
    params: VmTerminalOpenParams,
) -> Result<VmTerminalOpenResult, Failure> {
    let size = terminal_size(params.cols, params.rows)?;
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let shared = shared_vm_name_for_session(state, &owner).await;
    let terminal_id = state.vm.terminals.open(owner, shared, size).await?;
    Ok(VmTerminalOpenResult { terminal_id })
}

pub async fn terminal_read(
    state: &Arc<Machines>,
    params: VmTerminalReadParams,
) -> Result<VmTerminalReadResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let terminals = &state.vm.terminals;
    terminals
        .read(owner, params.terminal_id, params.offset.get())
        .await
}

pub async fn terminal_write(
    state: &Arc<Machines>,
    params: VmTerminalWriteParams,
) -> Result<VmTerminalWriteResult, Failure> {
    let data = decode_base64(&params.data_base64).map_err(|_| {
        Failure::new(
            ErrorCode::InvalidParams,
            "Dữ liệu terminal không phải base64 hợp lệ.",
        )
    })?;
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let accepted_bytes = SafeU64::saturating(data.len() as u64);
    let terminals = &state.vm.terminals;
    terminals
        .write(owner, params.terminal_id, data.into())
        .await?;
    Ok(VmTerminalWriteResult { accepted_bytes })
}

pub async fn terminal_resize(
    state: &Arc<Machines>,
    params: VmTerminalResizeParams,
) -> Result<VmTerminalResizeResult, Failure> {
    let size = terminal_size(params.cols, params.rows)?;
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let terminals = &state.vm.terminals;
    terminals.resize(owner, params.terminal_id, size).await?;
    Ok(VmTerminalResizeResult {
        cols: params.cols,
        rows: params.rows,
    })
}

pub async fn terminal_close(
    state: &Arc<Machines>,
    params: VmTerminalCloseParams,
) -> Result<VmTerminalCloseResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let terminal_id = params.terminal_id;
    let terminals = &state.vm.terminals;
    terminals.close(owner, terminal_id.clone()).await?;
    Ok(VmTerminalCloseResult { terminal_id })
}

pub async fn processes(
    state: &Arc<Machines>,
    params: VmProcessesParams,
) -> Result<VmProcessesResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let sampled_ms = now_epoch_ms();
    let processes = match shared_vm_name_for_session(state, &owner).await {
        Some(vm_name) => {
            let what = format!("đọc tiến trình phiên {owner} trong {vm_name}");
            let running = state.vm.shared.session_processes(vm_name, owner).await;
            Some(running.map_err(logged(what))?)
        }
        None => state.vm.own.processes(owner).await?,
    };
    Ok(VmProcessesResult {
        busy: processes.is_none(),
        processes: processes.unwrap_or_default(),
        sampled_ms: SafeU64::saturating(sampled_ms),
    })
}

pub async fn console(
    state: &Arc<Machines>,
    params: VmConsoleParams,
) -> Result<VmConsoleResult, Failure> {
    let actor = state.open_session(&params.session_id).await?;
    let owner = vm_owner(state, &actor).await?;
    let max_bytes = params
        .max_bytes
        .map(|value| value.get())
        .unwrap_or(CONSOLE_DEFAULT_BYTES)
        .min(CONSOLE_MAX_BYTES);
    match shared_vm_name_for_session(state, &owner).await {
        Some(vm_name) => {
            let what = format!("đọc console máy ảo dùng chung {vm_name}");
            let tail = state.vm.shared.console(vm_name, max_bytes).await;
            tail.map_err(logged(what))
        }
        None => state.vm.own.console(owner, max_bytes).await,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        SharedToolExec, dimension, forget_shared_exec, forgotten_execs_path_for, shared_tool_execs,
    };
    use windagent_session_api::log::{
        EventRecord, SessionCreated, SessionKind, StoredEvent, ToolCallRecorded, ToolCallUpdated,
    };
    use windagent_session_api::{ToolKind, ToolStatus};
    use windagent_session_store::{append_batch, read_log};
    use windagent_types::{
        ContentRef, ErrorCode, ItemId, ModelId, ModelRef, ProviderId, SafeU64, SessionId,
        ToolCallId, WorkspaceId,
    };
    use windagent_vm_api::VmExecState;

    #[test]
    fn kich_thuoc_terminal_chi_nhan_1_den_u16_max() {
        assert_eq!(dimension(SafeU64::new(1)), Some(1));
        assert_eq!(dimension(SafeU64::new(80)), Some(80));
        assert_eq!(dimension(SafeU64::new(0)), None);
        assert_eq!(dimension(SafeU64::new(70_000)), None);
    }

    #[test]
    fn shared_exec_forget_loc_lenh_da_xong_ben_qua_khoi_dong_lai_va_tu_choi_dang_chay() {
        let dir = tempfile::tempdir().expect("tempdir");
        let log_path = dir.path().join("sess-shared.jsonl");
        assert_eq!(
            forgotten_execs_path_for(&log_path),
            dir.path().join("sess-shared.vm_forgotten_execs.json")
        );

        let sid = SessionId::from("sess-shared");
        let events = vec![
            EventRecord::at(
                sid.clone(),
                1,
                StoredEvent::SessionCreated(SessionCreated {
                    workspace_id: WorkspaceId::from("ws-1"),
                    kind: SessionKind::Main,
                    parent_session_id: None,
                    title: "demo".to_string(),
                    model_ref: ModelRef {
                        provider_id: ProviderId::from("mock"),
                        model_id: ModelId::from("mock"),
                    },
                }),
                100,
            ),
            EventRecord::at(
                sid.clone(),
                2,
                StoredEvent::ToolCall(ToolCallRecorded {
                    item_id: ItemId::from("item-1"),
                    tool_call_id: ToolCallId::from("call-running"),
                    tool: "run_command".to_string(),
                    title: "sleep".to_string(),
                    kind: ToolKind::Exec,
                    args_preview: r#"{"command":"sleep 30"}"#.to_string(),
                }),
                200,
            ),
            EventRecord::at(
                sid.clone(),
                3,
                StoredEvent::ToolCallUpdate(ToolCallUpdated {
                    tool_call_id: ToolCallId::from("call-running"),
                    status: ToolStatus::Running,
                    output_preview: Some("dang chay\n".to_string()),
                    content_ref: None,
                    citations: None,
                }),
                210,
            ),
            EventRecord::at(
                sid.clone(),
                4,
                StoredEvent::ToolCall(ToolCallRecorded {
                    item_id: ItemId::from("item-2"),
                    tool_call_id: ToolCallId::from("call-done"),
                    tool: "run_command".to_string(),
                    title: "echo".to_string(),
                    kind: ToolKind::Exec,
                    args_preview: r#"{"command":"echo ok"}"#.to_string(),
                }),
                300,
            ),
            EventRecord::at(
                sid.clone(),
                5,
                StoredEvent::ToolCallUpdate(ToolCallUpdated {
                    tool_call_id: ToolCallId::from("call-done"),
                    status: ToolStatus::Completed,
                    output_preview: Some("ok\n".to_string()),
                    content_ref: None,
                    citations: None,
                }),
                310,
            ),
        ];
        append_batch(&log_path, &events).expect("append log");

        let before: Vec<String> = shared_tool_execs(&log_path)
            .into_iter()
            .map(|exec| exec.tool_call_id.0)
            .collect();
        assert_eq!(before, vec!["call-running", "call-done"]);

        let unknown = forget_shared_exec(&log_path, "call-unknown").expect_err("id lạ");
        assert_eq!(unknown.code, ErrorCode::NotFound);

        let running = forget_shared_exec(&log_path, "call-running").expect_err("đang chạy");
        assert_eq!(running.code, ErrorCode::LifecycleConflict);

        assert!(forget_shared_exec(&log_path, "call-done").expect("bỏ lệnh đã xong"));
        assert!(forgotten_execs_path_for(&log_path).is_file());

        // Đọc lại từ đĩa (như sau khi host khởi động lại): lệnh đã bỏ không hiện lại.
        let after: Vec<String> = shared_tool_execs(&log_path)
            .into_iter()
            .map(|exec| exec.tool_call_id.0)
            .collect();
        assert_eq!(after, vec!["call-running"]);
        let again = forget_shared_exec(&log_path, "call-done").expect_err("đã bỏ rồi");
        assert_eq!(again.code, ErrorCode::NotFound);

        // Nhật ký sự kiện gốc giữ nguyên.
        assert_eq!(read_log(&log_path).expect("read log").events.len(), 5);
    }

    #[test]
    fn shared_exec_output_chi_co_phan_lenh_in_ra_va_dung_ma_thoat() {
        // What the log of a real session holds: the answer cut at 400
        // characters, and a reference to the whole output.
        let answer = |body: &str| {
            format!(
                "<untrusted source=\"tool:run_command\">\nexit code: 3; 0.0s; 9 byte\n\
                 shell: bash\nsandbox: vm\n--- output ---\n{body}"
            )
        };
        let mut exec = SharedToolExec {
            tool_call_id: ToolCallId::from("call-1"),
            command: "exit 3".to_string(),
            started_ms: 1,
            status: ToolStatus::Completed,
            output_preview: Some(answer("dau…")),
            content_ref: Some(ContentRef::from("ab")),
        };
        let full = "dau\n--- output ---\n\u{1b}[31mcuoi\u{1b}[0m\n";
        let whole = exec.output(Some(full.as_bytes()), 1024);
        assert_eq!(whole.text, "dau\n--- output ---\ncuoi\n");
        assert!(!whole.truncated);
        assert_eq!(
            (whole.state, whole.exit_code),
            (VmExecState::Exited, Some(3))
        );
        let tail = exec.output(Some(full.as_bytes()), 5);
        assert_eq!((tail.text.as_str(), tail.truncated), ("cuoi\n", true));

        // Nội dung đầy đủ đã mất cùng máy ảo: nói rõ là còn thiếu.
        let lost = exec.output(None, 1024);
        assert_eq!((lost.text.as_str(), lost.truncated), ("dau…", true));
        assert_eq!(lost.exit_code, Some(3));

        // Lệnh đang chạy: đầu ra thô, kể cả khi giống phần vỏ.
        exec.status = ToolStatus::Running;
        exec.content_ref = None;
        exec.output_preview = Some("a\n--- output ---\nb\n".to_string());
        let running = exec.output(None, 1024);
        assert_eq!(running.text, "a\n--- output ---\nb\n");
        assert_eq!(
            (running.state, running.exit_code),
            (VmExecState::Running, None)
        );
        assert!(!running.truncated);
    }
}
