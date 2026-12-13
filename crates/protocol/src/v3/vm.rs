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
pub const VM_SET_NETWORK: &str = "vm/set_network";
pub const VM_IMPORT: &str = "vm/import";
pub const VM_EXPORT: &str = "vm/export";
pub const VM_DELETE: &str = "vm/delete";
pub const VM_LOG: &str = "vm/log";
pub const VM_RESOLVE_CONFLICT: &str = "vm/resolve_conflict";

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
    /// Kích thước scratch khi tạo mới, GiB (mặc định 8, tệp thưa).
    pub scratch_gib: SafeU64,
    /// Bật root trong guest bằng bản vá nvx (mặc định tắt).
    #[serde(default)]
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
}

impl Default for VmSettings {
    fn default() -> Self {
        Self {
            processors: SafeU64::new(2),
            ram_mib: SafeU64::new(4096),
            scratch_gib: SafeU64::new(8),
            root_workload: false,
            network: VmNetworkPreset::Default,
            work_quota_mib: None,
            data_root: None,
            runtime_root: None,
            scratch_template: None,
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
