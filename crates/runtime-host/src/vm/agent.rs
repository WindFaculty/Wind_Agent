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
use windagent_protocol::v3::guest_runtime::decode_base64;
use windagent_protocol::v3::{AgentVmSettings, VmProcess, VmSessionResourceUsage};
use windagent_vm::manager::shell_quote;
use windagent_vm::paths::valid_session_id;
use windagent_vm::saved::GUEST_WORK_TARGET;
use windagent_vm::{
    AGENT_VM_DEFAULT_NAME, AgentVmSpec, ShareSpec, VmManager, VmRoot, VmSessionRecord, VmState,
};

use crate::vm::autoscale::AgentVmAutoscaleSnapshot;
use crate::vm::display::{DisplayHub, DisplayInlet};
use crate::vm::guestd::{ExecEvent, ExecHandle, GuestdHub};
use crate::vm::gui::{GuiPoll, GuiSessionOps, GuiSessionState};
use crate::vm::service::{
    GUESTD_CONNECT_TIMEOUT, GUESTD_REATTACH_TIMEOUT, MAX_GUESTD_INPUT_BYTES,
    default_memory_capacity_mib, guestd_binary_path, guestd_service_command, guestd_spawn_env,
    guestd_spawn_error, host_total_memory_mib, install_guestd_binary, new_guestd_request_id,
    read_guestd_token, remove_guestd_token, sha256_hex, write_guestd_token,
};
use futures_util::future::BoxFuture;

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
/// Chu kỳ chạy lịch dọn thư mục phiên trong máy ảo dùng chung (15 phút).
pub const AGENT_VM_CLEANUP_INTERVAL: Duration = Duration::from_secs(15 * 60);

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

/// Cầu nối TCP loopback ổn định cho cổng gateway của một `AgentVm` (G7 P5):
/// OpenVMM mở đúng `gateway_port` trong firewall lúc boot; cầu nối giữ cổng
/// đó và chuyển tiếp sang cổng động hiện tại của `LoopbackGateway` (có thể
/// đổi khi lease xoay hoặc sau khi host khởi động lại) mà không cần boot lại VM.
struct GatewayBridge {
    port: u16,
    target_port: Arc<AtomicU16>,
    cancel: CancellationToken,
    task: StdMutex<Option<tokio::task::JoinHandle<()>>>,
}

