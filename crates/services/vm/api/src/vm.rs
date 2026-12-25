use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, SessionId, ToolCallId, optional};

fn default_root_workload() -> bool {
    true
}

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
    /// báo `supported = false` kèm lý do. Mặc định bật.
    #[serde(default = "gui_by_default")]
    pub gui: bool,
}

const fn gui_by_default() -> bool {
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
            gui: gui_by_default(),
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

/// Loại thay đổi của một tệp trong `work\` so với workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmFileChangeKind {
    Added,
    Modified,
    Deleted,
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmGuiTemplateState {
    Missing,
    Building,
    Ready,
    Failed,
}

/// Trạng thái một lệnh trong guest.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum VmExecState {
    #[default]
    Running,
    Exited,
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
