//! G7 · Máy ảo dùng chung nhiều agent (ADR-G7-004, P3): một AgentVm sống
//! lâu trên tệp đĩa cố định, nhiều phiên được nạp vào bằng thư mục + cgroup
//! riêng mà không khởi động lại máy ảo.
//!
//! Quy ước số giống các module `vm/*`: không dùng `f64`, dung lượng tính
//! bằng byte/MiB dạng [`SafeU64`].

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::common::*;
use super::vm::VmState;

pub const AGENT_VM_STATUS: &str = "agent_vm/status";
pub const AGENT_VM_START: &str = "agent_vm/start";
pub const AGENT_VM_STOP: &str = "agent_vm/stop";
pub const AGENT_VM_SET_RESOURCES: &str = "agent_vm/set_resources";
pub const AGENT_VM_RESIZE_DISK: &str = "agent_vm/resize_disk";
pub const AGENT_VM_BUILD_TEMPLATE: &str = "agent_vm/build_template";
pub const AGENT_VM_CLEANUP: &str = "agent_vm/cleanup";

/// Tên mặc định của máy ảo dùng chung.
pub const AGENT_VM_DEFAULT_NAME: &str = "default";

fn default_shared_sessions() -> bool {
    true
}

fn default_autoscale_enabled() -> bool {
    true
}

/// Cấu hình mặc định của máy ảo dùng chung trong `HostSettings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmSettings {
    /// Số vCPU tối đa (mặc định 2; chọn 1, 2, 4 hoặc 8 như VM phiên).
    pub processors: SafeU64,
    /// RAM boot (MiB, mặc định 4096, bội 128).
    pub memory_mib: SafeU64,
    /// Dung lượng tệp đĩa cố định (GiB, mặc định 32, tệp thưa).
    pub disk_gib: SafeU64,
    /// Tên máy ảo dùng chung mặc định (vắng = `default`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub vm_name: Option<String>,
    /// Dùng máy ảo dùng chung + `windagent-guest-runtime` cho phiên `execution=vm`
    /// tạo mới (mặc định `true`; đặt `false` để quay lại đường mỗi phiên một VM cũ).
    #[serde(default = "default_shared_sessions")]
    pub shared_sessions: bool,
    /// Tự co giãn vCPU online của AgentVm theo tổng tải (mặc định bật như đường cũ).
    #[serde(default = "default_autoscale_enabled")]
    pub autoscale_cpu: bool,
    /// Tự co giãn RAM hotplug của AgentVm theo tổng tải (mặc định bật như đường cũ).
    #[serde(default = "default_autoscale_enabled")]
    pub autoscale_memory: bool,
    /// Trần vCPU có thể cắm nóng của AgentVm (vắng = `processors`, không vượt quá trần này).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_vcpu: Option<SafeU64>,
    /// Trần RAM (MiB) của AgentVm cho cắm nóng/autoscale (vắng = capacity mặc định theo `memory_mib`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_memory_mib: Option<SafeU64>,
}

impl Default for AgentVmSettings {
    fn default() -> Self {
        Self {
            processors: SafeU64::new(2),
            memory_mib: SafeU64::new(4096),
            disk_gib: SafeU64::new(32),
            vm_name: None,
            shared_sessions: true,
            autoscale_cpu: true,
            autoscale_memory: true,
            max_vcpu: None,
            max_memory_mib: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmStatusParams {
    /// Tên máy ảo dùng chung; vắng = `default`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub name: Option<String>,
}

/// Dung lượng một phiên đang nằm trong máy ảo dùng chung.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmSessionUsage {
    pub session_id: String,
    pub used_bytes: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmStatusResult {
    pub name: String,
    pub state: VmState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub pid: Option<SafeU64>,
    /// Số vCPU tối đa đã cấu hình.
    pub processors: SafeU64,
    /// Số vCPU đang online (hotplug) nếu máy ảo đang chạy.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub online_processors: Option<SafeU64>,
    /// RAM boot (MiB).
    pub memory_mib: SafeU64,
    /// Dung lượng tệp đĩa cố định (GiB).
    pub disk_gib: SafeU64,
    /// Boot id của guest (`/proc/sys/kernel/random/boot_id`) khi đã đọc được.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub boot_id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub uptime_s: Option<SafeU64>,
    pub template_state: AgentVmTemplateState,
    /// Template nền đã sẵn sàng để boot AgentVm mới.
    pub template_ready: bool,
    /// Chưa có template nền: AgentVm đang boot từ scratch mặc định.
    pub template_missing: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub template_version: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub disk_total_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub disk_free_bytes: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mem_total_mib: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub mem_available_mib: Option<SafeU64>,
    #[serde(default)]
    pub sessions: Vec<AgentVmSessionUsage>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub message: Option<String>,
}

/// Trạng thái build template nền "agent base".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentVmTemplateState {
    Missing,
    Building,
    Ready,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmStartParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub name: Option<String>,
    /// Ghi đè số vCPU khi tạo mới (bỏ qua nếu máy ảo đã có bản ghi).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub processors: Option<SafeU64>,
    /// Ghi đè RAM boot (MiB) khi tạo mới.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub memory_mib: Option<SafeU64>,
    /// Ghi đè dung lượng đĩa (GiB) khi tạo mới.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub disk_gib: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmStopParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub name: Option<String>,
    /// true = kill cứng thay vì dừng êm.
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmSetResourcesParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub name: Option<String>,
    /// Số vCPU mong muốn (hotplug nếu không vượt số tối đa đã cấu hình).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub processors: Option<SafeU64>,
    /// Tổng RAM guest mong muốn (MiB, bội 128).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub memory_mib: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmResizeDiskParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub name: Option<String>,
    /// Dung lượng mới (GiB); chỉ nới được, không thu nhỏ.
    pub disk_gib: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmBuildTemplateParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmTemplateResult {
    pub state: AgentVmTemplateState,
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
    /// Tiến độ hoặc lý do lỗi (tiếng Việt).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmCleanupParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub name: Option<String>,
    /// Chỉ dọn phiên đã rảnh lâu hơn số giây này (vắng = 24 giờ).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub older_than_s: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmCleanupResult {
    pub removed: SafeU64,
}
