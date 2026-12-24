use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use windagent_types::{SafeU64, optional};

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

/// Dung lượng một phiên đang nằm trong máy ảo dùng chung.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AgentVmSessionUsage {
    pub session_id: String,
    pub used_bytes: SafeU64,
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

/// Tên mặc định của máy ảo dùng chung.
pub const AGENT_VM_DEFAULT_NAME: &str = "default";
