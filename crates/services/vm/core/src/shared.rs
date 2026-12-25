//! G7 · Máy ảo dùng chung nhiều agent (ADR-G7-004, P3).
//!
//! Một `AgentVm` sống lâu trên tệp đĩa cố định `Root_Agent\vms\<tên>\disk.img`
//! (mặc định 32 GiB, tệp thưa). Nhiều phiên được nạp vào cùng máy ảo bằng
//! thư mục `/agents/<sid>/...` và cgroup v2 `/sys/fs/cgroup/windagent/<sid>`
//! mà KHÔNG khởi động lại máy ảo. Toàn bộ lệnh của phiên đi qua daemon
//! `windagent-guestd` (kênh ngược có token của G6), còn boot/dừng/hotplug
//! tài nguyên dùng `VmManager` hiện có. Đường "mỗi phiên một VM" của G6 giữ
//! nguyên, không đổi hành vi.

use std::collections::{HashMap, HashSet};
use std::net::Ipv4Addr;
use std::path::Path;
use std::sync::atomic::{AtomicU16, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::net::{TcpListener, TcpStream};
use tokio_util::sync::CancellationToken;
use windagent_guestd_proto::{
    ExecRecord, PtySize, SERVICE_NAME as GUESTD_SERVICE_NAME, Signal, SpawnRequest, Stream,
};
use windagent_text::{decode_base64, sha256_hex};
use windagent_types::{ErrorCode, Failure};
use windagent_vm::manager::shell_quote;
use windagent_vm::paths::valid_session_id;
use windagent_vm::saved::GUEST_WORK_TARGET;
use windagent_vm::{
    AGENT_VM_DEFAULT_NAME, AgentVmSpec, ShareSpec, VmManager, VmRoot, VmSessionRecord, VmState,
};
use windagent_vm_api::{AgentVmSettings, VmProcess, VmSessionResourceUsage};
pub use windagent_vm_api::{CleanupCandidate, SessionChangeSetState};

use crate::autoscale::AgentVmAutoscaleSnapshot;
use crate::display::{DisplayHub, DisplayInlet};
use crate::guestd::install::{
    GUESTD_CONNECT_TIMEOUT, GUESTD_REATTACH_TIMEOUT, MAX_GUESTD_INPUT_BYTES, guestd_binary_path,
    guestd_service_command, guestd_spawn_env, guestd_spawn_error, install_guestd_binary,
    new_guestd_request_id, read_guestd_token, remove_guestd_token, write_guestd_token,
};
use crate::guestd::{ExecEvent, ExecHandle, GuestdError, GuestdHub};
use crate::gui::{GuiPoll, GuiSessionOps, GuiSessionState};
use crate::ports::ScreenWaiter;
use futures_util::future::BoxFuture;
use windagent_vm::memory::agent_memory_capacity_mib;

mod cleanup;
mod display;
mod gateway;
mod lifecycle;
mod resources;
mod scripts;
mod services;

#[cfg(test)]
mod tests;

pub use self::cleanup::{
    CleanupBackend, CleanupPlan, plan_session_cleanup, run_scheduled_cleanup_pass,
};
use self::cleanup::{admission_refusal, parse_disk_usage_output, parse_meminfo_field};
use self::display::GuiDisplayRegistry;
use self::gateway::GatewayBridge;
use self::scripts::{
    attach_session_script, build_upgrade_script, detach_session_script, disk_usage_script,
    kill_session_script, orphan_dirs_script, parse_cgroup_processes, parse_session_usage,
    parse_shared_orphan_dirs, push_capped, session_limits_script, session_processes_script,
    session_spawn_command, session_spawn_env, session_usage_script, stderr_tail,
    valid_guest_rel_path, validate_binary_name, validate_session_id, validate_vm_name,
};

pub(super) fn vm_error_code(error: &windagent_vm::VmError) -> ErrorCode {
    match error {
        windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
        windagent_vm::VmError::InvalidConfig(_) | windagent_vm::VmError::Unavailable(_) => {
            ErrorCode::InvalidParams
        }
        windagent_vm::VmError::Conflict(_) => ErrorCode::LifecycleConflict,
        _ => ErrorCode::Internal,
    }
}

pub(super) fn vm_failure(error: &windagent_vm::VmError, message: String) -> Failure {
    Failure::new(vm_error_code(error), message)
}

pub(super) fn guestd_spawn_failure(error: GuestdError) -> Failure {
    let code = match &error {
        GuestdError::NotBound | GuestdError::NotConnected | GuestdError::Disconnected => {
            ErrorCode::LifecycleConflict
        }
        _ => ErrorCode::Internal,
    };
    Failure::new(code, guestd_spawn_error(error))
}

/// Cache dung lượng đĩa (`df`/`du`) theo máy ảo dùng chung.
const AGENT_DISK_CACHE_TTL: Duration = Duration::from_secs(10);

/// Ngưỡng từ chối nạp phiên: đĩa còn trống dưới 15%.
const AGENT_ADMISSION_MIN_FREE_PERCENT: u64 = 15;

/// Ngưỡng từ chối nạp phiên: RAM khả dụng dưới 512 MiB.
const AGENT_ADMISSION_MIN_MEM_AVAILABLE_KIB: u64 = 512 * 1024;

/// Hạn một lệnh điều khiển ngắn trong guest (tạo thư mục, đọc `df`/`meminfo`…).
const AGENT_CMD_TIMEOUT: Duration = Duration::from_secs(120);

/// Hạn chờ guest boot xong và daemon guestd nối về.
const AGENT_GUESTD_WAIT: Duration = Duration::from_secs(20);

/// Đường dẫn tìm kiếm trong phiên agent: ưu tiên binary nâng cấp `/opt/windagent/bin`
/// và toolchain cài trong template nền.
const AGENT_SESSION_PATH: &str = "/opt/windagent/bin:/usr/local/cargo/bin:/usr/local/bun/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// Hạn mặc định cho `cleanup_finished` khi caller không truyền (24 giờ).
pub const AGENT_VM_CLEANUP_DEFAULT_SECS: u64 = 24 * 60 * 60;

/// Q-G7-18: giữ thư mục `/agents/<sid>` tối thiểu 7 ngày sau khi ChangeSet
/// của phiên đã được áp dụng hoặc bỏ (hoặc sau khi phiên kết thúc nếu không có ChangeSet).
pub const AGENT_VM_RETENTION_AFTER_SETTLED_SECS: u64 = 7 * 24 * 60 * 60;

/// Q-G7-18: dọn sớm hơn khi dung lượng trống trên đĩa máy ảo dưới 20%.
pub const AGENT_VM_CLEANUP_LOW_DISK_FREE_PERCENT: u64 = 20;

/// Trạng thái build template nền "agent base".
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentTemplateState {
    Missing,
    Building { message: String },
    Ready,
    Failed { message: String },
}

/// Thông tin template nền cho status/UI.
#[derive(Debug, Clone)]
pub struct AgentTemplateInfo {
    pub state: AgentTemplateState,
    pub version: Option<String>,
    pub path: Option<String>,
    pub size_bytes: Option<u64>,
    pub message: Option<String>,
}

/// Dung lượng một phiên trong máy ảo dùng chung.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentVmSessionUsage {
    pub session_id: String,
    pub used_bytes: u64,
}

