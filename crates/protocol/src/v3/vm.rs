//! G6 · Máy ảo agent (microVM NVX): kiểu giao thức cho việc tạo phiên chạy
//! trong máy ảo và bảng điều khiển máy ảo (ADR-G6-001, DOC-G6-003 đợt V2/V3).
//!
//! Quy ước số: protocol không dùng `f64`; `cpu_percent_x100` là phần trăm
//! CPU nhân 100 (ví dụ 1234 = 12,34%).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::common::*;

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

/// Nơi một phiên thực thi công cụ chạy lệnh của agent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SessionExecution {
    /// Chạy trên host với sandbox hiện tại (ADR-G4-006). Mặc định.
    #[default]
    Host,
    /// Chạy trong microVM NVX của phiên với toàn quyền trong guest (ADR-G6-001).
    Vm,
}

/// Preset mạng của máy ảo (khớp preset trong `windagent-vm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum VmNetworkPreset {
    /// Internet mở, LAN/metadata bị chặn, host-loopback chỉ mở cổng gateway.
    #[default]
    Default,
    /// Chỉ ra ngoài qua proxy của host (đổi preset cần boot lại VM).
    ProxyOnly,
    /// Không có đường mạng ra ngoài.
    Offline,
}

/// Cấu hình máy ảo mặc định của host / ghi đè theo phiên.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSettings {
    /// Số vCPU (mặc định 2).
    pub processors: SafeU64,
    /// RAM guest tính bằng MiB (mặc định 4096).
    pub ram_mib: SafeU64,
    /// Dung lượng RAM tối đa dự trữ lúc boot cho hotplug (MiB); vắng = tự
    /// tính `min(max(ram_mib*4, ram_mib), 16384, 75% RAM vật lý host)`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub ram_max_mib: Option<SafeU64>,
    /// Kích thước scratch khi tạo mới, GiB (mặc định 8, tệp thưa).
    pub scratch_gib: SafeU64,
    /// Bật root trong guest bằng bản vá nvx (mặc định bật).
    #[serde(default = "default_root_workload")]
    pub root_workload: bool,
    #[serde(default)]
    pub network: VmNetworkPreset,
    /// Hạn cứng dung lượng `work\` tính bằng MiB; vượt → kill VM.
    /// Vắng = không đặt hạn (chỉ cảnh báo dung lượng ổ).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub work_quota_mib: Option<SafeU64>,
    /// Gốc dữ liệu máy ảo (chứa `sessions/` và `runtime/`). Vắng =
    /// `WINDAGENT_VM_DATA_ROOT` hoặc mặc định trong profile của host.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub data_root: Option<String>,
    /// Thư mục gói nvx đã ghim. Vắng = `<data_root>/runtime/nvx-v0.1.0-dev.e4854584a9a4`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub runtime_root: Option<String>,
    /// Ảnh scratch mẫu đã bake toolchain (tùy chọn).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub scratch_template: Option<String>,
    /// Bật desktop GUI trong guest (Xvfb + openbox + D-Bus + AT-SPI +
    /// cua-driver) và công cụ GUI cho agent. Cần template GUI đã build
    /// (`vm/gui_template`); chưa có thì phiên vẫn chạy, tính năng `gui_tools`
    /// báo `supported = false` kèm lý do. Mặc định tắt.
    #[serde(default)]
    pub gui: bool,
}

fn default_root_workload() -> bool {
    true
}

impl Default for VmSettings {
    fn default() -> Self {
        Self {
            processors: SafeU64::new(2),
            ram_mib: SafeU64::new(4096),
            ram_max_mib: None,
            scratch_gib: SafeU64::new(8),
            root_workload: true,
            network: VmNetworkPreset::Default,
            work_quota_mib: None,
            data_root: None,
            runtime_root: None,
            scratch_template: None,
            gui: false,
        }
    }
}

