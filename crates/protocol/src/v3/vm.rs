//! G6 · Máy ảo agent (microVM NVX): kiểu giao thức cho việc tạo phiên chạy
//! trong máy ảo và bảng điều khiển máy ảo (ADR-G6-001, DOC-G6-003 đợt V2/V3).
//!
//! Quy ước số: protocol không dùng `f64`; `cpu_percent_x100` là phần trăm
//! CPU nhân 100 (ví dụ 1234 = 12,34%).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::common::*;
pub use windagent_vm_api::{
    SessionExecution, VmConflictChoice, VmDisplayLeaseHolder, VmDisplayState, VmExecInfo,
    VmExecState, VmFeature, VmFeatureName, VmFileChange, VmFileChangeKind, VmGuiTemplateState,
    VmNetworkPreset, VmOrphan, VmOrphanKind, VmProcess, VmSessionResourceUsage, VmSessionSummary,
    VmSettings, VmState, VmStatusResult, VmSyncDirection, VmSyncEntry, VmSyncTrigger,
};

pub const VM_STATUS: &str = "vm/status";
pub const VM_STOP: &str = "vm/stop";
pub const VM_KILL: &str = "vm/kill";
pub const VM_RESIZE: &str = "vm/resize";
pub const VM_RESOURCES: &str = "vm/resources";
pub const VM_RESOURCES_SET: &str = "vm/resources_set";
pub const VM_SET_NETWORK: &str = "vm/set_network";
pub const VM_IMPORT: &str = "vm/import";
pub const VM_EXPORT: &str = "vm/export";
pub const VM_DELETE: &str = "vm/delete";
pub const VM_LOG: &str = "vm/log";
pub const VM_RESOLVE_CONFLICT: &str = "vm/resolve_conflict";
pub const VM_LIST: &str = "vm/list";
pub const VM_EXEC_LIST: &str = "vm/exec_list";
pub const VM_EXEC_CANCEL: &str = "vm/exec_cancel";
pub const VM_EXEC_STDIN: &str = "vm/exec_stdin";
pub const VM_PROCESSES: &str = "vm/processes";
pub const VM_CONSOLE: &str = "vm/console";
pub const VM_CHANGES: &str = "vm/changes";
pub const VM_DIFF: &str = "vm/diff";
pub const VM_SYNC_LOG: &str = "vm/sync_log";
pub const VM_DISPLAY_OPEN: &str = "vm/display_open";
pub const VM_DISPLAY_CLOSE: &str = "vm/display_close";
pub const VM_DISPLAY_STATUS: &str = "vm/display_status";
pub const VM_DISPLAY_TICKET: &str = "vm/display_ticket";
pub const VM_DISPLAY_LEASE: &str = "vm/display_lease";
pub const VM_ORPHANS: &str = "vm/orphans";
pub const VM_GUI_TEMPLATE: &str = "vm/gui_template";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmStatusParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmStopParams {
    pub session_id: SessionId,
    /// true = kill cứng thay vì dừng êm qua agent.
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmStopResult {
    pub session_id: SessionId,
    pub state: VmState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmKillParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmKillResult {
    pub session_id: SessionId,
    pub state: VmState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResizeParams {
    pub session_id: SessionId,
    pub vcpu: SafeU64,
    pub ram_mib: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResizeResult {
    pub session_id: SessionId,
    pub state: VmState,
}

/// Đọc tài nguyên trực tiếp của guest (vCPU online, RAM tổng/còn trống).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResourcesParams {
    pub session_id: SessionId,
}

/// Đổi số vCPU online/RAM ngay khi máy ảo đang chạy và/hoặc bật tắt tự co giãn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResourcesSetParams {
    pub session_id: SessionId,
    /// Số vCPU online mong muốn (1..=`max_vcpu`); đổi trực tiếp không boot lại.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub vcpu: Option<SafeU64>,
    /// Tổng RAM guest mong muốn (MiB, bội 128 trong [`mem_min_mib`, `mem_capacity_mib`]).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub memory_mib: Option<SafeU64>,
    /// Bật/tắt tự co giãn vCPU cho phiên.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub autoscale_cpu: Option<bool>,
    /// Bật/tắt tự co giãn RAM cho phiên.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub autoscale_memory: Option<bool>,
    /// Giới hạn CPU theo phiên qua cgroup `cpu.max` (phần trăm của một vCPU,
    /// 0 = bỏ giới hạn). Hiện hỗ trợ cho phiên dùng chung.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_cpu_limit_percent: Option<SafeU64>,
    /// Giới hạn RAM theo phiên qua cgroup `memory.max` (MiB, 0 = bỏ giới hạn).
    /// Hiện hỗ trợ cho phiên dùng chung.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_memory_limit_mib: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResourcesResult {
    pub session_id: SessionId,
    pub running: bool,
    /// Số vCPU đang online theo guest; vắng khi máy ảo chưa chạy.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub online_vcpu: Option<SafeU64>,
    /// Số vCPU tối đa của máy ảo (possible CPUs).
    pub max_vcpu: SafeU64,
    /// RAM tổng của guest (MiB).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mem_total_mib: Option<SafeU64>,
    /// RAM còn trống của guest (MiB).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mem_available_mib: Option<SafeU64>,
    /// Tổng RAM mục tiêu hiện tại (RAM boot + phần đã cắm, MiB).
    pub mem_target_mib: SafeU64,
    /// RAM boot tối thiểu của máy ảo (MiB).
    pub mem_min_mib: SafeU64,
    /// Dung lượng RAM tối đa (capacity) của máy ảo (MiB).
    pub mem_capacity_mib: SafeU64,
    pub autoscale_cpu: bool,
    pub autoscale_memory: bool,
    /// Tổng dung lượng đĩa của AgentVm dùng chung (byte); vắng với đường cũ.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub disk_total_bytes: Option<SafeU64>,
    /// Dung lượng còn trống trên đĩa AgentVm dùng chung (byte).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub disk_free_bytes: Option<SafeU64>,
    /// Mức dùng/giới hạn của riêng phiên trong cgroup (phiên dùng chung).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_usage: Option<VmSessionResourceUsage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSetNetworkParams {
    pub session_id: SessionId,
    pub preset: VmNetworkPreset,
    /// Cổng proxy của host cho preset `ProxyOnly` (1..=65535, host kiểm tra).
    /// Cổng gateway của phiên KHÔNG nằm ở đây: nó thuộc lease loopback do
    /// host cấp, client không được chọn cổng host-loopback mở cho guest (P1).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub proxy_port: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSetNetworkResult {
    pub session_id: SessionId,
    pub state: VmState,
}

/// Đưa thay đổi từ guest về thư mục chia sẻ `work\` của host (chưa áp vào
/// workspace thật — dùng `vm/import` cho bước đó).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExportParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExportResult {
    pub session_id: SessionId,
    /// Số mục thay đổi trong `work\` so với bản clone ban đầu (git status).
    pub files_changed: SafeU64,
}

/// Xuất về `work\` rồi nhập vào workspace thật (đây là ranh giới duyệt của
/// người dùng; host đọc/kopi kiểu không-theo-symlink).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmImportParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmImportResult {
    pub session_id: SessionId,
    pub files_changed: SafeU64,
    pub files_deleted: SafeU64,
    /// Đường dẫn xung đột ba chiều (host và guest cùng đổi khác nhau) —
    /// các tệp này KHÔNG bị ghi đè; người dùng giải quyết rồi nhập lại (R2-1).
    #[serde(default)]
    pub conflicts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDeleteParams {
    pub session_id: SessionId,
    /// true = xóa cả thư mục dữ liệu của phiên trong `sessions/`.
    #[serde(default)]
    pub delete_data: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDeleteResult {
    pub ok: bool,
    pub state: VmState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmLogParams {
    pub session_id: SessionId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tail_lines: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmLogResult {
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResolveConflictParams {
    pub session_id: SessionId,
    /// Đường dẫn tương đối (dùng `/`) đang xung đột.
    pub path: String,
    pub keep: VmConflictChoice,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmResolveConflictResult {
    pub session_id: SessionId,
    pub path: String,
    pub resolved: bool,
}

/// Liệt kê các phiên chạy trong máy ảo của một workspace (khung bên
/// "Máy ảo" ở thanh hoạt động). Chỉ phiên gốc; sub-agent dùng chung máy ảo
/// của phiên cha nên không có mục riêng.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmListParams {
    pub workspace_id: WorkspaceId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmListResult {
    /// Mới cập nhật trước.
    pub sessions: Vec<VmSessionSummary>,
}

// ---- G6 V6 · Theo dõi và can thiệp trực tiếp (DOC-G6-004 mục V6) ----

/// Các lệnh đang chạy trong máy ảo của một phiên (kể cả lệnh của sub-agent
/// dùng chung máy ảo đó).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecListParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecListResult {
    /// Cũ trước.
    pub execs: Vec<VmExecInfo>,
}

/// Hủy riêng một lệnh: agent nhận kết quả "người dùng đã hủy lệnh" và lượt
/// vẫn tiếp tục (khác `session/cancel` hủy cả lượt).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecCancelParams {
    pub session_id: SessionId,
    pub exec_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecCancelResult {
    /// `false` khi lệnh đã kết thúc trước đó.
    pub cancelled: bool,
}

/// Gửi dữ liệu vào stdin của một lệnh đang chạy; `close` gửi EOF sau dữ liệu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecStdinParams {
    pub session_id: SessionId,
    pub exec_id: String,
    /// Văn bản UTF-8 gửi nguyên văn (UI tự thêm `\n` khi người dùng nhấn Enter).
    pub data: String,
    #[serde(default)]
    pub close: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecStdinResult {
    pub accepted_bytes: SafeU64,
    pub stdin_open: bool,
}

/// Danh sách tiến trình trong guest (chụp một lần, không boot máy ảo).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmProcessesParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmProcessesResult {
    pub processes: Vec<VmProcess>,
    pub sampled_ms: SafeU64,
    /// Máy ảo đang chạy một lệnh hoặc đồng bộ tệp nên không lấy được danh
    /// sách tiến trình lúc này (guest chỉ chạy một execution một lúc; mở phiên
    /// điều khiển thứ hai có thể kết thúc lệnh đang chạy). `processes` rỗng.
    #[serde(default)]
    pub busy: bool,
}

/// Phần cuối nhật ký OpenVMM của máy ảo (console serial của guest để ngắt
/// kết nối, xem `VmManager::console_tail`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmConsoleParams {
    pub session_id: SessionId,
    /// Mặc định 64 KiB, tối đa 128 KiB.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_bytes: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmConsoleResult {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmChangesParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmChangesResult {
    /// Sắp theo đường dẫn.
    pub files: Vec<VmFileChange>,
    pub computed_ms: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDiffParams {
    pub session_id: SessionId,
    pub path: String,
}

/// Nội dung hai phía để UI dựng diff. Văn bản > 1 MiB hoặc nhị phân thì
/// không gửi nội dung.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDiffResult {
    pub path: String,
    /// Bản trong workspace thật; vắng khi tệp không có ở host.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub host_text: Option<String>,
    /// Bản trong `work\`; vắng khi tệp đã bị xóa trong guest.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub guest_text: Option<String>,
    pub binary: bool,
    pub too_large: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSyncLogParams {
    pub session_id: SessionId,
    /// Mặc định 100, tối đa 500.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub limit: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSyncLogResult {
    /// Mới trước. Giữ trong bộ nhớ host (tối đa 500 mục mỗi phiên).
    pub entries: Vec<VmSyncEntry>,
}

// ---- G6 D2 · Màn hình máy ảo trực tiếp (reverse VNC → WebSocket → noVNC) ----

/// Mở màn hình trực tiếp của máy ảo: host bắt đầu dịch vụ Xvfb + x11vnc
/// reverse trong guest và trả URL WebSocket loopback kèm token cho viewer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayOpenParams {
    pub session_id: SessionId,
    /// Chiều rộng màn hình guest (mặc định 1280).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub width: Option<SafeU64>,
    /// Chiều cao màn hình guest (mặc định 720).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub height: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayOpenResult {
    pub session_id: SessionId,
    /// `ws://127.0.0.1:<port>/?token=<hex>` — chỉ loopback, vé một lần dùng
    /// (TTL 30 giây); cần vé mới qua [`VM_DISPLAY_TICKET`] khi kết nối lại.
    pub ws_url: String,
    pub state: VmDisplayState,
    /// Bên đang giữ quyền điều khiển màn hình của phiên.
    #[serde(default)]
    pub holder: VmDisplayLeaseHolder,
}

/// Xin vé WebSocket mới cho lần (tái) kết nối viewer của relay đang mở.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayTicketParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayTicketResult {
    /// `ws://127.0.0.1:<port>/?token=<hex>` — vé một lần dùng, TTL 30 giây.
    pub ws_url: String,
}

/// Đổi bên giữ quyền điều khiển màn hình (người ↔ agent).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayLeaseParams {
    pub session_id: SessionId,
    pub holder: VmDisplayLeaseHolder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayLeaseResult {
    pub session_id: SessionId,
    pub holder: VmDisplayLeaseHolder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayCloseParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayCloseResult {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayStatusParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmDisplayStatusResult {
    pub session_id: SessionId,
    /// x11vnc trong guest đang nối reverse tới listener màn hình của phiên.
    pub guest_connected: bool,
    /// Có viewer WebSocket (noVNC) đang nối qua relay.
    pub viewer_connected: bool,
    /// Bên đang giữ quyền điều khiển màn hình của phiên.
    #[serde(default)]
    pub holder: VmDisplayLeaseHolder,
}

// ---- G6 agent-vm · Dọn máy ảo mồ côi ----

/// Quét (và tùy chọn dọn) máy ảo mồ côi: tiến trình OpenVMM không còn phiên
/// sở hữu, thư mục phiên không có bản ghi hợp lệ. Mặc định chỉ liệt kê
/// (dry-run); `apply = true` mới dừng/xóa, và chỉ những mục có bằng chứng sở
/// hữu (pid + dòng lệnh + bản ghi) và đã quá thời gian ân hạn.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmOrphansParams {
    #[serde(default)]
    pub apply: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmOrphansResult {
    pub orphans: Vec<VmOrphan>,
    pub freed_bytes: SafeU64,
}

// ---- G6 agent-vm · Template scratch GUI ----

/// Xem trạng thái hoặc bắt đầu build template scratch GUI (một lần: boot VM
/// root, apt cài Xvfb/openbox/D-Bus/AT-SPI/thư viện X11, đặt binary cua-driver
/// đã kiểm SHA256, rồi lưu scratch làm template cho phiên `gui`).
/// `build = true` khi đang `building` thì không khởi động thêm lần nữa.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmGuiTemplateParams {
    #[serde(default)]
    pub build: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmGuiTemplateResult {
    pub state: VmGuiTemplateState,
    /// Phiên bản template (gồm phiên bản cua-driver), vd. `gui-1+cua-driver-0.76.7`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub path: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub size_bytes: Option<SafeU64>,
    /// Tiến độ/lỗi gần nhất (tiếng Việt).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub message: Option<String>,
}

#[cfg(test)]
mod tests {
    use crate::v3::*;
    use serde_json::json;

    #[test]
    fn vm_settings_cu_thieu_field_moi_van_doc_duoc_va_root_bat_mac_dinh() {
        let loaded: VmSettings = serde_json::from_value(json!({
            "processors": 4,
            "ram_mib": 2048,
            "scratch_gib": 4
        }))
        .expect("old settings");
        assert!(loaded.root_workload, "root mặc định bật cho phiên VM mới");
        assert_eq!(loaded.ram_max_mib, None);
        assert!(VmSettings::default().root_workload);

        let configured: VmSettings = serde_json::from_value(json!({
            "processors": 4,
            "ram_mib": 2048,
            "ram_max_mib": 6144,
            "scratch_gib": 4,
            "root_workload": false
        }))
        .expect("configured");
        assert_eq!(configured.ram_max_mib, Some(SafeU64::new(6144)));
        assert!(!configured.root_workload);
    }

    #[test]
    fn resources_set_memory_va_autoscale_la_truong_tuy_chon() {
        let old: VmResourcesSetParams = serde_json::from_value(json!({
            "session_id": "s1",
            "vcpu": 2
        }))
        .expect("old params");
        assert_eq!(old.memory_mib, None);
        assert_eq!(old.autoscale_memory, None);

        let full: VmResourcesSetParams = serde_json::from_value(json!({
            "session_id": "s1",
            "memory_mib": 3072,
            "autoscale_memory": false
        }))
        .expect("memory params");
        assert_eq!(full.memory_mib, Some(SafeU64::new(3072)));
        assert_eq!(full.autoscale_memory, Some(false));
    }

    #[test]
    fn resources_result_serde_co_du_truong_ram_va_tu_co_gian_ram() {
        let result = VmResourcesResult {
            session_id: SessionId::from("s1"),
            running: true,
            online_vcpu: Some(SafeU64::new(2)),
            max_vcpu: SafeU64::new(4),
            mem_total_mib: Some(SafeU64::new(3072)),
            mem_available_mib: Some(SafeU64::new(1024)),
            mem_target_mib: SafeU64::new(3072),
            mem_min_mib: SafeU64::new(2048),
            mem_capacity_mib: SafeU64::new(8192),
            autoscale_cpu: true,
            autoscale_memory: false,
            disk_total_bytes: None,
            disk_free_bytes: None,
            session_usage: None,
        };
        let value = serde_json::to_value(&result).expect("serialize");
        assert_eq!(value["mem_target_mib"], 3072);
        assert_eq!(value["mem_min_mib"], 2048);
        assert_eq!(value["mem_capacity_mib"], 8192);
        assert_eq!(value["autoscale_memory"], false);
        let back: VmResourcesResult = serde_json::from_value(value).expect("deserialize");
        assert_eq!(back, result);
    }
}

// ---- G6 agent-vm · Lệnh mồ côi sau khi nối lại + terminal PTY ----

pub const VM_EXEC_OUTPUT: &str = "vm/exec_output";
pub const VM_EXEC_FORGET: &str = "vm/exec_forget";
pub const VM_TERMINAL_OPEN: &str = "vm/terminal_open";
pub const VM_TERMINAL_READ: &str = "vm/terminal_read";
pub const VM_TERMINAL_WRITE: &str = "vm/terminal_write";
pub const VM_TERMINAL_RESIZE: &str = "vm/terminal_resize";
pub const VM_TERMINAL_CLOSE: &str = "vm/terminal_close";

/// Đọc đuôi output của một lệnh guestd (dùng cho lệnh mồ côi sau nối lại).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecOutputParams {
    pub session_id: SessionId,
    pub exec_id: String,
    /// Mặc định 64 KiB, tối đa 128 KiB.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_bytes: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecOutputResult {
    /// Đuôi output (stdout + stderr theo thứ tự tới, giải mã UTF-8 thay thế).
    pub text: String,
    /// Output dài hơn `max_bytes` nên chỉ trả phần cuối.
    pub truncated: bool,
    pub state: VmExecState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub exit_code: Option<i32>,
}

/// Bỏ một lệnh đã kết thúc khỏi sổ của guestd.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecForgetParams {
    pub session_id: SessionId,
    pub exec_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecForgetResult {
    pub forgotten: bool,
}

/// Mở một terminal PTY trong guest (tối đa 4 terminal mỗi phiên).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalOpenParams {
    pub session_id: SessionId,
    pub cols: SafeU64,
    pub rows: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalOpenResult {
    pub terminal_id: String,
}

/// Đọc từ bộ đệm vòng của terminal từ offset tuyệt đối.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalReadParams {
    pub session_id: SessionId,
    pub terminal_id: String,
    pub offset: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalReadResult {
    pub data_base64: String,
    pub next_offset: SafeU64,
    pub exited: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalWriteParams {
    pub session_id: SessionId,
    pub terminal_id: String,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalWriteResult {
    pub accepted_bytes: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalResizeParams {
    pub session_id: SessionId,
    pub terminal_id: String,
    pub cols: SafeU64,
    pub rows: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalResizeResult {
    pub cols: SafeU64,
    pub rows: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalCloseParams {
    pub session_id: SessionId,
    pub terminal_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmTerminalCloseResult {
    pub terminal_id: String,
}