/// Dung lượng đĩa của máy ảo dùng chung và từng phiên bên trong.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AgentVmDiskUsage {
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub sessions: Vec<AgentVmSessionUsage>,
}

/// Ảnh chụp trạng thái `AgentVm` cho RPC/UI.
#[derive(Debug, Clone)]
pub struct AgentVmStatus {
    pub name: String,
    pub state: VmState,
    pub pid: Option<u32>,
    pub processors: u32,
    pub online_processors: Option<u32>,
    /// % CPU tiến trình OpenVMM so với một lõi (ước lượng từ hai mẫu).
    pub cpu_percent: Option<f64>,
    pub memory_mib: u64,
    pub disk_gib: u64,
    pub boot_id: Option<String>,
    pub uptime_s: Option<u64>,
    pub template: AgentTemplateInfo,
    pub disk: Option<AgentVmDiskUsage>,
    pub mem_total_mib: Option<u64>,
    pub mem_available_mib: Option<u64>,
    pub sessions: Vec<AgentVmSessionUsage>,
    pub message: Option<String>,
}

/// Kết quả bắt một lệnh ngắn trong guest qua guestd.
struct GuestCommandOutput {
    exit_code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// Cấu hình tự co giãn/trần tài nguyên đọc từ `HostSettings.agent_vm`.
#[derive(Debug, Clone)]
struct AgentVmRuntimeConfig {
    autoscale_cpu: bool,
    autoscale_memory: bool,
    max_vcpu: Option<u32>,
    max_memory_mib: Option<u64>,
}

impl Default for AgentVmRuntimeConfig {
    fn default() -> Self {
        Self {
            autoscale_cpu: true,
            autoscale_memory: true,
            max_vcpu: None,
            max_memory_mib: None,
        }
    }
}

/// The size and the limits that the settings ask for.
fn configuration(settings: Option<&AgentVmSettings>) -> (AgentVmSpec, AgentVmRuntimeConfig) {
    let default_spec = settings
        .map(|settings| AgentVmSpec {
            processors: u32::try_from(settings.processors.get()).unwrap_or(2),
            memory_mib: settings.memory_mib.get(),
            disk_gib: settings.disk_gib.get(),
        })
        .unwrap_or_default();
    let runtime_config = settings
        .map(|settings| AgentVmRuntimeConfig {
            autoscale_cpu: settings.autoscale_cpu,
            autoscale_memory: settings.autoscale_memory,
            max_vcpu: settings
                .max_vcpu
                .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX)),
            max_memory_mib: settings.max_memory_mib.map(|value| value.get()),
        })
        .unwrap_or_default();
    (default_spec, runtime_config)
}