impl GatewayBridge {
    async fn bind(preferred_port: Option<u16>) -> std::io::Result<Arc<Self>> {
        let listener = match preferred_port {
            Some(port) => TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?,
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?,
        };
        let port = listener.local_addr()?.port();
        let target_port = Arc::new(AtomicU16::new(0));
        let cancel = CancellationToken::new();
        let target_bg = Arc::clone(&target_port);
        let cancel_bg = cancel.clone();
        let handle = tokio::spawn(async move {
            loop {
                let accepted = tokio::select! {
                    () = cancel_bg.cancelled() => break,
                    res = listener.accept() => res,
                };
                let Ok((mut inbound, _)) = accepted else {
                    if cancel_bg.is_cancelled() {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    continue;
                };
                let dst_port = target_bg.load(Ordering::SeqCst);
                if dst_port == 0 {
                    drop(inbound);
                    continue;
                }
                tokio::spawn(async move {
                    if let Ok(mut outbound) =
                        TcpStream::connect((Ipv4Addr::LOCALHOST, dst_port)).await
                    {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
            }
        });
        Ok(Arc::new(Self {
            port,
            target_port,
            cancel,
            task: StdMutex::new(Some(handle)),
        }))
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn set_target_port(&self, port: u16) {
        self.target_port.store(port, Ordering::SeqCst);
    }

    fn shutdown_sync(&self) {
        self.cancel.cancel();
        if let Some(task) = self
            .task
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            task.abort();
        }
    }
}

impl Drop for GatewayBridge {
    fn drop(&mut self) {
        self.shutdown_sync();
    }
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
    gui_templates: StdMutex<HashMap<String, crate::vm::service::GuiTemplateState>>,
    gui_install_lock: tokio::sync::Mutex<()>,
    /// Các lần dừng máy ảo dùng chung có chủ đích (đổi đĩa/tài nguyên, lệnh dừng).
    intentional_stops: StdMutex<HashMap<String, u64>>,
}

/// Trạng thái bền của việc cấp màn hình X `:N` theo phiên trong AgentVm.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GuiDisplayRegistry {
    next_display: u32,
    sessions: HashMap<String, u32>,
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
            gui_templates: StdMutex::new(HashMap::new()),
            gui_install_lock: tokio::sync::Mutex::new(()),
            intentional_stops: StdMutex::new(HashMap::new()),
        }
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

    /// Cấp màn hình X `:N` bền cho phiên trong AgentVm (mỗi phiên một số,
    /// không trùng giữa các phiên đang sống; giữ nguyên qua lần host khởi
    /// động lại). Trả `N` để dùng `DISPLAY=:N`.
    pub fn ensure_display(&self, vm: &str, session_id: &str) -> Result<u32, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let path = self.display_registry_path(vm)?;
        let mut all = self
            .gui_displays
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let registry = all.entry(vm.to_string()).or_insert_with(|| {
            std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<GuiDisplayRegistry>(&bytes).ok())
                .unwrap_or_default()
        });
        if let Some(display) = registry.sessions.get(session_id) {
            return Ok(*display);
        }
        // Các phiên đang sống (đã nạp) không bao giờ trùng số.
        let mut candidate = registry.next_display.max(1);
        while candidate <= 59_000 {
            if !registry.sessions.values().any(|used| *used == candidate) {
                break;
            }
            candidate += 1;
        }
        if candidate > 59_000 {
            return Err("Hết số hiển thị X trống cho máy ảo dùng chung".to_string());
        }
        registry.next_display = candidate + 1;
        registry.sessions.insert(session_id.to_string(), candidate);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                format!(
                    "Không tạo được thư mục lưu số hiển thị {}: {error}",
                    parent.display()
                )
            })?;
        }
        let encoded = serde_json::to_vec_pretty(registry)
            .map_err(|error| format!("Không tuần tự hóa được số hiển thị: {error}"))?;
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        std::fs::write(&tmp, &encoded)
            .map_err(|error| format!("Không ghi được {}: {error}", tmp.display()))?;
        if let Err(rename_err) = std::fs::rename(&tmp, &path) {
            let write = std::fs::write(&path, &encoded);
            let _ = std::fs::remove_file(&tmp);
            write.map_err(|error| {
                format!(
                    "Không lưu được số hiển thị vào {} (rename: {rename_err}): {error}",
                    path.display()
                )
            })?;
        }
        Ok(candidate)
    }

    /// Cổng loopback listener của inlet màn hình dùng chung (firewall mở cổng này).
    #[must_use]
    pub fn screen_inlet_port(&self, vm: &str) -> Option<u16> {
        self.display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .map(|inlet| inlet.port())
    }

    async fn ensure_display_inlet(
        &self,
        name: &str,
        preferred: Option<u16>,
    ) -> Result<Arc<DisplayInlet>, String> {
        if let Some(existing) = self
            .display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
        {
            return Ok(existing);
        }
        let inlet = DisplayInlet::bind(Arc::clone(&self.display), preferred)
            .await
            .map_err(|error| {
                format!(
                    "Không mở được cổng inlet màn hình cho máy ảo dùng chung {name} (cổng {preferred:?}): {error}"
                )
            })?;
        self.display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_string(), Arc::clone(&inlet));
        Ok(inlet)
    }

    fn drop_display_inlet(&self, name: &str) {
        let inlet = self
            .display_inlets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name);
        drop(inlet);
    }

    /// Trạng thái phiên GUI của một phiên trong máy ảo dùng chung.
    #[must_use]
    pub fn gui_session_state(&self, session_id: &str) -> GuiSessionState {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
            .unwrap_or(GuiSessionState::Off)
    }

    /// Chờ ngắn phiên GUI đang `Starting` chuyển sang trạng thái khác.
    pub async fn wait_gui_session_ready(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> GuiSessionState {
        let deadline = Instant::now() + timeout;
        loop {
            let state = self.gui_session_state(session_id);
            if state != GuiSessionState::Starting || Instant::now() >= deadline {
                return state;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// `true` khi đã biết máy ảo dùng chung đã cài gói GUI + cua-driver.
    #[must_use]
    pub fn gui_template_ready_known(&self, vm: &str) -> bool {
        matches!(
            self.gui_templates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(vm),
            Some(crate::vm::service::GuiTemplateState::Ready)
        )
    }

    fn validate_service_name(name: &str) -> Result<(), String> {
        if name.is_empty()
            || name.len() > 32
            || name == "."
            || name == ".."
            || !name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
        {
            return Err(format!("tên dịch vụ phiên không hợp lệ: {name:?}"));
        }
        Ok(())
    }

    /// Chạy một dịch vụ nền dài hạn của phiên trong guestd (script tự ghi
    /// pidfile/log trong `/agents/<sid>/run/`).
    pub async fn start_service_with_env(
        &self,
        vm: &str,
        session_id: &str,
        name: &str,
        script: &str,
        env: &[(String, String)],
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let argv = vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()];
        let command = session_spawn_command(session_id, &argv)?;
        let env = session_spawn_env(session_id, env)?;
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command,
            cwd: format!("/agents/{session_id}/work"),
            env,
            stdin: false,
            pty: None,
            timeout_ms: None,
            tag: Some(format!("agent-vm-service:{session_id}:{name}")),
        };
        let handle = self
            .guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)?;
        drop(handle);
        Ok(())
    }

    /// Dịch vụ `name` của phiên có đang chạy trong guest không.
    pub async fn service_running(
        &self,
        vm: &str,
        session_id: &str,
        name: &str,
    ) -> Result<bool, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        let script = format!(
            "pidfile=/agents/{session_id}/run/{name}.pid; if [ -r \"$pidfile\" ]; then pid=$(cat \"$pidfile\" 2>/dev/null || true); if [ -n \"$pid\" ] && kill -0 \"$pid\" 2>/dev/null; then echo running; exit 0; fi; fi; echo stopped"
        );
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        Ok(String::from_utf8_lossy(&output.stdout).trim() == "running")
    }

    /// Dừng dịch vụ `name` của phiên (SIGTERM nhóm tiến trình, sau 5 s SIGKILL).
    pub async fn stop_service(&self, vm: &str, session_id: &str, name: &str) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        if !self.guestd.status(vm).connected {
            return Ok(());
        }
        let script = format!(
            "pidfile=/agents/{session_id}/run/{name}.pid; if [ -r \"$pidfile\" ]; then pid=$(cat \"$pidfile\" 2>/dev/null || true); if [ -n \"$pid\" ]; then kill -TERM -\"$pid\" 2>/dev/null || kill -TERM \"$pid\" 2>/dev/null || true; i=0; while kill -0 \"$pid\" 2>/dev/null && [ \"$i\" -lt 50 ]; do sleep 0.1; i=$((i+1)); done; kill -KILL -\"$pid\" 2>/dev/null || kill -KILL \"$pid\" 2>/dev/null || true; fi; rm -f \"$pidfile\"; fi; exit 0"
        );
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không dừng được dịch vụ {name} của phiên {session_id}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Đọc `max_bytes` cuối nhật ký dịch vụ `name` của phiên.
    pub async fn service_log(
        &self,
        vm: &str,
        session_id: &str,
        name: &str,
        max_bytes: u32,
    ) -> Result<Vec<u8>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        Self::validate_service_name(name)?;
        let script = format!(
            "if [ -r /agents/{session_id}/run/{name}.log ]; then tail -c {max_bytes} /agents/{session_id}/run/{name}.log; fi"
        );
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        Ok(output.stdout)
    }

    /// Cài gói GUI + cua-driver một lần vào máy ảo dùng chung (idempotent).
    async fn install_shared_gui_on_vm(&self, vm: &str) -> Result<(), String> {
        let output = self
            .run_guest_command(
                vm,
                &windagent_vm::gui_session::shared_gui_install_script(),
                Duration::from_secs(1800),
            )
            .await?;
        if output.exit_code != Some(0) {
            let detail = stderr_tail(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let tail: Vec<&str> = stdout.lines().rev().take(6).collect();
            let tail = tail.into_iter().rev().collect::<Vec<_>>().join("\n");
            return Err(format!(
                "cài gói GUI trong máy ảo dùng chung lỗi (mã {:?}): {detail}{}",
                output.exit_code,
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(" | {tail}")
                }
            ));
        }
        Ok(())
    }

    /// Khởi động phiên GUI của một phiên trong máy ảo dùng chung (nền) và
    /// báo guest-runtime bật công cụ GUI khi dịch vụ Ready.
    pub async fn start_gui_session(
        self: &Arc<Self>,
        vm: &str,
        session_id: &str,
        proxy: Option<Arc<crate::vm::session::VmSessionProxy>>,
    ) {
        let display_number = match self.ensure_display(vm, session_id) {
            Ok(display) => display,
            Err(error) => {
                self.set_gui_session_state(
                    session_id,
                    GuiSessionState::Failed {
                        message: format!("không cấp được màn hình X cho phiên: {error}"),
                    },
                );
                return;
            }
        };
        let start = {
            let mut states = self
                .gui_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match states.get(session_id) {
                Some(GuiSessionState::Starting | GuiSessionState::Ready) => false,
                _ => {
                    states.insert(session_id.to_string(), GuiSessionState::Starting);
                    true
                }
            }
        };
        if !start {
            if self.gui_session_state(session_id) == GuiSessionState::Ready
                && let Some(proxy) = proxy
            {
                self.notify_gui_ready(vm, session_id, display_number, &proxy)
                    .await;
            }
            return;
        }
        let service = Arc::clone(self);
        let vm = vm.to_string();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            {
                let _install_guard = service.gui_install_lock.lock().await;
                if let Err(message) = service.install_shared_gui_on_vm(&vm).await {
                    eprintln!("windagent-runtime-host: phiên GUI của {sid} lỗi: {message}");
                    service.set_gui_session_state(
                        &sid,
                        GuiSessionState::Failed {
                            message: message.clone(),
                        },
                    );
                    service
                        .gui_templates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(
                            vm.clone(),
                            crate::vm::service::GuiTemplateState::Failed { message },
                        );
                    return;
                }
                service
                    .gui_templates
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(vm.clone(), crate::vm::service::GuiTemplateState::Ready);
            }
            let display = format!(":{display_number}");
            let script = windagent_vm::gui_session::gui_service_script_shared(
                &sid,
                &display,
                windagent_vm::gui_session::GUI_SESSION_WIDTH,
                windagent_vm::gui_session::GUI_SESSION_HEIGHT,
            );
            let ops = SharedGuiOps {
                service: Arc::clone(&service),
                vm: vm.clone(),
            };
            let poll = GuiPoll {
                timeout: Duration::from_secs(600),
                interval: GuiPoll::default().interval,
            };
            let state = crate::vm::gui::run_gui_session_with_script(
                &ops,
                &sid,
                windagent_vm::gui_session::GUI_SESSION_WIDTH,
                windagent_vm::gui_session::GUI_SESSION_HEIGHT,
                poll,
                &script,
            )
            .await;
            if let GuiSessionState::Failed { message } = &state {
                eprintln!("windagent-runtime-host: phiên GUI của {sid} lỗi: {message}");
            }
            service.set_gui_session_state(&sid, state.clone());
            if state == GuiSessionState::Ready
                && let Some(proxy) = proxy
            {
                service
                    .notify_gui_ready(&vm, &sid, display_number, &proxy)
                    .await;
            }
        });
    }

    async fn notify_gui_ready(
        &self,
        vm: &str,
        session_id: &str,
        display_number: u32,
        proxy: &Arc<crate::vm::session::VmSessionProxy>,
    ) {
        let display = format!(":{display_number}");
        let socket = format!("/agents/{session_id}/run/cua-driver.sock");
        if let Err(error) = proxy.set_gui(true, Some(display), Some(socket)).await {
            eprintln!(
                "windagent-runtime-host: báo bật công cụ GUI cho phiên {session_id} lỗi: {error}"
            );
            return;
        }
        let holder = self.display.lease(session_id);
        if let Err(error) = proxy.set_gui_lease(holder).await {
            eprintln!("windagent-runtime-host: gửi lease GUI cho phiên {session_id} lỗi: {error}");
        }
        let _ = vm;
    }

    pub(crate) fn set_gui_session_state(&self, session_id: &str, state: GuiSessionState) {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_string(), state);
    }

    /// Trạng thái template GUI cho máy ảo dùng chung: kiểm tra marker trong
    /// guest (`/opt/windagent/gui-template`); `build = true` cài nền.
    pub async fn shared_gui_template(
        self: &Arc<Self>,
        vm: &str,
        build: bool,
    ) -> crate::vm::service::GuiTemplateInfo {
        validate_vm_name(vm).ok();
        let known = self
            .gui_templates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .cloned();
        if known.is_none() {
            let mut ready = false;
            if self.guestd.status(vm).connected {
                let script = "if [ -r /opt/windagent/gui-template ]; then cat /opt/windagent/gui-template; fi";
                if let Ok(Ok(output)) = tokio::time::timeout(
                    Duration::from_secs(5),
                    self.run_guest_command(vm, script, Duration::from_secs(5)),
                )
                .await
                    && output.exit_code == Some(0)
                    && String::from_utf8_lossy(&output.stdout).trim()
                        == windagent_vm::gui_template::TEMPLATE_VERSION
                {
                    ready = true;
                }
            }
            self.gui_templates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(
                    vm.to_string(),
                    if ready {
                        crate::vm::service::GuiTemplateState::Ready
                    } else {
                        crate::vm::service::GuiTemplateState::Missing
                    },
                );
        }
        if build {
            let mut states = self
                .gui_templates
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if matches!(
                states.get(vm),
                Some(crate::vm::service::GuiTemplateState::Missing)
                    | Some(crate::vm::service::GuiTemplateState::Failed { .. })
            ) {
                states.insert(
                    vm.to_string(),
                    crate::vm::service::GuiTemplateState::Building {
                        message: "đang cài gói GUI và cua-driver trong máy ảo dùng chung…"
                            .to_string(),
                    },
                );
                drop(states);
                let service = Arc::clone(self);
                let vm_name = vm.to_string();
                tokio::spawn(async move {
                    let _install_guard = service.gui_install_lock.lock().await;
                    let result = async {
                        service.ensure_running(&vm_name).await?;
                        service.install_shared_gui_on_vm(&vm_name).await
                    }
                    .await;
                    let next = match result {
                        Ok(()) => crate::vm::service::GuiTemplateState::Ready,
                        Err(message) => crate::vm::service::GuiTemplateState::Failed { message },
                    };
                    service
                        .gui_templates
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .insert(vm_name, next);
                });
            }
        }
        let state = self
            .gui_templates
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .cloned()
            .unwrap_or(crate::vm::service::GuiTemplateState::Missing);
        let ready = state == crate::vm::service::GuiTemplateState::Ready;
        let message = match &state {
            crate::vm::service::GuiTemplateState::Building { message }
            | crate::vm::service::GuiTemplateState::Failed { message } => Some(message.clone()),
            _ => None,
        };
        crate::vm::service::GuiTemplateInfo {
            state,
            version: ready.then(|| windagent_vm::gui_template::TEMPLATE_VERSION.to_string()),
            path: ready.then(|| "/opt/windagent/gui-template".to_string()),
            size_bytes: None,
            message,
        }
    }

    /// Đóng toàn bộ listener phía host (guestd + cầu gateway) khi host thoát
    /// mà KHÔNG dừng tiến trình OpenVMM đang chạy (REQ-G7-011).
    pub async fn disconnect_all(&self) {
        self.guestd.unregister_all().await;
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
        drop(inlets);
    }

    async fn ensure_gateway_bridge(
        &self,
        name: &str,
        preferred_port: Option<u16>,
    ) -> Result<Arc<GatewayBridge>, String> {
        if let Some(existing) = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(name)
            .cloned()
        {
            return Ok(existing);
        }
        let bridge = GatewayBridge::bind(preferred_port).await.map_err(|error| {
            format!(
                "Không bind được cầu gateway loopback cho máy ảo dùng chung {name} (cổng {:?}): {error}",
                preferred_port
            )
        })?;
        self.gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(name.to_string(), Arc::clone(&bridge));
        Ok(bridge)
    }

    fn drop_gateway_bridge(&self, name: &str) {
        if let Some(bridge) = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(name)
        {
            bridge.shutdown_sync();
        }
    }

    /// Trỏ cầu gateway của `AgentVm` sang cổng `target_port` của `LoopbackGateway`
    /// và trả về cổng `gateway_port` mà guest gọi tại `http://10.0.0.1:<port>/v1`.
    pub async fn set_gateway_target(&self, vm: &str, target_port: u16) -> Result<u16, String> {
        validate_vm_name(vm)?;
        let bridge = self
            .gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .cloned()
            .ok_or_else(|| {
                format!(
                    "Máy ảo dùng chung {vm} chưa có cổng gateway loopback mở trong firewall; hãy dừng và khởi động lại máy ảo dùng chung"
                )
            })?;
        bridge.set_target_port(target_port);
        Ok(bridge.port())
    }

    /// Cổng gateway host-loopback đã mở trong firewall của `AgentVm` (nếu có).
    #[must_use]
    pub fn gateway_port(&self, vm: &str) -> Option<u16> {
        self.gateway_bridges
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(vm)
            .map(|bridge| bridge.port())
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
    pub async fn status(&self, name: &str) -> Result<AgentVmStatus, String> {
        validate_vm_name(name)?;
        self.status_unlocked(name).await
    }

    async fn status_unlocked(&self, name: &str) -> Result<AgentVmStatus, String> {
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager.record(&vm_name).map_err(|e| e.to_string())?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|e| format!("tác vụ đọc trạng thái máy ảo dùng chung bị hủy: {e}"))??;
        let spec = record
            .as_ref()
            .map(agent_spec_from_record)
            .unwrap_or_else(|| self.configured_spec());
        let template = self.template_info();
        let guestd_status = self.guestd.status(name);
        let mut online_processors = None;
        let mut uptime_s = None;
        let mut mem_total_mib = None;
        let mut mem_available_mib = None;
        if guestd_status.connected
            && let Ok(Ok(info)) =
                tokio::time::timeout(Duration::from_secs(2), self.guestd.health(name)).await
        {
            online_processors = Some(info.online_cpus);
            uptime_s = Some(info.uptime_ms / 1000);
            mem_total_mib = Some(info.mem_total_kib / 1024);
            mem_available_mib = Some(info.mem_available_kib / 1024);
        }
        let disk = if status.state == VmState::Running && guestd_status.connected {
            self.disk_usage(name).await.ok()
        } else {
            None
        };
        let sessions = disk
            .as_ref()
            .map(|disk| disk.sessions.clone())
            .unwrap_or_default();
        Ok(AgentVmStatus {
            name: name.to_string(),
            state: status.state,
            pid: status.pid,
            processors: spec.processors,
            online_processors,
            cpu_percent: status.cpu_percent,
            memory_mib: spec.memory_mib,
            disk_gib: spec.disk_gib,
            boot_id: guestd_status.boot_id,
            uptime_s,
            template,
            disk,
            mem_total_mib,
            mem_available_mib,
            sessions,
            message: status.message,
        })
    }

    /// Boot hoặc gắn lại AgentVm `name` (mặc định dùng spec trong
    /// `HostSettings.agent_vm` nếu chưa có bản ghi).
    pub async fn ensure_running(&self, name: &str) -> Result<AgentVmStatus, String> {
        self.ensure_running_inner(name, None).await
    }

    /// Như [`Self::ensure_running`] nhưng cho phép chỉ định spec khi tạo mới
    /// (bản ghi đã có vẫn dùng spec đã lưu; đổi tài nguyên qua `set_resources`
    /// / `resize_disk`).
    pub async fn ensure_running_with_spec(
        &self,
        name: &str,
        spec: AgentVmSpec,
    ) -> Result<AgentVmStatus, String> {
        self.ensure_running_inner(name, Some(spec)).await
    }

    async fn ensure_running_inner(
        &self,
        name: &str,
        explicit_spec: Option<AgentVmSpec>,
    ) -> Result<AgentVmStatus, String> {
        validate_vm_name(name)?;
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let status = tokio::task::spawn_blocking(move || manager.status(&vm_name))
            .await
            .map_err(|e| format!("tác vụ kiểm tra máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?;
        if status.state == VmState::Running {
            self.ensure_guestd_reattach(name).await?;
        } else {
            self.boot_vm(name, explicit_spec).await?;
        }
        self.status_unlocked(name).await
    }

    async fn boot_vm(&self, name: &str, explicit_spec: Option<AgentVmSpec>) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let record = tokio::task::spawn_blocking(move || manager.record(&vm_name))
            .await
            .map_err(|e| format!("tác vụ đọc bản ghi máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?;
        let spec = match record.as_ref() {
            Some(record) => agent_spec_from_record(record),
            None => explicit_spec.unwrap_or_else(|| self.configured_spec()),
        };
        let preferred_screen = record.as_ref().and_then(|record| record.spec.screen_port);
        spec.validate()
            .map_err(|error| format!("cấu hình máy ảo dùng chung {name} không hợp lệ: {error}"))?;
        // Trần vCPU có thể cắm nóng (`agent_vm.max_vcpu`): boot đủ possible,
        // chỉ online số vCPU cấu hình để autoscale còn chỗ tăng không boot lại.
        let possible = self.effective_max_vcpu(spec.processors);
        if possible != spec.processors {
            let candidate = AgentVmSpec {
                processors: possible,
                memory_mib: spec.memory_mib,
                disk_gib: spec.disk_gib,
            };
            candidate.validate().map_err(|error| {
                format!("cấu hình vCPU tối đa máy ảo dùng chung {name} không hợp lệ: {error}")
            })?;
        }
        let recorded_online = record
            .as_ref()
            .and_then(|record| record.spec.online_processors);
        let desired_online = recorded_online
            .unwrap_or(spec.processors)
            .clamp(1, possible);
        self.guestd.unregister_session(name).await;
        self.drop_gateway_bridge(name);
        self.drop_display_inlet(name);
        self.clear_disk_cache(name);
        let binding = self.guestd.bind_session(name).await.map_err(|error| {
            format!("Không cấp được cổng daemon guest cho máy ảo {name}: {error}")
        })?;
        let gateway_bridge = self.ensure_gateway_bridge(name, None).await?;
        let display_inlet = self.ensure_display_inlet(name, preferred_screen).await?;
        write_guestd_token(&self.manager, name, &binding.token)?;
        let mut vm_spec = spec.vm_spec();
        vm_spec.processors = possible;
        vm_spec.online_processors = (desired_online < possible).then_some(desired_online);
        vm_spec.memory_capacity_mib = Some(self.effective_memory_capacity_mib(spec.memory_mib));
        vm_spec.guestd_port = Some(binding.port);
        vm_spec.gateway_port = Some(gateway_bridge.port());
        vm_spec.screen_port = Some(display_inlet.port());
        vm_spec.scratch_template = windagent_vm::agent_template::template_for(&self.root);
        let paths = self.manager.paths(name).map_err(|e| e.to_string())?;
        let shares = vec![ShareSpec::new(paths.work_dir(), GUEST_WORK_TARGET)];
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let boot_spec = vm_spec.clone();
        tokio::task::spawn_blocking(move || manager.ensure_vm(&vm_name, &boot_spec, &shares))
            .await
            .map_err(|e| format!("tác vụ boot máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| format!("Không boot được máy ảo dùng chung {name}: {e}"))?;

        // Chỉ binary guestd nằm trong share `.windagent/bin` (như G6); host
        // không đọc nội dung nào khác guest ghi vào `work\`.
        let manager = Arc::clone(&self.manager);
        let root = self.root.clone();
        let vm_name = name.to_string();
        let installed = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let source = guestd_binary_path(&root)?;
            let paths = manager.paths(&vm_name).map_err(|e| e.to_string())?;
            install_guestd_binary(&paths.work_dir(), &source)
        })
        .await
        .map_err(|e| format!("tác vụ chép binary guestd bị hủy: {e}"))?;
        if let Err(error) = installed {
            return Err(format!(
                "Không chép được binary windagent-guestd vào máy ảo dùng chung {name}: {error}"
            ));
        }

        let script = guestd_service_command(binding.port, &binding.token, name);
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        tokio::task::spawn_blocking(move || {
            manager.start_service(&vm_name, GUESTD_SERVICE_NAME, &script)
        })
        .await
        .map_err(|e| format!("tác vụ khởi động dịch vụ guestd bị hủy: {e}"))?
        .map_err(|e| {
            format!("Không khởi động được dịch vụ guestd cho máy ảo dùng chung {name}: {e}")
        })?;
        self.guestd
            .wait_connected(name, GUESTD_CONNECT_TIMEOUT.max(AGENT_GUESTD_WAIT))
            .await
            .map_err(|error| {
                format!(
                    "Daemon guest cho máy ảo dùng chung {name} chưa nối về host trong {} giây: {error}",
                    GUESTD_CONNECT_TIMEOUT.max(AGENT_GUESTD_WAIT).as_secs()
                )
            })?;
        Ok(())
    }

    /// Gắn lại daemon guestd của VM còn sống sau khi host khởi động lại
    /// (dùng token/cổng đã lưu, không boot lại máy ảo). Nếu daemon cũ không
    /// tự nối lại trong hạn thì chạy lại dịch vụ guestd — vẫn không boot lại
    /// máy ảo.
    async fn ensure_guestd_reattach(&self, name: &str) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let record = tokio::task::spawn_blocking(move || manager.record(&vm_name))
            .await
            .map_err(|e| format!("tác vụ đọc bản ghi máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?
            .ok_or_else(|| {
                format!("Máy ảo dùng chung {name} đang chạy nhưng chưa có bản ghi vm.json")
            })?;
        if let Some(gw_port) = record.spec.gateway_port {
            self.ensure_gateway_bridge(name, Some(gw_port)).await?;
        }
        if let Some(screen_port) = record.spec.screen_port {
            self.ensure_display_inlet(name, Some(screen_port)).await?;
        }
        if self.guestd.status(name).connected {
            return Ok(());
        }
        let port = record.spec.guestd_port.ok_or_else(|| {
            format!("Máy ảo dùng chung {name} đang chạy nhưng chưa lưu cổng guestd để gắn lại")
        })?;
        if self.guestd.binding(name).is_none() {
            let token = read_guestd_token(&self.manager, name).ok_or_else(|| {
                format!("Máy ảo dùng chung {name} đang chạy nhưng thiếu token guestd đã lưu")
            })?;
            self.guestd
                .bind_session_with(name, port, token)
                .await
                .map_err(|error| {
                    format!(
                        "Không bind lại được listener guestd cho máy ảo dùng chung {name} (cổng {port}): {error}"
                    )
                })?;
        }
        if self
            .guestd
            .wait_connected(name, GUESTD_REATTACH_TIMEOUT)
            .await
            .is_ok()
        {
            return Ok(());
        }
        eprintln!(
            "windagent-runtime-host: guestd của máy ảo dùng chung {name} chưa tự nối lại trong {} giây; khởi động lại dịch vụ guestd (không boot lại máy ảo)",
            GUESTD_REATTACH_TIMEOUT.as_secs()
        );
        let binding = self
            .guestd
            .binding(name)
            .ok_or_else(|| format!("Chưa có binding guestd cho máy ảo dùng chung {name}"))?;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let stopped = tokio::task::spawn_blocking(move || {
            let _ = manager.stop_service(&vm_name, GUESTD_SERVICE_NAME);
        })
        .await;
        if let Err(error) = stopped {
            eprintln!(
                "windagent-runtime-host: tác vụ dừng dịch vụ guestd cũ của {name} bị hủy: {error}"
            );
        }
        let manager = Arc::clone(&self.manager);
        let root = self.root.clone();
        let vm_name = name.to_string();
        let installed = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let source = guestd_binary_path(&root)?;
            let paths = manager.paths(&vm_name).map_err(|e| e.to_string())?;
            install_guestd_binary(&paths.work_dir(), &source)
        })
        .await
        .map_err(|e| format!("tác vụ chép binary guestd bị hủy: {e}"))?;
        installed?;
        let script = guestd_service_command(binding.port, &binding.token, name);
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        tokio::task::spawn_blocking(move || {
            manager.start_service(&vm_name, GUESTD_SERVICE_NAME, &script)
        })
        .await
        .map_err(|e| format!("tác vụ khởi động lại dịch vụ guestd bị hủy: {e}"))?
        .map_err(|e| {
            format!("Không khởi động lại được dịch vụ guestd cho máy ảo dùng chung {name}: {e}")
        })?;
        self.guestd
            .wait_connected(name, GUESTD_CONNECT_TIMEOUT.max(AGENT_GUESTD_WAIT))
            .await
            .map_err(|error| {
                format!(
                    "Daemon guest cho máy ảo dùng chung {name} chưa nối lại sau khi chạy lại dịch vụ: {error}"
                )
            })?;
        Ok(())
    }

    /// Dừng máy ảo dùng chung (êm hoặc kill cứng). Không xóa dữ liệu đĩa.
    pub async fn stop(&self, name: &str, force: bool) -> Result<AgentVmStatus, String> {
        validate_vm_name(name)?;
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let running = tokio::task::spawn_blocking(move || manager.status(&vm_name))
            .await
            .map_err(|e| format!("tác vụ kiểm tra máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?;
        if running.state == VmState::Running {
            self.note_intentional_stop(name);
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || {
                if force {
                    manager.kill(&vm_name)
                } else {
                    manager.stop(&vm_name, Duration::from_secs(120))
                }
            })
            .await
            .map_err(|e| format!("tác vụ dừng máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| format!("Không dừng được máy ảo dùng chung {name}: {e}"))?;
        }
        self.guestd.unregister_session(name).await;
        self.drop_gateway_bridge(name);
        self.drop_display_inlet(name);
        remove_guestd_token(&self.manager, name);
        self.clear_disk_cache(name);
        self.status_unlocked(name).await
    }

    /// Nới tệp đĩa cố định của AgentVm (dừng máy ảo → nới tệp → boot lại
    /// nếu trước đó đang chạy). `nvx-init` tự nới filesystem ext4 tới hết tệp
    /// scratch lúc boot nên không cần `resize2fs` trong guest.
    pub async fn resize_disk(&self, name: &str, disk_gib: u64) -> Result<AgentVmStatus, String> {
        validate_vm_name(name)?;
        if disk_gib == 0 || disk_gib > 1024 {
            return Err(format!(
                "kích thước đĩa không hợp lệ: {disk_gib} GiB (chỉ nhận 1..=1024)"
            ));
        }
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager.record(&vm_name).map_err(|e| e.to_string())?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|e| format!("tác vụ đọc trạng thái máy ảo dùng chung bị hủy: {e}"))??;
        let record = record.ok_or_else(|| {
            format!("Máy ảo dùng chung {name} chưa từng được tạo; hãy khởi động trước khi đổi dung lượng đĩa")
        })?;
        let current = record.spec.scratch_gib;
        if disk_gib < current {
            return Err(format!(
                "Không thu nhỏ được đĩa máy ảo dùng chung {name}: hiện {current} GiB, yêu cầu {disk_gib} GiB (chỉ nới được)"
            ));
        }
        if disk_gib == current {
            return self.status_unlocked(name).await;
        }
        let paths = self.manager.paths(name).map_err(|e| e.to_string())?;
        if !paths.scratch_img().is_file() {
            return Err(format!(
                "Không tìm thấy tệp đĩa {} của máy ảo dùng chung {name}",
                paths.scratch_img().display()
            ));
        }
        let was_running = status.state == VmState::Running;
        if was_running {
            self.note_intentional_stop(name);
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || manager.stop(&vm_name, Duration::from_secs(120)))
                .await
                .map_err(|e| format!("tác vụ dừng máy ảo dùng chung bị hủy: {e}"))?
                .map_err(|e| {
                    format!("Không dừng được máy ảo dùng chung {name} trước khi nới đĩa: {e}")
                })?;
            self.guestd.unregister_session(name).await;
            remove_guestd_token(&self.manager, name);
        }
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            manager
                .grow_scratch(&vm_name, disk_gib)
                .map_err(|e| e.to_string())?;
            manager
                .set_scratch_gib(&vm_name, disk_gib)
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| format!("tác vụ nới đĩa máy ảo dùng chung bị hủy: {e}"))??;
        self.clear_disk_cache(name);
        if was_running {
            self.boot_vm(name, None).await?;
            self.clear_intentional_stop(name);
        }
        self.status_unlocked(name).await
    }

    /// Đổi vCPU/RAM của AgentVm: hotplug khi máy ảo đang chạy (vCPU online
    /// và RAM trong capacity đã trữ lúc boot); vượt giới hạn cần boot lại
    /// (không làm mất dữ liệu đĩa).
    pub async fn set_resources(
        &self,
        name: &str,
        processors: Option<u32>,
        memory_mib: Option<u64>,
    ) -> Result<AgentVmStatus, String> {
        validate_vm_name(name)?;
        if processors.is_none() && memory_mib.is_none() {
            return self.status_unlocked(name).await;
        }
        let lock = self.vm_lock(name);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = name.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager.record(&vm_name).map_err(|e| e.to_string())?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|e| format!("tác vụ đọc trạng thái máy ảo dùng chung bị hủy: {e}"))??;
        let record = record.ok_or_else(|| {
            format!("Máy ảo dùng chung {name} chưa từng được tạo; hãy khởi động trước khi đổi tài nguyên")
        })?;
        let running = status.state == VmState::Running;
        let mut spec = record.spec.clone();
        let capacity = spec
            .memory_capacity_mib
            .unwrap_or(spec.memory_mib)
            .max(spec.memory_mib);
        let mut new_processors = None;
        let mut new_memory = None;
        let mut new_capacity = None;
        let mut reboot = false;
        if let Some(processors) = processors {
            let candidate = AgentVmSpec {
                processors,
                memory_mib: spec.memory_mib,
                disk_gib: spec.scratch_gib,
            };
            candidate
                .validate()
                .map_err(|error| format!("cấu hình vCPU không hợp lệ: {error}"))?;
            if processors > spec.processors {
                // Vượt số vCPU tối đa đã boot: cần boot lại để cấm nóng mức mới.
                spec.processors = processors;
                spec.online_processors = None;
                new_processors = Some(processors);
                reboot |= running;
            } else if running {
                let manager = Arc::clone(&self.manager);
                let vm_name = name.to_string();
                tokio::task::spawn_blocking(move || {
                    manager.set_resources(&vm_name, Some(processors), Duration::from_secs(10))
                })
                .await
                .map_err(|e| format!("tác vụ đổi vCPU máy ảo dùng chung bị hủy: {e}"))?
                .map_err(|e| format!("Không đổi được vCPU máy ảo dùng chung {name}: {e}"))?;
                let manager = Arc::clone(&self.manager);
                let vm_name = name.to_string();
                let online = if processors < spec.processors {
                    Some(processors)
                } else {
                    None
                };
                tokio::task::spawn_blocking(move || {
                    manager.set_online_processors(&vm_name, online)
                })
                .await
                .map_err(|e| format!("tác vụ lưu số vCPU bị hủy: {e}"))?
                .map_err(|e| e.to_string())?;
                spec.online_processors = online;
            } else {
                let online = if processors < spec.processors {
                    Some(processors)
                } else {
                    None
                };
                spec.online_processors = online;
                let manager = Arc::clone(&self.manager);
                let vm_name = name.to_string();
                tokio::task::spawn_blocking(move || {
                    manager.set_online_processors(&vm_name, online)
                })
                .await
                .map_err(|e| format!("tác vụ lưu số vCPU bị hủy: {e}"))?
                .map_err(|e| e.to_string())?;
            }
        }
        if let Some(memory_mib) = memory_mib {
            let candidate = AgentVmSpec {
                processors: spec.processors,
                memory_mib,
                disk_gib: spec.scratch_gib,
            };
            candidate
                .validate()
                .map_err(|error| format!("cấu hình RAM không hợp lệ: {error}"))?;
            if running && memory_mib <= capacity {
                let manager = Arc::clone(&self.manager);
                let vm_name = name.to_string();
                tokio::task::spawn_blocking(move || {
                    manager.set_memory(&vm_name, memory_mib, Duration::from_secs(120))
                })
                .await
                .map_err(|e| format!("tác vụ đổi RAM máy ảo dùng chung bị hủy: {e}"))?
                .map_err(|e| format!("Không đổi được RAM máy ảo dùng chung {name}: {e}"))?;
            } else {
                if memory_mib > capacity {
                    let wanted = agent_memory_capacity_mib(memory_mib).max(memory_mib);
                    spec.memory_capacity_mib = Some(wanted);
                    new_capacity = Some(wanted);
                    reboot |= running;
                }
            }
            spec.memory_mib = memory_mib;
            new_memory = Some(memory_mib);
        }
        if new_processors.is_some() || new_memory.is_some() || new_capacity.is_some() {
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || {
                manager.set_agent_resources(&vm_name, new_processors, new_memory, new_capacity)
            })
            .await
            .map_err(|e| format!("tác vụ lưu tài nguyên máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| format!("Không lưu được tài nguyên máy ảo dùng chung {name}: {e}"))?;
            if new_processors.is_some() {
                let manager = Arc::clone(&self.manager);
                let vm_name = name.to_string();
                tokio::task::spawn_blocking(move || manager.set_online_processors(&vm_name, None))
                    .await
                    .map_err(|e| format!("tác vụ lưu số vCPU bị hủy: {e}"))?
                    .map_err(|e| e.to_string())?;
            }
        }
        if reboot && running {
            self.note_intentional_stop(name);
            let manager = Arc::clone(&self.manager);
            let vm_name = name.to_string();
            tokio::task::spawn_blocking(move || manager.stop(&vm_name, Duration::from_secs(120)))
                .await
                .map_err(|e| format!("tác vụ dừng máy ảo dùng chung bị hủy: {e}"))?
                .map_err(|e| {
                    format!(
                        "Không dừng được máy ảo dùng chung {name} trước khi đổi tài nguyên: {e}"
                    )
                })?;
            self.guestd.unregister_session(name).await;
            remove_guestd_token(&self.manager, name);
            self.boot_vm(name, None).await?;
            self.clear_intentional_stop(name);
        }
        self.status_unlocked(name).await
    }

    /// Nạp một phiên vào AgentVm đang chạy: kiểm tra admission (đĩa trống
    /// từ 15% trở lên, MemAvailable từ 512 MiB trở lên), tạo
    /// `/agents/<sid>/{work,home,tmp,journal}` và cgroup v2
    /// `/sys/fs/cgroup/windagent/<sid>` (thiếu cgroup v2 thì chỉ tạo thư mục
    /// và ghi pid). KHÔNG khởi động lại máy ảo.
    pub async fn attach_session(&self, vm: &str, session_id: &str) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        let status = tokio::task::spawn_blocking(move || manager.status(&vm_name))
            .await
            .map_err(|e| format!("tác vụ kiểm tra máy ảo dùng chung bị hủy: {e}"))?
            .map_err(|e| e.to_string())?;
        if status.state != VmState::Running {
            return Err(format!(
                "Máy ảo dùng chung {vm} chưa chạy ({}); hãy khởi động máy ảo trước khi nạp phiên {session_id}",
                status.state.as_str()
            ));
        }
        if !self.guestd.status(vm).connected {
            self.ensure_guestd_reattach(vm).await?;
        }
        let disk = self.disk_usage_fresh(vm).await?;
        let (_, mem_available_kib) = self.read_meminfo(vm).await?;
        if let Some(message) =
            admission_refusal(disk.total_bytes, disk.free_bytes, mem_available_kib)
        {
            return Err(message);
        }
        let script = attach_session_script(session_id)?;
        let output = self
            .run_guest_command(vm, &script, AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không tạo được thư mục/cgroup cho phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        self.clear_disk_cache(vm);
        Ok(())
    }

    /// Chạy `argv` trong phiên `session_id` qua guestd: cwd `/agents/<sid>/work`,
    /// `HOME=/agents/<sid>/home`, `TMPDIR=/agents/<sid>/tmp`, quyền root, và
    /// đưa chính tiến trình vào cgroup của phiên (fallback ghi pid ra
    /// `/agents/<sid>/pids` khi guest không có cgroup v2).
    pub async fn spawn_in_session(
        &self,
        vm: &str,
        session_id: &str,
        argv: &[String],
        env: &[(String, String)],
    ) -> Result<ExecHandle, String> {
        self.spawn_in_session_with_stdin(vm, session_id, argv, env, false, None)
            .await
    }

    /// Như [`Self::spawn_in_session`] nhưng cho phép bật `stdin` và đặt `tag`
    /// riêng (dùng bởi `VmSessionProxy` cho kênh JSON-RPC `guest-runtime` và
    /// giải nén workspace tar qua stdin, G7 P5).
    pub async fn spawn_in_session_with_stdin(
        &self,
        vm: &str,
        session_id: &str,
        argv: &[String],
        env: &[(String, String)],
        stdin: bool,
        tag: Option<String>,
    ) -> Result<ExecHandle, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let command = session_spawn_command(session_id, argv)?;
        let env = session_spawn_env(session_id, env)?;
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command,
            cwd: format!("/agents/{session_id}/work"),
            env,
            stdin,
            pty: None,
            timeout_ms: None,
            tag: Some(tag.unwrap_or_else(|| format!("agent-vm:{session_id}"))),
        };
        self.guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)
    }

    /// Ghi dữ liệu vào stdin của một exec đang mở trong `AgentVm`.
    pub async fn write_stdin(
        &self,
        vm: &str,
        exec_id: &str,
        data: &[u8],
        close: bool,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        self.guestd
            .write_stdin(vm, exec_id, data, close)
            .await
            .map_err(|error| format!("Ghi stdin cho exec {exec_id} trong {vm} thất bại: {error}"))
    }

    /// Liệt kê các exec còn trong sổ của guestd trên `AgentVm` (dùng để gắn lại).
    pub async fn list_execs(&self, vm: &str) -> Result<Vec<ExecRecord>, String> {
        validate_vm_name(vm)?;
        self.guestd
            .list_execs(vm)
            .await
            .map_err(|error| format!("Không đọc được danh sách exec của {vm}: {error}"))
    }

    /// Gắn lại một exec đang chạy trong `AgentVm` từ offset stdout/stderr chỉ định.
    pub async fn attach_exec_from(
        &self,
        vm: &str,
        exec_id: &str,
        stdout_offset: u64,
        stderr_offset: u64,
    ) -> Result<ExecHandle, String> {
        validate_vm_name(vm)?;
        self.guestd
            .attach_from(vm, exec_id, stdout_offset, stderr_offset)
            .await
            .map_err(|error| format!("Không gắn lại được exec {exec_id} trong {vm}: {error}"))
    }

    /// Gửi tín hiệu POSIX tới một exec đang chạy trong `AgentVm`.
    pub async fn signal_exec(&self, vm: &str, exec_id: &str, signal: Signal) -> Result<(), String> {
        validate_vm_name(vm)?;
        self.guestd
            .signal(vm, exec_id, signal)
            .await
            .map_err(|error| {
                format!("Không gửi được tín hiệu tới exec {exec_id} trong {vm}: {error}")
            })
    }

    /// Chạy `argv` trong PTY của phiên `session_id`: cwd `/agents/<sid>/work`,
    /// HOME/TMPDIR của phiên, quyền root, vào cgroup của phiên (như
    /// [`Self::spawn_in_session`] nhưng có PTY). Dùng cho `vm/terminal_open`.
    #[allow(clippy::too_many_arguments)]
    pub async fn spawn_in_session_pty(
        &self,
        vm: &str,
        session_id: &str,
        argv: &[String],
        env: &[(String, String)],
        rows: u16,
        cols: u16,
        tag: Option<String>,
    ) -> Result<ExecHandle, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if rows == 0 || cols == 0 {
            return Err("kích thước terminal không hợp lệ".to_string());
        }
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let command = session_spawn_command(session_id, argv)?;
        let env = session_spawn_env(session_id, env)?;
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command,
            cwd: format!("/agents/{session_id}/work"),
            env,
            stdin: true,
            pty: Some(PtySize { rows, cols }),
            timeout_ms: None,
            tag: Some(tag.unwrap_or_else(|| format!("agent-vm-terminal:{session_id}"))),
        };
        self.guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)
    }

    /// Đổi kích thước PTY của một exec trong AgentVm.
    pub async fn resize_pty(
        &self,
        vm: &str,
        exec_id: &str,
        rows: u16,
        cols: u16,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        if rows == 0 || cols == 0 {
            return Err("kích thước terminal không hợp lệ".to_string());
        }
        self.guestd
            .resize(vm, exec_id, rows, cols)
            .await
            .map_err(|error| format!("Không đổi kích thước PTY {exec_id} trong {vm}: {error}"))
    }

    /// Liệt kê tiến trình trong cgroup của phiên `session_id`
    /// (`/sys/fs/cgroup/windagent/<sid>/cgroup.procs` + `/proc`).
    pub async fn probe_session_processes(
        &self,
        vm: &str,
        session_id: &str,
    ) -> Result<Vec<VmProcess>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Ok(Vec::new());
        }
        let script = session_processes_script(session_id)?;
        let output = self
            .run_guest_command_capped(vm, &script, AGENT_CMD_TIMEOUT, 512 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được tiến trình phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok(parse_cgroup_processes(&text))
    }

    /// Đuôi nhật ký `guest-runtime` của phiên (`/agents/<sid>/journal`).
    pub async fn journal_tail(
        &self,
        vm: &str,
        session_id: &str,
        tail_lines: usize,
    ) -> Result<Vec<String>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Ok(Vec::new());
        }
        let lines = tail_lines.clamp(1, 5000);
        let sid = shell_quote(session_id);
        let script = format!(
            "export LC_ALL=C
for f in /agents/{sid}/journal/rpc_events.jsonl /agents/{sid}/journal/{sid}.jsonl; do
  if [ -r \"$f\" ]; then
    echo \"@@FILE $f\"
    tail -n {lines} \"$f\" 2>/dev/null || true
  fi
done
"
        );
        let output = self
            .run_guest_command_capped(vm, &script, Duration::from_secs(30), 512 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được nhật ký phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::to_string)
            .collect())
    }

    /// Đuôi console OpenVMM của AgentVm (dùng cho `vm/console`).
    pub async fn console_tail(&self, vm: &str, max_bytes: usize) -> Result<(String, bool), String> {
        validate_vm_name(vm)?;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || {
            manager
                .console_tail(&vm_name, max_bytes)
                .map_err(|error| error.to_string())
        })
        .await
        .map_err(|error| format!("tác vụ đọc console máy ảo dùng chung bị hủy: {error}"))?
    }

    /// Mức dùng/giới hạn cgroup hiện tại của phiên (`cpu.stat`, `memory.current`,
    /// `cpu.max`, `memory.max`); `None` khi máy ảo chưa chạy hoặc không có cgroup.
    pub async fn session_usage(
        &self,
        vm: &str,
        session_id: &str,
    ) -> Result<Option<VmSessionResourceUsage>, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !self.guestd.status(vm).connected {
            return Ok(None);
        }
        let script = session_usage_script(session_id)?;
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        if output.exit_code != Some(0) {
            return Ok(None);
        }
        Ok(parse_session_usage(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }

    /// Đặt giới hạn CPU/RAM theo phiên qua cgroup (`cpu.max`, `memory.max`);
    /// `Some(0)` nghĩa là bỏ giới hạn (`max`).
    pub async fn set_session_limits(
        &self,
        vm: &str,
        session_id: &str,
        cpu_percent: Option<u64>,
        memory_mib: Option<u64>,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if cpu_percent.is_none() && memory_mib.is_none() {
            return Ok(());
        }
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let script = session_limits_script(session_id, cpu_percent, memory_mib)?;
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(30))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đặt được giới hạn tài nguyên phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Đọc tệp tương đối trong `/agents/<sid>/work` (tối đa 1 MiB) cho `vm/diff`.
    pub async fn read_session_file(
        &self,
        vm: &str,
        session_id: &str,
        rel: &str,
    ) -> Result<SessionFileContent, String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        if !valid_guest_rel_path(rel) {
            return Ok(SessionFileContent::Missing);
        }
        if !self.guestd.status(vm).connected {
            return Ok(SessionFileContent::Missing);
        }
        let path = shell_quote(&format!("/agents/{session_id}/work/{rel}"));
        let script = format!(
            "export LC_ALL=C
f={path}
if [ ! -e \"$f\" ] && [ ! -L \"$f\" ]; then echo '@@MISSING'; exit 0; fi
if [ -L \"$f\" ] || [ ! -f \"$f\" ]; then echo '@@MISSING'; exit 0; fi
sz=$(stat -c %s \"$f\" 2>/dev/null || echo 0)
if [ \"$sz\" -gt 1048576 ]; then echo '@@TOOLARGE'; exit 0; fi
echo '@@DATA'
base64 \"$f\" 2>/dev/null | tr -d '\\n'
"
        );
        let output = self
            .run_guest_command_capped(vm, &script, Duration::from_secs(30), 2 * 1024 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được tệp {rel} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let trimmed = text.trim();
        if trimmed == "@@MISSING" {
            return Ok(SessionFileContent::Missing);
        }
        if trimmed == "@@TOOLARGE" {
            return Ok(SessionFileContent::TooLarge);
        }
        let Some(encoded) = trimmed.strip_prefix("@@DATA") else {
            return Ok(SessionFileContent::Missing);
        };
        let bytes = decode_base64(encoded.trim()).map_err(|error| {
            format!("Dữ liệu tệp {rel} từ máy ảo dùng chung {vm} lỗi base64: {error}")
        })?;
        Ok(SessionFileContent::Data(bytes))
    }

    /// Quét thư mục `/agents/<sid>` không còn phiên host tương ứng; `apply`
    /// thì kill tiến trình còn sót và xóa thư mục qua [`Self::detach_session`].
    pub async fn find_shared_orphans(
        &self,
        vm: &str,
        live_session_ids: &HashSet<String>,
        protected_prefixes: &[String],
        apply: bool,
    ) -> Result<Vec<SharedOrphan>, String> {
        validate_vm_name(vm)?;
        if !self.guestd.status(vm).connected {
            return Ok(Vec::new());
        }
        let output = self
            .run_guest_command_capped(vm, &orphan_dirs_script(), AGENT_CMD_TIMEOUT, 512 * 1024)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không quét được thư mục phiên trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let listed = parse_shared_orphan_dirs(
            &String::from_utf8_lossy(&output.stdout),
            live_session_ids,
            protected_prefixes,
        );
        let mut orphans = Vec::new();
        for (session_id, bytes) in listed {
            let mut cleaned = false;
            if apply {
                self.detach_session(vm, &session_id, true).await?;
                cleaned = true;
            }
            orphans.push(SharedOrphan {
                path: format!("/agents/{session_id}"),
                session_id,
                bytes,
                cleaned,
            });
        }
        Ok(orphans)
    }

    /// Một ảnh chụp tải/tài nguyên của AgentVm cho vòng tự co giãn.
    pub(crate) async fn autoscale_snapshot(
        &self,
        vm: &str,
    ) -> Result<AgentVmAutoscaleSnapshot, String> {
        validate_vm_name(vm)?;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        let (status, record) = tokio::task::spawn_blocking(
            move || -> Result<(windagent_vm::VmStatus, Option<VmSessionRecord>), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager.record(&vm_name).map_err(|e| e.to_string())?;
                Ok((status, record))
            },
        )
        .await
        .map_err(|error| format!("tác vụ lấy mẫu AgentVm bị hủy: {error}"))??;
        let running = status.state == VmState::Running;
        let (autoscale_cpu, autoscale_memory) = self.autoscale_flags();
        let configured = self.configured_spec();
        let spec = record.as_ref().map(|record| &record.spec);
        let possible = spec
            .map(|spec| spec.processors)
            .unwrap_or_else(|| self.effective_max_vcpu(configured.processors))
            .max(1);
        let boot_mib = spec
            .map(|spec| spec.memory_mib)
            .unwrap_or(configured.memory_mib);
        let mut online = spec
            .and_then(|spec| spec.online_processors)
            .unwrap_or(possible)
            .clamp(1, possible);
        let mut mem_total_kib = None;
        let mut mem_available_kib = None;
        if running
            && self.guestd.status(vm).connected
            && let Ok(Ok(info)) =
                tokio::time::timeout(Duration::from_secs(2), self.guestd.health(vm)).await
        {
            online = info.online_cpus.clamp(1, possible);
            mem_total_kib = Some(info.mem_total_kib);
            mem_available_kib = Some(info.mem_available_kib);
        }
        let (current_memory_mib, capacity_memory_mib) = match self.memory_state_mib(vm).await? {
            Some((current, capacity, _boot)) => (current, capacity),
            None => (boot_mib, self.effective_memory_capacity_mib(boot_mib)),
        };
        Ok(AgentVmAutoscaleSnapshot {
            running,
            autoscale_cpu,
            autoscale_memory,
            cpu_percent: status.cpu_percent,
            online_processors: online,
            possible_processors: possible,
            mem_total_kib,
            mem_available_kib,
            current_memory_mib,
            capacity_memory_mib,
        })
    }

    /// Trạng thái RAM của AgentVm: `(hiện dùng MiB, capacity MiB, RAM boot MiB)`.
    pub async fn memory_state_mib(&self, vm: &str) -> Result<Option<(u64, u64, u64)>, String> {
        validate_vm_name(vm)?;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || -> Result<Option<(u64, u64, u64)>, String> {
            let Some(record) = manager.record(&vm_name).map_err(|e| e.to_string())? else {
                return Ok(None);
            };
            let boot = record.spec.memory_mib;
            let record_capacity = record.spec.memory_capacity_mib.unwrap_or(boot).max(boot);
            let state = manager.query_memory(&vm_name, Duration::from_secs(5)).ok();
            let (current, capacity) = match state {
                Some(state) => (
                    state.active_bytes.saturating_add(state.plugged_bytes) >> 20,
                    (state.capacity_bytes >> 20).max(boot),
                ),
                None => (boot, record_capacity),
            };
            Ok(Some((current, capacity, boot)))
        })
        .await
        .map_err(|error| format!("tác vụ đọc RAM AgentVm bị hủy: {error}"))?
    }

    /// Cắm nóng số vCPU online của AgentVm trong possible đã boot (không boot lại).
    pub async fn apply_online_processors(&self, vm: &str, online: u32) -> Result<(), String> {
        validate_vm_name(vm)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        let (possible, running) =
            tokio::task::spawn_blocking(move || -> Result<(u32, bool), String> {
                let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
                let record = manager
                    .record(&vm_name)
                    .map_err(|e| e.to_string())?
                    .ok_or_else(|| format!("Máy ảo dùng chung {vm_name} chưa có bản ghi"))?;
                Ok((
                    record.spec.processors.max(1),
                    status.state == VmState::Running,
                ))
            })
            .await
            .map_err(|error| format!("tác vụ đọc possible vCPU AgentVm bị hủy: {error}"))??;
        if !running {
            return Err(format!(
                "Máy ảo dùng chung {vm} chưa chạy nên không cắm nóng được vCPU"
            ));
        }
        if online == 0 || online > possible {
            return Err(format!(
                "Số vCPU online {online} ngoài khoảng 1..={possible} của máy ảo dùng chung {vm}"
            ));
        }
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            manager
                .set_resources(&vm_name, Some(online), Duration::from_secs(10))
                .map_err(|error| format!("Không đổi được vCPU online {vm_name}: {error}"))?;
            let stored = (online < possible).then_some(online);
            manager
                .set_online_processors(&vm_name, stored)
                .map_err(|error| format!("Không lưu được số vCPU online {vm_name}: {error}"))?;
            Ok(())
        })
        .await
        .map_err(|error| format!("tác vụ đổi vCPU online AgentVm bị hủy: {error}"))?
    }

    /// Đổi tổng RAM guest (MiB) của AgentVm khi đang chạy trong capacity (hotplug).
    pub async fn apply_memory_mib(&self, vm: &str, total_mib: u64) -> Result<(), String> {
        validate_vm_name(vm)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let vm_name = vm.to_string();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let status = manager.status(&vm_name).map_err(|e| e.to_string())?;
            if status.state != VmState::Running {
                return Err(format!(
                    "Máy ảo dùng chung {vm_name} chưa chạy nên không đổi được RAM"
                ));
            }
            manager
                .set_memory(&vm_name, total_mib, Duration::from_secs(120))
                .map_err(|error| {
                    format!(
                        "Không đổi được RAM máy ảo dùng chung {vm_name} sang {total_mib} MiB: {error}"
                    )
                })?;
            Ok(())
        })
        .await
        .map_err(|error| format!("tác vụ đổi RAM AgentVm bị hủy: {error}"))?
    }

    /// Đọc mục tiêu symlink `/opt/windagent/bin/<name>` trong guest (trả `None`
    /// nếu chưa cài hoặc chưa chạy được) để chỉ `upgrade_binary` khi khác phiên bản.
    pub async fn installed_binary_target(
        &self,
        vm: &str,
        name: &str,
    ) -> Result<Option<String>, String> {
        validate_vm_name(vm)?;
        validate_binary_name(name)?;
        let link = shell_quote(&format!("/opt/windagent/bin/{name}"));
        let script = format!("if [ -x {link} ] && [ -L {link} ]; then readlink {link}; fi");
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(15))
            .await?;
        if output.exit_code != Some(0) {
            return Ok(None);
        }
        let target = String::from_utf8_lossy(&output.stdout).trim().to_string();
        Ok((!target.is_empty()).then_some(target))
    }

    /// Kill toàn bộ tiến trình của phiên `session_id` (cgroup.kill hoặc lặp
    /// `cgroup.procs`; fallback danh sách pid). Không ảnh hưởng phiên khác.
    pub async fn kill_session(&self, vm: &str, session_id: &str) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        self.kill_session_unlocked(vm, session_id).await
    }

    async fn kill_session_unlocked(&self, vm: &str, session_id: &str) -> Result<(), String> {
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let script = kill_session_script(session_id)?;
        let output = self
            .run_guest_command(vm, &script, AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không kill được phiên {session_id} trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        Ok(())
    }

    /// Gỡ một phiên khỏi AgentVm: kill tiến trình, xóa cgroup; nếu
    /// `remove_data` thì xóa luôn `/agents/<sid>`.
    pub async fn detach_session(
        &self,
        vm: &str,
        session_id: &str,
        remove_data: bool,
    ) -> Result<(), String> {
        validate_vm_name(vm)?;
        validate_session_id(session_id)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let connected = self.guestd.status(vm).connected;
        if !connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối; không gỡ được phiên {session_id}"
            ));
        }
        self.kill_session_unlocked(vm, session_id).await?;
        let script = detach_session_script(session_id, remove_data)?;
        let output = self
            .run_guest_command(vm, &script, AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không gỡ được phiên {session_id} khỏi máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        self.display.unregister_session(session_id).await;
        self.clear_disk_cache(vm);
        Ok(())
    }

    /// Tổng/còn trống của filesystem chứa `/agents` (`df -B1`) và dung lượng
    /// từng phiên (`du -sb /agents/*`); cache 10 giây theo máy ảo.
    pub async fn disk_usage(&self, vm: &str) -> Result<AgentVmDiskUsage, String> {
        validate_vm_name(vm)?;
        if let Some(usage) = self.cached_disk_usage(vm) {
            return Ok(usage);
        }
        self.disk_usage_fresh(vm).await
    }

    fn cached_disk_usage(&self, vm: &str) -> Option<AgentVmDiskUsage> {
        let cache = self
            .disk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (sampled_at, usage) = cache.get(vm)?;
        (sampled_at.elapsed() < AGENT_DISK_CACHE_TTL).then(|| usage.clone())
    }

    async fn disk_usage_fresh(&self, vm: &str) -> Result<AgentVmDiskUsage, String> {
        let output = self
            .run_guest_command(vm, &disk_usage_script(), AGENT_CMD_TIMEOUT)
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được dung lượng đĩa trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let usage = parse_disk_usage_output(&stdout)?;
        self.disk_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(vm.to_string(), (Instant::now(), usage.clone()));
        Ok(usage)
    }

    async fn read_meminfo(&self, vm: &str) -> Result<(Option<u64>, Option<u64>), String> {
        let output = self
            .run_guest_command(
                vm,
                "grep -E '^(MemTotal|MemAvailable):' /proc/meminfo",
                Duration::from_secs(30),
            )
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Không đọc được /proc/meminfo trong máy ảo dùng chung {vm}: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        Ok((
            parse_meminfo_field(&text, "MemTotal"),
            parse_meminfo_field(&text, "MemAvailable"),
        ))
    }

    /// Đưa binary mới vào `/opt/windagent/bin/<name>.<sha8>` bằng stream qua
    /// stdin của một exec guestd rồi cập nhật symlink `/opt/windagent/bin/<name>`;
    /// KHÔNG khởi động lại máy ảo. Trả đường dẫn symlink trong guest.
    pub async fn upgrade_binary(
        &self,
        vm: &str,
        name: &str,
        host_path: &Path,
    ) -> Result<String, String> {
        validate_vm_name(vm)?;
        validate_binary_name(name)?;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let path = host_path.to_path_buf();
        let bytes = tokio::task::spawn_blocking(move || std::fs::read(&path))
            .await
            .map_err(|e| format!("tác vụ đọc binary nguồn bị hủy: {e}"))?
            .map_err(|e| format!("Không đọc được binary nguồn {}: {e}", host_path.display()))?;
        let sha = sha256_hex(&bytes);
        let sha8 = sha.get(..8).unwrap_or("00000000").to_string();
        let version_file = format!("{name}.{sha8}");
        let target = format!("/opt/windagent/bin/{version_file}");
        let link = format!("/opt/windagent/bin/{name}");
        let script = build_upgrade_script(&version_file, &target, &link);
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command: script,
            cwd: "/".to_string(),
            env: guestd_spawn_env(false),
            stdin: true,
            pty: None,
            timeout_ms: Some(600_000),
            tag: Some(format!("agent-vm-upgrade:{name}")),
        };
        let mut handle = self
            .guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)?;
        let exec_id = handle.exec_id.clone();
        if bytes.is_empty() {
            self.guestd
                .write_stdin(vm, &exec_id, &[], true)
                .await
                .map_err(|error| {
                    format!("Ghi binary {name} vào máy ảo dùng chung thất bại: {error}")
                })?;
        } else {
            let mut offset = 0usize;
            while offset < bytes.len() {
                let end = (offset + MAX_GUESTD_INPUT_BYTES).min(bytes.len());
                let close = end == bytes.len();
                self.guestd
                    .write_stdin(vm, &exec_id, &bytes[offset..end], close)
                    .await
                    .map_err(|error| {
                        format!("Ghi binary {name} vào máy ảo dùng chung thất bại: {error}")
                    })?;
                offset = end;
            }
        }
        let mut stderr = Vec::new();
        let exit = tokio::time::timeout(Duration::from_secs(60), async {
            loop {
                match handle.next_event().await {
                    Some(ExecEvent::Output {
                        stream: Stream::Stderr,
                        data,
                        ..
                    }) => push_capped(&mut stderr, &data, 16 * 1024),
                    Some(ExecEvent::Output { .. }) => {}
                    Some(ExecEvent::Exit(exit)) => return Ok(exit),
                    Some(ExecEvent::Lost { reason }) => {
                        return Err(format!(
                            "Mất kết nối daemon guest khi nâng cấp binary {name}: {reason}"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "Mất kết nối daemon guest khi nâng cấp binary {name}"
                        ));
                    }
                }
            }
        })
        .await
        .map_err(|_| {
            format!("Quá hạn chờ nâng cấp binary {name} trong máy ảo dùng chung {vm}")
        })??;
        if exit.code != Some(0) {
            return Err(format!(
                "Nâng cấp binary {name} trong máy ảo dùng chung {vm} lỗi (mã {:?}): {}",
                exit.code,
                stderr_tail(&stderr)
            ));
        }
        Ok(link)
    }

    /// Dọn thư mục phiên đã rảnh (không còn tiến trình trong cgroup) lâu hơn
    /// `older_than`; trả số phiên đã dọn.
    pub async fn cleanup_finished(&self, vm: &str, older_than: Duration) -> Result<u64, String> {
        validate_vm_name(vm)?;
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        let seconds = older_than.as_secs();
        let script = cleanup_finished_script(seconds);
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(300))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Dọn phiên cũ trong máy ảo dùng chung {vm} lỗi: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let removed = stdout
            .lines()
            .rev()
            .find_map(|line| line.trim().parse::<u64>().ok())
            .ok_or_else(|| {
                format!(
                    "Không đọc được số phiên đã dọn trong máy ảo dùng chung {vm}: {}",
                    stdout.trim()
                )
            })?;
        self.clear_disk_cache(vm);
        Ok(removed)
    }

    /// Dọn danh sách `/agents/<sid>` cụ thể đã được chính sách Q-G7-18 chọn.
    /// Script trong guest kiểm tra lại cgroup/pids trước khi xóa từng thư mục
    /// để không bao giờ xóa phiên đang chạy. Trả số thư mục thực sự đã xóa.
    pub async fn cleanup_finished_sessions(
        &self,
        vm: &str,
        session_ids: &[String],
    ) -> Result<u64, String> {
        validate_vm_name(vm)?;
        if session_ids.is_empty() {
            return Ok(0);
        }
        for sid in session_ids {
            validate_session_id(sid)?;
        }
        let lock = self.vm_lock(vm);
        let _guard = lock.lock().await;
        if !self.guestd.status(vm).connected {
            return Err(format!(
                "Daemon guest của máy ảo dùng chung {vm} chưa kết nối"
            ));
        }
        let script = cleanup_selected_sessions_script(session_ids)?;
        let output = self
            .run_guest_command(vm, &script, Duration::from_secs(300))
            .await?;
        if output.exit_code != Some(0) {
            return Err(format!(
                "Dọn thư mục phiên trong máy ảo dùng chung {vm} lỗi: {}",
                stderr_tail(&output.stderr)
            ));
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let removed = stdout
            .lines()
            .rev()
            .find_map(|line| line.trim().parse::<u64>().ok())
            .ok_or_else(|| {
                format!(
                    "Không đọc được số phiên đã dọn trong máy ảo dùng chung {vm}: {}",
                    stdout.trim()
                )
            })?;
        self.clear_disk_cache(vm);
        Ok(removed)
    }

    /// Đọc `mtime` (epoch ms) của từng thư mục `/agents/<sid>` trong guest để
    /// làm mốc thời gian dự phòng cho chính sách Q-G7-18 khi phiên đã xóa khỏi index.
    pub async fn session_mtimes(&self, vm: &str) -> Result<HashMap<String, i64>, String> {
        validate_vm_name(vm)?;
        if !self.guestd.status(vm).connected {
            return Ok(HashMap::new());
        }
        let output = self
            .run_guest_command(
                vm,
                "for d in /agents/*; do [ -d \"$d\" ] || continue; stat -c '%Y %n' \"$d\" 2>/dev/null || true; done",
                Duration::from_secs(30),
            )
            .await?;
        if output.exit_code != Some(0) {
            return Ok(HashMap::new());
        }
        Ok(parse_session_mtimes(&String::from_utf8_lossy(
            &output.stdout,
        )))
    }

    /// Trạng thái template nền "agent base"; tự cập nhật nếu ảnh đã có sẵn.
    #[must_use]
    pub fn template_info(&self) -> AgentTemplateInfo {
        let mut state = self
            .template_state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if matches!(*state, AgentTemplateState::Missing)
            && windagent_vm::agent_template::template_ready(&self.root)
        {
            *state = AgentTemplateState::Ready;
        }
        match state.clone() {
            AgentTemplateState::Missing => AgentTemplateInfo {
                state: AgentTemplateState::Missing,
                version: None,
                path: None,
                size_bytes: None,
                message: None,
            },
            AgentTemplateState::Building { message } | AgentTemplateState::Failed { message } => {
                AgentTemplateInfo {
                    state: state.clone(),
                    version: None,
                    path: None,
                    size_bytes: None,
                    message: Some(message),
                }
            }
            AgentTemplateState::Ready => {
                let manifest = windagent_vm::agent_template::read_manifest(&self.root);
                let path = windagent_vm::agent_template::template_path(&self.root);
                let size_bytes = manifest
                    .as_ref()
                    .map(|manifest| manifest.size_bytes)
                    .or_else(|| std::fs::metadata(&path).ok().map(|meta| meta.len()));
                let version = manifest
                    .map(|manifest| manifest.version)
                    .unwrap_or_else(|| windagent_vm::agent_template::TEMPLATE_VERSION.to_string());
                AgentTemplateInfo {
                    state: AgentTemplateState::Ready,
                    version: Some(version),
                    path: Some(path.display().to_string()),
                    size_bytes,
                    message: None,
                }
            }
        }
    }

    /// Bắt đầu build template nền "agent base" ở nền (một lần tại một thời
    /// điểm). Không bao giờ tự chạy khi boot; chỉ qua thao tác tường minh này.
    pub async fn build_template(self: &Arc<Self>) -> AgentTemplateInfo {
        {
            let mut state = self
                .template_state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if windagent_vm::agent_template::template_ready(&self.root) {
                *state = AgentTemplateState::Ready;
            }
            if matches!(
                *state,
                AgentTemplateState::Missing | AgentTemplateState::Failed { .. }
            ) {
                *state = AgentTemplateState::Building {
                    message: "đang chuẩn bị máy ảo tạm…".to_string(),
                };
                drop(state);
                let root = self.root.clone();
                let state = Arc::clone(&self.template_state);
                tokio::spawn(async move {
                    let state_progress = Arc::clone(&state);
                    let result = tokio::task::spawn_blocking(move || {
                        let manager = VmManager::new(root);
                        let progress = |message: &str| {
                            let mut guard = state_progress
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            if matches!(*guard, AgentTemplateState::Building { .. }) {
                                *guard = AgentTemplateState::Building {
                                    message: message.to_string(),
                                };
                            }
                        };
                        windagent_vm::agent_template::build_template(&manager, &progress)
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    })
                    .await;
                    let next = match result {
                        Ok(Ok(())) => AgentTemplateState::Ready,
                        Ok(Err(message)) => AgentTemplateState::Failed { message },
                        Err(error) => AgentTemplateState::Failed {
                            message: format!("tác vụ build template nền bị hủy: {error}"),
                        },
                    };
                    *state
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
                });
            }
        }
        self.template_info()
    }

    async fn run_guest_command(
        &self,
        vm: &str,
        command: &str,
        timeout: Duration,
    ) -> Result<GuestCommandOutput, String> {
        self.run_guest_command_capped(vm, command, timeout, 64 * 1024)
            .await
    }

    async fn run_guest_command_capped(
        &self,
        vm: &str,
        command: &str,
        timeout: Duration,
        stdout_cap: usize,
    ) -> Result<GuestCommandOutput, String> {
        let request = SpawnRequest {
            request_id: new_guestd_request_id(),
            command: command.to_string(),
            cwd: "/".to_string(),
            env: guestd_spawn_env(false),
            stdin: false,
            pty: None,
            timeout_ms: Some(u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX)),
            tag: Some("agent-vm".to_string()),
        };
        let mut handle = self
            .guestd
            .spawn(vm, request)
            .await
            .map_err(guestd_spawn_error)?;
        let collect = async {
            let mut stdout = Vec::new();
            let mut stderr = Vec::new();
            loop {
                match handle.next_event().await {
                    Some(ExecEvent::Output { stream, data, .. }) => match stream {
                        Stream::Stdout => push_capped(&mut stdout, &data, stdout_cap),
                        Stream::Stderr => push_capped(&mut stderr, &data, 64 * 1024),
                    },
                    Some(ExecEvent::Exit(exit)) => {
                        return Ok(GuestCommandOutput {
                            exit_code: exit.code,
                            stdout,
                            stderr,
                        });
                    }
                    Some(ExecEvent::Lost { reason }) => {
                        return Err(format!(
                            "Mất kết nối daemon guest khi chạy lệnh trong máy ảo dùng chung {vm}: {reason}"
                        ));
                    }
                    None => {
                        return Err(format!(
                            "Mất kết nối daemon guest khi chạy lệnh trong máy ảo dùng chung {vm}"
                        ));
                    }
                }
            }
        };
        tokio::time::timeout(timeout + Duration::from_secs(5), collect)
            .await
            .map_err(|_| {
                format!(
                    "Lệnh trong máy ảo dùng chung {vm} quá hạn {} giây",
                    timeout.as_secs()
                )
            })?
    }
}