/// Trạng thái máy ảo của một phiên.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmState {
    Creating,
    Running,
    Stopped,
    Attaching,
    Error,
    NotCreated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmStatusParams {
    pub session_id: SessionId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmStatusResult {
    pub session_id: SessionId,
    pub state: VmState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub pid: Option<SafeU64>,
    /// % CPU của tiến trình OpenVMM trên một lõi, nhân 100.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cpu_percent_x100: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub ram_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub scratch_used_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub work_used_bytes: Option<SafeU64>,
    pub preset: VmNetworkPreset,
    pub root: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub message: Option<String>,
    /// Đường dẫn đang xung đột đồng bộ ba chiều (để UI hiện lựa chọn
    /// giữ bản host/bản guest). Rỗng khi không có xung đột.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// Khả năng/giới hạn của từng tính năng máy ảo cho phiên này (học từ
    /// `Feature{supported, limitation}` của cua). UI hiện lý do thay vì lỗi chung.
    #[serde(default)]
    pub features: Vec<VmFeature>,
}

/// Tên tính năng máy ảo được báo trong `VmStatusResult.features`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmFeatureName {
    /// Daemon dài hạn trong guest (`windagent-guestd`) đã nối về host.
    Guestd,
    /// Nhiều lệnh chạy đồng thời trong một VM (cần guestd).
    ConcurrentExec,
    /// Tăng RAM khi đang chạy.
    MemoryGrow,
    /// Giảm RAM khi đang chạy (cần kernel có MEMORY_HOTREMOVE).
    MemoryShrink,
    /// Bật/tắt vCPU khi đang chạy.
    CpuHotplug,
    /// Màn hình trực tiếp (reverse VNC).
    Display,
    /// Công cụ GUI cho agent (cua-driver + AT-SPI trong guest).
    GuiTools,
    /// Kênh virtio-vsock host↔guest.
    Vsock,
    /// Root trong guest.
    Root,
}

/// Một dòng khả năng: có hỗ trợ không, đang hoạt động không, và vì sao không.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmFeature {
    pub name: VmFeatureName,
    /// Máy/gói runtime/cấu hình hiện tại hỗ trợ tính năng này.
    pub supported: bool,
    /// Tính năng đang chạy/đang dùng được ngay lúc này (vd. guestd đã nối).
    pub active: bool,
    /// Lý do tiếng Việt khi `supported = false` hoặc `active = false`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub limitation: Option<String>,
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

/// Mức dùng và giới hạn hiện tại của một phiên trong cgroup của nó
/// (`/sys/fs/cgroup/windagent/<sid>`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSessionResourceUsage {
    /// Tổng thời gian CPU đã dùng của cgroup (`cpu.stat usage_usec`).
    pub cpu_usage_usec: SafeU64,
    /// RAM hiện dùng của cgroup (`memory.current`, byte).
    pub memory_bytes: SafeU64,
    /// Quota CPU hiện tại (`cpu.max`); vắng = không giới hạn (`max`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cpu_max_quota_us: Option<SafeU64>,
    /// Chu kỳ CPU của `cpu.max` (micro giây).
    pub cpu_max_period_us: SafeU64,
    /// Giới hạn RAM hiện tại (`memory.max`, byte); vắng = không giới hạn (`max`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub memory_max_bytes: Option<SafeU64>,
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

/// Lựa chọn giữ bản nào khi một đường dẫn xung đột đồng bộ ba chiều.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum VmConflictChoice {
    /// Giữ bản workspace (host), bỏ bản guest trong `work\`.
    #[default]
    Host,
    /// Nhập bản guest vào workspace (qua ChangeSet như import thường).
    Guest,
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

/// Một phiên chạy trong máy ảo cùng trạng thái máy ảo hiện tại.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSessionSummary {
    pub session_id: SessionId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub title: Option<String>,
    pub updated_ms: SafeU64,
    pub status: VmStatusResult,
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