/// Một thư mục phiên trong `/agents/<sid>` không còn phiên host tương ứng.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SharedOrphan {
    pub session_id: String,
    pub bytes: u64,
    pub path: String,
    pub cleaned: bool,
}

/// Kết quả đọc nội dung một tệp trong `/agents/<sid>/work` cho `vm/diff`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionFileContent {
    Missing,
    TooLarge,
    Data(Vec<u8>),
}

/// Dịch vụ quản lý các máy ảo dùng chung nhiều agent (ADR-G7-004).
///
/// Dùng `VmManager::for_agent_vms` (thư mục `vms/<tên>/disk.img`) và một
/// `GuestdHub` riêng khóa theo tên máy ảo; token/cổng guestd lưu cạnh VM
/// trong `vms/<tên>/` nên gắn lại được sau khi runtime-host khởi động lại.
pub struct AgentVmService {
    root: VmRoot,
    manager: Arc<VmManager>,
    guestd: GuestdHub,
    default_spec: StdMutex<AgentVmSpec>,
    runtime_config: StdMutex<AgentVmRuntimeConfig>,
    template_state: Arc<StdMutex<AgentTemplateState>>,
    disk_cache: StdMutex<HashMap<String, (Instant, AgentVmDiskUsage)>>,
    vm_locks: StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    gateway_bridges: StdMutex<HashMap<String, Arc<GatewayBridge>>>,
    display: Arc<DisplayHub>,
    display_inlets: StdMutex<HashMap<String, Arc<DisplayInlet>>>,
    gui_displays: StdMutex<HashMap<String, GuiDisplayRegistry>>,
    gui_sessions: StdMutex<HashMap<String, GuiSessionState>>,
    /// Kết nối mới nhất của phiên đang chờ được báo màn hình đã sẵn sàng.
    gui_waiting: StdMutex<HashMap<String, Arc<dyn ScreenWaiter>>>,
    gui_templates: StdMutex<HashMap<String, crate::gui::GuiTemplateState>>,
    gui_install_lock: tokio::sync::Mutex<()>,
    /// Các lần dừng máy ảo dùng chung có chủ đích (đổi đĩa/tài nguyên, lệnh dừng).
    intentional_stops: StdMutex<HashMap<String, u64>>,
}

impl Drop for AgentVmService {
    fn drop(&mut self) {
        self.guestd.cancel_all_sync();
        let bridges: Vec<Arc<GatewayBridge>> = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, bridge)| bridge)
            .collect();
        for bridge in bridges {
            bridge.shutdown_sync();
        }
        let inlets: Vec<Arc<DisplayInlet>> = self
            .display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .map(|(_, inlet)| inlet)
            .collect();
        for inlet in inlets {
            drop(inlet);
        }
    }
}

impl AgentVmService {
    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    #[must_use]
    pub fn any_running(&self) -> bool {
        self.manager.any_running()
    }