/// Cầu nối `GuiSessionOps` cho phiên GUI trong máy ảo dùng chung.
struct SharedGuiOps {
    service: Arc<AgentVmService>,
    vm: String,
}

impl GuiSessionOps for SharedGuiOps {
    fn service_running<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.service
                .service_running(&self.vm, session_id, name)
                .await
        })
    }

    fn start_service<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        script: &'a str,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            self.service
                .start_service_with_env(&self.vm, session_id, name, script, &[])
                .await
        })
    }

    fn service_log<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        max_bytes: u32,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            self.service
                .service_log(&self.vm, session_id, name, max_bytes)
                .await
        })
    }

    fn install_script(&self, _session_id: &str, _width: u32, _height: u32) -> Result<(), String> {
        // Script đầy đủ được truyền thẳng cho start_service.
        Ok(())
    }
}

fn agent_spec_from_record(record: &VmSessionRecord) -> AgentVmSpec {
    AgentVmSpec {
        processors: record.spec.processors,
        memory_mib: record.spec.memory_mib,
        disk_gib: record.spec.scratch_gib,
    }
}

pub(crate) fn agent_memory_capacity_mib(memory_mib: u64) -> u64 {
    let capacity = default_memory_capacity_mib(memory_mib, host_total_memory_mib())
        .max(memory_mib)
        .div_ceil(128)
        .saturating_mul(128);
    capacity.min(262_144)
}