/// Một lệnh đang chạy trong guest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmExecInfo {
    /// Mã do host cấp, duy nhất trong vòng đời host.
    pub exec_id: String,
    /// Phiên đã chạy lệnh (phiên gốc hoặc sub-agent của nó).
    pub session_id: SessionId,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tool_call_id: Option<ToolCallId>,
    pub command: String,
    /// Thư mục làm việc phía guest.
    pub cwd_guest: String,
    pub started_ms: SafeU64,
    /// Stdin của lệnh còn mở (chưa gửi EOF).
    pub stdin_open: bool,
    /// Trạng thái lệnh (mặc định đang chạy khi vắng — tương thích bản cũ).
    #[serde(default)]
    pub state: VmExecState,
    /// Mã thoát khi lệnh đã kết thúc; vắng nếu còn chạy hoặc chết vì tín hiệu.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub exit_code: Option<i32>,
    /// `true` khi lệnh được phát hiện lại từ sổ của guestd sau khi host khởi
    /// động lại (host hiện tại không có kênh điều khiển lệnh này).
    #[serde(default)]
    pub detached: bool,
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
pub struct VmProcess {
    pub pid: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub ppid: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub user: Option<String>,
    /// % CPU nhân 100.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cpu_percent_x100: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rss_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub elapsed_s: Option<SafeU64>,
    pub command: String,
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

/// Loại thay đổi của một tệp trong `work\` so với workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmFileChangeKind {
    Added,
    Modified,
    Deleted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmChangesParams {
    pub session_id: SessionId,
}

/// Một tệp agent đã đổi trong máy ảo mà workspace thật chưa có.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmFileChange {
    /// Đường dẫn tương đối, dùng `/`.
    pub path: String,
    pub change: VmFileChangeKind,
    /// Cả host và guest cùng đổi khác nhau (xung đột ba chiều).
    pub conflict: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub guest_size: Option<SafeU64>,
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

/// Hướng của một lần đồng bộ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmSyncDirection {
    /// Workspace → `work\` → guest (trước exec, đầu lượt).
    HostToVm,
    /// Guest → `work\` (sau exec, cuối lượt).
    VmToWork,
    /// `work\` → workspace qua ChangeSet (nút Nhập).
    Import,
    /// Guest → `work\` theo yêu cầu (nút Xuất).
    Export,
    /// Người dùng chọn bản giữ cho một xung đột.
    Resolve,
}

/// Lý do kích hoạt đồng bộ.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmSyncTrigger {
    Exec,
    TurnStart,
    TurnEnd,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmSyncEntry {
    pub at_ms: SafeU64,
    pub direction: VmSyncDirection,
    pub trigger: VmSyncTrigger,
    pub files_changed: SafeU64,
    pub files_deleted: SafeU64,
    #[serde(default)]
    pub conflicts: Vec<String>,
    pub duration_ms: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error: Option<String>,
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

/// Trạng thái kết nối màn hình ngay lúc mở.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmDisplayState {
    /// Relay đã sẵn sàng, đang chờ x11vnc trong guest nối ngược.
    Starting,
    /// Guest đã nối tới relay.
    Connected,
}

/// Bên đang giữ quyền điều khiển (nhập liệu) màn hình máy ảo.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmDisplayLeaseHolder {
    /// Agent giữ quyền điều khiển (mặc định): relay bỏ thông điệp nhập của viewer.
    #[default]
    Agent,
    /// Người dùng giữ quyền điều khiển: viewer nhập được, agent bị từ chối `gui_act`.
    Human,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmOrphanKind {
    /// Tiến trình OpenVMM của data root này nhưng phiên không còn gắn/không còn.
    Process,
    /// Thư mục `sessions/<id>` không có phiên tương ứng.
    SessionDir,
    /// Thư mục tạm của PoC/test VM còn sót.
    TempDir,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct VmOrphan {
    pub kind: VmOrphanKind,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub session_id: Option<SessionId>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub pid: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub path: Option<String>,
    /// Dung lượng trên đĩa (byte) nếu là thư mục.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub bytes: Option<SafeU64>,
    /// Vì sao coi là mồ côi (tiếng Việt).
    pub reason: String,
    /// `true` nếu lần gọi này (apply) đã dọn mục này.
    pub cleaned: bool,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmGuiTemplateState {
    Missing,
    Building,
    Ready,
    Failed,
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
    use super::*;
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

/// Trạng thái một lệnh trong guest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmExecState {
    #[default]
    Running,
    Exited,
}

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