    pub fn note_intentional_stop(&self, name: &str) {
        self.intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_owned(), Self::now_ms());
    }

    pub fn clear_intentional_stop(&self, name: &str) {
        self.intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
    }

    pub fn take_intentional_stop(&self, name: &str) -> bool {
        let Some(at) = self
            .intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name)
        else {
            return false;
        };
        Self::now_ms().saturating_sub(at) <= 180_000
    }

    #[must_use]
    pub fn new(root: VmRoot) -> Self {
        Self::from_settings(&root, None)
    }

    /// Dựng service với cấu hình mặc định `HostSettings.agent_vm` (2 vCPU,
    /// 4096 MiB, 32 GiB nếu vắng).
    #[must_use]
    pub fn from_settings(root: &VmRoot, settings: Option<&AgentVmSettings>) -> Self {
        let (default_spec, runtime_config) = configuration(settings);
        let initial_template = if windagent_vm::agent_template::template_ready(root) {
            AgentTemplateState::Ready
        } else {
            AgentTemplateState::Missing
        };
        Self {
            root: root.clone(),
            manager: Arc::new(VmManager::for_agent_vms(root.clone())),
            guestd: GuestdHub::new(),
            default_spec: StdMutex::new(default_spec),
            runtime_config: StdMutex::new(runtime_config),
            template_state: Arc::new(StdMutex::new(initial_template)),
            disk_cache: StdMutex::new(HashMap::new()),
            vm_locks: StdMutex::new(HashMap::new()),
            gateway_bridges: StdMutex::new(HashMap::new()),
            display: Arc::new(DisplayHub::new()),
            display_inlets: StdMutex::new(HashMap::new()),
            gui_displays: StdMutex::new(HashMap::new()),
            gui_sessions: StdMutex::new(HashMap::new()),
            gui_waiting: StdMutex::default(),
            gui_templates: StdMutex::new(HashMap::new()),
            gui_install_lock: tokio::sync::Mutex::new(()),
            intentional_stops: StdMutex::new(HashMap::new()),
        }
    }

    /// Settings for machines that start from now on.
    pub fn configure(&self, settings: Option<&AgentVmSettings>) {
        let (spec, config) = configuration(settings);
        *self
            .default_spec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = spec;
        *self
            .runtime_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }

    /// Cờ tự co giãn CPU/RAM hiện hành (mặc định bật như đường cũ).
    #[must_use]
    pub fn autoscale_flags(&self) -> (bool, bool) {
        let config = self
            .runtime_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (config.autoscale_cpu, config.autoscale_memory)
    }

    /// Bật/tắt cờ tự co giãn trong bộ nhớ (settings đã được handler lưu bền).
    pub fn set_autoscale_flags(&self, cpu: Option<bool>, memory: Option<bool>) {
        let mut config = self
            .runtime_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(value) = cpu {
            config.autoscale_cpu = value;
        }
        if let Some(value) = memory {
            config.autoscale_memory = value;
        }
    }

    fn effective_max_vcpu(&self, boot_processors: u32) -> u32 {
        let configured = self
            .runtime_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .max_vcpu;
        configured
            .map(|max| max.max(boot_processors))
            .unwrap_or(boot_processors)
    }

    fn effective_memory_capacity_mib(&self, memory_mib: u64) -> u64 {
        let configured = self
            .runtime_config
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .max_memory_mib;
        match configured {
            Some(max) => {
                let target = max.max(memory_mib);
                target.div_ceil(128).saturating_mul(128).min(262_144)
            }
            None => agent_memory_capacity_mib(memory_mib),
        }
    }

    #[must_use]
    pub fn vm_root(&self) -> &VmRoot {
        &self.root
    }

    /// Relay màn hình riêng của các phiên trong máy ảo dùng chung.
    #[must_use]
    pub fn display(&self) -> &Arc<DisplayHub> {
        &self.display
    }

    /// Guestd của máy ảo dùng chung đã nối về host chưa.
    #[must_use]
    pub fn guestd_connected(&self, vm: &str) -> bool {
        self.guestd.status(vm).connected
    }

    fn display_registry_path(&self, vm: &str) -> Result<std::path::PathBuf, String> {
        let paths = self.manager.paths(vm).map_err(|error| error.to_string())?;
        Ok(paths.dir().join("gui-displays.json"))
    }

    /// Tên mặc định `default` khi caller không truyền tên.
    #[must_use]
    pub fn resolve_name(name: Option<&str>) -> String {
        name.map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(AGENT_VM_DEFAULT_NAME)
            .to_string()
    }

    #[must_use]
    pub fn configured_spec(&self) -> AgentVmSpec {
        self.default_spec
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn vm_lock(&self, name: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self
            .vm_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Arc::clone(
            locks
                .entry(name.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))),
        )
    }

    fn clear_disk_cache(&self, name: &str) {
        self.disk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
    }

    /// Trạng thái hiện tại; không tự boot máy ảo.
    pub async fn status(&self, name: &str) -> Result<AgentVmStatus, Failure> {
        validate_vm_name(name)
            .map_err(|message| Failure::new(ErrorCode::InvalidParams, message))?;
        self.status_unlocked(name).await
    }
}