fn validate_vm_name(name: &str) -> Result<(), String> {
    valid_session_id(name).then_some(()).ok_or_else(|| {
        format!("tên máy ảo dùng chung không hợp lệ: {name:?} (chỉ chữ, số, '-' và '_')")
    })
}

fn validate_session_id(session_id: &str) -> Result<(), String> {
    valid_session_id(session_id).then_some(()).ok_or_else(|| {
        format!("mã phiên không hợp lệ: {session_id:?} (chỉ chữ, số, '-' và '_', không chứa '..')")
    })
}

fn validate_binary_name(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > 64
        || name == "."
        || name == ".."
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_-.".contains(&byte))
    {
        return Err(format!(
            "tên binary nâng cấp không hợp lệ: {name:?} (chỉ chữ, số, '-', '_' và '.', tối đa 64 ký tự)"
        ));
    }
    Ok(())
}

fn push_capped(target: &mut Vec<u8>, data: &[u8], cap: usize) {
    let room = cap.saturating_sub(target.len());
    if room > 0 {
        target.extend_from_slice(&data[..data.len().min(room)]);
    }
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        "không có thông báo lỗi".to_string()
    } else {
        trimmed
            .chars()
            .rev()
            .take(1000)
            .collect::<String>()
            .chars()
            .rev()
            .collect()
    }
}

