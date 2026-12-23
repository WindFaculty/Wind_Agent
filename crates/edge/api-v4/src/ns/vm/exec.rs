//! Commands, processes and terminals inside a guest.

use windagent_api_macros::dto;

use crate::ns::vm::{StreamTicket, VmIdParams, VmText};
use crate::value::{
    Empty, ExecId, SafeU64, SessionId, TerminalId, ToolCallId, Watermark, VmId};

crate::methods! {
    group D;
    /// Commands of the machine of a session, oldest first.
    query "vm.exec.list" VmExecList(VmIdParams) -> VmExecListResult, v3 ["vm/exec_list"];
    /// End of the output of a command.
    query "vm.exec.output" VmExecOutput(VmExecOutputParams) -> VmExecOutputResult, v3 ["vm/exec_output"];
    /// Writes to the input of a running command.
    command "vm.exec.stdin" VmExecStdin(VmExecStdinParams) -> VmExecStdinResult, v3 ["vm/exec_stdin"];
    /// Stops one command; the turn goes on. `cancelled` is false when it had ended.
    command "vm.exec.cancel" VmExecCancel(VmExecParams) -> VmExecCancelResult, v3 ["vm/exec_cancel"];
    /// Removes an ended command from the list.
    command "vm.exec.forget" VmExecForget(VmExecParams) -> Empty, v3 ["vm/exec_forget"];
    /// Processes of the guest, sampled once.
    query "vm.process.list" VmProcessList(VmIdParams) -> VmProcessListResult, v3 ["vm/processes"];
    /// Opens a terminal in the guest, at most 4 per session.
    command "vm.terminal.open" VmTerminalOpen(VmTerminalOpenParams) -> VmTerminal, v3 ["vm/terminal_open"];
    /// Reads terminal output from an offset, when there is no terminal stream.
    query "vm.terminal.read" VmTerminalRead(VmTerminalReadParams) -> VmTerminalReadResult,
        v3 ["vm/terminal_read"];
    /// Types into a terminal, when there is no terminal stream.
    command "vm.terminal.write" VmTerminalWrite(VmTerminalWriteParams) -> VmInputResult,
        v3 ["vm/terminal_write"];
    /// Changes the size of a terminal.
    command "vm.terminal.resize" VmTerminalResize(VmTerminalResizeParams) -> Empty,
        v3 ["vm/terminal_resize"];
    /// Closes a terminal and what runs in it.
    command "vm.terminal.close" VmTerminalClose(VmTerminalParams) -> Empty, v3 ["vm/terminal_close"];
}

#[dto]
pub enum VmExecState {
    Running,
    Exited,
}

#[dto]
pub struct VmExec {
    pub exec_id: ExecId,
    /// Session that started it, maybe a sub-agent.
    pub session_id: SessionId,
    pub tool_call_id: Option<ToolCallId>,
    pub command: String,
    pub cwd_guest: String,
    pub started_ms: SafeU64,
    pub state: VmExecState,
    pub stdin_open: bool,
    /// Omitted while running, or when a signal ended it.
    pub exit_code: Option<i32>,
    /// Found again after a host restart: it cannot be written to or cancelled.
    pub detached: bool,
}

#[dto]
pub struct VmExecListResult {
    pub items: Vec<VmExec>,
    /// Position in topic `vm:<vm_id>`.
    pub watermark: Watermark,
}

#[dto]
pub struct VmExecParams {
    pub vm_id: VmId,
    pub exec_id: ExecId,
}

#[dto]
pub struct VmExecOutputParams {
    pub vm_id: VmId,
    pub exec_id: ExecId,
    /// 64 KiB when omitted, at most 128 KiB.
    pub max_bytes: Option<u32>,
}

#[dto]
pub struct VmExecOutputResult {
    pub output: VmText,
    pub state: VmExecState,
    pub exit_code: Option<i32>,
    /// Position in topic `vm:<vm_id>`; later output follows as `exec.output_added`.
    pub watermark: Watermark,
}

#[dto]
pub struct VmExecStdinParams {
    pub vm_id: VmId,
    pub exec_id: ExecId,
    /// Sent as is; add the newline yourself.
    pub data: String,
    /// Ends the input after `data`.
    pub close: bool,
}

#[dto]
pub struct VmExecStdinResult {
    pub accepted_bytes: SafeU64,
    pub stdin_open: bool,
}

#[dto]
pub struct VmExecCancelResult {
    pub cancelled: bool,
}

#[dto]
pub struct VmProcess {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub user: Option<String>,
    /// Percent times 100.
    pub cpu_percent_x100: Option<u32>,
    pub rss_bytes: Option<SafeU64>,
    pub elapsed_s: Option<SafeU64>,
    pub command: String,
}

#[dto]
pub struct VmProcessListResult {
    pub items: Vec<VmProcess>,
    pub sampled_ms: SafeU64,
    /// The guest was busy and `items` is empty; ask again later.
    pub busy: bool,
}

#[dto]
pub struct VmTerminalOpenParams {
    pub vm_id: VmId,
    pub cols: u32,
    pub rows: u32,
}

#[dto]
pub struct VmTerminal {
    pub terminal_id: TerminalId,
    /// Live input and output; when omitted use `vm.terminal.read` and `write`.
    pub stream: Option<StreamTicket>,
}

#[dto]
pub struct VmTerminalParams {
    pub vm_id: VmId,
    pub terminal_id: TerminalId,
}

#[dto]
pub struct VmTerminalReadParams {
    pub vm_id: VmId,
    pub terminal_id: TerminalId,
    pub offset: SafeU64,
}

#[dto]
pub struct VmTerminalReadResult {
    pub data_base64: String,
    pub next_offset: SafeU64,
    pub exited: bool,
    pub exit_code: Option<i32>,
}

#[dto]
pub struct VmTerminalWriteParams {
    pub vm_id: VmId,
    pub terminal_id: TerminalId,
    pub data_base64: String,
}

#[dto]
pub struct VmInputResult {
    pub accepted_bytes: SafeU64,
}

#[dto]
pub struct VmTerminalResizeParams {
    pub vm_id: VmId,
    pub terminal_id: TerminalId,
    pub cols: u32,
    pub rows: u32,
}
