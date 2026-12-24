//! Timeline of what was done in a machine, enough to draw it again over the
//! screen as it was.

use windagent_api_macros::dto;

use crate::value::{
    BlobId, Cursor, ExecId, SafeU64, SessionId, ToolCallId, VmActivityId, VmId, Watermark,
};

crate::methods! {
    group D;
    /// Desktop actions and commands of a machine, newest first.
    query "vm.activity.list" VmActivityList(VmActivityListParams) -> VmActivityListResult, v3 [];
}

#[dto]
pub enum VmActivityKind {
    Click,
    DoubleClick,
    RightClick,
    TypeText,
    PressKey,
    Hotkey,
    Scroll,
    SetValue,
    LaunchApp,
    FocusWindow,
    /// The agent read the windows of the desktop.
    Observe,
    Screenshot,
    Command,
}

#[dto]
pub enum VmActivityCategory {
    /// Everything done on the desktop.
    Gui,
    Command,
}

#[dto]
pub struct VmActivity {
    pub activity_id: VmActivityId,
    pub at_ms: SafeU64,
    pub kind: VmActivityKind,
    /// Session that did it; a sub-agent has its own.
    pub session_id: SessionId,
    /// Name of the agent or worker.
    pub worker: Option<String>,
    /// One short line, in Vietnamese.
    pub summary: String,
    /// What was typed, the keys pressed, the scroll direction or the command line.
    pub text: Option<String>,
    /// Where the pointer acted, in screen pixels.
    pub x: Option<u32>,
    pub y: Option<u32>,
    pub screen_width: Option<u32>,
    pub screen_height: Option<u32>,
    /// The screen at this action.
    pub frame: Option<BlobId>,
    /// Omitted while it runs.
    pub ok: Option<bool>,
    pub tool_call_id: Option<ToolCallId>,
    /// Set for a command; see `vm.exec.output`.
    pub exec_id: Option<ExecId>,
    /// Exit code of a command; `None` while it runs or when it did not exit.
    pub exit_code: Option<i32>,
}

#[dto]
pub struct VmActivityListParams {
    pub vm_id: VmId,
    /// Only what this session did.
    pub session_id: Option<SessionId>,
    pub category: Option<VmActivityCategory>,
    pub cursor: Option<Cursor>,
    pub limit: Option<u32>,
}

#[dto]
pub struct VmActivityListResult {
    pub items: Vec<VmActivity>,
    pub next_cursor: Option<Cursor>,
    /// Position in topic `vm:<vm_id>`.
    pub watermark: Watermark,
}