// ------------------------------------------------------------ script trong guest

fn attach_session_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let root = format!("/agents/{session_id}");
    let cg_parent = "/sys/fs/cgroup/windagent";
    let cg = format!("{cg_parent}/{session_id}");
    Ok(format!(
        "set -eu
mkdir -p {root}/work {root}/home {root}/tmp {root}/journal
rm -f {root}/pids
if [ -f /sys/fs/cgroup/cgroup.controllers ] && mkdir -p {cg_parent} 2>/dev/null && mkdir -p {cg} 2>/dev/null; then
  echo '+cpu +memory +io' > /sys/fs/cgroup/cgroup.subtree_control 2>/dev/null || true
  echo '+cpu +memory +io' > {cg_parent}/cgroup.subtree_control 2>/dev/null || true
  rm -f {root}/cgroup-unavailable
else
  echo 'cgroup v2 không có trong guest: chỉ tạo thư mục và ghi pid' > {root}/cgroup-unavailable
fi
"
    ))
}

fn kill_session_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    Ok(format!(
        "set -eu
sid={sid}
cg=/sys/fs/cgroup/windagent/$sid
if [ -w \"$cg/cgroup.kill\" ]; then
  echo 1 > \"$cg/cgroup.kill\" 2>/dev/null || true
fi
if [ -r \"$cg/cgroup.procs\" ]; then
  while IFS= read -r p; do
    [ -n \"$p\" ] || continue
    kill -9 \"$p\" 2>/dev/null || true
  done < \"$cg/cgroup.procs\"
fi
pids=/agents/$sid/pids
if [ -r \"$pids\" ]; then
  while IFS= read -r p; do
    [ -n \"$p\" ] || continue
    kill -9 -\"$p\" 2>/dev/null || kill -9 \"$p\" 2>/dev/null || true
  done < \"$pids\"
  rm -f \"$pids\"
fi
"
    ))
}

fn detach_session_script(session_id: &str, remove_data: bool) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    let remove = if remove_data {
        format!("rm -rf /agents/{session_id}\n")
    } else {
        format!("rm -f /agents/{session_id}/pids\n")
    };
    Ok(format!(
        "set -eu
sid={sid}
rmdir /sys/fs/cgroup/windagent/$sid 2>/dev/null || true
{remove}"
    ))
}

fn session_spawn_command(session_id: &str, argv: &[String]) -> Result<String, String> {
    validate_session_id(session_id)?;
    if argv.is_empty() {
        return Err("thiếu argv cho tiến trình của phiên".to_string());
    }
    for arg in argv {
        if arg.contains('\0') {
            return Err("argv chứa ký tự NUL không hợp lệ".to_string());
        }
    }
    let args = argv
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    let cgroup_procs = format!("/sys/fs/cgroup/windagent/{session_id}/cgroup.procs");
    let pids_file = format!("/agents/{session_id}/pids");
    Ok(format!(
        "if [ -w {cgroup_procs} ]; then echo $$ > {cgroup_procs} 2>/dev/null || true; else echo $$ >> {pids_file} 2>/dev/null || true; fi; set -- {args}; exec \"$@\""
    ))
}

fn session_spawn_env(
    session_id: &str,
    extra: &[(String, String)],
) -> Result<Vec<(String, String)>, String> {
    validate_session_id(session_id)?;
    let mut merged: Vec<(String, String)> = vec![
        ("PATH".to_string(), AGENT_SESSION_PATH.to_string()),
        ("HOME".to_string(), format!("/agents/{session_id}/home")),
        ("TMPDIR".to_string(), format!("/agents/{session_id}/tmp")),
        ("LANG".to_string(), "C.UTF-8".to_string()),
        ("TERM".to_string(), "dumb".to_string()),
    ];
    for (key, value) in extra {
        if key.is_empty() || key.contains('=') || key.contains('\0') {
            return Err(format!("tên biến môi trường không hợp lệ: {key:?}"));
        }
        if value.contains('\0') {
            return Err(format!("giá trị biến môi trường {key} chứa NUL"));
        }
        if let Some(existing) = merged.iter_mut().find(|(name, _)| name == key) {
            existing.1 = value.clone();
        } else {
            merged.push((key.clone(), value.clone()));
        }
    }
    Ok(merged)
}

fn disk_usage_script() -> String {
    "export LC_ALL=C
mkdir -p /agents 2>/dev/null || true
echo '@@DF'
(df -B1 -P /agents 2>/dev/null || df -B1 -P /) || true
echo '@@DU'
du -sb /agents/* 2>/dev/null || true
"
    .to_string()
}

fn build_upgrade_script(version_file: &str, target: &str, link: &str) -> String {
    let target = shell_quote(target);
    let link = shell_quote(link);
    let file = shell_quote(version_file);
    format!(
        "set -eu
mkdir -p /opt/windagent/bin
tmp=/opt/windagent/bin/.{version_file}.$$.tmp
cat > \"$tmp\"
chmod 755 \"$tmp\"
mv -f \"$tmp\" {target}
ln -sfn {file} {link}
"
    )
}

fn cleanup_finished_script(older_than_secs: u64) -> String {
    format!(
        "set -eu
removed=0
now=$(date +%s)
for d in /agents/*; do
  [ -d \"$d\" ] || continue
  sid=${{d##*/}}
  case \"$sid\" in *[!A-Za-z0-9_-]*|\"\") continue;; esac
  cg=/sys/fs/cgroup/windagent/$sid
  active=0
  if [ -r \"$cg/cgroup.procs\" ]; then
    if [ -s \"$cg/cgroup.procs\" ]; then active=1; fi
  elif [ -s \"$d/pids\" ]; then
    while IFS= read -r p; do
      [ -n \"$p\" ] || continue
      if kill -0 \"$p\" 2>/dev/null; then active=1; fi
    done < \"$d/pids\"
  fi
  [ \"$active\" -eq 0 ] || continue
  mtime=$(stat -c %Y \"$d\" 2>/dev/null || echo \"$now\")
  age=$((now - mtime))
  if [ \"$age\" -ge {older_than_secs} ]; then
    rm -rf \"$d\"
    rmdir \"$cg\" 2>/dev/null || true
    removed=$((removed + 1))
  fi
done
printf '%s\\n' \"$removed\"
"
    )
}

// ----------------------------------------------------------- P9b: script mới

fn session_processes_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    Ok(format!(
        "export LC_ALL=C
sid={sid}
cg=/sys/fs/cgroup/windagent/$sid
echo '@@CGROUP'
if [ -r \"$cg/cgroup.procs\" ]; then
  cat \"$cg/cgroup.procs\" 2>/dev/null || true
elif [ -r /agents/$sid/pids ]; then
  while IFS= read -r p; do
    [ -n \"$p\" ] || continue
    kill -0 \"$p\" 2>/dev/null && printf '%s\\n' \"$p\"
  done < /agents/$sid/pids
fi
echo '@@PROC'
btime=$(awk '/^btime /{{print $2}}' /proc/stat 2>/dev/null)
now=$(date +%s)
for p in $( (cat \"$cg/cgroup.procs\" 2>/dev/null || true; cat /agents/$sid/pids 2>/dev/null || true) | sort -u ); do
  [ -r \"/proc/$p/stat\" ] || continue
  cmd=$(tr '\\0' ' ' < \"/proc/$p/cmdline\" 2>/dev/null | sed 's/[[:space:]]\\+/ /g')
  [ -n \"$cmd\" ] || cmd=$(cat \"/proc/$p/comm\" 2>/dev/null || true)
  [ -n \"$cmd\" ] || continue
  rest=$(sed 's/^.*) //' \"/proc/$p/stat\" 2>/dev/null)
  ppid=$(printf '%s\\n' \"$rest\" | awk '{{print $2}}')
  start=$(printf '%s\\n' \"$rest\" | awk '{{print $20}}')
  uid=$(awk '/^Uid:/{{print $2; exit}}' \"/proc/$p/status\" 2>/dev/null)
  rss_pages=$(awk '{{print $2; exit}}' \"/proc/$p/statm\" 2>/dev/null)
  rss_kb=$(( ${{rss_pages:-0}} * 4 ))
  elapsed=0
  if [ -n \"$btime\" ] && [ -n \"$start\" ]; then
    elapsed=$(( now - btime - start / 100 ))
  fi
  [ \"$elapsed\" -ge 0 ] || elapsed=0
  printf '%s\\t%s\\t%s\\t%s\\t%s\\t%s\\n' \"$p\" \"${{ppid:-0}}\" \"${{uid:-}}\" \"$rss_kb\" \"$elapsed\" \"$cmd\"
done
"
    ))
}

fn session_usage_script(session_id: &str) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    Ok(format!(
        "export LC_ALL=C
cg=/sys/fs/cgroup/windagent/{sid}
echo '@@CPU'
cat \"$cg/cpu.stat\" 2>/dev/null || true
echo '@@MEM'
cat \"$cg/memory.current\" 2>/dev/null || true
echo '@@CPUMAX'
cat \"$cg/cpu.max\" 2>/dev/null || true
echo '@@MEMMAX'
cat \"$cg/memory.max\" 2>/dev/null || true
"
    ))
}

fn session_limits_script(
    session_id: &str,
    cpu_percent: Option<u64>,
    memory_mib: Option<u64>,
) -> Result<String, String> {
    validate_session_id(session_id)?;
    let sid = shell_quote(session_id);
    let cpu = match cpu_percent {
        Some(0) => "max 100000".to_string(),
        Some(percent) => {
            let quota = percent.saturating_mul(1000);
            format!("{quota} 100000")
        }
        None => String::new(),
    };
    let mem = match memory_mib {
        Some(0) => "max".to_string(),
        Some(mib) => mib.saturating_mul(1024 * 1024).to_string(),
        None => String::new(),
    };
    let mut script = format!(
        "export LC_ALL=C
cg=/sys/fs/cgroup/windagent/{sid}
[ -d \"$cg\" ] || {{ echo 'cgroup không tồn tại' >&2; exit 1; }}
"
    );
    if !cpu.is_empty() {
        let value = shell_quote(&cpu);
        script.push_str(&format!("echo {value} > \"$cg/cpu.max\" || exit 1\n"));
    }
    if !mem.is_empty() {
        let value = shell_quote(&mem);
        script.push_str(&format!("echo {value} > \"$cg/memory.max\" || exit 1\n"));
    }
    Ok(script)
}

fn orphan_dirs_script() -> String {
    "export LC_ALL=C
echo '@@DIRS'
for d in /agents/*; do
  [ -d \"$d\" ] || continue
  sid=${d##*/}
  case \"$sid\" in *[!A-Za-z0-9_-]*|\"\") continue;; esac
  bytes=$(du -sb \"$d\" 2>/dev/null | awk '{print $1}')
  printf '%s %s\\n' \"$sid\" \"${bytes:-0}\"
done
"
    .to_string()
}

fn valid_guest_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.starts_with('/')
        && !rel.contains('\0')
        && !rel.contains('\\')
        && rel
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

fn parse_cgroup_processes(text: &str) -> Vec<VmProcess> {
    let mut cgroup_pids = HashSet::new();
    let mut in_proc = false;
    let mut processes = Vec::new();
    for line in text.lines() {
        let line = line.trim_end_matches('\r');
        match line {
            "@@CGROUP" => {
                in_proc = false;
                continue;
            }
            "@@PROC" => {
                in_proc = true;
                continue;
            }
            _ => {}
        }
        if !in_proc {
            let trimmed = line.trim();
            if let Ok(pid) = trimmed.parse::<u32>() {
                cgroup_pids.insert(pid);
            }
            continue;
        }
        let mut parts = line.splitn(6, '\t');
        let Some(pid) = parts.next().and_then(|v| v.trim().parse::<u32>().ok()) else {
            continue;
        };
        if !cgroup_pids.contains(&pid) {
            continue;
        }
        let ppid = parts.next().and_then(|v| v.trim().parse::<u32>().ok());
        let uid = parts.next().map(str::trim).filter(|v| !v.is_empty());
        let rss_kb = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
        let elapsed_s = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
        let command = parts.next().unwrap_or_default().trim().to_string();
        if command.is_empty() {
            continue;
        }
        let user = uid.map(|value| {
            if value == "0" {
                "root".to_string()
            } else {
                value.to_string()
            }
        });
        processes.push(VmProcess {
            pid: windagent_protocol::v3::SafeU64::saturating(u64::from(pid)),
            ppid: ppid.map(|value| windagent_protocol::v3::SafeU64::saturating(u64::from(value))),
            user,
            cpu_percent_x100: None,
            rss_bytes: rss_kb.map(|kb| windagent_protocol::v3::SafeU64::saturating(kb * 1024)),
            elapsed_s: elapsed_s.map(windagent_protocol::v3::SafeU64::saturating),
            command,
        });
    }
    processes.sort_by_key(|process| process.pid.get());
    processes
}

fn parse_session_usage(text: &str) -> Option<VmSessionResourceUsage> {
    let mut section = "";
    let mut cpu_usage_usec = None;
    let mut memory_bytes = None;
    let mut cpu_max_quota_us = None;
    let mut cpu_max_period_us = 100_000u64;
    let mut memory_max_bytes = None;
    let mut saw_section = false;
    for line in text.lines() {
        let trimmed = line.trim();
        match trimmed {
            "@@CPU" => {
                section = "cpu";
                saw_section = true;
                continue;
            }
            "@@MEM" => {
                section = "mem";
                continue;
            }
            "@@CPUMAX" => {
                section = "cpumax";
                continue;
            }
            "@@MEMMAX" => {
                section = "memmax";
                continue;
            }
            _ => {}
        }
        if trimmed.is_empty() {
            continue;
        }
        match section {
            "cpu" => {
                let mut parts = trimmed.split_whitespace();
                if parts.next() == Some("usage_usec") {
                    cpu_usage_usec = parts.next().and_then(|v| v.parse::<u64>().ok());
                }
            }
            "mem" => memory_bytes = trimmed.parse::<u64>().ok(),
            "cpumax" => {
                let mut parts = trimmed.split_whitespace();
                if let Some(quota) = parts.next() {
                    if quota == "max" {
                        cpu_max_quota_us = None;
                    } else if let Ok(value) = quota.parse::<u64>() {
                        cpu_max_quota_us = Some(value);
                    }
                }
                if let Some(period) = parts.next().and_then(|v| v.parse::<u64>().ok()) {
                    cpu_max_period_us = period;
                }
            }
            "memmax" => {
                if trimmed == "max" {
                    memory_max_bytes = None;
                } else if let Ok(value) = trimmed.parse::<u64>() {
                    memory_max_bytes = Some(value);
                }
            }
            _ => {}
        }
    }
    if !saw_section && cpu_usage_usec.is_none() && memory_bytes.is_none() {
        return None;
    }
    if cpu_usage_usec.is_none() && memory_bytes.is_none() {
        return None;
    }
    Some(VmSessionResourceUsage {
        cpu_usage_usec: windagent_protocol::v3::SafeU64::saturating(cpu_usage_usec.unwrap_or(0)),
        memory_bytes: windagent_protocol::v3::SafeU64::saturating(memory_bytes.unwrap_or(0)),
        cpu_max_quota_us: cpu_max_quota_us.map(windagent_protocol::v3::SafeU64::saturating),
        cpu_max_period_us: windagent_protocol::v3::SafeU64::saturating(cpu_max_period_us),
        memory_max_bytes: memory_max_bytes.map(windagent_protocol::v3::SafeU64::saturating),
    })
}

fn parse_shared_orphan_dirs(
    text: &str,
    live_session_ids: &HashSet<String>,
    protected_prefixes: &[String],
) -> Vec<(String, u64)> {
    let mut orphans = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("@@") {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(session_id) = parts.next() else {
            continue;
        };
        if !valid_session_id(session_id) {
            continue;
        }
        if live_session_ids.contains(session_id)
            || protected_prefixes
                .iter()
                .any(|prefix| !prefix.is_empty() && session_id.starts_with(prefix))
        {
            continue;
        }
        let bytes = parts
            .next()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);
        orphans.push((session_id.to_string(), bytes));
    }
    orphans.sort_by(|a, b| a.0.cmp(&b.0));
    orphans
}

fn cleanup_selected_sessions_script(session_ids: &[String]) -> Result<String, String> {
    let mut quoted = Vec::with_capacity(session_ids.len());
    for sid in session_ids {
        validate_session_id(sid)?;
        quoted.push(shell_quote(sid));
    }
    let list = quoted.join(" ");
    Ok(format!(
        "set -eu
removed=0
for sid in {list}; do
  d=/agents/$sid
  [ -d \"$d\" ] || continue
  cg=/sys/fs/cgroup/windagent/$sid
  active=0
  if [ -r \"$cg/cgroup.procs\" ]; then
    if [ -s \"$cg/cgroup.procs\" ]; then active=1; fi
  elif [ -s \"$d/pids\" ]; then
    while IFS= read -r p; do
      [ -n \"$p\" ] || continue
      if kill -0 \"$p\" 2>/dev/null; then active=1; fi
    done < \"$d/pids\"
  fi
  [ \"$active\" -eq 0 ] || continue
  rm -rf \"$d\"
  rmdir \"$cg\" 2>/dev/null || true
  removed=$((removed + 1))
done
printf '%s\\n' \"$removed\"
"
    ))
}

fn parse_session_mtimes(text: &str) -> HashMap<String, i64> {
    let mut map = HashMap::new();
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(secs_str) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else {
            continue;
        };
        let Ok(secs) = secs_str.parse::<i64>() else {
            continue;
        };
        let Some(sid) = path.strip_prefix("/agents/") else {
            continue;
        };
        if !sid.is_empty() && !sid.contains('/') && valid_session_id(sid) {
            map.insert(sid.to_string(), secs.saturating_mul(1000));
        }
    }
    map
}

// ------------------------------------------------ chính sách dọn Q-G7-18

/// Trạng thái ChangeSet của một phiên để quyết định giữ hay dọn `/agents/<sid>` (Q-G7-18).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionChangeSetState {
    /// Phiên không sinh ChangeSet nào.
    None,
    /// Còn ít nhất một ChangeSet chờ duyệt (`unreviewed`, `partial`, `conflict`):
    /// KHÔNG BAO GIỜ được xóa thư mục phiên.
    PendingReview,
    /// Mọi ChangeSet đã được áp dụng (`kept`) hoặc bỏ (`reverted`) tại mốc `settled_at_ms`.
    Settled { settled_at_ms: i64 },
}

/// Thông tin một ứng viên `/agents/<sid>` cho lượt quét dọn Q-G7-18.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupCandidate {
    pub session_id: String,
    /// `true` nếu phiên đang chạy (proxy đang mở hoặc có lượt chạy).
    pub running: bool,
    /// Mốc thời gian phiên kết thúc/cập nhật cuối (epoch ms).
    pub finished_at_ms: Option<i64>,
    pub changeset: SessionChangeSetState,
    /// Dung lượng chiếm bởi `/agents/<sid>` (byte).
    pub used_bytes: u64,
}

/// Kế hoạch dọn một lượt quét Q-G7-18.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CleanupPlan {
    pub to_remove: Vec<String>,
    pub early_low_disk: bool,
}

/// Chọn các `/agents/<sid>` đủ điều kiện xóa theo Q-G7-18:
/// - Không bao giờ xóa phiên đang chạy (`running == true`) hoặc có ChangeSet còn chờ duyệt.
/// - Mức thường (đĩa trống ≥ 20%): chỉ xóa phiên đã kết thúc và quá 7 ngày sau khi
///   ChangeSet được áp dụng/bỏ (hoặc sau khi phiên kết thúc nếu không có ChangeSet).
/// - Mức thiếu đĩa (đĩa trống < 20%): dọn thêm các phiên đủ điều kiện cũ nhất trước
///   cho tới khi dung lượng trống ước tính ≥ 20% (hoặc hết ứng viên hợp lệ).
#[must_use]
pub fn plan_session_cleanup(
    candidates: &[CleanupCandidate],
    disk_total_bytes: u64,
    disk_free_bytes: u64,
    now_ms: i64,
) -> CleanupPlan {
    let retention_ms = i64::try_from(AGENT_VM_RETENTION_AFTER_SETTLED_SECS.saturating_mul(1000))
        .unwrap_or(i64::MAX);
    let mut to_remove = Vec::new();
    let mut early_pool: Vec<(i64, u64, &str)> = Vec::new();
    let mut projected_free = disk_free_bytes;

    for candidate in candidates {
        if candidate.running || !valid_session_id(&candidate.session_id) {
            continue;
        }
        let reference_ms = match candidate.changeset {
            SessionChangeSetState::PendingReview => continue,
            SessionChangeSetState::Settled { settled_at_ms } => candidate
                .finished_at_ms
                .map_or(settled_at_ms, |finished| finished.max(settled_at_ms)),
            SessionChangeSetState::None => match candidate.finished_at_ms {
                Some(finished) => finished,
                None => continue,
            },
        };
        if now_ms.saturating_sub(reference_ms) >= retention_ms {
            to_remove.push(candidate.session_id.clone());
            projected_free = projected_free.saturating_add(candidate.used_bytes);
        } else {
            early_pool.push((
                reference_ms,
                candidate.used_bytes,
                candidate.session_id.as_str(),
            ));
        }
    }

    let mut early_low_disk = false;
    if disk_total_bytes > 0
        && projected_free.saturating_mul(100)
            < disk_total_bytes.saturating_mul(AGENT_VM_CLEANUP_LOW_DISK_FREE_PERCENT)
    {
        early_low_disk = true;
        // Ưu tiên dọn phiên cũ nhất trước; cùng mốc thì dọn phiên chiếm nhiều chỗ hơn.
        early_pool.sort_by(|left, right| {
            left.0
                .cmp(&right.0)
                .then_with(|| right.1.cmp(&left.1))
                .then_with(|| left.2.cmp(right.2))
        });
        for (_, used_bytes, sid) in early_pool {
            to_remove.push(sid.to_string());
            projected_free = projected_free.saturating_add(used_bytes);
            if projected_free.saturating_mul(100)
                >= disk_total_bytes.saturating_mul(AGENT_VM_CLEANUP_LOW_DISK_FREE_PERCENT)
            {
                break;
            }
        }
    }

    CleanupPlan {
        to_remove,
        early_low_disk,
    }
}

/// Giao diện kiểm thử cho lượt dọn định kỳ với đồng hồ giả (Q-G7-18).
pub trait CleanupBackend: Send + Sync {
    fn is_vm_running(&self, vm: &str) -> futures_util::future::BoxFuture<'_, Result<bool, String>>;
    fn collect_state(
        &self,
        vm: &str,
    ) -> futures_util::future::BoxFuture<
        '_,
        Result<(AgentVmDiskUsage, Vec<CleanupCandidate>), String>,
    >;
    fn cleanup_sessions<'a>(
        &'a self,
        vm: &'a str,
        session_ids: &'a [String],
    ) -> futures_util::future::BoxFuture<'a, Result<u64, String>>;
}

/// Chạy một lượt quét dọn định kỳ Q-G7-18 bằng đồng hồ tiêm vào (`Clock`).
/// Không bao giờ khởi động AgentVm nếu máy ảo chưa chạy.
pub async fn run_scheduled_cleanup_pass(
    clock: &dyn crate::base::clock::Clock,
    backend: &dyn CleanupBackend,
    vm: &str,
) -> Result<u64, String> {
    if !backend.is_vm_running(vm).await? {
        return Ok(0);
    }
    let (disk, candidates) = backend.collect_state(vm).await?;
    let plan = plan_session_cleanup(
        &candidates,
        disk.total_bytes,
        disk.free_bytes,
        clock.wall_ms(),
    );
    if plan.to_remove.is_empty() {
        return Ok(0);
    }
    backend.cleanup_sessions(vm, &plan.to_remove).await
}

/// Thực thi một lượt dọn Q-G7-18 trên `HostState` thật khi `AgentVm` đang chạy.
pub async fn run_host_cleanup_pass(
    state: &crate::vm::Machines,
    clock: &dyn crate::base::clock::Clock,
) -> Result<u64, String> {
    let settings = state.settings_snapshot();
    let vm_name = crate::vm::session::VmSessionManager::default_vm_name(&settings);
    let agent_vm = Arc::clone(state.vm.agent_vm());
    let status = agent_vm.status(&vm_name).await?;
    if status.state != VmState::Running {
        return Ok(0);
    }
    let disk = agent_vm.disk_usage(&vm_name).await?;
    if disk.sessions.is_empty() {
        return Ok(0);
    }
    let mtimes = agent_vm.session_mtimes(&vm_name).await.unwrap_or_default();
    let candidates = collect_host_cleanup_candidates(state, &disk, &mtimes).await;
    let plan = plan_session_cleanup(
        &candidates,
        disk.total_bytes,
        disk.free_bytes,
        clock.wall_ms(),
    );
    if plan.to_remove.is_empty() {
        return Ok(0);
    }
    let removed = agent_vm
        .cleanup_finished_sessions(&vm_name, &plan.to_remove)
        .await?;
    if removed > 0 {
        state.log.log(
            "agent_vm_cleanup",
            serde_json::json!({
                "vm": vm_name,
                "removed": removed,
                "early_low_disk": plan.early_low_disk,
                "sessions": plan.to_remove,
            }),
        );
    }
    Ok(removed)
}

async fn collect_host_cleanup_candidates(
    state: &crate::vm::Machines,
    disk: &AgentVmDiskUsage,
    mtimes: &HashMap<String, i64>,
) -> Vec<CleanupCandidate> {
    // 1. Gom trạng thái ChangeSet từ các workspace đang mở trong bộ nhớ.
    let mut mem_pending: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut mem_settled: HashMap<String, i64> = HashMap::new();
    let workspaces: Vec<Arc<crate::sessions::WorkspaceActor>> = state
        .workspaces
        .read()
        .map(|map| map.values().cloned().collect())
        .unwrap_or_default();
    for ws in workspaces {
        for stored in ws.workspace.changesets() {
            let Some(sid) = stored.changeset.session_id.as_ref() else {
                continue;
            };
            let key = sid.as_str().to_string();
            let pending = stored.files.iter().any(|file| {
                matches!(
                    file.state,
                    windagent_workspace::review::ReviewState::Unreviewed
                        | windagent_workspace::review::ReviewState::Conflict
                )
            });
            if pending {
                mem_pending.insert(key);
            } else {
                let ts = i64::try_from(stored.changeset.created_ms).unwrap_or(0);
                mem_settled
                    .entry(key)
                    .and_modify(|cur| *cur = (*cur).max(ts))
                    .or_insert(ts);
            }
        }
    }

    // 2. Đọc SQLite index (nếu đã sẵn sàng) để lấy ChangeSet và mốc cập nhật phiên bền vững.
    let sids: Vec<String> = disk
        .sessions
        .iter()
        .map(|entry| entry.session_id.clone())
        .collect();
    let index_snapshot = if state.index.try_access().await.is_some() {
        state
            .index
            .reader(move |reader| {
                let mut pending = std::collections::HashSet::new();
                for pending_state in ["unreviewed", "partial", "conflict"] {
                    for row in reader.changesets_by_state(pending_state)? {
                        if let Some(sid) = row.session_id {
                            pending.insert(sid.as_str().to_string());
                        }
                    }
                }
                let mut settled: HashMap<String, i64> = HashMap::new();
                for settled_state in ["kept", "reverted"] {
                    for row in reader.changesets_by_state(settled_state)? {
                        if let Some(sid) = row.session_id {
                            let key = sid.as_str().to_string();
                            settled
                                .entry(key)
                                .and_modify(|cur| *cur = (*cur).max(row.created))
                                .or_insert(row.created);
                        }
                    }
                }
                let mut sessions_info: HashMap<String, (i64, bool)> = HashMap::new();
                for sid in sids {
                    let id = windagent_protocol::v3::SessionId::from(sid.clone());
                    let session_row = reader.session(&id)?;
                    let turns = reader.turns(&id)?;
                    let turn_running = turns.iter().any(|turn| {
                        matches!(turn.state.as_str(), "running" | "pending" | "queued")
                    });
                    if let Some(row) = session_row {
                        sessions_info.insert(sid, (row.updated, turn_running));
                    } else if turn_running {
                        sessions_info.insert(sid, (0, true));
                    }
                }
                Ok((pending, settled, sessions_info))
            })
            .await
            .ok()
    } else {
        None
    };

    let mut candidates = Vec::with_capacity(disk.sessions.len());
    for entry in &disk.sessions {
        let sid = &entry.session_id;
        let session_id = windagent_protocol::v3::SessionId::from(sid.clone());
        let proxy_loaded = state.vm_sessions.is_loaded(&session_id).await;
        let active_host_turn = state.session(&session_id).is_some_and(|actor| {
            actor
                .session
                .active_turn()
                .ok()
                .flatten()
                .and_then(|tid| actor.session.turn(&tid).ok().flatten())
                .is_some_and(|turn| !turn.is_terminal())
        });
        let (idx_updated, idx_running) = index_snapshot
            .as_ref()
            .and_then(|(_, _, info)| info.get(sid).copied())
            .unwrap_or((0, false));
        let running = proxy_loaded || active_host_turn || idx_running;

        let is_pending = mem_pending.contains(sid)
            || index_snapshot
                .as_ref()
                .is_some_and(|(pending, _, _)| pending.contains(sid));
        let settled_ts = match (
            mem_settled.get(sid).copied(),
            index_snapshot
                .as_ref()
                .and_then(|(_, settled, _)| settled.get(sid).copied()),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let finished_at_ms = match (
            (idx_updated > 0).then_some(idx_updated),
            mtimes.get(sid).copied(),
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let changeset = if is_pending {
            SessionChangeSetState::PendingReview
        } else if let Some(cs_created) = settled_ts {
            // `sessions.updated` được cập nhật khi `changeset/review` ghi sự kiện duyệt.
            let settled_at_ms = finished_at_ms.map_or(cs_created, |upd| upd.max(cs_created));
            SessionChangeSetState::Settled { settled_at_ms }
        } else {
            SessionChangeSetState::None
        };
        candidates.push(CleanupCandidate {
            session_id: sid.clone(),
            running,
            finished_at_ms,
            changeset,
            used_bytes: entry.used_bytes,
        });
    }
    candidates
}

// ---------------------------------------------------------------- admission + parse

fn admission_refusal(
    disk_total: u64,
    disk_free: u64,
    mem_available_kib: Option<u64>,
) -> Option<String> {
    if disk_total == 0 {
        return Some(
            "Không đọc được dung lượng đĩa của máy ảo dùng chung để kiểm tra admission".to_string(),
        );
    }
    if disk_free.saturating_mul(100) < disk_total.saturating_mul(AGENT_ADMISSION_MIN_FREE_PERCENT) {
        let percent = disk_free as f64 * 100.0 / disk_total as f64;
        return Some(format!(
            "Không đủ chỗ trống trên máy ảo dùng chung để nạp phiên mới: đĩa còn {percent:.1}% trống ({} byte / {} byte), dưới ngưỡng {}%",
            disk_free, disk_total, AGENT_ADMISSION_MIN_FREE_PERCENT
        ));
    }
    match mem_available_kib {
        Some(available) if available >= AGENT_ADMISSION_MIN_MEM_AVAILABLE_KIB => None,
        Some(available) => Some(format!(
            "Không đủ RAM trống trên máy ảo dùng chung để nạp phiên mới: MemAvailable còn {} MiB, dưới ngưỡng {} MiB",
            available / 1024,
            AGENT_ADMISSION_MIN_MEM_AVAILABLE_KIB / 1024
        )),
        None => Some(
            "Không đọc được MemAvailable trong /proc/meminfo của máy ảo dùng chung để kiểm tra admission"
                .to_string(),
        ),
    }
}

fn parse_df_bytes(text: &str) -> Option<(u64, u64)> {
    for line in text.lines().rev() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() < 4 {
            continue;
        }
        let Ok(total) = tokens[1].parse::<u64>() else {
            continue;
        };
        let Ok(free) = tokens[3].parse::<u64>() else {
            continue;
        };
        return Some((total, free));
    }
    None
}

fn parse_du_bytes(text: &str) -> Vec<AgentVmSessionUsage> {
    let mut sessions = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(index) = line.find(char::is_whitespace) else {
            continue;
        };
        let Ok(bytes) = line[..index].trim().parse::<u64>() else {
            continue;
        };
        let path = line[index..].trim();
        let Some(session_id) = path.strip_prefix("/agents/") else {
            continue;
        };
        if session_id.is_empty() || session_id.contains('/') || !valid_session_id(session_id) {
            continue;
        }
        sessions.push(AgentVmSessionUsage {
            session_id: session_id.to_string(),
            used_bytes: bytes,
        });
    }
    sessions
}

fn parse_disk_usage_output(text: &str) -> Result<AgentVmDiskUsage, String> {
    let (df_part, du_part) = match text.split_once("@@DF") {
        Some((_, rest)) => match rest.split_once("@@DU") {
            Some((df, du)) => (df, du),
            None => (rest, ""),
        },
        None => (text, ""),
    };
    let (total_bytes, free_bytes) = parse_df_bytes(df_part)
        .ok_or_else(|| "Không đọc được dung lượng đĩa (df) trong máy ảo dùng chung".to_string())?;
    let mut sessions = parse_du_bytes(du_part);
    sessions.sort_by(|a, b| {
        b.used_bytes
            .cmp(&a.used_bytes)
            .then_with(|| a.session_id.cmp(&b.session_id))
    });
    Ok(AgentVmDiskUsage {
        total_bytes,
        free_bytes,
        sessions,
    })
}

fn parse_meminfo_field(text: &str, field: &str) -> Option<u64> {
    let prefix = format!("{field}:");
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix(&prefix) else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let value = parts.next()?.parse::<u64>().ok()?;
        return Some(value);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_may_ao_mac_dinh_la_default() {
        assert_eq!(AgentVmService::resolve_name(None), "default");
        assert_eq!(AgentVmService::resolve_name(Some("  ")), "default");
        assert_eq!(AgentVmService::resolve_name(Some("g7test-1")), "g7test-1");
    }

    #[test]
    fn cap_man_hinh_n_khong_trung_va_ben_qua_khoi_dong_lai() {
        let dir = std::env::temp_dir().join(format!("wa-agent-vm-display-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let root = VmRoot::with_runtime_root(dir.join("data"), dir.join("runtime"));
        let service = AgentVmService::new(root.clone());
        assert_eq!(service.ensure_display("default", "sess-a").expect("a"), 1);
        assert_eq!(service.ensure_display("default", "sess-b").expect("b"), 2);
        assert_eq!(
            service
                .ensure_display("default", "sess-a")
                .expect("a again"),
            1,
            "cùng phiên giữ đúng màn hình :N"
        );
        drop(service);
        let restarted = AgentVmService::new(root);
        assert_eq!(restarted.ensure_display("default", "sess-a").expect("a"), 1);
        assert_eq!(restarted.ensure_display("default", "sess-c").expect("c"), 3);
        assert_eq!(restarted.ensure_display("default", "sess-b").expect("b"), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn script_gui_dung_chung_dung_man_hinh_va_thu_muc_rieng_cua_phien() {
        let script = windagent_vm::gui_session::gui_service_script_shared(
            "sess-a",
            ":5",
            windagent_vm::gui_session::GUI_SESSION_WIDTH,
            windagent_vm::gui_session::GUI_SESSION_HEIGHT,
        );
        for expected in [
            "export DISPLAY=:5",
            "export XDG_RUNTIME_DIR=/agents/sess-a/run",
            "export DBUS_SESSION_BUS_ADDRESS=unix:path=/agents/sess-a/run/bus",
            "/agents/sess-a/run/cua-driver.sock",
            "Xvfb :5 -screen 0",
            "install_shared_gui",
        ] {
            assert!(
                script.contains(expected),
                "script thiếu {expected}: {script}"
            );
        }
        assert!(!script.contains("DISPLAY=:1\n"), "{script}");
    }

    #[test]
    fn spec_tu_host_settings_dung_mac_dinh_g7() {
        let root = VmRoot::new(std::env::temp_dir().join("wa-agent-vm-spec"));
        let service = AgentVmService::from_settings(&root, None);
        let spec = service.configured_spec();
        assert_eq!(spec.processors, 2);
        assert_eq!(spec.memory_mib, 4096);
        assert_eq!(spec.disk_gib, 32);
        assert_eq!(spec.disk_bytes(), 32 * 1024 * 1024 * 1024);
        let configured = AgentVmService::from_settings(
            &root,
            Some(&AgentVmSettings {
                processors: windagent_protocol::v3::SafeU64::new(4),
                memory_mib: windagent_protocol::v3::SafeU64::new(8192),
                disk_gib: windagent_protocol::v3::SafeU64::new(64),
                vm_name: None,
                shared_sessions: true,
                ..AgentVmSettings::default()
            }),
        );
        assert_eq!(
            configured.configured_spec(),
            AgentVmSpec {
                processors: 4,
                memory_mib: 8192,
                disk_gib: 64,
            }
        );
    }

    #[test]
    fn script_attach_kill_detach_va_quote_an_toan() {
        let attach = attach_session_script("sess-a").expect("script");
        for needle in [
            "/agents/sess-a/work",
            "/agents/sess-a/home",
            "/agents/sess-a/tmp",
            "/agents/sess-a/journal",
            "/sys/fs/cgroup/windagent/sess-a",
            "/sys/fs/cgroup/cgroup.controllers",
            "cgroup v2 không có trong guest",
        ] {
            assert!(attach.contains(needle), "thiếu {needle}: {attach}");
        }
        let kill = kill_session_script("sess-a").expect("script");
        assert!(kill.contains("cgroup.kill"));
        assert!(kill.contains("cgroup.procs"));
        assert!(kill.contains("kill -9"));
        let detach = detach_session_script("sess-a", true).expect("script");
        assert!(detach.contains("rm -rf /agents/sess-a"));
        assert!(detach.contains("rmdir /sys/fs/cgroup/windagent/$sid"));
        let keep = detach_session_script("sess-a", false).expect("script");
        assert!(!keep.contains("rm -rf"));
        assert!(keep.contains("/agents/sess-a/pids"));

        let cmd = session_spawn_command(
            "sess-a",
            &[
                "/bin/echo".to_string(),
                "a b; rm -rf /".to_string(),
                "it's".to_string(),
            ],
        )
        .expect("command");
        assert!(cmd.contains("exec \"$@\""), "{cmd}");
        assert!(
            cmd.contains("set -- /bin/echo 'a b; rm -rf /' 'it'\\''s'"),
            "{cmd}"
        );
        assert!(cmd.contains("/sys/fs/cgroup/windagent/sess-a/cgroup.procs"));
        assert!(cmd.contains("else echo $$ >> /agents/sess-a/pids"));

        let env = session_spawn_env(
            "sess-a",
            &[
                ("HOME".to_string(), "/agents/sess-a/custom".to_string()),
                ("FOO".to_string(), "bar".to_string()),
            ],
        )
        .expect("env");
        assert!(env.contains(&("HOME".to_string(), "/agents/sess-a/custom".to_string())));
        assert!(env.contains(&("TMPDIR".to_string(), "/agents/sess-a/tmp".to_string())));
        assert!(env.contains(&("FOO".to_string(), "bar".to_string())));
        assert!(session_spawn_env("sess-a", &[("BAD=KEY".to_string(), "x".to_string())]).is_err());

        for bad in ["", "..", "../x", "a/b", "a b", "a;rm -rf /"] {
            assert!(attach_session_script(bad).is_err(), "phải từ chối {bad:?}");
            assert!(kill_session_script(bad).is_err(), "phải từ chối {bad:?}");
            assert!(
                detach_session_script(bad, true).is_err(),
                "phải từ chối {bad:?}"
            );
            assert!(
                session_spawn_command(bad, &["true".to_string()]).is_err(),
                "phải từ chối {bad:?}"
            );
        }
        assert!(session_spawn_command("sess-a", &[]).is_err());
        assert!(
            attach_session_script("sess-a")
                .unwrap()
                .contains("/agents/sess-a")
        );
        assert!(validate_binary_name("windagent-runtime").is_ok());
        assert!(validate_binary_name("a b").is_err());
        assert!(validate_binary_name("../x").is_err());
    }

    #[test]
    fn admission_nguong_dia_15_va_ram_512_mib() {
        assert_eq!(admission_refusal(1000, 150, Some(1024 * 1024)), None);
        let low_disk = admission_refusal(1000, 149, Some(1024 * 1024)).expect("từ chối");
        assert!(low_disk.contains("15%"), "{low_disk}");
        assert!(low_disk.contains("Không đủ chỗ trống"), "{low_disk}");
        assert_eq!(admission_refusal(1000, 500, Some(512 * 1024)), None);
        let low_mem = admission_refusal(1000, 500, Some(512 * 1024 - 1)).expect("từ chối");
        assert!(low_mem.contains("512 MiB"), "{low_mem}");
        assert!(low_mem.contains("Không đủ RAM trống"), "{low_mem}");
        assert!(admission_refusal(0, 0, Some(1024 * 1024)).is_some());
        assert!(admission_refusal(1000, 500, None).is_some());
    }

    #[test]
    fn parse_df_du_va_meminfo() {
        let df = "Filesystem     1B-blocks        Used   Available Capacity Mounted on\n/dev/root    42949672960 10737418240 32212254720      25% /agents\n";
        assert_eq!(parse_df_bytes(df), Some((42_949_672_960, 32_212_254_720)));
        let du = "1234\t/agents/sess-a\n56\t/agents/sess-b\nnot-a-number\t/agents/x\n7\t/agents/../bad\n";
        let sessions = parse_du_bytes(du);
        assert_eq!(
            sessions,
            vec![
                AgentVmSessionUsage {
                    session_id: "sess-a".to_string(),
                    used_bytes: 1234
                },
                AgentVmSessionUsage {
                    session_id: "sess-b".to_string(),
                    used_bytes: 56
                },
            ]
        );
        let combined = format!("@@DF\n{df}@@DU\n{du}");
        let usage = parse_disk_usage_output(&combined).expect("parse");
        assert_eq!(usage.total_bytes, 42_949_672_960);
        assert_eq!(usage.free_bytes, 32_212_254_720);
        assert_eq!(usage.sessions[0].session_id, "sess-a");
        assert_eq!(usage.sessions.len(), 2);
        assert!(parse_disk_usage_output("@@DF\n@@DU\n").is_err());

        let mem =
            "MemTotal:       16777216 kB\nMemFree:         1234 kB\nMemAvailable:    4194304 kB\n";
        assert_eq!(parse_meminfo_field(mem, "MemTotal"), Some(16_777_216));
        assert_eq!(parse_meminfo_field(mem, "MemAvailable"), Some(4_194_304));
        assert_eq!(parse_meminfo_field(mem, "MemMissing"), None);
    }

    #[test]
    fn cleanup_script_chi_don_phien_ranh_qua_han() {
        let script = cleanup_finished_script(3600);
        for needle in [
            "for d in /agents/*",
            "/sys/fs/cgroup/windagent/$sid",
            "cgroup.procs",
            "age=$((now - mtime))",
            "-ge 3600",
            "rm -rf \"$d\"",
            "case \"$sid\"",
        ] {
            assert!(script.contains(needle), "thiếu {needle}: {script}");
        }
        let selected =
            cleanup_selected_sessions_script(&["sess-1".to_string(), "sess-2".to_string()])
                .expect("selected script");
        assert!(selected.contains("for sid in sess-1 sess-2;"));
        assert!(selected.contains("cgroup.procs"));
        assert!(selected.contains("rm -rf \"$d\""));
        assert!(cleanup_selected_sessions_script(&["../bad".to_string()]).is_err());
    }

    struct FakeClock {
        wall_ms: std::sync::atomic::AtomicI64,
    }

    impl FakeClock {
        fn new(wall_ms: i64) -> Self {
            Self {
                wall_ms: std::sync::atomic::AtomicI64::new(wall_ms),
            }
        }

        fn advance_ms(&self, delta_ms: i64) {
            self.wall_ms.fetch_add(delta_ms, Ordering::SeqCst);
        }
    }

    impl crate::base::clock::Clock for FakeClock {
        fn wall_ms(&self) -> i64 {
            self.wall_ms.load(Ordering::SeqCst)
        }

        fn mono_ms(&self) -> i64 {
            self.wall_ms.load(Ordering::SeqCst)
        }
    }

    struct FakeCleanupBackend {
        running: bool,
        disk: AgentVmDiskUsage,
        candidates: Vec<CleanupCandidate>,
        removed: StdMutex<Vec<String>>,
    }

    impl CleanupBackend for FakeCleanupBackend {
        fn is_vm_running(
            &self,
            _vm: &str,
        ) -> futures_util::future::BoxFuture<'_, Result<bool, String>> {
            let running = self.running;
            Box::pin(async move { Ok(running) })
        }

        fn collect_state(
            &self,
            _vm: &str,
        ) -> futures_util::future::BoxFuture<
            '_,
            Result<(AgentVmDiskUsage, Vec<CleanupCandidate>), String>,
        > {
            let disk = self.disk.clone();
            let candidates = self.candidates.clone();
            Box::pin(async move { Ok((disk, candidates)) })
        }

        fn cleanup_sessions<'a>(
            &'a self,
            _vm: &'a str,
            session_ids: &'a [String],
        ) -> futures_util::future::BoxFuture<'a, Result<u64, String>> {
            Box::pin(async move {
                self.removed
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(session_ids.iter().cloned());
                Ok(session_ids.len() as u64)
            })
        }
    }

    /// Q-G7-18 với đồng hồ giả: giữ đủ 7 ngày sau khi ChangeSet được áp dụng/bỏ;
    /// không bao giờ xóa phiên đang chạy hoặc ChangeSet còn chờ duyệt.
    #[tokio::test]
    async fn cleanup_q_g7_18_respects_7_days_and_protects_running_and_pending() {
        const DAY_MS: i64 = 24 * 60 * 60 * 1000;
        let t0: i64 = 1_800_000_000_000;
        let clock = FakeClock::new(t0 + 6 * DAY_MS + 23 * 3_600_000); // 6 ngày 23 giờ

        let backend = FakeCleanupBackend {
            running: true,
            disk: AgentVmDiskUsage {
                total_bytes: 1000,
                free_bytes: 500, // 50% trống (không thiếu đĩa)
                sessions: Vec::new(),
            },
            candidates: vec![
                CleanupCandidate {
                    session_id: "sess-settled".to_string(),
                    running: false,
                    finished_at_ms: Some(t0 - DAY_MS),
                    changeset: SessionChangeSetState::Settled { settled_at_ms: t0 },
                    used_bytes: 100,
                },
                CleanupCandidate {
                    session_id: "sess-pending".to_string(),
                    running: false,
                    finished_at_ms: Some(t0 - 30 * DAY_MS),
                    changeset: SessionChangeSetState::PendingReview,
                    used_bytes: 100,
                },
                CleanupCandidate {
                    session_id: "sess-running".to_string(),
                    running: true,
                    finished_at_ms: Some(t0 - 30 * DAY_MS),
                    changeset: SessionChangeSetState::Settled {
                        settled_at_ms: t0 - 30 * DAY_MS,
                    },
                    used_bytes: 100,
                },
                CleanupCandidate {
                    session_id: "sess-no-cs".to_string(),
                    running: false,
                    finished_at_ms: Some(t0),
                    changeset: SessionChangeSetState::None,
                    used_bytes: 50,
                },
            ],
            removed: StdMutex::new(Vec::new()),
        };

        // Trước mốc 7 ngày: không xóa phiên nào.
        let removed_before = run_scheduled_cleanup_pass(&clock, &backend, "default")
            .await
            .expect("pass 1");
        assert_eq!(removed_before, 0);
        assert!(backend.removed.lock().unwrap().is_empty());

        // Nhích đồng hồ qua mốc 7 ngày (+1 giờ): chỉ dọn sess-settled và sess-no-cs.
        clock.advance_ms(3_600_000);
        let removed_after = run_scheduled_cleanup_pass(&clock, &backend, "default")
            .await
            .expect("pass 2");
        assert_eq!(removed_after, 2);
        let removed = backend.removed.lock().unwrap().clone();
        assert_eq!(removed, vec!["sess-settled", "sess-no-cs"]);
    }

    /// Q-G7-18: đĩa còn trống < 20% thì dọn sớm phiên đã kết thúc (cũ nhất trước)
    /// cho tới khi trống ≥ 20%, vẫn không bao giờ xóa phiên đang chạy hoặc ChangeSet chờ duyệt.
    #[tokio::test]
    async fn cleanup_q_g7_18_evicts_early_under_20_percent_free_oldest_first() {
        const HOUR_MS: i64 = 3_600_000;
        let t0: i64 = 1_800_000_000_000;
        let clock = FakeClock::new(t0 + 5 * HOUR_MS);

        let backend = FakeCleanupBackend {
            running: true,
            disk: AgentVmDiskUsage {
                total_bytes: 1000,
                free_bytes: 100, // 10% trống (< 20%)
                sessions: Vec::new(),
            },
            candidates: vec![
                CleanupCandidate {
                    session_id: "sess-running".to_string(),
                    running: true,
                    finished_at_ms: Some(t0),
                    changeset: SessionChangeSetState::None,
                    used_bytes: 300,
                },
                CleanupCandidate {
                    session_id: "sess-pending".to_string(),
                    running: false,
                    finished_at_ms: Some(t0),
                    changeset: SessionChangeSetState::PendingReview,
                    used_bytes: 300,
                },
                CleanupCandidate {
                    session_id: "sess-newer".to_string(),
                    running: false,
                    finished_at_ms: Some(t0 + 4 * HOUR_MS),
                    changeset: SessionChangeSetState::Settled {
                        settled_at_ms: t0 + 4 * HOUR_MS,
                    },
                    used_bytes: 120,
                },
                CleanupCandidate {
                    session_id: "sess-oldest".to_string(),
                    running: false,
                    finished_at_ms: Some(t0 + HOUR_MS),
                    changeset: SessionChangeSetState::Settled {
                        settled_at_ms: t0 + HOUR_MS,
                    },
                    used_bytes: 60,
                },
                CleanupCandidate {
                    session_id: "sess-middle".to_string(),
                    running: false,
                    finished_at_ms: Some(t0 + 2 * HOUR_MS),
                    changeset: SessionChangeSetState::Settled {
                        settled_at_ms: t0 + 2 * HOUR_MS,
                    },
                    used_bytes: 60,
                },
            ],
            removed: StdMutex::new(Vec::new()),
        };

        // 100 + 60 (oldest) = 160 (< 200), + 60 (middle) = 220 (>= 200) → dừng, giữ lại sess-newer!
        let removed_count = run_scheduled_cleanup_pass(&clock, &backend, "default")
            .await
            .expect("early cleanup");
        assert_eq!(removed_count, 2);
        let removed = backend.removed.lock().unwrap().clone();
        assert_eq!(removed, vec!["sess-oldest", "sess-middle"]);
    }

    /// Khi AgentVm chưa chạy, lịch dọn bỏ qua mà không cố khởi động máy ảo.
    #[tokio::test]
    async fn cleanup_q_g7_18_skips_when_agent_vm_not_running() {
        let clock = FakeClock::new(1_800_000_000_000);
        let backend = FakeCleanupBackend {
            running: false,
            disk: AgentVmDiskUsage::default(),
            candidates: Vec::new(),
            removed: StdMutex::new(Vec::new()),
        };
        let removed = run_scheduled_cleanup_pass(&clock, &backend, "default")
            .await
            .expect("skip when stopped");
        assert_eq!(removed, 0);
    }

    #[test]
    fn processes_chi_giu_pid_trong_cgroup_cua_phien() {
        let stdout = "\
@@CGROUP
101
102
@@PROC
101\t1\t0\t1024\t42\tbash -l
102\t101\t0\t512\t7\t/tmp/busy
103\t1\t1000\t2048\t3\ttien-trinh-phien-khac
";
        let rows = parse_cgroup_processes(stdout);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].pid.get(), 101);
        assert_eq!(rows[0].user.as_deref(), Some("root"));
        assert_eq!(rows[0].command, "bash -l");
        assert_eq!(rows[1].pid.get(), 102);
        assert_eq!(rows[1].rss_bytes.map(|v| v.get()), Some(512 * 1024));
        assert!(
            rows.iter().all(|row| row.pid.get() != 103),
            "không được lẫn tiến trình cgroup khác: {rows:?}"
        );
    }

    #[test]
    fn orphans_bo_qua_phien_con_song_va_tien_to_duoc_bao_ve() {
        let text = "\
@@DIRS
sess-live 100
sess-orphan 2048
guitpl-temp 4096
sess-protect 50
../evil 10
";
        let live: HashSet<String> = ["sess-live".to_string()].into_iter().collect();
        let protected = vec!["guitpl-".to_string(), "sess-protect".to_string()];
        let found = parse_shared_orphan_dirs(text, &live, &protected);
        assert_eq!(found, vec![("sess-orphan".to_string(), 2048)]);
    }

    #[test]
    fn parse_session_usage_doc_cpu_mem_va_gioi_han() {
        let text = "\
@@CPU
usage_usec 123456
nr_periods 10
@@MEM
4096
@@CPUMAX
max 100000
@@MEMMAX
max
";
        let usage = parse_session_usage(text).expect("usage");
        assert_eq!(usage.cpu_usage_usec.get(), 123456);
        assert_eq!(usage.memory_bytes.get(), 4096);
        assert_eq!(usage.cpu_max_quota_us, None);
        assert_eq!(usage.cpu_max_period_us.get(), 100_000);
        assert_eq!(usage.memory_max_bytes, None);

        let limited = "\
@@CPU
usage_usec 10
@@MEM
2048
@@CPUMAX
50000 100000
@@MEMMAX
536870912
";
        let usage = parse_session_usage(limited).expect("usage");
        assert_eq!(usage.cpu_max_quota_us.map(|v| v.get()), Some(50000));
        assert_eq!(usage.memory_max_bytes.map(|v| v.get()), Some(536_870_912));

        let script = session_limits_script("sess-a", Some(150), Some(512)).expect("script");
        assert!(
            script.contains("echo '150000 100000' > \"$cg/cpu.max\""),
            "{script}"
        );
        assert!(
            script.contains("echo 536870912 > \"$cg/memory.max\""),
            "{script}"
        );
        let unlimited = session_limits_script("sess-a", Some(0), Some(0)).expect("script");
        assert!(unlimited.contains("'max 100000'"), "{unlimited}");
        assert!(
            unlimited.contains("echo max > \"$cg/memory.max\""),
            "{unlimited}"
        );
    }

    #[test]
    fn tran_vcpu_va_ram_lay_tu_settings_agent_vm() {
        let root = VmRoot::new(std::env::temp_dir().join("wa-agent-vm-ceiling"));
        let service = AgentVmService::from_settings(
            &root,
            Some(&AgentVmSettings {
                processors: windagent_protocol::v3::SafeU64::new(2),
                memory_mib: windagent_protocol::v3::SafeU64::new(2048),
                disk_gib: windagent_protocol::v3::SafeU64::new(4),
                vm_name: None,
                shared_sessions: true,
                autoscale_cpu: true,
                autoscale_memory: true,
                max_vcpu: Some(windagent_protocol::v3::SafeU64::new(4)),
                max_memory_mib: Some(windagent_protocol::v3::SafeU64::new(6144)),
            }),
        );
        assert_eq!(service.effective_max_vcpu(2), 4);
        assert_eq!(service.effective_max_vcpu(8), 8);
        assert_eq!(service.effective_memory_capacity_mib(2048), 6144);
        assert_eq!(service.effective_memory_capacity_mib(8192), 8192);
        assert_eq!(service.autoscale_flags(), (true, true));
        service.set_autoscale_flags(Some(false), None);
        assert_eq!(service.autoscale_flags(), (false, true));
    }
}
