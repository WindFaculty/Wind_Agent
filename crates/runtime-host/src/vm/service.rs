//! Dịch vụ máy ảo phía host (G6 đợt V2/V4/V5): gắn backend thực thi vào
//! phiên, cấp cổng gateway loopback cho guest, đồng bộ thư mục đầu/cuối
//! lượt (`work\` ↔ `/tmp/work`), nhập thay đổi về workspace và theo dõi
//! hạn mức `work\` có đường kill.
//!
//! Ranh giới tin cậy (ADR-G6-001): máy ảo + mạng + thư mục chia sẻ là biên
//! cô lập; khóa API thật chỉ ở host (gateway loopback cấp token riêng cho
//! guest qua `.windagent/gateway.json` trong `work\`); nhập thay đổi về
//! workspace qua ChangeSet sau mỗi exec hoặc khi người dùng yêu cầu.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::future::BoxFuture;
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, broadcast, oneshot};
use tokio_util::sync::CancellationToken;
use windagent_agent::exec::{OutputPreview, PROGRESS_INTERVAL, TAIL_BYTES};
use windagent_agent::vm_exec::{VmExec, VmExecOutcome, VmExecRequest};
use windagent_gateway::loopback::{LoopbackLease, LoopbackRun};
use windagent_guestd_proto::{
    ENV_ADDR, ENV_SESSION, ENV_TOKEN, ErrorCode as GuestdErrorCode, ExecState, MAX_DIRTY_PATHS,
    MAX_RUNNING_EXECS, PtySize, SERVICE_NAME as GUESTD_SERVICE_NAME, SHARE_BINARY_REL, Signal,
    SpawnRequest, Stream, SyncCopyRequest, SyncCopyResult,
};
use windagent_protocol::v3::{
    ErrorCode, HostSettings, ModelRef, SafeU64, SessionId, ToolCallId, TurnId, VmDiffResult,
    VmExecInfo, VmExecOutputResult, VmExecState, VmFeature, VmFileChange, VmFileChangeKind,
    VmSettings, VmSyncDirection, VmSyncEntry, VmSyncTrigger,
};
use windagent_vm::gui_template::{
    CUA_DRIVER_ASSET, CUA_DRIVER_SHA256, CUA_DRIVER_URL, GuiTemplateManifest, TEMPLATE_VERSION,
    read_manifest, template_path, template_ready,
};
use windagent_vm::manager::{
    MAX_COLLECT_BYTES, sync_guest_to_work_script, sync_work_to_guest_script,
};
use windagent_vm::{
    AdmissionPolicy, ExecCommand, ExecCommandResult, ExecHooks, GUEST_PATH, MemoryAction,
    MemoryChange, MemoryPlanStep, MemoryState, QuotaDecision, ServiceReply, ServiceRequest,
    ShareSpec, VmManager, VmNetworkPreset, VmRequest, VmResourceState, VmRoot, VmSpec, VmState,
    VmStatus, WorkChangeKind, admission_decision, build_template, host_memory, memory_plan,
    saved::GUEST_WORK_TARGET,
};

use crate::base::Base;
use crate::sessions::SessionActor;
use crate::vm::Machines;
#[cfg(test)]
use crate::vm::autoscale::AUTOSCALE_COOLDOWN;
use crate::vm::autoscale::{
    AUTOSCALE_SAMPLE_INTERVAL, AgentVmAutoscaleOps, AgentVmAutoscaleSnapshot, AutoscaleState,
    MemoryAutoscaleState, agent_vm_autoscale_loop, autoscale_step, memory_autoscale_step,
};
use crate::vm::display::DisplayHub;
use crate::vm::guestd::{ExecEvent, GuestdBinding, GuestdError, GuestdHub};
use crate::vm::gui::{GuiPoll, GuiSessionOps, GuiSessionState};

/// Địa chỉ gateway nhìn từ guest (lưới 10.0.0.2/24, gateway là .1; cổng được
/// mở duy nhất qua host-loopback outbound + `--gw-except-ports`, P8 T3).
pub const GUEST_GATEWAY_HOST: &str = "10.0.0.1";
/// Thư mục/thân cây bị bỏ qua khi mirror workspace → `work\` (build nặng
/// nằm ở scratch phía guest; `.git` chỉ chép ở lần staged đầu tiên).
const MIRROR_SKIP_DIRS: &[&str] = &["target", "node_modules", ".windagent", ".windagent-cache"];
/// Biến môi trường trỏ tệp binary guestd Linux dùng trong máy ảo.
const GUESTD_BIN_ENV: &str = "WINDAGENT_GUESTD_BIN";
/// Tên tệp binary guestd đặt cạnh tiến trình host (bản musl tĩnh).
pub(crate) const GUESTD_BINARY_NAME: &str = "windagent-guestd-linux-x86_64";
/// Hạn chờ daemon guestd nối về host sau khi khởi động dịch vụ.
pub(crate) const GUESTD_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Hạn chờ daemon cũ tự nối lại khi gắn lại VM đang chạy bằng token đã lưu.
pub(crate) const GUESTD_REATTACH_TIMEOUT: Duration = Duration::from_secs(15);
/// Tên tệp token phiên guestd trong thư mục phiên (không nằm trong `work\`).
pub(crate) const GUESTD_TOKEN_FILE: &str = "guestd.token";
/// Hạn lấy `ListExecs` từ guestd cho `vm/exec_list`.
const GUESTD_LIST_TIMEOUT: Duration = Duration::from_secs(2);
/// Giới hạn terminal theo phiên và kích thước bộ đệm vòng mỗi terminal.
const TERMINAL_MAX_PER_SESSION: usize = 4;
const TERMINAL_BUFFER_BYTES: usize = 1024 * 1024;
const TERMINAL_TAG: &str = "terminal";
/// Dữ liệu tối đa một lần ghi stdin/terminal gửi xuống guestd (sau giải mã).
pub(crate) const MAX_GUESTD_INPUT_BYTES: usize = 64 * 1024;
/// Hạn chờ replay output khi lấy đuôi output của lệnh detached.
const EXEC_OUTPUT_QUIET: Duration = Duration::from_millis(80);
const EXEC_OUTPUT_LIMIT: Duration = Duration::from_millis(500);
/// Thư mục con bị loại khỏi theo dõi inotify của guestd.
const GUESTD_WATCH_EXCLUDES: &[&str] =
    &["target", "node_modules", ".windagent-cache", ".windagent"];
/// Thời gian chờ giữa SIGTERM và SIGKILL khi hủy lệnh guestd.
/// Lý do tắt guestd khi phiên không chạy root: dịch vụ cần ghi
/// `/run/windagent` (người dùng workload không ghi được).
pub(crate) const GUESTD_NEEDS_ROOT: &str = "Daemon guest cần root trong máy ảo";
const GUESTD_KILL_DELAY: Duration = Duration::from_secs(2);
/// Hạn an toàn chờ exit sau khi đã gửi SIGKILL cho lệnh guestd.
const GUESTD_GIVE_UP: Duration = Duration::from_secs(5);
/// Hạn chờ phản hồi điều khiển exec (hủy/stdin) từ vòng blocking.
const EXEC_CONTROL_TIMEOUT: Duration = Duration::from_secs(15);
/// Hạn tối đa cho yêu cầu ghi stdin (tôn trọng flow control của guest).
const EXEC_STDIN_DEADLINE: Duration = Duration::from_secs(10);
/// Hạn chờ khóa VM khi chưa có exec nhưng VM đang bận (đồng bộ tệp…).
const VM_RESOURCES_LOCK_WAIT: Duration = Duration::from_secs(10);
/// Chu kỳ thử lại khi khóa VM đang bận mà chưa có exec.
const VM_RESOURCES_RETRY_INTERVAL: Duration = Duration::from_millis(200);
/// Hạn cho một lời gọi `set_resources` vào guest agent khi VM rảnh.
const VM_RESOURCES_OP_TIMEOUT: Duration = Duration::from_secs(10);
/// Hạn cho yêu cầu đổi tài nguyên gửi kèm exec đang chạy.
const EXEC_RESOURCES_DEADLINE: Duration = Duration::from_secs(10);
/// Hạn chờ khoá VM/exec cho thao tác dịch vụ khởi động phiên GUI (chạy nền,
/// có thể phải đợi exec đầu tiên của agent đăng ký xong).
const GUI_SERVICE_LOCK_WAIT: Duration = Duration::from_secs(120);
/// Trần mặc định cho capacity RAM dự trữ (MiB) và tỉ lệ RAM vật lý host.
const DEFAULT_MEMORY_CAPACITY_LIMIT_MIB: u64 = 16_384;
const HOST_MEMORY_CAPACITY_PERCENT: u64 = 75;
/// Khối RAM của guest hotplug (MiB): mọi mục tiêu RAM phải cùng lệch khối.
const MEMORY_BLOCK_MIB: u64 = 128;

fn align_memory_up_mib(value: u64) -> u64 {
    value.div_ceil(MEMORY_BLOCK_MIB) * MEMORY_BLOCK_MIB
}

/// Yêu cầu điều khiển gửi từ handler async vào vòng exec đang chạy.
enum ExecRequest {
    Cancel {
        reply: oneshot::Sender<bool>,
    },
    Stdin {
        data: Vec<u8>,
        close: bool,
        deadline: Instant,
        reply: oneshot::Sender<Result<(usize, bool), String>>,
    },
    Resources {
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        deadline: Instant,
        reply: oneshot::Sender<Result<VmResourceState, String>>,
    },
    Service {
        request: ServiceRequest,
        deadline: Instant,
        reply: oneshot::Sender<Result<ServiceReply, String>>,
    },
}

/// Giữ phản hồi của yêu cầu điều khiển cho tới khi vòng exec trả kết quả.
enum PendingReply {
    Cancel(oneshot::Sender<bool>),
    Stdin(oneshot::Sender<Result<(usize, bool), String>>),
    Resources(oneshot::Sender<Result<VmResourceState, String>>),
    Service(oneshot::Sender<Result<ServiceReply, String>>),
}

/// Dữ liệu đăng ký một exec mới.
struct NewExec {
    owner_session_id: String,
    session_id: SessionId,
    tool_call_id: Option<ToolCallId>,
    command: String,
    cwd_guest: String,
    started_ms: u64,
    /// `true` = lệnh chạy qua daemon guestd (không chiếm slot exec nvx);
    /// định tuyến tài nguyên/dịch vụ không được gửi qua control của nó.
    guestd: bool,
}

#[derive(Clone)]
struct VmExecEntry {
    owner_session_id: String,
    seq: u64,
    info: VmExecInfo,
    control: tokio::sync::mpsc::UnboundedSender<ExecRequest>,
    guestd: bool,
}

/// Sổ đăng ký exec đang chạy theo VM (phiên sở hữu máy ảo).
#[derive(Clone)]
struct ExecRegistry {
    inner: Arc<StdMutex<ExecRegistryInner>>,
}

struct ExecRegistryInner {
    next_seq: u64,
    entries: HashMap<String, VmExecEntry>,
    /// Mã các exec đã kết thúc gần đây (giới hạn nhỏ) để `exec_cancel`/
    /// `exec_stdin` trả "đã kết thúc" thay vì `NotFound` cho id hợp lệ.
    ended: VecDeque<(String, String)>,
}

const ENDED_EXEC_HISTORY: usize = 1024;

/// RAII gỡ đăng ký khi vòng exec kết thúc (kể cả panic/error).
struct ExecGuard {
    registry: ExecRegistry,
    exec_id: String,
}

impl Drop for ExecGuard {
    fn drop(&mut self) {
        self.registry.remove(&self.exec_id);
    }
}

impl ExecRegistry {
    fn new() -> Self {
        Self {
            inner: Arc::new(StdMutex::new(ExecRegistryInner {
                next_seq: 0,
                entries: HashMap::new(),
                ended: VecDeque::new(),
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ExecRegistryInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn register(
        &self,
        new_exec: NewExec,
    ) -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<ExecRequest>,
        ExecGuard,
    ) {
        let (control, receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut inner = self.lock();
        inner.next_seq += 1;
        let seq = inner.next_seq;
        let exec_id = format!("exec-{}-{seq}", std::process::id());
        let info = VmExecInfo {
            exec_id: exec_id.clone(),
            session_id: new_exec.session_id,
            tool_call_id: new_exec.tool_call_id,
            command: new_exec.command,
            cwd_guest: new_exec.cwd_guest,
            started_ms: SafeU64::saturating(new_exec.started_ms),
            stdin_open: true,
            state: VmExecState::Running,
            exit_code: None,
            detached: false,
        };
        inner.entries.insert(
            exec_id.clone(),
            VmExecEntry {
                owner_session_id: new_exec.owner_session_id,
                seq,
                info,
                control,
                guestd: new_exec.guestd,
            },
        );
        (
            exec_id.clone(),
            receiver,
            ExecGuard {
                registry: self.clone(),
                exec_id,
            },
        )
    }

    fn remove(&self, exec_id: &str) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.remove(exec_id) {
            inner
                .ended
                .push_back((entry.info.exec_id, entry.owner_session_id));
            while inner.ended.len() > ENDED_EXEC_HISTORY {
                inner.ended.pop_front();
            }
        }
    }

    fn was_ended(&self, owner_session_id: &str, exec_id: &str) -> bool {
        self.lock()
            .ended
            .iter()
            .any(|(id, owner)| id == exec_id && owner == owner_session_id)
    }

    fn list(&self, owner_session_id: &str) -> Vec<VmExecInfo> {
        let inner = self.lock();
        let mut entries: Vec<&VmExecEntry> = inner
            .entries
            .values()
            .filter(|entry| entry.owner_session_id == owner_session_id)
            .collect();
        entries.sort_by_key(|entry| (entry.info.started_ms.get(), entry.seq));
        entries
            .into_iter()
            .map(|entry| entry.info.clone())
            .collect()
    }

    fn find_control(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> Option<tokio::sync::mpsc::UnboundedSender<ExecRequest>> {
        self.lock()
            .entries
            .get(exec_id)
            .filter(|entry| entry.owner_session_id == owner_session_id)
            .map(|entry| entry.control.clone())
    }

    fn latest_control(
        &self,
        owner_session_id: &str,
    ) -> Option<tokio::sync::mpsc::UnboundedSender<ExecRequest>> {
        let inner = self.lock();
        inner
            .entries
            .values()
            .filter(|entry| entry.owner_session_id == owner_session_id && !entry.guestd)
            .max_by_key(|entry| (entry.info.started_ms.get(), entry.seq))
            .map(|entry| entry.control.clone())
    }

    fn set_stdin_open(&self, owner_session_id: &str, exec_id: &str, stdin_open: bool) {
        let mut inner = self.lock();
        if let Some(entry) = inner.entries.get_mut(exec_id)
            && entry.owner_session_id == owner_session_id
        {
            entry.info.stdin_open = stdin_open;
        }
    }
}

/// Đuôi output gần nhất cho preview trực tiếp (cùng kích thước `TAIL_BYTES`
/// và nhịp `PROGRESS_INTERVAL` với đường host).
/// Takes the readable text out of `pending` and keeps a character whose last
/// bytes have not arrived yet, so chunk borders never break one.
fn take_text(pending: &mut Vec<u8>) -> String {
    let keep = match std::str::from_utf8(pending) {
        Err(error) if error.error_len().is_none() => pending.len() - error.valid_up_to(),
        Err(_) => (1..=3.min(pending.len()))
            .find(|len| {
                std::str::from_utf8(&pending[pending.len() - len..])
                    .is_err_and(|error| error.valid_up_to() == 0 && error.error_len().is_none())
            })
            .unwrap_or(0),
        Ok(_) => 0,
    };
    let rest = pending.split_off(pending.len() - keep);
    let text = String::from_utf8_lossy(pending).into_owned();
    *pending = rest;
    text
}

struct LiveTail {
    tail: VecDeque<u8>,
    total_bytes: u64,
    next_emit: Instant,
}

impl LiveTail {
    fn new(now: Instant) -> Self {
        Self {
            tail: VecDeque::with_capacity(TAIL_BYTES),
            total_bytes: 0,
            next_emit: now + PROGRESS_INTERVAL,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total_bytes = self.total_bytes.saturating_add(bytes.len() as u64);
        for byte in bytes {
            if self.tail.len() == TAIL_BYTES {
                self.tail.pop_front();
            }
            self.tail.push_back(*byte);
        }
    }

    fn tick(&mut self, now: Instant) -> Option<OutputPreview> {
        if now < self.next_emit {
            return None;
        }
        self.next_emit = now + PROGRESS_INTERVAL;
        let bytes: Vec<u8> = self.tail.iter().copied().collect();
        Some(OutputPreview {
            tail: String::from_utf8_lossy(&bytes).into_owned(),
            total_bytes: self.total_bytes,
        })
    }
}

/// Lỗi thao tác tài nguyên/dịch vụ VM giữ cả mã lỗi RPC lẫn thông điệp tiếng
/// Việt sẵn sàng hiển thị (backend trả nguyên văn qua `RpcError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VmOperationError {
    pub code: ErrorCode,
    pub message: String,
}

impl VmOperationError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    #[must_use]
    pub fn from_vm(error: windagent_vm::VmError) -> Self {
        eprintln!("windagent-runtime-host: thao tác VM lỗi: {error}");
        let code = match &error {
            windagent_vm::VmError::NotFound(_) => ErrorCode::NotFound,
            windagent_vm::VmError::InvalidConfig(_) => ErrorCode::InvalidParams,
            windagent_vm::VmError::Nvx {
                kind: Some(kind), ..
            } if kind == "timed_out" => ErrorCode::Timeout,
            _ => ErrorCode::Internal,
        };
        Self {
            code,
            message: error.to_string(),
        }
    }

    #[must_use]
    fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::InvalidParams, message)
    }

    #[must_use]
    fn internal(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Internal, message)
    }

    #[must_use]
    fn not_found(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::NotFound, message)
    }

    #[must_use]
    fn timeout(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Timeout, message)
    }

    #[must_use]
    fn join(message: &'static str, error: tokio::task::JoinError) -> Self {
        Self::internal(format!("{message}: {error}"))
    }
}

/// Tổng RAM vật lý của host (MiB), 0 nếu không đọc được/không phải Windows.
pub(crate) fn host_total_memory_mib() -> u64 {
    #[cfg(windows)]
    {
        use std::mem::size_of;
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: `status` hợp lệ với `dwLength` đã đặt; gọi API Win32 đồng bộ.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        if ok != 0 {
            status.ullTotalPhys / (1024 * 1024)
        } else {
            0
        }
    }
    #[cfg(not(windows))]
    {
        0
    }
}

/// Capacity RAM mặc định (MiB) khi tạo VM: `min(max(ram*4, ram), 16384,
/// 75% RAM vật lý host)`, làm tròn xuống bội 128 nhưng không dưới `ram`.
#[must_use]
pub fn default_memory_capacity_mib(ram_mib: u64, host_total_mib: u64) -> u64 {
    let ram_mib = ram_mib.max(1);
    let desired = ram_mib
        .saturating_mul(4)
        .max(ram_mib)
        .min(DEFAULT_MEMORY_CAPACITY_LIMIT_MIB);
    let host_cap = host_total_mib.saturating_mul(HOST_MEMORY_CAPACITY_PERCENT) / 100;
    let target = desired.min(host_cap).max(ram_mib);
    let rounded = (target / 128) * 128;
    if rounded >= ram_mib {
        rounded
    } else {
        ram_mib.div_ceil(128) * 128
    }
}

async fn autoscale_loop(
    service: Arc<VmService>,
    manager: Arc<VmManager>,
    session_id: String,
    token: CancellationToken,
) {
    let mut policy = AutoscaleState::default();
    let mut memory_policy = MemoryAutoscaleState::default();
    let mut last_error: Option<String> = None;
    let mut last_memory_error: Option<String> = None;
    loop {
        tokio::select! {
            () = token.cancelled() => break,
            () = tokio::time::sleep(AUTOSCALE_SAMPLE_INTERVAL) => {}
        }
        // Giữ resource lock trọn vòng mẫu + áp dụng để thao tác tay/stop
        // không xen ngang giữa query và cắm/nạp RAM; kiểm hủy lại sau khi
        // lấy khóa (stop_autoscale_and_lock đã hủy token rồi chờ khóa này).
        let resource_lock = service.resource_lock(&session_id).await;
        let _resource_guard = resource_lock.lock().await;
        if token.is_cancelled() {
            break;
        }
        let mgr = Arc::clone(&manager);
        let sid = session_id.clone();
        let sampled = tokio::task::spawn_blocking(move || {
            let status = mgr.status(&sid).map_err(|e| e.to_string())?;
            let spec = mgr.record(&sid).ok().flatten().map(|record| record.spec);
            let memory = if spec.as_ref().is_some_and(|spec| spec.autoscale_memory) {
                mgr.query_memory(&sid, Duration::from_secs(5)).ok()
            } else {
                None
            };
            Ok::<_, String>((status, spec, memory))
        })
        .await;
        let (status, spec, memory) = match sampled {
            Ok(Ok(value)) => value,
            Ok(Err(error)) => {
                let message = format!("đọc trạng thái VM {session_id} lỗi: {error}");
                if last_error.as_deref() != Some(message.as_str()) {
                    eprintln!("windagent-runtime-host: {message}");
                    last_error = Some(message);
                }
                continue;
            }
            Err(error) => {
                let message = format!("tác vụ tự co giãn VM {session_id} bị hủy: {error}");
                if last_error.as_deref() != Some(message.as_str()) {
                    eprintln!("windagent-runtime-host: {message}");
                    last_error = Some(message);
                }
                continue;
            }
        };
        last_error = None;
        if status.state != VmState::Running {
            break;
        }
        let Some(spec) = spec else {
            break;
        };
        if spec.autoscale_cpu {
            let possible = spec.processors.max(1);
            let online = spec
                .online_processors
                .unwrap_or(possible)
                .clamp(1, possible);
            if let Some(cpu_percent) = status.cpu_percent {
                let utilization = (cpu_percent / f64::from(online)).max(0.0);
                let (next_state, decision) =
                    autoscale_step(&policy, utilization, online, possible, Instant::now());
                policy = next_state;
                if let Some(next_online) = decision {
                    match service
                        .apply_resource_routed(
                            &session_id,
                            Some(next_online),
                            None,
                            VM_RESOURCES_LOCK_WAIT,
                        )
                        .await
                    {
                        Ok(state) => eprintln!(
                            "windagent-runtime-host: VM {session_id} tự co giãn vCPU {online} -> {} (mức dùng {utilization:.0}%)",
                            state.online_cpus
                        ),
                        Err(error) => eprintln!(
                            "windagent-runtime-host: VM {session_id} đổi vCPU tự động sang {next_online} lỗi ({:?}): {}",
                            error.code, error.message
                        ),
                    }
                }
            } else {
                policy = AutoscaleState::default();
            }
        } else {
            policy = AutoscaleState::default();
        }
        if !spec.autoscale_memory {
            memory_policy = MemoryAutoscaleState::default();
            continue;
        }
        let Some(memory_state) = memory else {
            memory_policy = MemoryAutoscaleState::default();
            continue;
        };
        let live = match service
            .apply_resource_routed(&session_id, None, None, VM_RESOURCES_LOCK_WAIT)
            .await
        {
            Ok(live) => {
                last_memory_error = None;
                live
            }
            Err(error) => {
                let message = format!(
                    "VM {session_id} không đọc được RAM guest cho tự co giãn ({:?}): {}",
                    error.code, error.message
                );
                if last_memory_error.as_deref() != Some(message.as_str()) {
                    eprintln!("windagent-runtime-host: {message}");
                    last_memory_error = Some(message);
                }
                memory_policy = MemoryAutoscaleState::default();
                continue;
            }
        };
        if live.mem_total_kib == 0 {
            memory_policy = MemoryAutoscaleState::default();
            continue;
        }
        let percent = 100.0 * live.mem_available_kib as f64 / live.mem_total_kib as f64;
        let current_mib = memory_state
            .active_bytes
            .saturating_add(memory_state.plugged_bytes)
            >> 20;
        let capacity_mib = memory_state.capacity_bytes >> 20;
        let (next_state, decision) = memory_autoscale_step(
            &memory_policy,
            percent,
            current_mib,
            capacity_mib,
            Instant::now(),
        );
        memory_policy = next_state;
        if let Some(next_mib) = decision {
            // Kiểm soát nạp: chỉ tăng khi host còn đủ RAM sau khi cấp thêm;
            // thiếu thì bỏ lượt tăng (không lỗi).
            let extra_mib = next_mib.saturating_sub(current_mib);
            let admission = {
                let mgr = Arc::clone(&manager);
                let sid = session_id.clone();
                tokio::task::spawn_blocking(move || {
                    let running = mgr.running_usages(Some(&sid));
                    admission_decision(
                        host_memory(),
                        &running,
                        VmRequest {
                            memory_mib: extra_mib,
                            vcpus: 0,
                        },
                        AdmissionPolicy::from_env(),
                    )
                })
                .await
            };
            match admission {
                Ok(Ok(())) => match service.set_memory_under_lock(&session_id, next_mib).await {
                    Ok(()) => eprintln!(
                        "windagent-runtime-host: VM {session_id} tự tăng RAM {current_mib} -> {next_mib} MiB (còn trống {percent:.0}%)"
                    ),
                    Err(error) => eprintln!(
                        "windagent-runtime-host: VM {session_id} tăng RAM tự động sang {next_mib} MiB lỗi ({:?}): {}",
                        error.code, error.message
                    ),
                },
                Ok(Err(refusal)) => eprintln!(
                    "windagent-runtime-host: VM {session_id} bỏ lượt tự tăng RAM {current_mib} -> {next_mib} MiB: {}",
                    refusal.message
                ),
                Err(error) => eprintln!(
                    "windagent-runtime-host: VM {session_id} kiểm soát nạp RAM tự động bị hủy: {error}"
                ),
            }
        }
    }
}

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Trạng thái build template scratch GUI trong bộ nhớ host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuiTemplateState {
    Missing,
    Building { message: String },
    Ready,
    Failed { message: String },
}

/// Trạng thái template GUI trả cho handler `vm/gui_template`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuiTemplateInfo {
    pub state: GuiTemplateState,
    pub version: Option<String>,
    pub path: Option<String>,
    pub size_bytes: Option<u64>,
    pub message: Option<String>,
}

/// Tác vụ tải tarball cua-driver + build template GUI; tách trait để test
/// chuyển trạng thái và chống build đồng thời bằng bản giả.
pub trait GuiTemplateOps: Send + Sync {
    fn download<'a>(&'a self, root: &'a VmRoot) -> BoxFuture<'a, Result<PathBuf, String>>;
    fn build(
        &self,
        manager: &VmManager,
        tarball: &Path,
        progress: &dyn Fn(&str),
    ) -> Result<GuiTemplateManifest, String>;
}

struct RealGuiTemplateOps;

impl GuiTemplateOps for RealGuiTemplateOps {
    fn download<'a>(&'a self, root: &'a VmRoot) -> BoxFuture<'a, Result<PathBuf, String>> {
        Box::pin(download_cua_driver(root))
    }

    fn build(
        &self,
        manager: &VmManager,
        tarball: &Path,
        progress: &dyn Fn(&str),
    ) -> Result<GuiTemplateManifest, String> {
        build_template(manager, tarball, progress).map_err(|error| error.to_string())
    }
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn file_matches_sha256(path: &Path, expected: &str) -> bool {
    std::fs::read(path)
        .map(|bytes| sha256_hex(&bytes) == expected)
        .unwrap_or(false)
}

/// Tìm binary `windagent-guestd` của host theo thứ tự: biến môi trường →
/// `<runtime_root>/guest/windagent-guestd` → cạnh tiến trình host. Thiếu thì
/// trả lý do tiếng Việt để tính năng guestd báo `supported = false`.
fn guestd_binary_path_with(root: &VmRoot, env_path: Option<PathBuf>) -> Result<PathBuf, String> {
    if let Some(path) = env_path
        && path.is_file()
    {
        return Ok(path);
    }
    let runtime = root.runtime_root.join("guest").join("windagent-guestd");
    if runtime.is_file() {
        return Ok(runtime);
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let beside = dir.join(GUESTD_BINARY_NAME);
        if beside.is_file() {
            return Ok(beside);
        }
    }
    Err(format!(
        "Không tìm thấy binary windagent-guestd cho máy ảo (đã tìm {GUESTD_BIN_ENV}, {} và {GUESTD_BINARY_NAME} cạnh tiến trình host)",
        runtime.display()
    ))
}

pub(crate) fn guestd_binary_path(root: &VmRoot) -> Result<PathBuf, String> {
    let env_path = std::env::var_os(GUESTD_BIN_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from);
    guestd_binary_path_with(root, env_path)
}

/// Lệnh dịch vụ nvx chạy daemon guestd trong guest (ngắn dưới 4096 byte).
/// Token chỉ đi vào guest qua script này, không ghi tệp.
pub(crate) fn guestd_service_command(port: u16, token: &str, session_id: &str) -> String {
    format!(
        "mkdir -p /run/windagent && cp {GUEST_WORK_TARGET}/{SHARE_BINARY_REL} /run/windagent/guestd && chmod 755 /run/windagent/guestd && exec env {ENV_ADDR}=10.0.0.1:{port} {ENV_TOKEN}={token} {ENV_SESSION}={session_id} /run/windagent/guestd"
    )
}

pub(crate) fn redact_guestd_secret(text: &str, secret: &str) -> String {
    if secret.is_empty() {
        return text.to_string();
    }
    text.replace(secret, "***")
}

/// Chép binary guestd vào `<work>/.windagent/bin/windagent-guestd` (bỏ qua
/// nếu cùng kích thước + SHA256) để script dịch vụ dùng bản trong share.
pub(crate) fn install_guestd_binary(work_dir: &Path, source: &Path) -> Result<(), String> {
    let dest = work_dir.join(SHARE_BINARY_REL);
    let src_meta = source
        .metadata()
        .map_err(|error| format!("không đọc được binary {}: {error}", source.display()))?;
    if let Ok(dst_meta) = dest.metadata()
        && dst_meta.len() == src_meta.len()
    {
        let src_bytes = std::fs::read(source)
            .map_err(|error| format!("không đọc được binary {}: {error}", source.display()))?;
        if let Ok(dst_bytes) = std::fs::read(&dest)
            && sha256_hex(&src_bytes) == sha256_hex(&dst_bytes)
        {
            return Ok(());
        }
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("không tạo được thư mục {}: {error}", parent.display()))?;
    }
    std::fs::copy(source, &dest).map_err(|error| {
        format!(
            "không chép được binary guestd {} -> {}: {error}",
            source.display(),
            dest.display()
        )
    })?;
    Ok(())
}

/// Biến môi trường cho lệnh con của guestd giống `VmManager::exec_with`:
/// `PATH` chuẩn Debian và env phiên GUI khi bật `gui`.
pub(crate) fn guestd_spawn_env(gui: bool) -> Vec<(String, String)> {
    let mut env = vec![("PATH".to_string(), GUEST_PATH.to_string())];
    if gui {
        env.extend(windagent_vm::gui_session::gui_exec_env());
    }
    env
}

pub(crate) fn new_guestd_request_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub(crate) fn guestd_spawn_error(error: GuestdError) -> String {
    match error {
        GuestdError::Rejected(ref op) if op.code == GuestdErrorCode::Busy => format!(
            "Máy ảo đang chạy quá nhiều lệnh đồng thời (tối đa {MAX_RUNNING_EXECS} lệnh): {}",
            op.message
        ),
        other => format!("Không chạy được lệnh trong máy ảo qua daemon guest: {other}"),
    }
}

/// Trạng thái đồng bộ/khả dụng guestd của một phiên (bộ nhớ host).
#[derive(Debug, Clone, Default)]
struct GuestdSessionState {
    watch_id: Option<String>,
    boot_id: Option<String>,
    /// Lý do tiếng Việt gần nhất khi guestd không bật/chưa nối.
    reason: Option<String>,
    /// Đã thử và lỗi trong lần chạy VM hiện tại: fallback tới lần boot sau.
    failed_for_run: bool,
    /// Listener dùng token đã lưu của phiên (VM có thể đang chạy daemon cũ):
    /// chờ daemon tự nối lại trước khi quyết định dừng/chạy lại dịch vụ.
    reused_token: bool,
}

/// Token phiên guestd chỉ gồm 64 ký tự hex như `random_token`.
fn valid_guestd_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Đọc token phiên đã lưu; tệp hỏng/sai dạng trả `None` và không log nội dung.
pub(crate) fn read_guestd_token(manager: &VmManager, session_id: &str) -> Option<String> {
    let paths = manager.paths(session_id).ok()?;
    let token = std::fs::read_to_string(paths.dir().join(GUESTD_TOKEN_FILE)).ok()?;
    let token = token.trim().to_string();
    valid_guestd_token(&token).then_some(token)
}

/// Lưu token phiên nguyên tử vào `<session_dir>/guestd.token`.
///
/// Mô hình tin cậy: token là bí mật xác thực listener loopback guestd của
/// phiên; tệp nằm trong thư mục phiên riêng tư của người dùng (AppData, ACL
/// chỉ chủ sở hữu trên Windows), ngoài thư mục chia sẻ `work\` nên guest không
/// đọc được. Mọi tiến trình chạy cùng tài khoản người dùng vẫn đọc được — đó
/// là biên tin cậy của hồ sơ người dùng; tệp bị xóa khi xóa phiên VM.
pub(crate) fn write_guestd_token(
    manager: &VmManager,
    session_id: &str,
    token: &str,
) -> Result<(), String> {
    if !valid_guestd_token(token) {
        return Err("token guestd không hợp lệ".to_string());
    }
    let paths = manager
        .paths(session_id)
        .map_err(|error| error.to_string())?;
    paths.create_dirs().map_err(|error| error.to_string())?;
    let path = paths.dir().join(GUESTD_TOKEN_FILE);
    if std::fs::read_to_string(&path)
        .ok()
        .is_some_and(|existing| existing.trim() == token)
    {
        return Ok(());
    }
    windagent_vm::saved::write_atomic(&path, token.as_bytes())
        .map_err(|error| format!("không ghi được tệp token guestd: {error}"))
}

pub(crate) fn remove_guestd_token(manager: &VmManager, session_id: &str) {
    if let Ok(paths) = manager.paths(session_id) {
        let _ = std::fs::remove_file(paths.dir().join(GUESTD_TOKEN_FILE));
    }
}

/// Bộ đệm vòng byte theo offset tuyệt đối cho terminal PTY.
struct TerminalBuffer {
    data: VecDeque<u8>,
    capacity: usize,
    /// Offset tuyệt đối của `data[0]` (số byte đã bị bỏ khỏi đầu).
    start: u64,
    exited: bool,
    exit_code: Option<i32>,
}

impl TerminalBuffer {
    fn new(capacity: usize) -> Self {
        Self {
            data: VecDeque::new(),
            capacity,
            start: 0,
            exited: false,
            exit_code: None,
        }
    }

    fn total(&self) -> u64 {
        self.start.saturating_add(self.data.len() as u64)
    }

    fn push(&mut self, bytes: &[u8]) {
        if self.capacity == 0 || bytes.is_empty() {
            return;
        }
        if bytes.len() >= self.capacity {
            let keep = &bytes[bytes.len() - self.capacity..];
            let dropped = self.data.len() as u64 + (bytes.len() - self.capacity) as u64;
            self.start = self.start.saturating_add(dropped);
            self.data.clear();
            self.data.extend(keep.iter().copied());
            return;
        }
        self.data.extend(bytes.iter().copied());
        while self.data.len() > self.capacity {
            self.data.pop_front();
            self.start = self.start.saturating_add(1);
        }
    }

    /// Đọc tối đa `max_bytes` từ offset tuyệt đối `offset`; offset cũ hơn
    /// phần còn giữ được kẹp về đầu bộ đệm, offset vượt quá cuối trả rỗng ở
    /// `total()`.
    fn read(&self, offset: u64, max_bytes: usize) -> (Vec<u8>, u64) {
        let total = self.total();
        if offset >= total {
            return (Vec::new(), total);
        }
        let start = offset.max(self.start);
        let index = (start - self.start) as usize;
        let take = max_bytes.min(self.data.len().saturating_sub(index));
        let bytes = self
            .data
            .iter()
            .skip(index)
            .take(take)
            .copied()
            .collect::<Vec<u8>>();
        let next = start.saturating_add(bytes.len() as u64);
        (bytes, next)
    }

    fn mark_exited(&mut self, exit_code: Option<i32>) {
        self.exited = true;
        self.exit_code = exit_code;
    }
}

/// Kết quả đọc một khúc terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalReadChunk {
    pub data: Vec<u8>,
    pub next_offset: u64,
    pub exited: bool,
    pub exit_code: Option<i32>,
}

struct TerminalSlot {
    exec_id: Option<String>,
    buffer: Arc<StdMutex<TerminalBuffer>>,
    task: Option<tokio::task::JoinHandle<()>>,
    /// Tên AgentVm khi terminal thuộc phiên máy ảo dùng chung (G7 P9b).
    shared_vm: Option<String>,
}

/// Chờ terminal hết hạn/đóng: đọc event của guestd vào bộ đệm vòng.
async fn terminal_reader(
    mut handle: crate::vm::guestd::ExecHandle,
    buffer: Arc<StdMutex<TerminalBuffer>>,
) {
    while let Some(event) = handle.next_event().await {
        match event {
            ExecEvent::Output { data, .. } => {
                buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(&data);
            }
            ExecEvent::Exit(exit) => {
                buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .mark_exited(exit.code);
                return;
            }
            ExecEvent::Lost { .. } => {
                buffer
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .mark_exited(None);
                return;
            }
        }
    }
    buffer
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .mark_exited(None);
}

/// Ghi tệp tải về qua tệp tạm rồi rename; SHA256 sai thì xóa và báo lỗi.
/// Tách khỏi phần mạng để test được kiểm hash và dọn tệp tạm.
pub(crate) fn store_download(
    dir: &Path,
    asset: &str,
    bytes: &[u8],
    expected_sha256: &str,
) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("không tạo được thư mục tải về {}: {error}", dir.display()))?;
    let path = dir.join(asset);
    let tmp = dir.join(format!("{asset}.tmp"));
    std::fs::write(&tmp, bytes)
        .map_err(|error| format!("không ghi được tệp tạm {}: {error}", tmp.display()))?;
    let actual = sha256_hex(bytes);
    if actual != expected_sha256 {
        let _ = std::fs::remove_file(&tmp);
        let _ = std::fs::remove_file(&path);
        return Err(format!(
            "SHA256 của {asset} không khớp: mong đợi {expected_sha256}, nhận {actual}; đã xóa tệp tải về"
        ));
    }
    std::fs::rename(&tmp, &path)
        .map_err(|error| format!("không đặt được tệp {}: {error}", path.display()))?;
    Ok(path)
}

/// Tải `cua-driver` về `<data_root>/downloads/<asset>` (không proxy/không
/// credential). Đã có tệp đúng hash thì bỏ qua tải lại.
async fn download_cua_driver(root: &VmRoot) -> Result<PathBuf, String> {
    let dir = root.data_root.join("downloads");
    let path = dir.join(CUA_DRIVER_ASSET);
    if file_matches_sha256(&path, CUA_DRIVER_SHA256) {
        return Ok(path);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(300))
        .user_agent("windagent")
        .build()
        .map_err(|error| format!("không tạo được client tải cua-driver: {error}"))?;
    let response = client
        .get(CUA_DRIVER_URL)
        .send()
        .await
        .map_err(|error| format!("tải cua-driver thất bại: {error}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "tải cua-driver thất bại: HTTP {}",
            response.status()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| format!("đọc dữ liệu cua-driver thất bại: {error}"))?;
    store_download(&dir, CUA_DRIVER_ASSET, &bytes, CUA_DRIVER_SHA256)
}

/// Mã các phiên còn sống dùng cho dọn máy ảo mồ côi: mọi phiên đang nạp
/// trong bộ nhớ (bất kể có VM hay không, gồm cả phiên đang gắn VM), phiên
/// còn log trong store trên đĩa, và phiên trong chỉ mục nếu đã sẵn sàng.
pub async fn live_session_ids(
    state: &crate::sessions::Sessions,
) -> std::collections::HashSet<String> {
    let mut ids = std::collections::HashSet::new();
    if let Ok(sessions) = state.sessions.read() {
        for (id, actor) in sessions.iter() {
            ids.insert(id.as_str().to_string());
            if actor.session.vm_exec().is_some() {
                ids.insert(id.as_str().to_string());
            }
        }
    }
    let sessions_dir = state.profile_root.sessions_dir();
    let from_logs = tokio::task::spawn_blocking(move || session_ids_from_logs(&sessions_dir))
        .await
        .unwrap_or_default();
    ids.extend(from_logs);
    if let Some(access) = state.index.try_access().await {
        let mut workspaces: Vec<windagent_protocol::v3::WorkspaceId> = state
            .records()
            .into_iter()
            .map(|record| record.workspace_id)
            .collect();
        if let Ok(loaded) = state.workspaces.read() {
            for id in loaded.keys() {
                if !workspaces.contains(id) {
                    workspaces.push(id.clone());
                }
            }
        }
        if !workspaces.is_empty() {
            let path = access.path.clone();
            let from_index = tokio::task::spawn_blocking(move || {
                let Ok(reader) = windagent_store::index::IndexReader::open(&path) else {
                    return Vec::new();
                };
                let mut found = Vec::new();
                for workspace in workspaces {
                    if let Ok(rows) = reader.sessions(&workspace) {
                        found.extend(rows.into_iter().map(|row| row.id.as_str().to_string()));
                    }
                }
                found
            })
            .await
            .unwrap_or_default();
            ids.extend(from_index);
        }
    }
    ids
}

/// Quét thư mục log phiên của store (`sessions/<yyyy>/<id>.jsonl`), không
/// đi theo liên kết tượng trưng/reparse point.
fn session_ids_from_logs(dir: &Path) -> Vec<String> {
    let mut ids = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(read) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in read.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if windagent_vm::winproc::is_link_or_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let Some(stem) = name.strip_suffix(".jsonl") else {
                continue;
            };
            if windagent_vm::paths::valid_session_id(stem) {
                ids.push(stem.to_string());
            }
        }
    }
    ids
}

#[cfg(test)]
type ProbeOverride = Arc<dyn Fn(&VmRoot) -> windagent_vm::runtime::ProbeResult + Send + Sync>;

/// Dịch vụ máy ảo dùng chung cho toàn host.
pub struct VmService {
    manager: Arc<VmManager>,
    leases: Mutex<HashMap<String, LoopbackLease>>,
    /// Màn hình trực tiếp theo phiên: listener TCP nhận reverse VNC (giữ mở
    /// suốt đời phiên) và relay WebSocket loopback cho noVNC.
    display: DisplayHub,
    quota_tasks: Mutex<HashMap<String, CancellationToken>>,
    /// Thông báo nghiệp vụ theo phiên (vd. VM bị kill do quota) để exec và
    /// vm/status hiển thị rõ nguyên nhân thay vì lỗi khó hiểu (M3 vòng review).
    notices: Arc<Mutex<HashMap<String, String>>>,
    /// Khóa theo VM (R2-3): bao trọn sync_before → exec → sync_after để các
    /// exec song song (sub-agent dùng chung VmExec của phiên cha) không xóa
    /// tệp của nhau qua đồng bộ. Hệ quả đã ghi tài liệu: lệnh trong một VM
    /// chạy tuần tự.
    exec_locks: Arc<Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    /// Khóa tài nguyên theo phiên (R1): giữ trọn query→cắm host→nạp guest
    /// (hoặc rút guest→rút host) để autoscale và thao tác tay không xen kẽ.
    /// Tách khỏi `exec_locks` để exec dài không chặn đổi RAM/vCPU.
    resource_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    /// Sổ đăng ký các lệnh đang chạy trong VM (V6): dùng mutex đồng bộ vì
    /// vòng exec blocking đăng ký/gỡ trực tiếp.
    exec_registry: ExecRegistry,
    /// Nhật ký đồng bộ trong bộ nhớ theo phiên (tối đa 500 mục, mới nhất giữ).
    sync_logs: SyncLog,
    /// Output chunks of execs, tapped for API v4 (`exec.output_added`).
    exec_output_tx: broadcast::Sender<(String, String, String)>,
    /// Sync log entries, tapped for API v4 (`sync.recorded`).
    sync_tx: broadcast::Sender<(String, VmSyncEntry)>,
    /// Đặc tả lúc gắn của từng phiên, để `vm.start` (API v4) boot lại đúng
    /// cổng gateway/màn hình đã cấp.
    attached_specs: StdMutex<HashMap<String, VmSpec>>,
    /// Mốc các lệnh dừng máy ảo có chủ đích (quota, xóa phiên, API) để bộ
    /// theo dõi sự kiện không báo nhầm là máy tắt đột ngột.
    intentional_stops: StdMutex<HashMap<String, u64>>,
    /// Task nền tự co giãn vCPU theo phiên; một vòng cho mỗi VM đang chạy.
    autoscale_tasks: Mutex<HashMap<String, (u64, CancellationToken)>>,
    /// Task nền tự co giãn tài nguyên theo AgentVm dùng chung (G7 P9b).
    agent_autoscale_tasks: Mutex<HashMap<String, (u64, CancellationToken)>>,
    next_autoscale_id: AtomicU64,
    /// Trạng thái build template GUI (một build tại một thời điểm).
    gui_template_state: Arc<StdMutex<GuiTemplateState>>,
    gui_template_ops: Arc<dyn GuiTemplateOps>,
    /// Trạng thái phiên GUI (Xvfb/D-Bus/AT-SPI/openbox/cua-driver) theo phiên.
    gui_sessions: StdMutex<HashMap<String, GuiSessionState>>,
    /// Kênh daemon guestd theo phiên (listener loopback + kết nối ngược).
    guestd: GuestdHub,
    /// Theo dõi thay đổi/trạng thái đồng bộ guestd theo phiên.
    guestd_sessions: StdMutex<HashMap<String, GuestdSessionState>>,
    /// Terminal PTY theo phiên (`session_id` → `terminal_id`); tối đa 4/phiên.
    terminals: StdMutex<HashMap<String, HashMap<String, TerminalSlot>>>,
    /// Trạng thái đồng bộ nhanh theo phiên (fast path P3.1): mốc revision
    /// host đã đẩy, số exec kể từ lần đồng bộ toàn phần gần nhất.
    sync_states: Mutex<HashMap<String, SyncState>>,
    scan_seq: AtomicU64,
    /// Máy ảo dùng chung nhiều agent (G7, ADR-G7-004): độc lập với VM theo
    /// phiên của G6 nhưng dùng chung một `root` dữ liệu.
    agent_vm: Arc<crate::vm::agent::AgentVmService>,
    /// Tiêm hàm probe WHP chỉ dùng cho kiểm thử (không dùng trong bản phát hành).
    #[cfg(test)]
    probe_override: StdMutex<Option<ProbeOverride>>,
}

/// Số mục tối đa của nhật ký đồng bộ mỗi phiên.
const SYNC_LOG_CAP: usize = 500;

/// Vòng đệm nhật ký đồng bộ theo phiên (mới nhất ở cuối, đọc ra mới trước).
#[derive(Default)]
struct SyncLog {
    by_session: std::sync::Mutex<HashMap<String, VecDeque<VmSyncEntry>>>,
}

impl SyncLog {
    fn push(&self, session_id: &str, entry: VmSyncEntry) {
        let mut map = self.by_session.lock().expect("sync log poisoned");
        let ring = map.entry(session_id.to_string()).or_default();
        if ring.len() >= SYNC_LOG_CAP {
            ring.pop_front();
        }
        ring.push_back(entry);
    }

    fn entries(&self, session_id: &str, limit: usize) -> Vec<VmSyncEntry> {
        let map = self.by_session.lock().expect("sync log poisoned");
        let Some(ring) = map.get(session_id) else {
            return Vec::new();
        };
        ring.iter().rev().take(limit).cloned().collect()
    }

    fn clear(&self, session_id: &str) {
        self.by_session
            .lock()
            .expect("sync log poisoned")
            .remove(session_id);
    }
}

/// Các bước I/O của một lần đổi RAM, tách ra để test thứ tự bằng bản giả.
trait MemoryOps: Send + Sync {
    fn query(&self) -> BoxFuture<'_, Result<MemoryState, VmOperationError>>;
    fn set_plugged(&self, bytes: u64) -> BoxFuture<'_, Result<MemoryState, VmOperationError>>;
    fn apply_guest(&self, change: MemoryChange) -> BoxFuture<'_, Result<(), VmOperationError>>;
}

/// Bản thật của [`MemoryOps`] gọi manager/service của phiên.
struct RealMemoryOps<'a> {
    service: &'a VmService,
    owner_session_id: &'a str,
}

impl MemoryOps for RealMemoryOps<'_> {
    fn query(&self) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
        let manager = Arc::clone(&self.service.manager);
        let sid = self.owner_session_id.to_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || -> Result<MemoryState, Box<VmOperationError>> {
                let status = manager
                    .status(&sid)
                    .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                if status.state != VmState::Running {
                    let message = format!(
                        "máy ảo phiên {sid} đang {} (chưa chạy)",
                        status.state.as_str()
                    );
                    eprintln!("windagent-runtime-host: đổi RAM VM thất bại: {message}");
                    return Err(Box::new(VmOperationError::not_found(message)));
                }
                manager
                    .query_memory(&sid, VM_RESOURCES_OP_TIMEOUT)
                    .map_err(|e| Box::new(VmOperationError::from_vm(e)))
            })
            .await
            .map_err(|error| VmOperationError::join("tác vụ đổi RAM VM bị hủy", error))?
            .map_err(|error| *error)
        })
    }

    fn set_plugged(&self, bytes: u64) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
        let manager = Arc::clone(&self.service.manager);
        let sid = self.owner_session_id.to_string();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                manager.set_plugged_memory(&sid, bytes, VM_RESOURCES_OP_TIMEOUT)
            })
            .await
            .map_err(|error| VmOperationError::join("tác vụ cắm RAM VM bị hủy", error))?
            .map_err(VmOperationError::from_vm)
        })
    }

    fn apply_guest(&self, change: MemoryChange) -> BoxFuture<'_, Result<(), VmOperationError>> {
        let service = self.service;
        let owner = self.owner_session_id.to_string();
        Box::pin(async move {
            let remove = change.action == MemoryAction::Remove;
            service
                .apply_resource_routed(&owner, None, Some(change), VM_RESOURCES_LOCK_WAIT)
                .await
                .map(|_| ())
                .map_err(|error| {
                    if remove {
                        VmOperationError::invalid(format!(
                            "guest chưa nhả được RAM tại {:#x} (+{} MiB): {}. Kernel cần MEMORY_HOTREMOVE để giảm RAM khi đang chạy",
                            change.base,
                            change.size >> 20,
                            error.message
                        ))
                    } else {
                        error
                    }
                })
        })
    }
}

async fn run_memory_plan_with(ops: &dyn MemoryOps, total_mib: u64) -> Result<(), VmOperationError> {
    let state = ops.query().await?;
    let steps = memory_plan(&state, total_mib).map_err(VmOperationError::from_vm)?;
    for step in steps {
        match step {
            MemoryPlanStep::SetPlugged(bytes) => {
                ops.set_plugged(bytes).await?;
            }
            MemoryPlanStep::Guest(change) => {
                ops.apply_guest(change).await?;
            }
        }
    }
    Ok(())
}

async fn set_memory_serialized(
    lock: &tokio::sync::Mutex<()>,
    ops: &dyn MemoryOps,
    total_mib: u64,
) -> Result<(), VmOperationError> {
    let _guard = lock.lock().await;
    run_memory_plan_with(ops, total_mib).await
}

/// Cầu nối dịch vụ nền của VmService cho phiên GUI (định tuyến rảnh/exec).
struct ServiceGuiOps {
    service: Arc<VmService>,
}

impl GuiSessionOps for ServiceGuiOps {
    fn service_running<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
    ) -> BoxFuture<'a, Result<bool, String>> {
        Box::pin(async move {
            self.service
                .service_running_waiting(session_id, name, GUI_SERVICE_LOCK_WAIT)
                .await
                .map_err(|error| error.message)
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
                .start_service(session_id, name, script)
                .await
                .map_err(|error| error.message)
        })
    }

    fn service_log<'a>(
        &'a self,
        session_id: &'a str,
        name: &'a str,
        max_bytes: u32,
    ) -> BoxFuture<'a, Result<Vec<u8>, String>> {
        Box::pin(async move {
            let reply = self
                .service
                .apply_service_waiting(
                    session_id,
                    ServiceRequest::Log {
                        name: name.to_string(),
                        max_bytes,
                    },
                    GUI_SERVICE_LOCK_WAIT,
                )
                .await
                .map_err(|error| error.message)?;
            match reply {
                ServiceReply::Log(bytes) => Ok(bytes),
                _ => Err("guest trả lời nhật ký dịch vụ không hợp lệ".to_string()),
            }
        })
    }

    fn install_script(&self, session_id: &str, width: u32, height: u32) -> Result<(), String> {
        let paths = self
            .service
            .manager
            .paths(session_id)
            .map_err(|error| error.to_string())?;
        windagent_vm::gui_session::install_gui_script(&paths.work_dir(), width, height)
            .map_err(|error| error.to_string())
    }
}

/// Cấu hình fast path đồng bộ VM qua env (bench đặt mặc định):
/// `WINDAGENT_VM_SYNC_FASTPATH` (1), `WINDAGENT_VM_SYNC_FULL_EVERY` (20),
/// `WINDAGENT_VM_SYNC_FULL_SECS` (600). Giá trị 0 cho hai mốc cuối = tắt
/// điều kiện đó.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyncConfig {
    pub fast_path: bool,
    pub full_every: u32,
    pub full_secs: u64,
}

impl SyncConfig {
    fn from_env() -> Self {
        let fast_path = std::env::var("WINDAGENT_VM_SYNC_FASTPATH")
            .map(|v| v != "0" && !v.eq_ignore_ascii_case("false"))
            .unwrap_or(true);
        let parse = |name: &str, default: u64| {
            std::env::var(name)
                .ok()
                .and_then(|v| v.trim().parse::<u64>().ok())
                .unwrap_or(default)
        };
        Self {
            fast_path,
            full_every: u32::try_from(parse("WINDAGENT_VM_SYNC_FULL_EVERY", 20))
                .unwrap_or(u32::MAX),
            full_secs: parse("WINDAGENT_VM_SYNC_FULL_SECS", 600),
        }
    }
}

/// Trạng thái đồng bộ của một phiên. `host_rev` là revision workspace lần
/// cuối host và guest đã khớp nhau (vừa đẩy xuống hoặc vừa nhập lên);
/// `u64::MAX` = chưa từng khớp nên lần exec đầu luôn đẩy.
#[derive(Debug, Clone, Copy)]
pub struct SyncState {
    pub host_rev: u64,
    pub execs: u32,
    pub last_full: Instant,
    /// Exec trước timeout/hủy/bị từ chối hoặc còn xung đột chưa giải
    /// quyết: lần đồng bộ kế tiếp bắt buộc toàn phần.
    pub force_full: bool,
}

impl SyncState {
    fn fresh() -> Self {
        Self {
            host_rev: u64::MAX,
            execs: 0,
            last_full: Instant::now(),
            force_full: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncDecision {
    Fast,
    Full,
}

/// Quyết định đồng bộ toàn phần hay đường nhanh cho một exec (thuần hàm):
/// toàn phần khi fast path tắt, exec trước lỗi nặng
/// (timeout/hủy/bị từ chối), còn xung đột manifest, đã đủ N exec kể từ
/// lần toàn phần gần nhất, hoặc quá lâu kể từ lần toàn phần gần nhất.
/// Đầu/cuối lượt luôn toàn phần ở tầng gọi (xem `sync_turn_start`/
/// `sync_turn_end`) nên quyết định này chỉ nằm giữa hai mốc đó.
fn decide_sync(
    state: &SyncState,
    now: Instant,
    cfg: &SyncConfig,
    prev_bad: bool,
    has_conflicts: bool,
) -> SyncDecision {
    if !cfg.fast_path || prev_bad || state.force_full || has_conflicts {
        return SyncDecision::Full;
    }
    if cfg.full_every > 0 && state.execs >= cfg.full_every {
        return SyncDecision::Full;
    }
    if cfg.full_secs > 0
        && now.duration_since(state.last_full) >= Duration::from_secs(cfg.full_secs)
    {
        return SyncDecision::Full;
    }
    SyncDecision::Fast
}

/// Đường nhanh không bao giờ bỏ bước đẩy host→guest khi workspace đã đổi
/// kể từ lần khớp gần nhất.
fn needs_push(state: &SyncState, host_revision: u64, decision: SyncDecision) -> bool {
    decision == SyncDecision::Full || state.host_rev != host_revision
}

impl VmService {
    #[must_use]
    pub fn new(root: VmRoot) -> Self {
        let initial_gui_template = if template_ready(&root) {
            GuiTemplateState::Ready
        } else {
            GuiTemplateState::Missing
        };
        let agent_vm = Arc::new(crate::vm::agent::AgentVmService::new(root.clone()));
        Self {
            manager: Arc::new(VmManager::new(root)),
            agent_vm,
            leases: Mutex::new(HashMap::new()),
            display: DisplayHub::new(),
            quota_tasks: Mutex::new(HashMap::new()),
            notices: Arc::new(Mutex::new(HashMap::new())),
            exec_locks: Arc::new(Mutex::new(HashMap::new())),
            resource_locks: Mutex::new(HashMap::new()),
            sync_logs: SyncLog::default(),
            exec_output_tx: broadcast::channel(1024).0,
            sync_tx: broadcast::channel(1024).0,
            attached_specs: StdMutex::new(HashMap::new()),
            intentional_stops: StdMutex::new(HashMap::new()),
            exec_registry: ExecRegistry::new(),
            autoscale_tasks: Mutex::new(HashMap::new()),
            agent_autoscale_tasks: Mutex::new(HashMap::new()),
            next_autoscale_id: AtomicU64::new(0),
            gui_template_state: Arc::new(StdMutex::new(initial_gui_template)),
            gui_template_ops: Arc::new(RealGuiTemplateOps),
            gui_sessions: StdMutex::new(HashMap::new()),
            guestd: GuestdHub::new(),
            guestd_sessions: StdMutex::new(HashMap::new()),
            terminals: StdMutex::new(HashMap::new()),
            sync_states: Mutex::new(HashMap::new()),
            scan_seq: AtomicU64::new(0),
            #[cfg(test)]
            probe_override: StdMutex::new(None),
        }
    }

    /// Output chunks captured from guestd execs: (vm/session id, exec id, text).
    #[must_use]
    pub fn subscribe_exec_output(&self) -> broadcast::Receiver<(String, String, String)> {
        self.exec_output_tx.subscribe()
    }

    /// Sync log entries recorded for any session.
    #[must_use]
    pub fn subscribe_sync(&self) -> broadcast::Receiver<(String, VmSyncEntry)> {
        self.sync_tx.subscribe()
    }

    /// Kiểm tra WHP và gói nvx đã ghim (`manager.probe()`). Ở bản kiểm thử /
    /// debug có thể giả lập không có WHP bằng biến môi trường
    /// `WINDAGENT_TEST_DISABLE_WHP=1` (không có tác dụng ở bản phát hành).
    #[must_use]
    pub fn probe(&self) -> windagent_vm::runtime::ProbeResult {
        #[cfg(any(test, debug_assertions))]
        if std::env::var("WINDAGENT_TEST_DISABLE_WHP")
            .map(|value| value == "1" || value.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
        {
            return windagent_vm::runtime::ProbeResult::Unavailable(
                "Hypervisor Platform (WHP) bị tắt bởi WINDAGENT_TEST_DISABLE_WHP (kiểm thử)."
                    .to_string(),
            );
        }
        #[cfg(test)]
        if let Some(override_fn) = self
            .probe_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return override_fn(self.manager.root());
        }
        self.manager.probe()
    }

    /// Tiêm kết quả probe WHP giả cho unit test (TC-G7-013).
    #[cfg(test)]
    pub fn set_probe_override(&self, probe: Option<ProbeOverride>) {
        *self
            .probe_override
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = probe;
    }

    /// Trạng thái/ kích hoạt build template GUI. `build = true` chạy tác vụ
    /// nền và trả ngay trạng thái đang build (không chặn handler); đang build
    /// hoặc đã sẵn sàng thì không khởi động thêm.
    pub async fn gui_template(self: &Arc<Self>, build: bool) -> GuiTemplateInfo {
        let root = self.manager.root().clone();
        {
            let mut state = self
                .gui_template_state
                .lock()
                .expect("gui_template_state poisoned");
            if matches!(*state, GuiTemplateState::Missing) && template_ready(&root) {
                *state = GuiTemplateState::Ready;
            }
        }
        if build {
            let mut state = self
                .gui_template_state
                .lock()
                .expect("gui_template_state poisoned");
            if matches!(
                *state,
                GuiTemplateState::Missing | GuiTemplateState::Failed { .. }
            ) {
                *state = GuiTemplateState::Building {
                    message: "đang chuẩn bị tải cua-driver…".to_string(),
                };
                drop(state);
                self.spawn_gui_template_build();
            }
        }
        self.gui_template_info(&root)
    }

    fn gui_template_info(&self, root: &VmRoot) -> GuiTemplateInfo {
        let state = self
            .gui_template_state
            .lock()
            .expect("gui_template_state poisoned")
            .clone();
        let (version, path, size_bytes, message) = match &state {
            GuiTemplateState::Missing => (None, None, None, None),
            GuiTemplateState::Building { message } | GuiTemplateState::Failed { message } => {
                (None, None, None, Some(message.clone()))
            }
            GuiTemplateState::Ready => {
                let manifest = read_manifest(root);
                let path = template_path(root);
                let size_bytes = manifest
                    .as_ref()
                    .map(|m| m.size_bytes)
                    .or_else(|| std::fs::metadata(&path).ok().map(|meta| meta.len()));
                let version = manifest
                    .map(|m| m.version)
                    .unwrap_or_else(|| TEMPLATE_VERSION.to_string());
                (
                    Some(version),
                    Some(path.display().to_string()),
                    size_bytes,
                    None,
                )
            }
        };
        GuiTemplateInfo {
            state,
            version,
            path,
            size_bytes,
            message,
        }
    }

    fn spawn_gui_template_build(self: &Arc<Self>) {
        let manager = Arc::clone(&self.manager);
        let ops = Arc::clone(&self.gui_template_ops);
        let state = Arc::clone(&self.gui_template_state);
        tokio::spawn(async move {
            let root = manager.root().clone();
            let result: Result<(), String> = async {
                let tarball = ops.download(&root).await?;
                {
                    let mut guard = state.lock().expect("gui_template_state poisoned");
                    *guard = GuiTemplateState::Building {
                        message: "đang build template GUI trong máy ảo tạm…".to_string(),
                    };
                }
                let manager_block = Arc::clone(&manager);
                let ops_block = Arc::clone(&ops);
                let state_block = Arc::clone(&state);
                tokio::task::spawn_blocking(move || {
                    let progress = |message: &str| {
                        let mut guard = state_block.lock().expect("gui_template_state poisoned");
                        if matches!(*guard, GuiTemplateState::Building { .. }) {
                            *guard = GuiTemplateState::Building {
                                message: message.to_string(),
                            };
                        }
                    };
                    ops_block
                        .build(&manager_block, &tarball, &progress)
                        .map(|_| ())
                })
                .await
                .map_err(|error| format!("tác vụ build template GUI bị hủy: {error}"))?
            }
            .await;
            let mut guard = state.lock().expect("gui_template_state poisoned");
            *guard = match result {
                Ok(()) => GuiTemplateState::Ready,
                Err(message) => GuiTemplateState::Failed { message },
            };
        });
    }

    /// Dựng từ cấu hình host: `settings.vm.data_root/runtime_root` thắng,
    /// đến biến môi trường `WINDAGENT_VM_DATA_ROOT`/`WINDAGENT_NVX_RUNTIME_ROOT`,
    /// cuối cùng mặc định `<profile>/vm-data`.
    #[must_use]
    pub fn from_settings(settings: &HostSettings, profile_root: &Path) -> Self {
        let vm = settings.vm.clone();
        let env_root = VmRoot::from_env();
        let data_root = vm
            .as_ref()
            .and_then(|s| s.data_root.clone())
            .map(PathBuf::from)
            .or_else(|| env_root.as_ref().map(|r| r.data_root.clone()))
            .unwrap_or_else(|| profile_root.join("vm-data"));
        let explicit_runtime = vm
            .as_ref()
            .and_then(|s| s.runtime_root.clone())
            .map(PathBuf::from)
            .or_else(|| env_root.as_ref().map(|r| r.runtime_root.clone()));
        // Không có runtime tường minh: để VmRoot tự tìm gói trong data_root
        // (kể cả thư mục con theo tag của bản phát hành đã ghim).
        let root = match explicit_runtime {
            Some(runtime_root) => VmRoot::with_runtime_root(data_root, runtime_root),
            None => VmRoot::new(data_root),
        };
        let agent_vm = Arc::new(crate::vm::agent::AgentVmService::from_settings(
            &root,
            settings.agent_vm.as_ref(),
        ));
        let mut service = Self::new(root);
        service.agent_vm = agent_vm;
        service
    }

    #[must_use]
    pub fn manager(&self) -> &Arc<VmManager> {
        &self.manager
    }

    /// Dịch vụ máy ảo dùng chung nhiều agent (G7, ADR-G7-004).
    #[must_use]
    pub fn agent_vm(&self) -> &Arc<crate::vm::agent::AgentVmService> {
        &self.agent_vm
    }

    #[must_use]
    pub fn display(&self) -> &DisplayHub {
        &self.display
    }

    /// Đóng màn hình của phiên dưới khóa thao tác màn hình (khi VM
    /// dừng/kill/đổi mạng): relay, viewer, guest và lease đều được dọn.
    pub async fn close_display(&self, session_id: &str) {
        let _guard = self.display.lock_ops(session_id).await;
        self.display.close_locked(session_id).await;
    }

    /// Template GUI có đang được build trong máy ảo tạm `guitpl-` không.
    #[must_use]
    pub fn gui_template_building(&self) -> bool {
        matches!(
            *self
                .gui_template_state
                .lock()
                .expect("gui_template_state poisoned"),
            GuiTemplateState::Building { .. }
        )
    }

    /// Danh sách khả năng/giới hạn của từng tính năng máy ảo cho phiên
    /// (`VmStatusResult.features`), luôn đủ 9 mục theo thứ tự enum.
    #[must_use]
    pub fn session_features(&self, session_id: &str, status: &VmStatus) -> Vec<VmFeature> {
        let record = self.manager.record(session_id).ok().flatten();
        let spec = record.map(|record| record.spec).unwrap_or_default();
        let gui_session = if status.state == VmState::Running {
            self.gui_session_state(session_id)
        } else {
            GuiSessionState::Off
        };
        let (guestd, guestd_limitation) = self.guestd_feature_state(session_id, &spec);
        let inputs = crate::vm::features::FeatureInputs {
            state: status.state,
            root: status.root,
            processors: spec.processors,
            memory_mib: spec.memory_mib,
            memory_capacity_mib: spec.memory_capacity_mib,
            gui: spec.gui,
            gui_template_ready: windagent_vm::gui_template::template_ready(self.manager.root()),
            gui_session,
            display_connected: self.display.status(session_id).guest_connected,
            guestd,
            guestd_limitation,
            network: status.preset,
        };
        crate::vm::features::vm_features(&inputs)
    }

    /// Trạng thái phiên GUI hiện tại của phiên (`Off` nếu chưa khởi động).
    #[must_use]
    pub fn gui_session_state(&self, session_id: &str) -> GuiSessionState {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
            .unwrap_or(GuiSessionState::Off)
    }

    /// Xóa trạng thái phiên GUI của phiên (dùng khi VM dừng/xóa/boot lại).
    pub fn reset_gui_session(&self, session_id: &str) {
        self.gui_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    fn guestd_state(&self, session_id: &str) -> GuestdSessionState {
        self.guestd_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .cloned()
            .unwrap_or_default()
    }

    fn update_guestd_state(&self, session_id: &str, update: impl FnOnce(&mut GuestdSessionState)) {
        let mut sessions = self
            .guestd_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        update(sessions.entry(session_id.to_string()).or_default());
    }

    fn reset_guestd_state(&self, session_id: &str) {
        self.guestd_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Daemon guestd của phiên đang nối với host.
    pub fn guestd_connected(&self, session_id: &str) -> bool {
        self.guestd.status(session_id).connected
    }

    /// Trạng thái đầu vào tính năng guestd: `(connected, lý do)`; `None` khi
    /// chưa bật được (thiếu binary). Preset chặn mạng do `vm_features` báo.
    fn guestd_feature_state(
        &self,
        session_id: &str,
        spec: &VmSpec,
    ) -> (Option<bool>, Option<String>) {
        if spec.network != VmNetworkPreset::Default {
            return (None, None);
        }
        if !spec.root_workload {
            return (None, Some(GUESTD_NEEDS_ROOT.to_string()));
        }
        if self.guestd_connected(session_id) {
            return (Some(true), None);
        }
        match guestd_binary_path(self.manager.root()) {
            Err(reason) => (None, Some(reason)),
            Ok(_) => (Some(false), self.guestd_state(session_id).reason),
        }
    }

    /// Cấp listener guestd cho phiên: chỉ dùng lại token đã lưu khi VM ĐÃ đang
    /// chạy trước lần gắn này (`reuse_saved_token = true`, cần daemon cũ nối
    /// lại được sau host restart); VM vừa boot mới luôn nhận token mới. Token
    /// luôn được lưu vào `<session_dir>/guestd.token` (ghi nguyên tử, không log).
    async fn bind_guestd_session(
        &self,
        session_id: &str,
        preferred_port: Option<u16>,
        reuse_saved_token: bool,
    ) -> std::io::Result<GuestdBinding> {
        if let Some(existing) = self.guestd.binding(session_id) {
            return Ok(existing);
        }
        if reuse_saved_token
            && let Some(port) = preferred_port
            && let Some(token) = read_guestd_token(&self.manager, session_id)
        {
            match self.guestd.bind_session_with(session_id, port, token).await {
                Ok(binding) => {
                    self.update_guestd_state(session_id, |state| state.reused_token = true);
                    if let Err(error) =
                        write_guestd_token(&self.manager, session_id, &binding.token)
                    {
                        eprintln!(
                            "windagent-runtime-host: lưu token guestd cho {session_id} lỗi: {error}"
                        );
                    }
                    return Ok(binding);
                }
                Err(error) if error.kind() == std::io::ErrorKind::InvalidInput => {
                    eprintln!(
                        "windagent-runtime-host: token guestd đã lưu của phiên {session_id} không hợp lệ; cấp token mới"
                    );
                }
                Err(error) => return Err(error),
            }
        }
        let binding = self
            .guestd
            .bind_session_at(session_id, preferred_port)
            .await?;
        self.update_guestd_state(session_id, |state| state.reused_token = false);
        if let Err(error) = write_guestd_token(&self.manager, session_id, &binding.token) {
            eprintln!("windagent-runtime-host: lưu token guestd cho {session_id} lỗi: {error}");
        }
        Ok(binding)
    }

    /// Chờ daemon cũ tự nối lại (token đã lưu) trong `timeout`. Trả `false`
    /// ngay nếu listener không dùng token tái sử dụng; hết hạn thì để caller
    /// quay về đường dừng/chạy lại dịch vụ.
    async fn wait_guestd_reused_token(&self, session_id: &str, timeout: Duration) -> bool {
        if !self.guestd_state(session_id).reused_token {
            return false;
        }
        match self.guestd.wait_connected(session_id, timeout).await {
            Ok(()) => {
                self.update_guestd_state(session_id, |state| {
                    state.reason = None;
                    state.failed_for_run = false;
                });
                true
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: daemon guestd của {session_id} chưa tự nối lại trong {} giây: {error}; khởi động lại dịch vụ",
                    timeout.as_secs()
                );
                self.update_guestd_state(session_id, |state| state.reused_token = false);
                false
            }
        }
    }

    /// Cấp listener guestd khi gắn phiên: phiên mới lấy cổng động; phiên đã
    /// có bản ghi dùng đúng cổng đã lưu (VM đang chạy sau khi host khởi động
    /// lại phải trùng cổng mà chính sách mạng đã mở). Lỗi → fallback, không
    /// làm hỏng `attach_session`.
    async fn attach_guestd_binding(
        &self,
        session_id: &str,
        spec: &mut VmSpec,
        saved: Option<&windagent_vm::VmSessionRecord>,
        was_running: bool,
    ) {
        if spec.network != VmNetworkPreset::Default {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some("Preset mạng này chặn kênh daemon guest".to_string());
            });
            return;
        }
        if !spec.root_workload {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(GUESTD_NEEDS_ROOT.to_string());
            });
            return;
        }
        if let Err(reason) = guestd_binary_path(self.manager.root()) {
            self.update_guestd_state(session_id, |state| state.reason = Some(reason));
            return;
        }
        let preferred = saved.and_then(|record| record.spec.guestd_port);
        // Bản ghi cũ chưa có cổng guestd: để ensure_running quyết định theo
        // trạng thái chạy (VM đang chạy không mở được cổng mới ngoài firewall).
        if saved.is_some() && preferred.is_none() {
            return;
        }
        match self
            .bind_guestd_session(session_id, preferred, was_running)
            .await
        {
            Ok(binding) => {
                spec.guestd_port = Some(binding.port);
                if let Some(record) = saved
                    && record.spec.guestd_port != Some(binding.port)
                    && let Err(error) = self.manager.set_guestd_port(session_id, binding.port)
                {
                    eprintln!("windagent-runtime-host: lưu cổng guestd VM lỗi: {error}");
                }
                self.update_guestd_state(session_id, |state| state.reason = None);
            }
            Err(error) => {
                let message = format!("Không cấp được cổng daemon guest: {error}");
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| state.reason = Some(message));
            }
        }
    }

    /// Cấp listener guestd + đưa cổng vào đặc tả trước khi boot VM (hoặc gắn
    /// lại VM đang chạy). Trả `true` nếu phiên có listener guestd để dùng.
    async fn prepare_guestd_binding(
        &self,
        session_id: &str,
        spec: &mut VmSpec,
        was_running: bool,
    ) -> bool {
        if !was_running {
            self.update_guestd_state(session_id, |state| {
                state.failed_for_run = false;
                state.reused_token = false;
            });
        }
        if spec.network != VmNetworkPreset::Default {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some("Preset mạng này chặn kênh daemon guest".to_string());
            });
            return false;
        }
        if !spec.root_workload {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(GUESTD_NEEDS_ROOT.to_string());
                state.failed_for_run = true;
            });
            return false;
        }
        if self.guestd_state(session_id).failed_for_run && !self.guestd_connected(session_id) {
            return false;
        }
        if let Err(reason) = guestd_binary_path(self.manager.root()) {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(reason);
                state.failed_for_run = true;
            });
            return false;
        }
        let preferred = if was_running {
            match spec.guestd_port {
                Some(port) => Some(port),
                None => {
                    let message = "Máy ảo đang chạy chưa có cổng daemon guest; hãy khởi động lại máy ảo để bật".to_string();
                    self.update_guestd_state(session_id, |state| {
                        state.reason = Some(message);
                        state.failed_for_run = true;
                    });
                    return false;
                }
            }
        } else {
            spec.guestd_port
        };
        match self
            .bind_guestd_session(session_id, preferred, was_running)
            .await
        {
            Ok(binding) => {
                if spec.guestd_port != Some(binding.port) {
                    spec.guestd_port = Some(binding.port);
                    if let Err(error) = self.manager.set_guestd_port(session_id, binding.port) {
                        eprintln!("windagent-runtime-host: lưu cổng guestd VM lỗi: {error}");
                    }
                }
                self.update_guestd_state(session_id, |state| state.reason = None);
                true
            }
            Err(error) => {
                let message = format!("Không cấp được cổng daemon guest: {error}");
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(message);
                    state.failed_for_run = true;
                });
                false
            }
        }
    }

    /// Bật theo dõi thay đổi `/tmp/work` trong guest dưới giao thức guestd.
    /// Trả `true` nếu vừa bật watch mới (cần đồng bộ nền một lần).
    async fn start_guestd_watch(&self, session_id: &str) -> Result<bool, String> {
        let boot_id = self.guestd.status(session_id).boot_id;
        let state = self.guestd_state(session_id);
        if state.watch_id.is_some() && state.boot_id.is_some() && state.boot_id == boot_id {
            return Ok(false);
        }
        if let Some(old) = state.watch_id {
            let _ = self.guestd.watch_stop(session_id, &old).await;
        }
        let excludes: Vec<String> = GUESTD_WATCH_EXCLUDES
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        let watch_id = self
            .guestd
            .watch_start(session_id, "/tmp/work", &excludes)
            .await
            .map_err(|error| error.to_string())?;
        self.update_guestd_state(session_id, |state| {
            state.watch_id = Some(watch_id);
            state.boot_id = boot_id;
        });
        Ok(true)
    }

    async fn restart_guestd_watch(&self, session_id: &str) {
        let old = self.guestd_state(session_id).watch_id;
        self.update_guestd_state(session_id, |state| {
            state.watch_id = None;
            state.boot_id = None;
        });
        if let Some(old) = old {
            let _ = self.guestd.watch_stop(session_id, &old).await;
        }
        if let Err(error) = self.start_guestd_watch(session_id).await {
            eprintln!(
                "windagent-runtime-host: bật lại theo dõi thay đổi guestd cho {session_id} lỗi: {error}"
            );
        }
    }

    /// Chạy một script shell ngắn trong guest qua `hub.spawn` (không dùng exec
    /// nvx để không đụng slot exec đang được agent chiếm), chờ exit 0.
    async fn run_guestd_script(
        &self,
        session_id: &str,
        command: &str,
        timeout: Duration,
    ) -> Result<(), String> {
        let request_id = new_guestd_request_id();
        let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
        let request = SpawnRequest {
            request_id,
            command: command.to_string(),
            cwd: "/".to_string(),
            env: guestd_spawn_env(false),
            stdin: false,
            pty: None,
            timeout_ms: Some(timeout_ms),
            tag: Some("sync".to_string()),
        };
        let mut handle = self
            .guestd
            .spawn(session_id, request)
            .await
            .map_err(guestd_spawn_error)?;
        let mut stderr = Vec::new();
        loop {
            match handle.next_event().await {
                Some(ExecEvent::Output {
                    stream: Stream::Stderr,
                    data,
                    ..
                }) => {
                    let room = 16 * 1024usize.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&data[..data.len().min(room)]);
                }
                Some(ExecEvent::Output { .. }) => {}
                Some(ExecEvent::Exit(exit)) if exit.code == Some(0) => return Ok(()),
                Some(ExecEvent::Exit(exit)) => {
                    return Err(format!(
                        "lệnh đồng bộ trong máy ảo lỗi (mã {:?}): {}",
                        exit.code,
                        String::from_utf8_lossy(&stderr)
                    ));
                }
                Some(ExecEvent::Lost { reason }) => {
                    return Err(format!(
                        "mất kết nối daemon guest khi chạy lệnh đồng bộ: {reason}"
                    ));
                }
                None => {
                    return Err("mất kết nối daemon guest khi chạy lệnh đồng bộ".to_string());
                }
            }
        }
    }

    /// Đồng bộ toàn cây guest → `work\` qua hub.spawn (đường overflow/lỗi
    /// watch/baseline) và đếm thay đổi đúng như đường cũ.
    async fn full_sync_guest_to_work_guestd(
        &self,
        session_id: &str,
    ) -> Result<SyncOutcome, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before = tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, None))
            .await
            .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
            .map_err(|error| error.to_string())?;
        self.run_guestd_script(
            session_id,
            &sync_guest_to_work_script(),
            Duration::from_secs(600),
        )
        .await?;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before_after = before.clone();
        let after =
            tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, Some(&before_after)))
                .await
                .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
                .map_err(|error| error.to_string())?;
        let mut files_changed = 0u64;
        let mut files_deleted = 0u64;
        for change in windagent_vm::manifest::diff_trees(&before, &after) {
            match change.kind {
                WorkChangeKind::Deleted => files_deleted += 1,
                WorkChangeKind::Added | WorkChangeKind::Modified => files_changed += 1,
            }
        }
        Ok(SyncOutcome {
            files_changed,
            files_deleted,
            conflicts: Vec::new(),
        })
    }

    /// Chạy `SyncCopy` theo lô ≤ `MAX_DIRTY_PATHS`; lỗi từng mục làm lỗi cả lần.
    async fn guestd_sync_copy_batched(
        &self,
        session_id: &str,
        src_root: &str,
        dst_root: &str,
        paths: &[String],
        delete: &[String],
    ) -> Result<SyncCopyResult, String> {
        if paths.is_empty() && delete.is_empty() {
            return Ok(SyncCopyResult::default());
        }
        let path_batches: Vec<Vec<String>> = if paths.is_empty() {
            Vec::new()
        } else {
            paths
                .chunks(MAX_DIRTY_PATHS.max(1))
                .map(|chunk| chunk.to_vec())
                .collect()
        };
        let delete_batches: Vec<Vec<String>> = if delete.is_empty() {
            Vec::new()
        } else {
            delete
                .chunks(MAX_DIRTY_PATHS.max(1))
                .map(|chunk| chunk.to_vec())
                .collect()
        };
        let batch_count = path_batches.len().max(delete_batches.len()).max(1);
        let mut total = SyncCopyResult::default();
        for index in 0..batch_count {
            let request = SyncCopyRequest {
                src_root: src_root.to_string(),
                dst_root: dst_root.to_string(),
                paths: path_batches.get(index).cloned().unwrap_or_default(),
                delete: delete_batches.get(index).cloned().unwrap_or_default(),
            };
            let result = self
                .guestd
                .sync_copy(session_id, request)
                .await
                .map_err(|error| format!("SyncCopy qua daemon guest lỗi: {error}"))?;
            total.copied = total.copied.saturating_add(result.copied);
            total.deleted = total.deleted.saturating_add(result.deleted);
            if !result.errors.is_empty() {
                let detail = result
                    .errors
                    .iter()
                    .take(5)
                    .map(|(path, error)| format!("{path}: {error}"))
                    .collect::<Vec<_>>()
                    .join("; ");
                return Err(format!(
                    "SyncCopy qua daemon guest có {} mục lỗi: {detail}",
                    result.errors.len()
                ));
            }
            total.errors.extend(result.errors);
        }
        Ok(total)
    }

    /// Đẩy các đường dẫn guest báo đổi từ `/tmp/work` về `/work` và đếm thay
    /// đổi ở `work\` (cùng cách đếm `work_tree_sig` trước/sau).
    async fn apply_guestd_paths_to_work(
        &self,
        session_id: &str,
        paths: &[String],
    ) -> Result<SyncOutcome, String> {
        if paths.is_empty() {
            return Ok(SyncOutcome::default());
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before = tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, None))
            .await
            .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
            .map_err(|error| error.to_string())?;
        self.guestd_sync_copy_batched(session_id, "/tmp/work", "/work", paths, &[])
            .await?;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let before_after = before.clone();
        let after =
            tokio::task::spawn_blocking(move || manager.work_tree_sig(&sid, Some(&before_after)))
                .await
                .map_err(|error| format!("tác vụ đồng bộ từ VM bị hủy: {error}"))?
                .map_err(|error| error.to_string())?;
        let mut files_changed = 0u64;
        let mut files_deleted = 0u64;
        for change in windagent_vm::manifest::diff_trees(&before, &after) {
            match change.kind {
                WorkChangeKind::Deleted => files_deleted += 1,
                WorkChangeKind::Added | WorkChangeKind::Modified => files_changed += 1,
            }
        }
        Ok(SyncOutcome {
            files_changed,
            files_deleted,
            conflicts: Vec::new(),
        })
    }

    /// Kéo thay đổi guest về `work\` theo đường tăng dần (DrainChanges +
    /// SyncCopy); overflow/lỗi watch/thiếu watch → rsync toàn cây qua
    /// hub.spawn rồi bật lại watch.
    async fn pull_guest_changes_guestd(&self, session_id: &str) -> Result<SyncOutcome, String> {
        let status = self.guestd.status(session_id);
        if !status.connected {
            return Err("daemon guest chưa kết nối về host".to_string());
        }
        let state = self.guestd_state(session_id);
        let watch_valid =
            state.watch_id.is_some() && state.boot_id.is_some() && state.boot_id == status.boot_id;
        if !watch_valid {
            if let Err(error) = self.start_guestd_watch(session_id).await {
                eprintln!(
                    "windagent-runtime-host: bật theo dõi thay đổi guestd cho {session_id} lỗi: {error}"
                );
                return self.full_sync_guest_to_work_guestd(session_id).await;
            }
            // Nền ban đầu: đồng bộ đầy đủ một lần sau WatchStart.
            return self.full_sync_guest_to_work_guestd(session_id).await;
        }
        let watch_id = state.watch_id.unwrap_or_default();
        // Watch mới được bật TRƯỚC khi rsync toàn cây: thay đổi phát sinh trong
        // lúc rsync nằm trong watch mới, không mất cùng watch cũ.
        match self.guestd.drain_changes(session_id, &watch_id).await {
            Ok((paths, false)) => match self.apply_guestd_paths_to_work(session_id, &paths).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    // Tập dirty đã bị drain: copy lỗi thì phải đồng bộ toàn cây,
                    // nếu không các đường dẫn này không bao giờ về work.
                    eprintln!(
                        "windagent-runtime-host: SyncCopy guestd cho {session_id} lỗi: {error}; đồng bộ toàn cây"
                    );
                    self.restart_guestd_watch(session_id).await;
                    self.full_sync_guest_to_work_guestd(session_id).await
                }
            },
            Ok((_, true)) => {
                self.restart_guestd_watch(session_id).await;
                self.full_sync_guest_to_work_guestd(session_id).await
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: DrainChanges guestd cho {session_id} lỗi: {error}; đồng bộ toàn cây"
                );
                self.restart_guestd_watch(session_id).await;
                self.full_sync_guest_to_work_guestd(session_id).await
            }
        }
    }

    /// Đồng bộ đầu lượt qua guestd: kéo guest→work trước (bất biến không đẩy
    /// đè đường dẫn guest đã đổi), hợp nhất ba chiều rồi đẩy tăng dần các
    /// đường dẫn vừa đổi sang `/tmp/work`.
    async fn sync_host_to_vm_guestd_inner(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Result<SyncOutcome, String> {
        let _ = self.pull_guest_changes_guestd(session_id).await?;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let report =
            tokio::task::spawn_blocking(move || manager.merge_host_into_work(&sid, &ws_root))
                .await
                .map_err(|error| format!("tác vụ đồng bộ vào VM bị hủy: {error}"))?
                .map_err(|error| error.to_string())?;
        let outcome = SyncOutcome {
            files_changed: report.copied_to_work.len() as u64,
            files_deleted: report.deleted_from_work.len() as u64,
            conflicts: report.conflicts.clone(),
        };
        let mut pushed = Ok(SyncCopyResult::default());
        if !report.copied_to_work.is_empty() {
            pushed = self
                .guestd_sync_copy_batched(
                    session_id,
                    "/work",
                    "/tmp/work",
                    &report.copied_to_work,
                    &[],
                )
                .await;
        }
        if pushed.is_ok() && !report.deleted_from_work.is_empty() {
            pushed = self
                .guestd_sync_copy_batched(
                    session_id,
                    "/work",
                    "/tmp/work",
                    &report.deleted_from_work,
                    &[],
                )
                .await;
        }
        if let Err(error) = pushed {
            // Manifest đã ghi base mới: đẩy tăng dần lỗi thì phải đẩy toàn cây
            // (rsync không xóa), nếu không guest giữ bản cũ mãi.
            eprintln!(
                "windagent-runtime-host: đẩy tăng dần vào guest cho {session_id} lỗi: {error}; đẩy toàn cây"
            );
            self.run_guestd_script(
                session_id,
                &sync_work_to_guest_script(),
                Duration::from_secs(600),
            )
            .await?;
            if !report.deleted_from_work.is_empty() {
                self.guestd_sync_copy_batched(
                    session_id,
                    "/work",
                    "/tmp/work",
                    &report.deleted_from_work,
                    &[],
                )
                .await?;
            }
        }
        Ok(outcome)
    }

    async fn sync_host_to_vm_guestd(
        &self,
        session_id: &str,
        workspace_root: &Path,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let result = self
            .sync_host_to_vm_guestd_inner(session_id, workspace_root)
            .await;
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    async fn sync_vm_to_work_guestd(
        &self,
        session_id: &str,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let result = self.pull_guest_changes_guestd(session_id).await;
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    /// Chép binary guestd vào share, bật dịch vụ nvx `guestd` nếu chưa chạy,
    /// chờ daemon nối về (có hạn) rồi bật watch + đồng bộ nền. Gọi khi đang
    /// giữ khóa VM.
    async fn ensure_guestd_service(&self, session_id: &str, spec: &VmSpec) {
        if !spec.root_workload {
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(GUESTD_NEEDS_ROOT.to_string());
                state.failed_for_run = true;
            });
            return;
        }
        if self.adopt_connected_guestd(session_id).await {
            return;
        }
        if self.guestd_state(session_id).failed_for_run {
            return;
        }
        // Gắn lại VM đang chạy sau khi host khởi động lại: daemon cũ mang
        // token đã lưu nên có thể chỉ đang chờ nối lại. Chờ trước khi dừng/
        // chạy lại dịch vụ để không giết các lệnh đang chạy trong guest.
        if self
            .wait_guestd_reused_token(session_id, GUESTD_REATTACH_TIMEOUT)
            .await
        {
            self.start_guestd_watch_and_baseline(session_id).await;
            return;
        }
        let source = match guestd_binary_path(self.manager.root()) {
            Ok(path) => path,
            Err(reason) => {
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(reason);
                    state.failed_for_run = true;
                });
                return;
            }
        };
        let binding = match self
            .bind_guestd_session(session_id, spec.guestd_port, false)
            .await
        {
            Ok(binding) => binding,
            Err(error) => {
                let message = format!("Không cấp được cổng daemon guest: {error}");
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(message);
                    state.failed_for_run = true;
                });
                return;
            }
        };
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let install = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let paths = manager.paths(&sid).map_err(|error| error.to_string())?;
            install_guestd_binary(&paths.work_dir(), &source)
        })
        .await;
        let install = match install {
            Ok(inner) => inner,
            Err(error) => Err(format!("tác vụ chép binary guestd bị hủy: {error}")),
        };
        if let Err(error) = install {
            let message =
                format!("Không chép được binary windagent-guestd vào thư mục chia sẻ: {error}");
            eprintln!("windagent-runtime-host: {message}");
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(message);
                state.failed_for_run = true;
            });
            return;
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let running = tokio::task::spawn_blocking(move || -> Result<bool, String> {
            let reply = manager
                .apply_service_request(&sid, &ServiceRequest::List, VM_RESOURCES_OP_TIMEOUT)
                .map_err(|error| error.to_string())?;
            match reply {
                ServiceReply::States(states) => Ok(states
                    .iter()
                    .any(|state| state.name == GUESTD_SERVICE_NAME && state.running)),
                _ => Err("guest trả lời danh sách dịch vụ không hợp lệ".to_string()),
            }
        })
        .await;
        let was_running = match running {
            Ok(Ok(running)) => running,
            Ok(Err(error)) => {
                eprintln!(
                    "windagent-runtime-host: kiểm tra dịch vụ guestd cho {session_id} lỗi: {error}"
                );
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(format!("Không kiểm tra được dịch vụ guestd: {error}"));
                    state.failed_for_run = true;
                });
                return;
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ kiểm tra dịch vụ guestd cho {session_id} bị hủy: {error}"
                );
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some("tác vụ kiểm tra dịch vụ guestd bị hủy".to_string());
                    state.failed_for_run = true;
                });
                return;
            }
        };
        // Daemon có thể nối lại ngay sau hạn chờ (trong lúc kiểm tra dịch vụ):
        // dùng luôn kết nối đó thay vì dừng rồi chạy lại dịch vụ.
        if self.adopt_connected_guestd(session_id).await {
            return;
        }
        if was_running {
            // Daemon đang chạy có thể mang token cũ của host trước (gắn lại
            // VM sau khi host khởi động lại): dừng để khởi động lại với token
            // hiện tại của listener vừa bind.
            let manager = Arc::clone(&self.manager);
            let sid = session_id.to_string();
            let stopped = tokio::task::spawn_blocking(move || {
                manager.stop_service(&sid, GUESTD_SERVICE_NAME)
            })
            .await;
            if let Ok(Err(error)) = stopped {
                eprintln!(
                    "windagent-runtime-host: dừng dịch vụ guestd cũ cho {session_id} lỗi (bỏ qua): {error}"
                );
            }
        }
        let script = guestd_service_command(binding.port, &binding.token, session_id);
        let safe_script = redact_guestd_secret(&script, &binding.token);
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let started = tokio::task::spawn_blocking(move || {
            manager.start_service(&sid, GUESTD_SERVICE_NAME, &script)
        })
        .await;
        let failure = match started {
            Ok(Ok(())) => None,
            Ok(Err(error)) => Some(error.to_string()),
            Err(error) => Some(format!("tác vụ dịch vụ VM bị hủy: {error}")),
        };
        if let Some(error) = failure {
            eprintln!(
                "windagent-runtime-host: khởi động dịch vụ guestd cho {session_id} lỗi: {error} (lệnh đã che token: {safe_script})"
            );
            self.update_guestd_state(session_id, |state| {
                state.reason = Some(format!("Không khởi động được dịch vụ guestd: {error}"));
                state.failed_for_run = true;
            });
            return;
        }
        match self
            .guestd
            .wait_connected(session_id, GUESTD_CONNECT_TIMEOUT)
            .await
        {
            Ok(()) => {
                self.update_guestd_state(session_id, |state| {
                    state.reason = None;
                    state.failed_for_run = false;
                });
            }
            Err(error) => {
                let message = format!(
                    "Daemon guest chưa nối về host trong {} giây: {error}",
                    GUESTD_CONNECT_TIMEOUT.as_secs()
                );
                eprintln!("windagent-runtime-host: {message}");
                self.update_guestd_state(session_id, |state| {
                    state.reason = Some(message);
                    state.failed_for_run = true;
                });
                return;
            }
        }
        self.start_guestd_watch_and_baseline(session_id).await;
    }

    /// Nếu daemon guestd đã kết nối thì dùng ngay: xóa lý do lỗi cũ và bật
    /// watch + baseline. Trả `false` khi chưa kết nối.
    async fn adopt_connected_guestd(&self, session_id: &str) -> bool {
        if !self.guestd_connected(session_id) {
            return false;
        }
        self.update_guestd_state(session_id, |state| {
            state.reason = None;
            state.failed_for_run = false;
        });
        self.start_guestd_watch_and_baseline(session_id).await;
        true
    }

    /// Bật watch nếu chưa có cho lần kết nối/boot này; nếu vừa bật watch mới
    /// thì đồng bộ đầy đủ một lần cả hai chiều bằng rsync qua hub.spawn.
    async fn start_guestd_watch_and_baseline(&self, session_id: &str) {
        let started_watch = match self.start_guestd_watch(session_id).await {
            Ok(started) => started,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: bật theo dõi thay đổi guestd cho {session_id} lỗi: {error}"
                );
                return;
            }
        };
        if !started_watch {
            return;
        }
        // Chỉ đẩy work→guest khi đã kéo được guest→work: đẩy khi kéo lỗi sẽ
        // ghi đè bản guest chưa kịp về host.
        let synced = match self.full_sync_guest_to_work_guestd(session_id).await {
            Ok(_) => self
                .run_guestd_script(
                    session_id,
                    &sync_work_to_guest_script(),
                    Duration::from_secs(600),
                )
                .await
                .map(|_| ()),
            Err(error) => Err(error),
        };
        if let Err(error) = synced {
            eprintln!("windagent-runtime-host: đồng bộ nền guestd cho {session_id} lỗi: {error}");
            self.update_guestd_state(session_id, |state| {
                state.watch_id = None;
                state.boot_id = None;
            });
        }
    }

    /// Chờ ngắn phiên GUI đang `Starting` chuyển sang `Ready` (hoặc kết thúc
    /// ở trạng thái khác) — dùng cho `vm/display_open` khi dùng chung X `:1`.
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

    /// Bắt đầu phiên GUI trong nền cho phiên `gui` (idempotent; không chặn
    /// lệnh đầu của agent). Chỉ chạy khi đặc tả hiệu lực có `gui`, root và
    /// template GUI sẵn sàng; lỗi ghi `Failed` + log.
    pub async fn ensure_gui_session(self: &Arc<Self>, session_id: &str) {
        let Ok(Some(record)) = self.manager.record(session_id) else {
            return;
        };
        let template_ready = windagent_vm::gui_template::template_ready(self.manager.root());
        if windagent_vm::gui_session::gui_supported(&record.spec, template_ready).is_err() {
            return;
        }
        {
            let mut states = self
                .gui_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if states.contains_key(session_id) {
                return;
            }
            states.insert(session_id.to_string(), GuiSessionState::Starting);
        }
        let service = Arc::clone(self);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            let ops = ServiceGuiOps {
                service: Arc::clone(&service),
            };
            let state = crate::vm::gui::run_gui_session(
                &ops,
                &sid,
                windagent_vm::gui_session::GUI_SESSION_WIDTH,
                windagent_vm::gui_session::GUI_SESSION_HEIGHT,
                GuiPoll::default(),
            )
            .await;
            if let GuiSessionState::Failed { message } = &state {
                eprintln!("windagent-runtime-host: phiên GUI của {sid} lỗi: {message}");
            }
            service
                .gui_sessions
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(sid, state);
        });
    }

    /// Quét máy ảo mồ côi một lần khi host khởi động: chỉ liệt kê (dry-run),
    /// không xóa gì tự động; ghi log tóm tắt.
    pub async fn sweep_orphans_dry_run(
        self: &Arc<Self>,
        live_session_ids: &std::collections::HashSet<String>,
    ) {
        let manager = Arc::clone(&self.manager);
        let live = live_session_ids.clone();
        let result =
            tokio::task::spawn_blocking(move || manager.find_orphans(&live, &[], false)).await;
        match result {
            Ok(Ok(orphans)) if orphans.is_empty() => {
                eprintln!(
                    "windagent-runtime-host: quét máy ảo mồ côi khi khởi động (dry-run): không có mục nào"
                );
            }
            Ok(Ok(orphans)) => {
                let bytes: u64 = orphans.iter().filter_map(|orphan| orphan.bytes).sum();
                let summary = orphans
                    .iter()
                    .map(|orphan| {
                        let label = orphan
                            .session_id
                            .clone()
                            .unwrap_or_else(|| match orphan.pid {
                                Some(pid) => format!("pid {pid}"),
                                None => "mục".to_string(),
                            });
                        format!("{:?} {} ({})", orphan.kind, label, orphan.reason)
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                eprintln!(
                    "windagent-runtime-host: quét máy ảo mồ côi khi khởi động (dry-run): {} mục, ~{} MiB — {}",
                    orphans.len(),
                    bytes >> 20,
                    summary
                );
            }
            Ok(Err(error)) => {
                eprintln!("windagent-runtime-host: quét máy ảo mồ côi khi khởi động lỗi: {error}");
            }
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ quét máy ảo mồ côi khi khởi động bị hủy: {error}"
                );
            }
        }
    }

    /// Danh sách tiến trình trong guest cho `vm/processes`. Guest chỉ chạy
    /// một execution một lúc và mở phiên điều khiển thứ hai có thể kết thúc
    /// lệnh đang chạy (nvx `4.4.3 Session Semantics`), nên chỉ probe khi lấy
    /// được ngay khóa VM (không có exec hay đồng bộ nào đang chạy) và giữ khóa
    /// suốt lần probe. Khóa đang bận → `Ok(None)`.
    pub async fn probe_processes(
        &self,
        session_id: &str,
    ) -> Result<Option<Vec<windagent_vm::ProcessInfo>>, windagent_vm::VmError> {
        let lock = self.vm_lock(session_id).await;
        let Ok(_guard) = lock.try_lock() else {
            return Ok(None);
        };
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        tokio::task::spawn_blocking(move || manager.probe_processes(&sid))
            .await
            .map_err(|e| windagent_vm::VmError::Nvx {
                kind: None,
                message: format!("tác vụ probe tiến trình bị hủy: {e}"),
            })?
            .map(Some)
    }

    /// Đặc tả hiệu lực cho một phiên: ghi đè của phiên thắng cấu hình host.
    #[must_use]
    pub fn effective_spec(host: Option<&VmSettings>, session: Option<&VmSettings>) -> VmSpec {
        let s = session.or(host).cloned().unwrap_or_default();
        let memory_mib = align_memory_up_mib(s.ram_mib.get().max(512));
        let memory_capacity_mib =
            align_memory_up_mib(s.ram_max_mib.map(|v| v.get()).unwrap_or_else(|| {
                default_memory_capacity_mib(memory_mib, host_total_memory_mib())
            }))
            .max(memory_mib);
        VmSpec {
            processors: u32::try_from(s.processors.get()).unwrap_or(2).clamp(1, 64),
            memory_mib,
            scratch_gib: s.scratch_gib.get().max(1),
            root_workload: s.root_workload,
            network: map_preset(s.network),
            gateway_port: None,
            proxy_port: None,
            work_quota_mib: s.work_quota_mib.map(|v| v.get()),
            scratch_template: s.scratch_template.clone().map(PathBuf::from),
            online_processors: None,
            autoscale_cpu: true,
            autoscale_memory: true,
            memory_capacity_mib: Some(memory_capacity_mib),
            screen_port: None,
            guestd_port: None,
            gui: s.gui,
        }
    }

    /// Gắn backend máy ảo vào một phiên vừa tạo (đợt V2 + cổng gateway V4).
    /// Kiểm tra WHP/gói tại đây để `session/new` lỗi sớm và rõ ràng; việc
    /// boot VM diễn ra lười ở lần exec đầu tiên.
    pub async fn attach_session(
        self: &Arc<Self>,
        state: &Arc<Machines>,
        actor: &Arc<SessionActor>,
        session_vm: Option<&VmSettings>,
        model_ref: &ModelRef,
    ) -> Result<(), ErrorCode> {
        match self.manager.probe() {
            windagent_vm::runtime::ProbeResult::Available => {}
            windagent_vm::runtime::ProbeResult::Unavailable(reason) => {
                eprintln!("windagent-runtime-host: máy ảo không khả dụng: {reason}");
                return Err(ErrorCode::Internal);
            }
        }
        let settings = state.settings_snapshot();
        let mut spec = Self::effective_spec(settings.vm.as_ref(), session_vm);
        let session_id = actor.session.id().clone();
        let saved_record = self.manager.record(session_id.as_str()).ok().flatten();
        // Chỉ tái dùng token guestd đã lưu khi VM đã chạy TRƯỚC lần gắn này
        // (daemon cũ còn sống sau khi host khởi động lại). VM vừa dừng/boot
        // lại thì cấp token mới để không chờ 15 s daemon không tồn tại.
        let vm_was_running = self
            .manager
            .status(session_id.as_str())
            .map(|status| status.state == VmState::Running)
            .unwrap_or(false);
        let root_workload = saved_record
            .as_ref()
            .map(|record| record.spec.root_workload)
            .unwrap_or(spec.root_workload);
        let preferred_screen_port = saved_record
            .as_ref()
            .and_then(|record| record.spec.screen_port);
        let screen_port = match self
            .display
            .bind_session(session_id.as_str(), preferred_screen_port, root_workload)
            .await
        {
            Ok(port) => port,
            Err(error) => {
                eprintln!("windagent-runtime-host: cấp cổng màn hình VM lỗi: {error}");
                return Err(ErrorCode::Internal);
            }
        };
        spec.screen_port = Some(screen_port);
        self.display.set_network(session_id.as_str(), spec.network);
        if let Some(record) = saved_record.as_ref()
            && record.spec.screen_port != Some(screen_port)
            && let Err(error) = self
                .manager
                .set_screen_port(session_id.as_str(), screen_port)
        {
            eprintln!("windagent-runtime-host: lưu cổng màn hình VM lỗi: {error}");
        }
        self.attach_guestd_binding(
            session_id.as_str(),
            &mut spec,
            saved_record.as_ref(),
            vm_was_running,
        )
        .await;
        // Cổng gateway của phiên: token loopback chỉ cấp cho guest này; khóa
        // thật không rời host. Cổng được mở xuyên host-loopback qua preset.
        let turn_id = TurnId::from(format!("vm-gateway-{}", session_id.as_str()));
        match state
            .loopback
            .acquire(LoopbackRun {
                session_id: session_id.clone(),
                turn_id,
                model: model_ref.clone(),
                cancel: state.shutdown.clone(),
            })
            .await
        {
            Ok(lease) => {
                spec.gateway_port = Some(lease.port());
                self.store_lease(session_id.as_str(), lease).await;
            }
            Err(e) => {
                self.display.unregister_session(session_id.as_str()).await;
                self.guestd.unregister_session(session_id.as_str()).await;
                self.reset_guestd_state(session_id.as_str());
                eprintln!("windagent-runtime-host: cấp cổng gateway VM lỗi: {e}");
                return Err(ErrorCode::Internal);
            }
        }
        actor.session.set_vm_exec(Arc::new(VmSessionExec {
            service: Arc::clone(self),
            session_id: session_id.as_str().to_string(),
            workspace: Arc::clone(actor.session.workspace()),
            spec: spec.clone(),
        }));
        self.attached_specs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.as_str().to_string(), spec.clone());
        let _ = actor.session.set_gui_enabled(spec.gui);
        self.write_gateway_file(&session_id).await;
        if let Some(limit_mib) = spec.work_quota_mib {
            self.start_quota_watch(session_id.as_str(), limit_mib, Arc::downgrade(state))
                .await;
        }
        Ok(())
    }

    /// Ghi nhận một lệnh dừng máy ảo có chủ đích; bộ theo dõi sự kiện sẽ bỏ
    /// qua thông báo "tắt đột ngột" cho lần chuyển trạng thái kế tiếp.
    pub fn note_intentional_stop(&self, session_id: &str) {
        self.intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.to_owned(), now_epoch_ms());
    }

    pub fn clear_intentional_stop(&self, session_id: &str) {
        self.intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
    }

    /// Lấy cờ dừng có chủ đích nếu còn mới (trong 30 giây).
    pub fn take_intentional_stop(&self, session_id: &str) -> bool {
        let Some(at) = self
            .intentional_stops
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id)
        else {
            return false;
        };
        now_epoch_ms().saturating_sub(at) <= 180_000
    }

    /// Khởi động (hoặc gắn lại) máy ảo riêng của một phiên cho `vm.start`.
    pub async fn start_session_machine(
        self: &Arc<Self>,
        state: &crate::sessions::Sessions,
        actor: &Arc<SessionActor>,
    ) -> Result<(), ErrorCode> {
        let sid = actor.session.id().as_str().to_string();
        if actor.session.vm_exec().is_none() {
            return Err(ErrorCode::InvalidParams);
        }
        let spec = self
            .attached_specs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&sid)
            .cloned()
            .or_else(|| self.manager.record(&sid).ok().flatten().map(|r| r.spec));
        let Some(spec) = spec else {
            return Err(ErrorCode::InvalidParams);
        };
        let Some(workspace) = state.workspace(&actor.workspace_id) else {
            return Err(ErrorCode::NotFound);
        };
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        self.ensure_running(&sid, workspace.workspace.root(), &spec)
            .await
            .map_err(|reason| {
                eprintln!("windagent-runtime-host: khởi động máy ảo phiên {sid} lỗi: {reason}");
                ErrorCode::Internal
            })?;
        self.start_autoscale_watch(&sid).await;
        self.clear_intentional_stop(&sid);
        Ok(())
    }

    /// Sau khi một phiên cũ được nạp lại (ensure_session): nếu đã có bản
    /// ghi máy ảo thì gắn lại backend (máy ảo đang sống không bị boot lại).
    pub async fn attach_loaded_session(
        self: &Arc<Self>,
        state: &Arc<Machines>,
        actor: &Arc<SessionActor>,
    ) {
        let sid = actor.session.id().as_str().to_string();
        let has_record = tokio::task::spawn_blocking({
            let manager = Arc::clone(&self.manager);
            move || manager.record(&sid).ok().flatten().is_some()
        })
        .await
        .unwrap_or(false);
        if !has_record {
            return;
        }
        let model_ref = actor
            .session
            .model_ref()
            .unwrap_or_else(|_| windagent_protocol::v3::ModelRef::auto());
        if let Err(code) = self.attach_session(state, actor, None, &model_ref).await {
            eprintln!(
                "windagent-runtime-host: gắn lại VM cho phiên {} lỗi ({code:?}); phiên chạy chế độ host",
                actor.session.id().as_str()
            );
            actor.session.clear_vm_exec();
            let _ = actor.session.set_gui_enabled(false);
        } else {
            self.start_autoscale_watch(actor.session.id().as_str())
                .await;
        }
    }

    /// Khóa theo phiên VM đã cấp (R2-3); dùng chung cho exec và đồng bộ lượt.
    async fn vm_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.exec_locks.lock().await;
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    /// Khóa tài nguyên theo phiên (R1): tuần tự hóa đổi RAM/vCPU giữa
    /// autoscale và thao tác tay, không chặn exec.
    async fn resource_lock(&self, session_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.resource_locks.lock().await;
        map.entry(session_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }

    async fn lock_resources(&self, session_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.resource_lock(session_id).await.lock_owned().await
    }

    /// Hủy autoscale rồi chờ vòng hiện tại của nó xong (qua resource lock)
    /// trước khi stop/resize/xóa phiên tiếp tục.
    pub async fn stop_autoscale_and_lock(
        &self,
        session_id: &str,
    ) -> tokio::sync::OwnedMutexGuard<()> {
        self.stop_autoscale(session_id).await;
        self.close_all_terminals(session_id).await;
        self.guestd.unregister_session(session_id).await;
        self.reset_guestd_state(session_id);
        self.lock_resources(session_id).await
    }

    /// Lấy khóa VM có hạn chờ (khác `vm_lock` chờ vô hạn của exec/sync):
    /// dùng cho thao tác chạm guest từ ngoài exec để không mở kết nối thứ hai.
    async fn lock_vm_waiting(
        &self,
        session_id: &str,
        wait: Duration,
    ) -> Result<tokio::sync::OwnedMutexGuard<()>, String> {
        let lock = self.vm_lock(session_id).await;
        match tokio::time::timeout(wait, lock.lock_owned()).await {
            Ok(guard) => Ok(guard),
            Err(_) => Err("máy ảo đang chạy lệnh, thử lại sau khi lệnh xong".to_string()),
        }
    }

    async fn sync_state_snapshot(&self, session_id: &str) -> SyncState {
        self.sync_states
            .lock()
            .await
            .get(session_id)
            .copied()
            .unwrap_or_else(SyncState::fresh)
    }

    async fn store_sync_state(&self, session_id: &str, state: SyncState) {
        self.sync_states
            .lock()
            .await
            .insert(session_id.to_string(), state);
    }

    fn next_scan_id(&self) -> String {
        format!(
            "scan{}-{}",
            std::process::id(),
            self.scan_seq.fetch_add(1, Ordering::Relaxed)
        )
    }

    /// Lưu lease gateway cho phiên, thu hồi lease cũ tường minh (M4).
    /// Token của guest vẫn đi qua gateway của host (TokenEntry gắn
    /// session/model thật) nên mọi cuộc gọi model từ guest đều bị tính
    /// ngân sách/usage của phiên như cuộc gọi loopback thông thường —
    /// không có đường bypass.
    async fn store_lease(&self, session_id: &str, lease: LoopbackLease) {
        let old = self.leases.lock().await.remove(session_id);
        if let Some(old) = old {
            old.release().await;
        }
        self.leases
            .lock()
            .await
            .insert(session_id.to_string(), lease);
    }

    /// Đảm bảo VM đang chạy trước lần exec: staged workspace vào `work\`
    /// lần đầu, rồi `ensure_vm` (gắn lại nếu sống, boot nếu chưa). Khi chưa
    /// có bản ghi, dùng đặc tả ở `fallback_spec` (kèm cổng gateway đã cấp).
    async fn ensure_running(
        self: &Arc<Self>,
        session_id: &str,
        workspace_root: &Path,
        fallback_spec: &VmSpec,
    ) -> Result<(), String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let fallback = fallback_spec.clone();
        let (was_running, mut spec) =
            tokio::task::spawn_blocking(move || -> Result<(bool, VmSpec), String> {
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let record = manager.record(&sid).map_err(|e| e.to_string())?;
                let status = manager.status(&sid).map_err(|e| e.to_string())?;
                let spec = record.map(|record| record.spec).unwrap_or(fallback);
                if status.state == VmState::Running {
                    return Ok((true, spec));
                }
                let work = paths.work_dir();
                let staged = work.join(".git").exists() || work.join(".windagent-synced").exists();
                if !staged {
                    // Thư mục phiên phải được tạo RIÊNG TƯ trước khi chép staged:
                    // nvx từ chối VmDir kế thừa ACE từ cha (đo thật qua E2E).
                    paths.create_dirs().map_err(|e| e.to_string())?;
                    mirror_tree(&ws_root, &work, true)?;
                    // Cơ sở manifest cho hợp nhất ba chiều + diff không-dùng-git (C1/H1).
                    manager
                        .stage_manifest(&sid, &ws_root)
                        .map_err(|e| e.to_string())?;
                }
                Ok((false, spec))
            })
            .await
            .map_err(|e| format!("tác vụ máy ảo bị hủy: {e}"))??;
        // Cổng guestd phải vào đặc tả TRƯỚC khi boot (firewall preset Default
        // chỉ mở đúng cổng đó); VM đang chạy thì bind lại đúng cổng đã lưu.
        let guestd_bound = self
            .prepare_guestd_binding(session_id, &mut spec, was_running)
            .await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let spec_for_boot = spec.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
            let shares = vec![ShareSpec::new(paths.work_dir(), GUEST_WORK_TARGET)];
            manager
                .ensure_vm(&sid, &spec_for_boot, &shares)
                .map_err(|e| e.to_string())?;
            Ok(())
        })
        .await
        .map_err(|e| format!("tác vụ máy ảo bị hủy: {e}"))??;
        if !was_running {
            self.reset_gui_session(session_id);
        }
        // Chạy phiên GUI trong nền sau khi VM boot/gắn lại xong: không làm
        // chậm lệnh đầu tiên của agent.
        self.ensure_gui_session(session_id).await;
        if guestd_bound && spec.network == VmNetworkPreset::Default {
            self.ensure_guestd_service(session_id, &spec).await;
        }
        Ok(())
    }

    /// Đồng bộ đầu lượt: hợp nhất ba chiều host↔`work\` theo manifest (H1 —
    /// thay đổi tạo trong VM ở lượt trước không bị bản host cũ đè), rồi
    /// đồng bộ `work\` → `/tmp/work` trong guest.
    pub async fn sync_turn_start(
        &self,
        state: &crate::sessions::Sessions,
        actor: &Arc<SessionActor>,
    ) {
        if actor.session.vm_exec().is_none() {
            return;
        }
        let Some(ws_root) = workspace_root_of(state, actor) else {
            return;
        };
        let sid = actor.session.id().as_str().to_string();
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        let result = if self.guestd_connected(&sid) {
            self.sync_host_to_vm_guestd(&sid, &ws_root, VmSyncTrigger::TurnStart)
                .await
        } else {
            self.sync_host_to_vm(&sid, &ws_root, VmSyncTrigger::TurnStart)
                .await
        };
        match result {
            Ok(()) => {
                // Đầu lượt luôn toàn phần: mốc khớp theo revision hiện tại
                // và đếm lại exec từ đây (fast path chỉ nằm giữa các lượt).
                let host_rev = state
                    .workspace(&actor.workspace_id)
                    .map(|ws| ws.workspace.revision());
                let mut sync = self.sync_state_snapshot(&sid).await;
                if let Some(rev) = host_rev {
                    sync.host_rev = rev;
                }
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.store_sync_state(&sid, sync).await;
            }
            Err(e) => {
                eprintln!("windagent-runtime-host: đồng bộ đầu lượt vào VM lỗi: {e}");
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.force_full = true;
                self.store_sync_state(&sid, sync).await;
            }
        }
    }

    /// Đồng bộ cuối lượt: `/tmp/work` → `work\` để host có diff mới nhất
    /// cho `vm/status`/`vm/import`.
    pub async fn sync_turn_end(&self, _state: &Base, actor: &Arc<SessionActor>) {
        if actor.session.vm_exec().is_none() {
            return;
        }
        let sid = actor.session.id().as_str().to_string();
        let lock = self.vm_lock(&sid).await;
        let _guard = lock.lock().await;
        let result = if self.guestd_connected(&sid) {
            self.sync_vm_to_work_guestd(&sid, VmSyncTrigger::TurnEnd)
                .await
        } else {
            self.sync_vm_to_work(&sid, VmSyncTrigger::TurnEnd).await
        };
        match result {
            // Cuối lượt luôn toàn phần (guest → work): đếm exec lại từ đầu;
            // host_rev giữ nguyên vì revision chưa đổi (chưa import).
            Ok(()) => {
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.store_sync_state(&sid, sync).await;
            }
            Err(e) => {
                eprintln!("windagent-runtime-host: đồng bộ cuối lượt từ VM lỗi: {e}");
                let mut sync = self.sync_state_snapshot(&sid).await;
                sync.force_full = true;
                self.store_sync_state(&sid, sync).await;
            }
        }
    }

    /// Xóa máy ảo của một phiên bị xóa hẳn: thu hồi tài nguyên theo phiên
    /// (`cleanup_session`: quota watcher, lease gateway, notices và khóa
    /// exec), rồi — khi còn bản ghi máy ảo — kill tiến trình OpenVMM và gỡ
    /// toàn bộ thư mục máy ảo của phiên qua `VmManager::delete(.., true)`.
    /// Lỗi chỉ ghi log để xóa phiên không thất bại vì dọn VM.
    pub async fn delete_session_vm(&self, session_id: &str) {
        self.note_intentional_stop(session_id);
        self.cleanup_session(session_id).await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result = tokio::task::spawn_blocking(move || -> Result<bool, windagent_vm::VmError> {
            if manager.record(&sid)?.is_some() {
                manager.delete(&sid, true)?;
                Ok(true)
            } else {
                Ok(false)
            }
        })
        .await;
        match result {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                eprintln!("windagent-runtime-host: xóa máy ảo của phiên {session_id} lỗi: {e}");
            }
            Err(e) => {
                eprintln!(
                    "windagent-runtime-host: tác vụ xóa máy ảo của phiên {session_id} bị hủy: {e}"
                );
            }
        }
    }

    /// Dọn tài nguyên theo phiên khi xóa phiên/VM: hủy quota watcher, thu
    /// hồi token gateway.
    pub async fn cleanup_session(&self, session_id: &str) {
        self.display.unregister_session(session_id).await;
        self.reset_gui_session(session_id);
        self.close_all_terminals(session_id).await;
        self.guestd.unregister_session(session_id).await;
        self.reset_guestd_state(session_id);
        remove_guestd_token(&self.manager, session_id);
        if let Some(token) = self.quota_tasks.lock().await.remove(session_id) {
            token.cancel();
        }
        self.stop_autoscale(session_id).await;
        let lock = self.resource_lock(session_id).await;
        let guard = lock.lock().await;
        self.notices.lock().await.remove(session_id);
        // P4: gỡ cả mục khóa exec để map không rò rỉ theo thời gian.
        self.exec_locks.lock().await.remove(session_id);
        self.sync_logs.clear(session_id);
        self.sync_states.lock().await.remove(session_id);
        if let Some(lease) = self.leases.lock().await.remove(session_id) {
            lease.release().await;
        }
        drop(guard);
        drop(lock);
        self.resource_locks.lock().await.remove(session_id);
    }

    /// Trạng thái máy ảo của các phiên ứng viên, giữ nguyên thứ tự (khung
    /// "Máy ảo" của thanh hoạt động). Một phiên được coi là chạy trong máy ảo
    /// khi backend VM đang gắn trong bộ nhớ (`attached`, kể cả máy ảo chưa
    /// boot) hoặc đã có bản ghi `vm.json` trên đĩa; phiên khác bị bỏ qua.
    /// Không boot gì; lỗi đọc trạng thái thành mục `Error` có thông điệp.
    pub async fn list_sessions(&self, candidates: Vec<(String, bool)>) -> Vec<VmStatus> {
        let manager = Arc::clone(&self.manager);
        let statuses = tokio::task::spawn_blocking(move || {
            candidates
                .into_iter()
                .filter_map(|(sid, attached)| {
                    let has_record = manager.record(&sid).ok().flatten().is_some();
                    if !attached && !has_record {
                        return None;
                    }
                    Some(manager.status(&sid).unwrap_or_else(|e| VmStatus {
                        session_id: sid.clone(),
                        state: VmState::Error,
                        pid: None,
                        cpu_percent: None,
                        ram_bytes: None,
                        scratch_used_bytes: None,
                        work_used_bytes: None,
                        preset: VmNetworkPreset::Default,
                        root: false,
                        message: Some(e.to_string()),
                    }))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let notices = self.notices.lock().await;
        statuses
            .into_iter()
            .map(|mut st| {
                if let Some(notice) = notices.get(&st.session_id) {
                    st.message = Some(match st.message.take() {
                        Some(existing) => format!("{notice} ({existing})"),
                        None => notice.clone(),
                    });
                }
                st
            })
            .collect()
    }

    /// Thông báo nghiệp vụ hiện tại của phiên (quota kill…), nếu có.
    pub async fn notice(&self, session_id: &str) -> Option<String> {
        self.notices.lock().await.get(session_id).cloned()
    }

    /// Danh sách exec đang chạy của VM thuộc `owner_session_id`, cũ trước.
    #[must_use]
    pub fn list_execs(&self, owner_session_id: &str) -> Vec<VmExecInfo> {
        self.exec_registry.list(owner_session_id)
    }

    async fn guestd_list_execs(
        &self,
        owner_session_id: &str,
    ) -> Result<Vec<windagent_guestd_proto::ExecRecord>, String> {
        match tokio::time::timeout(
            GUESTD_LIST_TIMEOUT,
            self.guestd.list_execs(owner_session_id),
        )
        .await
        {
            Ok(Ok(records)) => Ok(records),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => Err("hết hạn chờ danh sách lệnh từ daemon guest".to_string()),
        }
    }

    /// Danh sách exec cho `vm/exec_list`: exec do host hiện tại theo dõi +
    /// exec "mồ côi" (guestd biết nhưng host hiện tại không có kênh điều
    /// khiển — thường là lệnh từ lần host chạy trước) với `detached = true`.
    /// Terminal và script đồng bộ nội bộ không hiện ở đây.
    pub async fn list_execs_all(&self, owner_session_id: &str) -> Vec<VmExecInfo> {
        let mut execs = self.exec_registry.list(owner_session_id);
        if !self.guestd_connected(owner_session_id) {
            return execs;
        }
        let records = match self.guestd_list_execs(owner_session_id).await {
            Ok(records) => records,
            Err(error) => {
                eprintln!(
                    "windagent-runtime-host: lấy danh sách lệnh guestd cho {owner_session_id} lỗi: {error}"
                );
                return execs;
            }
        };
        let local_requests: HashSet<&str> = execs
            .iter()
            .filter_map(|entry| entry.tool_call_id.as_ref().map(ToolCallId::as_str))
            .collect();
        let mut detached = Vec::new();
        for record in records {
            if record
                .tag
                .as_deref()
                .is_some_and(|tag| tag == "sync" || tag == TERMINAL_TAG)
            {
                continue;
            }
            if local_requests.contains(record.request_id.as_str()) {
                continue;
            }
            let (state, exit_code) = match record.state {
                ExecState::Running => (VmExecState::Running, None),
                ExecState::Exited(exit) => (VmExecState::Exited, exit.code),
            };
            detached.push(VmExecInfo {
                exec_id: record.exec_id,
                session_id: SessionId::from(owner_session_id),
                tool_call_id: None,
                command: record.command,
                cwd_guest: record.cwd,
                started_ms: SafeU64::saturating(record.started_ms),
                stdin_open: state == VmExecState::Running && record.stdin_open,
                state,
                exit_code,
                detached: true,
            });
        }
        execs.extend(detached);
        execs.sort_by_key(|entry| entry.started_ms.get());
        execs
    }

    /// Đuôi output của một lệnh guestd (stdout + stderr theo thứ tự tới),
    /// tối đa `max_bytes` byte. Dùng `Attach` từ offset gần cuối của mỗi
    /// luồng để không phát lại cả ring.
    pub async fn exec_output(
        &self,
        owner_session_id: &str,
        exec_id: &str,
        max_bytes: usize,
    ) -> Result<VmExecOutputResult, VmOperationError> {
        if !self.guestd_connected(owner_session_id) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Daemon guest chưa kết nối.",
            ));
        }
        let records = self
            .guestd_list_execs(owner_session_id)
            .await
            .map_err(|error| {
                VmOperationError::new(
                    ErrorCode::Internal,
                    format!("Không lấy được danh sách lệnh trong máy ảo: {error}"),
                )
            })?;
        let Some(record) = records.into_iter().find(|record| record.exec_id == exec_id) else {
            return Err(VmOperationError::new(
                ErrorCode::NotFound,
                "Không tìm thấy lệnh trong máy ảo.",
            ));
        };
        let (state, exit_code) = match record.state {
            ExecState::Running => (VmExecState::Running, None),
            ExecState::Exited(exit) => (VmExecState::Exited, exit.code),
        };
        let max_bytes_u64 = u64::try_from(max_bytes).unwrap_or(u64::MAX);
        let stdout_start = record.stdout_len.saturating_sub(max_bytes_u64);
        let stderr_start = record.stderr_len.saturating_sub(max_bytes_u64);
        let mut handle = self
            .guestd
            .attach_from(owner_session_id, exec_id, stdout_start, stderr_start)
            .await
            .map_err(|error| match error {
                GuestdError::Rejected(op) if op.code == GuestdErrorCode::NotFound => {
                    VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy lệnh trong máy ảo.")
                }
                GuestdError::Rejected(op) => VmOperationError::new(
                    ErrorCode::InvalidParams,
                    format!("Không đọc được output lệnh: {}", op.message),
                ),
                other => VmOperationError::new(
                    ErrorCode::Internal,
                    format!("Không đọc được output lệnh trong máy ảo: {other}"),
                ),
            })?;
        let mut ring = TerminalBuffer::new(max_bytes);
        let deadline = Instant::now() + EXEC_OUTPUT_LIMIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let wait = remaining.min(EXEC_OUTPUT_QUIET);
            match tokio::time::timeout(wait, handle.next_event()).await {
                Ok(Some(ExecEvent::Output { data, .. })) => ring.push(&data),
                Ok(Some(ExecEvent::Exit(_))) | Ok(Some(ExecEvent::Lost { .. })) | Ok(None) => {
                    break;
                }
                Err(_) => break,
            }
        }
        let (bytes, _) = ring.read(0, max_bytes);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let truncated =
            record.stdout_len.saturating_add(record.stderr_len) > max_bytes_u64 || ring.start > 0;
        Ok(VmExecOutputResult {
            text,
            truncated,
            state,
            exit_code,
        })
    }

    /// Bỏ một exec đã kết thúc khỏi sổ guestd (chỉ exec đã thoát).
    pub async fn exec_forget(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> Result<bool, VmOperationError> {
        if !self.guestd_connected(owner_session_id) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Daemon guest chưa kết nối.",
            ));
        }
        let records = self
            .guestd_list_execs(owner_session_id)
            .await
            .map_err(|error| {
                VmOperationError::new(
                    ErrorCode::Internal,
                    format!("Không lấy được danh sách lệnh trong máy ảo: {error}"),
                )
            })?;
        let Some(record) = records.into_iter().find(|record| record.exec_id == exec_id) else {
            return Err(VmOperationError::new(
                ErrorCode::NotFound,
                "Không tìm thấy lệnh trong máy ảo.",
            ));
        };
        if matches!(record.state, ExecState::Running) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Lệnh đang chạy, chỉ bỏ được lệnh đã kết thúc.",
            ));
        }
        match self.guestd.forget(owner_session_id, exec_id).await {
            Ok(()) => Ok(true),
            Err(GuestdError::Rejected(op)) if op.code == GuestdErrorCode::NotFound => Ok(false),
            Err(error) => Err(VmOperationError::new(
                ErrorCode::Internal,
                format!("Không bỏ được lệnh khỏi sổ guest: {error}"),
            )),
        }
    }

    /// Hủy riêng một lệnh đang chạy. `NotFound` nếu không có exec đó hoặc
    /// thuộc VM khác; `false` nếu lệnh đã kết thúc trước khi yêu cầu tới.
    /// Lệnh detached (không có kênh điều khiển trên host) hủy qua guestd:
    /// `Signal Term`, sau đó `Signal Kill` nếu chưa thoát.
    pub async fn cancel_exec(
        &self,
        owner_session_id: &str,
        exec_id: &str,
    ) -> Result<bool, ErrorCode> {
        let Some(control) = self.exec_registry.find_control(owner_session_id, exec_id) else {
            if self.exec_registry.was_ended(owner_session_id, exec_id) {
                return Ok(false);
            }
            if !self.guestd_connected(owner_session_id) {
                return Err(ErrorCode::NotFound);
            }
            let records = self
                .guestd_list_execs(owner_session_id)
                .await
                .map_err(|error| {
                    eprintln!(
                        "windagent-runtime-host: lấy danh sách lệnh guestd để hủy lỗi: {error}"
                    );
                    ErrorCode::Internal
                })?;
            let Some(record) = records.into_iter().find(|record| record.exec_id == exec_id) else {
                return Err(ErrorCode::NotFound);
            };
            if !matches!(record.state, ExecState::Running) {
                return Ok(false);
            }
            return match self
                .guestd
                .signal(owner_session_id, exec_id, Signal::Term)
                .await
            {
                Ok(()) => {
                    let guestd = self.guestd.clone();
                    let owner = owner_session_id.to_string();
                    let target = exec_id.to_string();
                    tokio::spawn(async move {
                        tokio::time::sleep(GUESTD_KILL_DELAY).await;
                        let _ = guestd.signal(&owner, &target, Signal::Kill).await;
                    });
                    Ok(true)
                }
                Err(GuestdError::Rejected(op))
                    if op.code == GuestdErrorCode::InvalidArgument
                        || op.code == GuestdErrorCode::NotFound =>
                {
                    Ok(false)
                }
                Err(_) => Err(ErrorCode::Internal),
            };
        };
        let (reply, rx) = oneshot::channel();
        if control.send(ExecRequest::Cancel { reply }).is_err() {
            return Ok(false);
        }
        match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
            Ok(Ok(cancelled)) => Ok(cancelled),
            Ok(Err(_)) => Ok(false),
            Err(_) => Err(ErrorCode::Internal),
        }
    }

    /// Ghi dữ liệu UTF-8 vào stdin của một lệnh đang chạy (và gửi EOF nếu
    /// `close`). Trả `(số byte đã nhận, stdin còn mở)`.
    pub async fn exec_stdin(
        &self,
        owner_session_id: &str,
        exec_id: &str,
        data: String,
        close: bool,
    ) -> Result<(u64, bool), ErrorCode> {
        if data.len() > MAX_GUESTD_INPUT_BYTES {
            return Err(ErrorCode::InvalidParams);
        }
        let Some(control) = self.exec_registry.find_control(owner_session_id, exec_id) else {
            if self.exec_registry.was_ended(owner_session_id, exec_id) {
                return Ok((0, false));
            }
            return Err(ErrorCode::NotFound);
        };
        let deadline = Instant::now() + EXEC_STDIN_DEADLINE;
        let (reply, rx) = oneshot::channel();
        if control
            .send(ExecRequest::Stdin {
                data: data.into_bytes(),
                close,
                deadline,
                reply,
            })
            .is_err()
        {
            return Ok((0, false));
        }
        match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
            Ok(Ok(Ok((accepted, stdin_open)))) => {
                self.exec_registry
                    .set_stdin_open(owner_session_id, exec_id, stdin_open);
                Ok((accepted as u64, stdin_open))
            }
            Ok(Ok(Err(error))) => {
                eprintln!("windagent-runtime-host: ghi stdin VM lỗi: {error}");
                Err(ErrorCode::Internal)
            }
            Ok(Err(_)) => {
                self.exec_registry
                    .set_stdin_open(owner_session_id, exec_id, false);
                Ok((0, false))
            }
            Err(_) => Err(ErrorCode::Internal),
        }
    }

    fn terminal_not_found() -> VmOperationError {
        VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy terminal.")
    }

    fn terminal_guestd_error(error: GuestdError) -> VmOperationError {
        match error {
            GuestdError::NotBound | GuestdError::NotConnected => VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal cần daemon guest (phiên root, mạng Default)",
            ),
            GuestdError::Rejected(op) if op.code == GuestdErrorCode::NotFound => {
                VmOperationError::new(ErrorCode::NotFound, "Không tìm thấy terminal.")
            }
            GuestdError::Rejected(op) if op.code == GuestdErrorCode::InvalidArgument => {
                VmOperationError::new(ErrorCode::InvalidParams, "Terminal đã đóng.")
            }
            GuestdError::Rejected(op) if op.code == GuestdErrorCode::Busy => VmOperationError::new(
                ErrorCode::InvalidParams,
                guestd_spawn_error(GuestdError::Rejected(op)),
            ),
            other => VmOperationError::new(
                ErrorCode::Internal,
                format!("Lỗi terminal trong máy ảo: {other}"),
            ),
        }
    }

    fn terminal_buffer(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Option<Arc<StdMutex<TerminalBuffer>>> {
        self.terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|map| map.get(terminal_id))
            .map(|slot| Arc::clone(&slot.buffer))
    }

    fn terminal_exec_and_vm(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Option<(String, Option<String>)> {
        self.terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(session_id)
            .and_then(|map| map.get(terminal_id))
            .and_then(|slot| {
                slot.exec_id
                    .clone()
                    .map(|exec_id| (exec_id, slot.shared_vm.clone()))
            })
    }

    fn shared_terminal_error(error: String) -> VmOperationError {
        eprintln!("windagent-runtime-host: terminal máy ảo dùng chung lỗi: {error}");
        let code = if error.contains("chưa kết nối") {
            ErrorCode::InvalidParams
        } else {
            ErrorCode::Internal
        };
        VmOperationError::new(code, error)
    }

    fn take_terminal_slot(&self, session_id: &str, terminal_id: &str) -> Option<TerminalSlot> {
        let mut all = self
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let removed = all
            .get_mut(session_id)
            .and_then(|map| map.remove(terminal_id));
        if all.get(session_id).is_some_and(HashMap::is_empty) {
            all.remove(session_id);
        }
        removed
    }

    async fn close_terminal_slot(&self, session_id: &str, slot: TerminalSlot) {
        if let Some(task) = slot.task {
            task.abort();
        }
        let Some(exec_id) = slot.exec_id else {
            return;
        };
        if let Some(vm_name) = slot.shared_vm {
            if !self.agent_vm.guestd_connected(&vm_name) {
                return;
            }
            let _ = self
                .agent_vm
                .signal_exec(&vm_name, &exec_id, Signal::Term)
                .await;
            let agent_vm = Arc::clone(&self.agent_vm);
            tokio::spawn(async move {
                tokio::time::sleep(GUESTD_KILL_DELAY).await;
                let _ = agent_vm.signal_exec(&vm_name, &exec_id, Signal::Kill).await;
            });
            return;
        }
        if !self.guestd_connected(session_id) {
            return;
        }
        let _ = self.guestd.signal(session_id, &exec_id, Signal::Term).await;
        let guestd = self.guestd.clone();
        let sid = session_id.to_string();
        tokio::spawn(async move {
            tokio::time::sleep(GUESTD_KILL_DELAY).await;
            let _ = guestd.signal(&sid, &exec_id, Signal::Kill).await;
        });
    }

    /// Đóng mọi terminal của phiên (khi VM dừng/xóa phiên).
    pub async fn close_all_terminals(&self, session_id: &str) {
        let removed = self
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(session_id);
        if let Some(map) = removed {
            for (_, slot) in map {
                self.close_terminal_slot(session_id, slot).await;
            }
        }
    }

    /// Đóng mọi terminal của mọi phiên (khi ứng dụng tắt); caller bọc timeout
    /// ngắn. Gỡ và hủy task đọc của tất cả slot trước, rồi gửi SIGTERM song
    /// song cho phần còn kết nối — best-effort trong hạn tổng.
    pub async fn close_all_terminals_all_sessions(&self) {
        let removed: Vec<(String, HashMap<String, TerminalSlot>)> = self
            .terminals
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .drain()
            .collect();
        let mut signals: Vec<BoxFuture<'static, ()>> = Vec::new();
        for (session_id, map) in removed {
            for (_, mut slot) in map {
                if let Some(task) = slot.task.take() {
                    task.abort();
                }
                let Some(exec_id) = slot.exec_id.take() else {
                    continue;
                };
                if let Some(vm_name) = slot.shared_vm {
                    if self.agent_vm.guestd_connected(&vm_name) {
                        let agent_vm = Arc::clone(&self.agent_vm);
                        signals.push(Box::pin(async move {
                            let _ = agent_vm.signal_exec(&vm_name, &exec_id, Signal::Term).await;
                        }));
                    }
                } else if self.guestd_connected(&session_id) {
                    let guestd = self.guestd.clone();
                    let sid = session_id.clone();
                    signals.push(Box::pin(async move {
                        let _ = guestd.signal(&sid, &exec_id, Signal::Term).await;
                    }));
                }
            }
        }
        let _ = futures_util::future::join_all(signals).await;
    }

    /// Mở terminal PTY cho một phiên trong AgentVm dùng chung (G7 P9b): chạy
    /// `bash -l` bằng root trong cgroup của phiên, cwd `/agents/<sid>/work`,
    /// HOME/TMP của phiên. Bộ đệm/slot dùng chung với đường cũ theo session id.
    pub async fn shared_terminal_open(
        &self,
        vm_name: &str,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<String, VmOperationError> {
        if cols == 0 || rows == 0 {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Kích thước terminal không hợp lệ.",
            ));
        }
        if !self.agent_vm.guestd_connected(vm_name) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal cần daemon guest của máy ảo dùng chung (phiên root, mạng Default)",
            ));
        }
        let terminal_id = format!("term-{}", uuid::Uuid::new_v4().simple());
        let buffer = Arc::new(StdMutex::new(TerminalBuffer::new(TERMINAL_BUFFER_BYTES)));
        {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let map = all.entry(session_id.to_string()).or_default();
            if map.len() >= TERMINAL_MAX_PER_SESSION {
                return Err(VmOperationError::new(
                    ErrorCode::InvalidParams,
                    format!("Mỗi phiên chỉ mở được tối đa {TERMINAL_MAX_PER_SESSION} terminal."),
                ));
            }
            map.insert(
                terminal_id.clone(),
                TerminalSlot {
                    exec_id: None,
                    buffer: Arc::clone(&buffer),
                    task: None,
                    shared_vm: Some(vm_name.to_string()),
                },
            );
        }
        let argv = vec![
            "/bin/sh".to_string(),
            "-c".to_string(),
            "if [ -x /bin/bash ]; then exec /bin/bash -l; else exec /bin/sh -l; fi".to_string(),
        ];
        let env = vec![
            ("TERM".to_string(), "xterm-256color".to_string()),
            ("LANG".to_string(), "C.UTF-8".to_string()),
        ];
        let handle = match self
            .agent_vm
            .spawn_in_session_pty(
                vm_name,
                session_id,
                &argv,
                &env,
                rows,
                cols,
                Some(TERMINAL_TAG.to_string()),
            )
            .await
        {
            Ok(handle) => handle,
            Err(error) => {
                self.take_terminal_slot(session_id, &terminal_id);
                return Err(Self::shared_terminal_error(error));
            }
        };
        let exec_id = handle.exec_id.clone();
        let mut task = Some(tokio::spawn(terminal_reader(handle, Arc::clone(&buffer))));
        let attached = {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(slot) = all
                .get_mut(session_id)
                .and_then(|map| map.get_mut(&terminal_id))
            {
                slot.exec_id = Some(exec_id.clone());
                slot.task = task.take();
                true
            } else {
                false
            }
        };
        if !attached {
            if let Some(task) = task {
                task.abort();
            }
            let _ = self
                .agent_vm
                .signal_exec(vm_name, &exec_id, Signal::Term)
                .await;
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal đã đóng trong lúc mở.",
            ));
        }
        Ok(terminal_id)
    }

    /// Mở terminal PTY trong guest (`/bin/bash -l`, thiếu bash thì
    /// `/bin/sh -l`, cwd `/tmp/work`, env như lệnh agent). Tối đa 4
    /// terminal/phiên; không đi qua đồng bộ work hay `exec_list` của agent.
    pub async fn terminal_open(
        &self,
        session_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<String, VmOperationError> {
        if cols == 0 || rows == 0 {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Kích thước terminal không hợp lệ.",
            ));
        }
        if !self.guestd_connected(session_id) {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal cần daemon guest (phiên root, mạng Default)",
            ));
        }
        let gui = self
            .manager
            .record(session_id)
            .ok()
            .flatten()
            .is_some_and(|record| record.spec.gui);
        let terminal_id = format!("term-{}", uuid::Uuid::new_v4().simple());
        let request_id = format!("terminal-{}", uuid::Uuid::new_v4());
        let buffer = Arc::new(StdMutex::new(TerminalBuffer::new(TERMINAL_BUFFER_BYTES)));
        {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let map = all.entry(session_id.to_string()).or_default();
            if map.len() >= TERMINAL_MAX_PER_SESSION {
                return Err(VmOperationError::new(
                    ErrorCode::InvalidParams,
                    format!("Mỗi phiên chỉ mở được tối đa {TERMINAL_MAX_PER_SESSION} terminal."),
                ));
            }
            map.insert(
                terminal_id.clone(),
                TerminalSlot {
                    exec_id: None,
                    buffer: Arc::clone(&buffer),
                    task: None,
                    shared_vm: None,
                },
            );
        }
        let request = SpawnRequest {
            request_id,
            command: "if [ -x /bin/bash ]; then exec /bin/bash -l; else exec /bin/sh -l; fi"
                .to_string(),
            cwd: "/tmp/work".to_string(),
            env: guestd_spawn_env(gui),
            stdin: true,
            pty: Some(PtySize { rows, cols }),
            timeout_ms: None,
            tag: Some(TERMINAL_TAG.to_string()),
        };
        let handle = match self.guestd.spawn(session_id, request).await {
            Ok(handle) => handle,
            Err(error) => {
                self.take_terminal_slot(session_id, &terminal_id);
                return Err(Self::terminal_guestd_error(error));
            }
        };
        let exec_id = handle.exec_id.clone();
        let mut task = Some(tokio::spawn(terminal_reader(handle, Arc::clone(&buffer))));
        let attached = {
            let mut all = self
                .terminals
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(slot) = all
                .get_mut(session_id)
                .and_then(|map| map.get_mut(&terminal_id))
            {
                slot.exec_id = Some(exec_id.clone());
                slot.task = task.take();
                true
            } else {
                false
            }
        };
        if !attached {
            if let Some(task) = task {
                task.abort();
            }
            let _ = self.guestd.signal(session_id, &exec_id, Signal::Term).await;
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Terminal đã đóng trong lúc mở.",
            ));
        }
        Ok(terminal_id)
    }

    /// Đọc tối đa 64 KiB từ bộ đệm vòng 1 MiB của terminal từ offset tuyệt đối.
    pub async fn terminal_read(
        &self,
        session_id: &str,
        terminal_id: &str,
        offset: u64,
    ) -> Result<TerminalReadChunk, VmOperationError> {
        let Some(buffer) = self.terminal_buffer(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        let guard = buffer
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (data, next_offset) = guard.read(offset, 64 * 1024);
        Ok(TerminalReadChunk {
            data,
            next_offset,
            exited: guard.exited,
            exit_code: guard.exit_code,
        })
    }

    /// Gửi phím/dữ liệu vào PTY của terminal.
    pub async fn terminal_write(
        &self,
        session_id: &str,
        terminal_id: &str,
        data: &[u8],
    ) -> Result<(), VmOperationError> {
        if data.len() > MAX_GUESTD_INPUT_BYTES {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                format!(
                    "Dữ liệu terminal vượt quá giới hạn {MAX_GUESTD_INPUT_BYTES} byte mỗi lần ghi."
                ),
            ));
        }
        let Some((exec_id, shared_vm)) = self.terminal_exec_and_vm(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        if let Some(vm_name) = shared_vm {
            return self
                .agent_vm
                .write_stdin(&vm_name, &exec_id, data, false)
                .await
                .map_err(Self::shared_terminal_error);
        }
        self.guestd
            .write_stdin(session_id, &exec_id, data, false)
            .await
            .map_err(Self::terminal_guestd_error)
    }

    /// Đổi kích thước PTY của terminal.
    pub async fn terminal_resize(
        &self,
        session_id: &str,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), VmOperationError> {
        if cols == 0 || rows == 0 {
            return Err(VmOperationError::new(
                ErrorCode::InvalidParams,
                "Kích thước terminal không hợp lệ.",
            ));
        }
        let Some((exec_id, shared_vm)) = self.terminal_exec_and_vm(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        if let Some(vm_name) = shared_vm {
            return self
                .agent_vm
                .resize_pty(&vm_name, &exec_id, rows, cols)
                .await
                .map_err(Self::shared_terminal_error);
        }
        self.guestd
            .resize(session_id, &exec_id, rows, cols)
            .await
            .map_err(Self::terminal_guestd_error)
    }

    /// Đóng terminal: gửi SIGTERM cho shell (sau 2 s SIGKILL), bỏ bộ đệm.
    pub async fn terminal_close(
        &self,
        session_id: &str,
        terminal_id: &str,
    ) -> Result<(), VmOperationError> {
        let Some(slot) = self.take_terminal_slot(session_id, terminal_id) else {
            return Err(Self::terminal_not_found());
        };
        self.close_terminal_slot(session_id, slot).await;
        Ok(())
    }

    /// Đổi (hoặc chỉ đọc khi `online_cpus == None`) số vCPU online của VM.
    /// Khi VM rảnh: giữ khóa VM rồi gọi `VmManager::set_resources` (mở kết
    /// nối điều khiển thứ hai lúc đang exec sẽ giết exec). Khi có exec đang
    /// chạy: gửi yêu cầu vào control của exec mới nhất. Khóa bận mà không có
    /// exec (đang đồng bộ…) thì thử lại tối đa 10 s.
    pub async fn set_resources(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
    ) -> Result<VmResourceState, ErrorCode> {
        self.set_resources_waiting(owner_session_id, online_cpus, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    async fn set_resources_waiting(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
        lock_wait: Duration,
    ) -> Result<VmResourceState, ErrorCode> {
        self.apply_resource_waiting(owner_session_id, online_cpus, None, lock_wait)
            .await
            .map_err(|error| {
                eprintln!(
                    "windagent-runtime-host: đổi tài nguyên VM phiên {owner_session_id} lỗi ({}): {}",
                    error.code.as_str(),
                    error.message
                );
                error.code
            })
    }

    /// Như [`Self::apply_resource_routed`] nhưng giữ resource lock theo phiên
    /// trọn lượt (dùng cho đường đặt tay/query tài nguyên).
    async fn apply_resource_waiting(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        lock_wait: Duration,
    ) -> Result<VmResourceState, VmOperationError> {
        let lock = self.resource_lock(owner_session_id).await;
        let _guard = lock.lock().await;
        self.apply_resource_routed(owner_session_id, online_cpus, memory, lock_wait)
            .await
    }

    /// Gửi một yêu cầu tài nguyên tới guest: rảnh thì giữ khóa VM và gọi
    /// thẳng manager; đang exec thì đi qua control của exec mới nhất để không
    /// mở kết nối điều khiển thứ hai (sẽ giết exec). Khóa bận không có exec
    /// thì thử lại tới `lock_wait`. Người gọi phải giữ resource lock (hoặc
    /// gọi qua [`Self::apply_resource_waiting`]).
    async fn apply_resource_routed(
        &self,
        owner_session_id: &str,
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        lock_wait: Duration,
    ) -> Result<VmResourceState, VmOperationError> {
        if online_cpus == Some(0) {
            return Err(VmOperationError::invalid(
                "số vCPU online phải từ 1 trở lên",
            ));
        }
        let retry_deadline = Instant::now() + lock_wait;
        loop {
            let lock = self.vm_lock(owner_session_id).await;
            if let Ok(_guard) = lock.try_lock() {
                let manager = Arc::clone(&self.manager);
                let sid = owner_session_id.to_string();
                return tokio::task::spawn_blocking(
                    move || -> Result<VmResourceState, Box<VmOperationError>> {
                        let status = manager
                            .status(&sid)
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                        if status.state != VmState::Running {
                            let message = format!(
                                "máy ảo phiên {sid} đang {} (chưa chạy)",
                                status.state.as_str()
                            );
                            eprintln!(
                                "windagent-runtime-host: đổi tài nguyên VM thất bại: {message}"
                            );
                            return Err(Box::new(VmOperationError::not_found(message)));
                        }
                        let state = manager
                            .apply_resource_request(
                                &sid,
                                online_cpus,
                                memory,
                                VM_RESOURCES_OP_TIMEOUT,
                            )
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                        if let Some(cpus) = online_cpus
                            && let Err(error) = manager.set_online_processors(&sid, Some(cpus))
                            && !matches!(error, windagent_vm::VmError::NotFound(_))
                        {
                            eprintln!(
                                "windagent-runtime-host: lưu online_processors={cpus} cho VM {sid} lỗi: {error}"
                            );
                        }
                        Ok(state)
                    },
                )
                .await
                .map_err(|error| {
                    VmOperationError::join("tác vụ đổi tài nguyên VM bị hủy", error)
                })?
                .map_err(|error| *error);
            }
            if let Some(control) = self.exec_registry.latest_control(owner_session_id) {
                let deadline = Instant::now() + EXEC_RESOURCES_DEADLINE;
                let (reply, rx) = oneshot::channel();
                if control
                    .send(ExecRequest::Resources {
                        online_cpus,
                        memory,
                        deadline,
                        reply,
                    })
                    .is_ok()
                {
                    match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
                        Ok(Ok(Ok(state))) => {
                            if let Some(cpus) = online_cpus {
                                self.persist_online_processors(owner_session_id, cpus).await;
                            }
                            return Ok(state);
                        }
                        Ok(Ok(Err(error))) => {
                            let message =
                                format!("đổi tài nguyên VM phiên {owner_session_id} lỗi: {error}");
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::internal(message));
                        }
                        Ok(Err(_)) => {}
                        Err(_) => {
                            let message = format!(
                                "đổi tài nguyên VM phiên {owner_session_id} quá hạn chờ exec"
                            );
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::timeout(message));
                        }
                    }
                }
            }
            if Instant::now() >= retry_deadline {
                let message = format!(
                    "VM phiên {owner_session_id} đang bận đồng bộ, không đổi được tài nguyên trong {} s",
                    lock_wait.as_secs()
                );
                eprintln!("windagent-runtime-host: {message}");
                return Err(VmOperationError::timeout(message));
            }
            tokio::time::sleep(VM_RESOURCES_RETRY_INTERVAL).await;
        }
    }

    /// Đặt tổng RAM guest (MiB) khi đang chạy. Bước host (`query_memory`/
    /// `set_plugged_memory`) gọi thẳng cổng quản lý bất kể có exec; bước guest
    /// (Add/Remove khối) đi đường rảnh hoặc exec control. Thứ tự an toàn do
    /// `memory_plan` quyết định: tăng = host trước rồi guest; giảm = guest
    /// trước, chỉ rút host khi guest thành công. Giữ resource lock trọn chuỗi
    /// query→cắm host→nạp guest để không xen với autoscale/thao tác tay khác.
    pub async fn set_memory(
        &self,
        owner_session_id: &str,
        total_mib: u64,
    ) -> Result<(), VmOperationError> {
        let lock = self.resource_lock(owner_session_id).await;
        let ops = RealMemoryOps {
            service: self,
            owner_session_id,
        };
        set_memory_serialized(lock.as_ref(), &ops, total_mib).await
    }

    /// Như [`Self::set_memory`] nhưng người gọi đã giữ resource lock của phiên
    /// (đường autoscale).
    async fn set_memory_under_lock(
        &self,
        owner_session_id: &str,
        total_mib: u64,
    ) -> Result<(), VmOperationError> {
        let ops = RealMemoryOps {
            service: self,
            owner_session_id,
        };
        run_memory_plan_with(&ops, total_mib).await
    }

    /// Chạy dịch vụ nền trong guest qua định tuyến rảnh/exec: khi đang có
    /// exec, yêu cầu đi qua control của exec mới nhất thay vì mở kết nối điều
    /// khiển thứ hai (sẽ giết exec).
    pub async fn start_service(
        &self,
        owner_session_id: &str,
        name: &str,
        script: &str,
    ) -> Result<(), VmOperationError> {
        self.start_service_with_env(owner_session_id, name, script, &[])
            .await
    }

    /// Như [`Self::start_service`] nhưng kèm biến môi trường riêng của dịch vụ
    /// (vd. token xác thực màn hình; không đưa vào dòng lệnh).
    pub async fn start_service_with_env(
        &self,
        owner_session_id: &str,
        name: &str,
        script: &str,
        env: &[(String, String)],
    ) -> Result<(), VmOperationError> {
        let request = ServiceRequest::start(windagent_vm::service_spec_with_env(name, script, env));
        let reply = self
            .apply_service_waiting(owner_session_id, request, VM_RESOURCES_LOCK_WAIT)
            .await?;
        if let ServiceReply::State(state) = reply {
            eprintln!(
                "windagent-runtime-host: service {name} trong {owner_session_id}: running={} pid={:?}",
                state.running, state.pid
            );
        }
        Ok(())
    }

    /// Dịch vụ nền `name` của phiên có đang chạy trong guest không
    /// (`ServiceRequest::List` qua định tuyến rảnh/exec).
    pub async fn service_running(
        &self,
        owner_session_id: &str,
        name: &str,
    ) -> Result<bool, VmOperationError> {
        self.service_running_waiting(owner_session_id, name, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    async fn service_running_waiting(
        &self,
        owner_session_id: &str,
        name: &str,
        lock_wait: Duration,
    ) -> Result<bool, VmOperationError> {
        let reply = self
            .apply_service_waiting(owner_session_id, ServiceRequest::List, lock_wait)
            .await?;
        match reply {
            ServiceReply::States(states) => Ok(states
                .iter()
                .any(|state| state.name == name && state.running)),
            _ => Err(VmOperationError::internal(
                "guest trả lời danh sách dịch vụ không hợp lệ".to_string(),
            )),
        }
    }

    /// Dừng dịch vụ nền trong guest (SIGTERM, sau 5 s thì SIGKILL) qua định
    /// tuyến rảnh/exec như [`Self::start_service`].
    pub async fn stop_service(
        &self,
        owner_session_id: &str,
        name: &str,
    ) -> Result<(), VmOperationError> {
        let request = ServiceRequest::stop(name, Duration::from_secs(5));
        self.apply_service_waiting(owner_session_id, request, VM_RESOURCES_LOCK_WAIT)
            .await?;
        Ok(())
    }

    async fn apply_service_waiting(
        &self,
        owner_session_id: &str,
        request: ServiceRequest,
        lock_wait: Duration,
    ) -> Result<ServiceReply, VmOperationError> {
        let retry_deadline = Instant::now() + lock_wait;
        loop {
            let lock = self.vm_lock(owner_session_id).await;
            if let Ok(_guard) = lock.try_lock() {
                let manager = Arc::clone(&self.manager);
                let sid = owner_session_id.to_string();
                let request = request.clone();
                return tokio::task::spawn_blocking(
                    move || -> Result<ServiceReply, Box<VmOperationError>> {
                        let status = manager
                            .status(&sid)
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))?;
                        if status.state != VmState::Running {
                            let message = format!(
                                "máy ảo phiên {sid} đang {} (chưa chạy)",
                                status.state.as_str()
                            );
                            eprintln!("windagent-runtime-host: dịch vụ VM thất bại: {message}");
                            return Err(Box::new(VmOperationError::not_found(message)));
                        }
                        manager
                            .apply_service_request(&sid, &request, VM_RESOURCES_OP_TIMEOUT)
                            .map_err(|e| Box::new(VmOperationError::from_vm(e)))
                    },
                )
                .await
                .map_err(|error| VmOperationError::join("tác vụ dịch vụ VM bị hủy", error))?
                .map_err(|error| *error);
            }
            if let Some(control) = self.exec_registry.latest_control(owner_session_id) {
                let deadline = Instant::now() + EXEC_RESOURCES_DEADLINE;
                let (reply, rx) = oneshot::channel();
                if control
                    .send(ExecRequest::Service {
                        request: request.clone(),
                        deadline,
                        reply,
                    })
                    .is_ok()
                {
                    match tokio::time::timeout(EXEC_CONTROL_TIMEOUT, rx).await {
                        Ok(Ok(Ok(reply))) => return Ok(reply),
                        Ok(Ok(Err(error))) => {
                            let message =
                                format!("dịch vụ VM phiên {owner_session_id} lỗi: {error}");
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::internal(message));
                        }
                        Ok(Err(_)) => {}
                        Err(_) => {
                            let message =
                                format!("dịch vụ VM phiên {owner_session_id} quá hạn chờ exec");
                            eprintln!("windagent-runtime-host: {message}");
                            return Err(VmOperationError::timeout(message));
                        }
                    }
                }
            }
            if Instant::now() >= retry_deadline {
                let message = format!(
                    "VM phiên {owner_session_id} đang bận đồng bộ, không chạy được dịch vụ trong {} s",
                    lock_wait.as_secs()
                );
                eprintln!("windagent-runtime-host: {message}");
                return Err(VmOperationError::timeout(message));
            }
            tokio::time::sleep(VM_RESOURCES_RETRY_INTERVAL).await;
        }
    }

    async fn persist_online_processors(&self, owner_session_id: &str, cpus: u32) {
        let manager = Arc::clone(&self.manager);
        let sid = owner_session_id.to_string();
        match tokio::task::spawn_blocking(move || manager.set_online_processors(&sid, Some(cpus)))
            .await
        {
            Ok(Ok(())) => {}
            Ok(Err(windagent_vm::VmError::NotFound(_))) => {}
            Ok(Err(error)) => eprintln!(
                "windagent-runtime-host: lưu online_processors={cpus} cho VM {owner_session_id} lỗi: {error}"
            ),
            Err(error) => eprintln!(
                "windagent-runtime-host: tác vụ lưu online_processors cho VM {owner_session_id} bị hủy: {error}"
            ),
        }
    }

    /// Bật vòng tự co giãn vCPU cho phiên nếu VM đang chạy và chưa có vòng nào.
    pub async fn start_autoscale_watch(self: &Arc<Self>, session_id: &str) {
        {
            let tasks = self.autoscale_tasks.lock().await;
            if let Some((_, token)) = tasks.get(session_id)
                && !token.is_cancelled()
            {
                return;
            }
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let running = tokio::task::spawn_blocking(move || {
            manager
                .status(&sid)
                .map(|status| status.state == VmState::Running)
                .unwrap_or(false)
        })
        .await
        .unwrap_or(false);
        if !running {
            return;
        }
        let id = self.next_autoscale_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = CancellationToken::new();
        {
            let mut tasks = self.autoscale_tasks.lock().await;
            if let Some((_, existing)) = tasks.get(session_id)
                && !existing.is_cancelled()
            {
                return;
            }
            if let Some((_, old)) = tasks.insert(session_id.to_string(), (id, token.clone())) {
                old.cancel();
            }
        }
        let service = Arc::clone(self);
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        tokio::spawn(async move {
            autoscale_loop(Arc::clone(&service), manager, sid.clone(), token).await;
            let mut tasks = service.autoscale_tasks.lock().await;
            if let Some((stored_id, _)) = tasks.get(&sid)
                && *stored_id == id
            {
                tasks.remove(&sid);
            }
        });
    }

    /// Dừng vòng tự co giãn vCPU của phiên (khi VM dừng/xóa).
    pub async fn stop_autoscale(&self, session_id: &str) {
        if let Some((_, token)) = self.autoscale_tasks.lock().await.get(session_id) {
            token.cancel();
        }
    }

    /// Bật vòng tự co giãn tài nguyên cho AgentVm dùng chung nếu máy ảo đang
    /// chạy và chưa có vòng nào (G7 P9b). Vòng đọc tổng tải máy ảo, cắm nóng
    /// vCPU online/RAM theo cấu hình `agent_vm.autoscale_*` mà không boot lại.
    pub async fn start_agent_vm_autoscale(self: &Arc<Self>, vm_name: &str) {
        let running = self
            .agent_vm
            .status(vm_name)
            .await
            .map(|status| status.state == VmState::Running)
            .unwrap_or(false);
        if !running {
            return;
        }
        {
            let tasks = self.agent_autoscale_tasks.lock().await;
            if let Some((_, token)) = tasks.get(vm_name)
                && !token.is_cancelled()
            {
                return;
            }
        }
        let id = self.next_autoscale_id.fetch_add(1, Ordering::Relaxed) + 1;
        let token = CancellationToken::new();
        {
            let mut tasks = self.agent_autoscale_tasks.lock().await;
            if let Some((_, existing)) = tasks.get(vm_name)
                && !existing.is_cancelled()
            {
                return;
            }
            if let Some((_, old)) = tasks.insert(vm_name.to_string(), (id, token.clone())) {
                old.cancel();
            }
        }
        let weak = Arc::downgrade(self);
        let vm = vm_name.to_string();
        tokio::spawn(async move {
            let ops: Arc<dyn AgentVmAutoscaleOps> = Arc::new(WeakAgentVmAutoscaleOps {
                service: weak.clone(),
                vm_name: vm.clone(),
            });
            agent_vm_autoscale_loop(ops, token).await;
            if let Some(service) = weak.upgrade() {
                let mut tasks = service.agent_autoscale_tasks.lock().await;
                if let Some((stored_id, _)) = tasks.get(&vm)
                    && *stored_id == id
                {
                    tasks.remove(&vm);
                }
            }
        });
    }

    /// Dừng vòng tự co giãn tài nguyên của AgentVm (khi dừng máy ảo).
    pub async fn stop_agent_vm_autoscale(&self, vm_name: &str) {
        if let Some((_, token)) = self.agent_autoscale_tasks.lock().await.get(vm_name) {
            token.cancel();
        }
    }

    /// Chạy một lệnh qua daemon guestd (không giữ `vm_lock` trong lúc chạy):
    /// nhận event output/exit, xử lý hủy (SIGTERM→SIGKILL sau 2 s), timeout,
    /// stdin và yêu cầu điều khiển từ `ExecRegistry`.
    async fn exec_via_guestd(
        &self,
        session_id: &str,
        spawn: SpawnRequest,
        timeout: Duration,
        progress: Option<tokio::sync::mpsc::Sender<OutputPreview>>,
        cancel: CancellationToken,
        mut control: Option<tokio::sync::mpsc::UnboundedReceiver<ExecRequest>>,
    ) -> Result<VmExecOutcome, String> {
        let started = Instant::now();
        let mut handle = self
            .guestd
            .spawn(session_id, spawn)
            .await
            .map_err(guestd_spawn_error)?;
        let exec_id = handle.exec_id.clone();
        let deadline = started + timeout;
        let mut out: Vec<u8> = Vec::new();
        let mut err_out: Vec<u8> = Vec::new();
        let mut captured = 0usize;
        let mut truncated = false;
        let mut cancelled = false;
        let mut user_cancelled = false;
        let mut timed_out = false;
        let mut kill_at: Option<Instant> = None;
        let mut kill_sent = false;
        let mut give_up_at: Option<Instant> = None;
        let mut live = LiveTail::new(Instant::now());
        let (mut out_text, mut err_text) = (Vec::new(), Vec::new());
        let mut next_tick = Instant::now() + PROGRESS_INTERVAL;
        loop {
            if !cancelled && cancel.is_cancelled() {
                cancelled = true;
                let _ = self.guestd.signal(session_id, &exec_id, Signal::Term).await;
                if kill_at.is_none() {
                    kill_at = Some(Instant::now() + GUESTD_KILL_DELAY);
                }
            }
            if !cancelled && !user_cancelled && !timed_out && Instant::now() >= deadline {
                timed_out = true;
                let _ = self.guestd.signal(session_id, &exec_id, Signal::Term).await;
                if kill_at.is_none() {
                    kill_at = Some(Instant::now() + GUESTD_KILL_DELAY);
                }
            }
            if let Some(at) = kill_at
                && !kill_sent
                && Instant::now() >= at
            {
                let _ = self.guestd.signal(session_id, &exec_id, Signal::Kill).await;
                kill_sent = true;
                give_up_at = Some(Instant::now() + GUESTD_GIVE_UP);
            }
            if let Some(at) = give_up_at
                && Instant::now() >= at
            {
                return Ok(VmExecOutcome {
                    exit_code: None,
                    sync_note: None,
                    stdout: out,
                    stderr: err_out,
                    truncated,
                    timed_out,
                    cancelled,
                    user_cancelled,
                    rejected: false,
                    duration: started.elapsed(),
                });
            }
            let control_req = async {
                match control.as_mut() {
                    Some(receiver) => receiver.recv().await,
                    None => std::future::pending::<Option<ExecRequest>>().await,
                }
            };
            tokio::select! {
                biased;
                () = cancel.cancelled(), if !cancelled => {}
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)), if !cancelled && !user_cancelled && !timed_out => {}
                request = control_req => {
                    if let Some(request) = request {
                        match request {
                            ExecRequest::Cancel { reply } => {
                                let ok = self
                                    .guestd
                                    .signal(session_id, &exec_id, Signal::Term)
                                    .await
                                    .is_ok();
                                if ok {
                                    user_cancelled = true;
                                    if kill_at.is_none() {
                                        kill_at = Some(Instant::now() + GUESTD_KILL_DELAY);
                                    }
                                }
                                let _ = reply.send(ok);
                            }
                            ExecRequest::Stdin { data, close, deadline, reply } => {
                                let result = if Instant::now() >= deadline {
                                    Ok((0usize, true))
                                } else {
                                    let remaining = deadline.saturating_duration_since(Instant::now());
                                    match tokio::time::timeout(
                                        remaining,
                                        self.guestd.write_stdin(session_id, &exec_id, &data, close),
                                    ).await {
                                        Err(_) => Ok((0usize, true)),
                                        Ok(Ok(())) => Ok((data.len(), !close)),
                                        Ok(Err(GuestdError::Rejected(error)))
                                            if error.code == GuestdErrorCode::InvalidArgument =>
                                        {
                                            Ok((0usize, false))
                                        }
                                        Ok(Err(error)) => Err(error.to_string()),
                                    }
                                };
                                let _ = reply.send(result);
                            }
                            ExecRequest::Resources { reply, .. } => {
                                let _ = reply.send(Err(
                                    "Lệnh đang chạy qua daemon guest; tài nguyên phải đổi qua đường rảnh, không qua exec này."
                                        .to_string(),
                                ));
                            }
                            ExecRequest::Service { reply, .. } => {
                                let _ = reply.send(Err(
                                    "Lệnh đang chạy qua daemon guest; dịch vụ phải gọi qua đường rảnh, không qua exec này."
                                        .to_string(),
                                ));
                            }
                        }
                    }
                }
                event = handle.next_event() => {
                    match event {
                        Some(ExecEvent::Output { stream, data, .. }) => {
                            live.push(&data);
                            let pending = match stream {
                                Stream::Stdout => &mut out_text,
                                Stream::Stderr => &mut err_text,
                            };
                            pending.extend_from_slice(&data);
                            let text = take_text(pending);
                            if !text.is_empty() {
                                let _ = self.exec_output_tx.send((
                                    session_id.to_string(),
                                    exec_id.clone(),
                                    text,
                                ));
                            }
                            captured = captured.saturating_add(data.len());
                            if captured <= MAX_COLLECT_BYTES {
                                match stream {
                                    Stream::Stdout => out.extend_from_slice(&data),
                                    Stream::Stderr => err_out.extend_from_slice(&data),
                                }
                            } else {
                                truncated = true;
                            }
                        }
                        Some(ExecEvent::Exit(exit)) => {
                            if exit.timed_out {
                                timed_out = true;
                            }
                            return Ok(VmExecOutcome {
                                exit_code: exit.code,
                                sync_note: None,
                                stdout: out,
                                stderr: err_out,
                                truncated,
                                timed_out,
                                cancelled,
                                user_cancelled,
                                rejected: false,
                                duration: started.elapsed(),
                            });
                        }
                        Some(ExecEvent::Lost { reason }) => {
                            return Err(format!(
                                "Mất kết nối daemon guest trong máy ảo khi lệnh đang chạy: {reason}. Lệnh không được tự chạy lại."
                            ));
                        }
                        None => {
                            return Err(
                                "Mất kết nối daemon guest trong máy ảo khi lệnh đang chạy. Lệnh không được tự chạy lại."
                                    .to_string(),
                            );
                        }
                    }
                }
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(next_tick)) => {
                    next_tick = Instant::now() + PROGRESS_INTERVAL;
                    if let Some(preview) = live.tick(Instant::now())
                        && let Some(tx) = &progress
                    {
                        let _ = tx.try_send(preview);
                    }
                }
            }
        }
    }

    /// Đồng bộ trước mỗi exec (H2): hợp nhất host→work theo manifest rồi
    /// đẩy xuống guest để lệnh trong VM thấy các sửa đổi bằng công cụ tệp.
    async fn sync_before_exec(
        &self,
        session_id: &str,
        workspace_root: &Path,
    ) -> Result<(), String> {
        if self.guestd_connected(session_id) {
            self.sync_host_to_vm_guestd(session_id, workspace_root, VmSyncTrigger::Exec)
                .await
        } else {
            self.sync_host_to_vm(session_id, workspace_root, VmSyncTrigger::Exec)
                .await
        }
    }

    /// Đồng bộ sau mỗi exec (H2): guest → `work\` để host nhìn thấy thay đổi
    /// mới nhất ngay trong cùng lượt (vm/status, import, lượt kế tiếp).
    async fn sync_after_exec(&self, session_id: &str) -> Result<(), String> {
        if self.guestd_connected(session_id) {
            self.sync_vm_to_work_guestd(session_id, VmSyncTrigger::Exec)
                .await
        } else {
            self.sync_vm_to_work(session_id, VmSyncTrigger::Exec).await
        }
    }

    /// Hợp nhất host→work→guest và ghi nhật ký đồng bộ (kể cả khi lỗi).
    async fn sync_host_to_vm(
        &self,
        session_id: &str,
        workspace_root: &Path,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let result: Result<SyncOutcome, String> = match tokio::task::spawn_blocking(move || {
            merge_and_push_sync(&manager, &sid, &ws_root)
        })
        .await
        {
            Ok(inner) => inner,
            Err(e) => Err(format!("tác vụ đồng bộ vào VM bị hủy: {e}")),
        };
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::HostToVm,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    /// Đồng bộ guest→`work\` và ghi nhật ký đồng bộ (kể cả khi lỗi).
    async fn sync_vm_to_work(
        &self,
        session_id: &str,
        trigger: VmSyncTrigger,
    ) -> Result<(), String> {
        let started = Instant::now();
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result: Result<SyncOutcome, String> = match tokio::task::spawn_blocking(move || {
            sync_guest_to_work_with_counts(&manager, &sid)
        })
        .await
        {
            Ok(inner) => inner,
            Err(e) => Err(format!("tác vụ đồng bộ từ VM bị hủy: {e}")),
        };
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                outcome.files_changed,
                outcome.files_deleted,
                outcome.conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::VmToWork,
                trigger,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|_| ())
    }

    /// Ghi một mục nhật ký đồng bộ cho phiên.
    #[allow(clippy::too_many_arguments)]
    fn record_sync(
        &self,
        session_id: &str,
        direction: VmSyncDirection,
        trigger: VmSyncTrigger,
        files_changed: u64,
        files_deleted: u64,
        conflicts: Vec<String>,
        duration: Duration,
        error: Option<String>,
    ) {
        let entry = VmSyncEntry {
            at_ms: SafeU64::saturating(now_ms()),
            direction,
            trigger,
            files_changed: SafeU64::saturating(files_changed),
            files_deleted: SafeU64::saturating(files_deleted),
            conflicts,
            duration_ms: SafeU64::saturating(duration_ms(duration)),
            error,
        };
        let _ = self.sync_tx.send((session_id.to_string(), entry.clone()));
        self.sync_logs.push(session_id, entry);
    }

    /// Nhật ký đồng bộ của phiên, mới trước; `limit` được kẹp về 1..=500.
    #[must_use]
    pub fn sync_log(&self, session_id: &str, limit: u64) -> Vec<VmSyncEntry> {
        let capped = usize::try_from(limit.clamp(1, SYNC_LOG_CAP as u64)).unwrap_or(100);
        self.sync_logs.entries(session_id, capped)
    }

    async fn write_gateway_file(&self, session_id: &SessionId) {
        // Đồng bộ ở đây: thư mục work nhỏ, gọi từ đường async nhưng rẻ.
        let Ok(paths) = self.manager.paths(session_id.as_str()) else {
            return;
        };
        // Thư mục phiên phải là riêng tư TRƯỚC khi tạo bất kỳ thư mục con nào
        // bằng create_dir_all (ACL kế thừa làm nvx từ chối VmDir — đo thật E2E).
        if paths.create_dirs().is_err() {
            return;
        }
        let dir = paths.work_dir().join(".windagent");
        if std::fs::create_dir_all(&dir).is_err() {
            return;
        }
        // Chờ lock lease thay vì bỏ ghi khi lock đang bận (R1).
        let lease_info = {
            let map = self.leases.lock().await;
            map.get(session_id.as_str())
                .map(|lease| (lease.port(), lease.token().to_string()))
        };
        if let Some((port, token)) = lease_info {
            let body = serde_json::json!({
                "base_url": format!("http://{GUEST_GATEWAY_HOST}:{port}"),
                "token": token,
                "note": "Gateway loopback của host; khóa API thật không nằm trong máy ảo.",
            });
            let _ = std::fs::write(
                dir.join("gateway.json"),
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            );
        }
    }

    async fn start_quota_watch(
        self: &Arc<Self>,
        session_id: &str,
        limit_mib: u64,
        host: std::sync::Weak<Machines>,
    ) {
        let sid = session_id.to_string();
        let manager = Arc::clone(&self.manager);
        let guestd = self.guestd.clone();
        let service = Arc::downgrade(self);
        let token = CancellationToken::new();
        {
            let mut map = self.quota_tasks.lock().await;
            if let Some(old) = map.insert(sid.clone(), token.clone()) {
                old.cancel();
            }
        }
        let limit_bytes = limit_mib * 1024 * 1024;
        let notices = Arc::clone(&self.notices);
        tokio::spawn(async move {
            let mut warned = false;
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_secs(2)) => {}
                }
                let sid2 = sid.clone();
                let mgr = Arc::clone(&manager);
                let decision =
                    tokio::task::spawn_blocking(move || mgr.quota(&sid2, limit_bytes)).await;
                let decision = match decision {
                    Ok(Ok(d)) => d,
                    _ => continue,
                };
                match decision {
                    QuotaDecision::Exceeded(used) => {
                        eprintln!(
                            "windagent-runtime-host: VM {sid} vượt hạn work {used} > {limit_bytes} byte — kill máy ảo"
                        );
                        // M3: báo rõ cho exec kế tiếp + vm/status thay vì lỗi khó hiểu.
                        notices.lock().await.insert(
                            sid.clone(),
                            format!(
                                "Máy ảo đã bị dừng do vượt hạn dung lượng thư mục chia sẻ (đã dùng {used} byte, hạn {limit_bytes} byte). Hãy xóa bớt tệp trong máy ảo hoặc tăng hạn mức rồi tạo lại phiên."
                            ),
                        );
                        if let Some(service) = service.upgrade() {
                            service.note_intentional_stop(&sid);
                        }
                        let sid3 = sid.clone();
                        let _ = tokio::task::spawn_blocking(move || manager.kill(&sid3)).await;
                        if let Some(service) = service.upgrade() {
                            service.close_display(&sid).await;
                            if let Some(host) = host.upgrade()
                                && let Some(actor) = host.session(&SessionId::from(sid.as_str()))
                            {
                                actor.session.set_gui_input_blocked(None);
                            }
                            service.close_all_terminals(&sid).await;
                        }
                        guestd.unregister_session(&sid).await;
                        break;
                    }
                    QuotaDecision::Warn(used) => {
                        if !warned {
                            warned = true;
                            eprintln!(
                                "windagent-runtime-host: VM {sid} dung lượng work đã dùng {used}/{limit_bytes} byte"
                            );
                        }
                    }
                    QuotaDecision::Within => warned = false,
                }
            }
        });
    }

    /// Nhập thay đổi từ `work\` về workspace thật qua ChangeSet (M1): dựng
    /// changeset bằng `ChangeSetDraft` và `Workspace::commit` (journal +
    /// checkpoint + review/undo như các sửa đổi bằng công cụ tệp), ba chiều
    /// theo `import_plan`. Tệp binary/quá lớn không nhập được dạng text được
    /// tính là xung đột chứ không âm thầm bỏ qua.
    pub async fn import_from_work(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
    ) -> Result<ImportReport, String> {
        self.import_from_work_waiting(session_id, workspace, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    async fn import_from_work_waiting(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        lock_wait: Duration,
    ) -> Result<ImportReport, String> {
        let started = Instant::now();
        let result = self
            .import_from_work_inner(session_id, workspace, lock_wait)
            .await;
        self.record_import(session_id, VmSyncTrigger::User, &result, started.elapsed());
        result
    }

    /// Ghi nhật ký đồng bộ cho một lần nhập `work\` → workspace.
    fn record_import(
        &self,
        session_id: &str,
        trigger: VmSyncTrigger,
        result: &Result<ImportReport, String>,
        duration: Duration,
    ) {
        match result {
            Ok(report) => self.record_sync(
                session_id,
                VmSyncDirection::Import,
                trigger,
                report.copied,
                report.deleted,
                report.conflicts.clone(),
                duration,
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::Import,
                trigger,
                0,
                0,
                Vec::new(),
                duration,
                Some(error.clone()),
            ),
        }
    }

    async fn import_from_work_inner(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        lock_wait: Duration,
    ) -> Result<ImportReport, String> {
        let _guard = self.lock_vm_waiting(session_id, lock_wait).await?;
        // Kéo guest → work không ghi mục VmToWork riêng: bên gọi ghi đúng một
        // mục `Import` cho cả lần nhập (lỗi kéo cũng thành lỗi của Import).
        if self.guestd_connected(session_id) {
            self.pull_guest_changes_guestd(session_id).await?;
        } else {
            let manager = Arc::clone(&self.manager);
            let sid = session_id.to_string();
            tokio::task::spawn_blocking(move || sync_guest_to_work_with_counts(&manager, &sid))
                .await
                .map_err(|e| format!("tác vụ đồng bộ từ VM bị hủy: {e}"))??;
        }
        self.import_locked(session_id, workspace, None).await
    }

    /// Bên gọi đã giữ khóa VM và đồng bộ guest → work thành công.
    async fn import_locked(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        origin: Option<&ImportOrigin>,
    ) -> Result<ImportReport, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
            let paths = manager
                .paths(&sid)
                .map_err(|e| format!("import_plan: {e}"))?;
            let plan = manager
                .import_plan(&sid, &ws_root)
                .map_err(|e| format!("import_plan: {e}"))?;
            let work_dir = paths.work_dir();
            let mut built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )
            .map_err(|e| format!("build_draft: {e}"))?;
            built.reasons.extend(plan.conflict_reasons);
            Ok(built)
        })
        .await
        .map_err(|e| {
            format!("import_plan/build_draft: tác vụ dựng changeset nhập VM bị hủy: {e}")
        })??;
        self.finish_import(session_id, workspace, origin, built)
            .await
    }

    /// Như `import_locked` nhưng chỉ nhập các đường dẫn scan liệt kê
    /// (`import_plan_for`): envelope đã chép đúng các tệp đó về `work\`
    /// trong cùng exec nên không cần `sync_guest_to_work` nữa. Bên gọi đã
    /// giữ khóa VM.
    async fn import_locked_paths(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        origin: Option<&ImportOrigin>,
        changes: &windagent_vm::manifest::GuestChanges,
    ) -> Result<ImportReport, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        let changes = changes.clone();
        let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
            let paths = manager
                .paths(&sid)
                .map_err(|e| format!("import_plan_for: {e}"))?;
            let plan = manager
                .import_plan_for(&sid, &ws_root, &changes)
                .map_err(|e| format!("import_plan_for: {e}"))?;
            let work_dir = paths.work_dir();
            let mut built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )
            .map_err(|e| format!("build_draft: {e}"))?;
            built.reasons.extend(plan.conflict_reasons);
            Ok(built)
        })
        .await
        .map_err(|e| {
            format!("import_plan_for/build_draft: tác vụ dựng changeset nhập VM bị hủy: {e}")
        })??;
        self.finish_import(session_id, workspace, origin, built)
            .await
    }

    /// Commit changeset đã dựng (nếu có op nào áp được), đánh dấu manifest
    /// và ghi xung đột — phần đuôi dùng chung của nhập toàn phần và nhập
    /// theo scan.
    async fn finish_import(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        origin: Option<&ImportOrigin>,
        built: ImportBuild,
    ) -> Result<ImportReport, String> {
        let sid_for_mark = session_id.to_string();
        let ImportBuild {
            draft,
            copied,
            deleted,
            conflicts,
            reasons,
        } = built;
        if !copied.is_empty() || !deleted.is_empty() {
            let mut changeset = draft.build().map_err(|e| format!("build_draft: {e}"))?;
            if let Some(origin) = origin {
                changeset.turn_id = Some(origin.turn_id.clone());
                changeset.tool_call_id = Some(origin.tool_call_id.clone());
            }
            workspace
                .commit(changeset)
                .await
                .map_err(|e| format!("commit ({}): {e}", workspace.root().display()))?;
        }
        let manager2 = Arc::clone(&self.manager);
        let copied2 = copied.clone();
        let deleted2 = deleted.clone();
        let conflicts2 = conflicts.clone();
        tokio::task::spawn_blocking(move || -> Result<(), String> {
            manager2
                .mark_imported(&sid_for_mark, &copied2, &deleted2)
                .map_err(|e| format!("mark_imported: {e}"))?;
            manager2
                .record_conflicts(&sid_for_mark, &conflicts2)
                .map_err(|e| format!("mark_imported/record_conflicts: {e}"))?;
            Ok(())
        })
        .await
        .map_err(|e| format!("mark_imported: tác vụ đánh dấu nhập VM bị hủy: {e}"))??;
        Ok(ImportReport {
            copied: copied.len() as u64,
            deleted: deleted.len() as u64,
            conflicts,
            reasons,
        })
    }

    /// Giải quyết một xung đột đồng bộ (M1/P3): giữ bản guest thì nhập đúng
    /// đường dẫn đó qua ChangeSet; giữ bản host thì chép bản host vào `work\`
    /// (bỏ bản guest). Trả false nếu đường dẫn không còn xung đột/không tìm thấy.
    pub async fn resolve_conflict(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        path: &str,
        keep_guest: bool,
    ) -> Result<bool, String> {
        let started = Instant::now();
        let result = self
            .resolve_conflict_inner(session_id, workspace, path, keep_guest)
            .await;
        match &result {
            Ok(outcome) => self.record_sync(
                session_id,
                VmSyncDirection::Resolve,
                VmSyncTrigger::User,
                outcome.files_changed,
                outcome.files_deleted,
                Vec::new(),
                started.elapsed(),
                None,
            ),
            Err(error) => self.record_sync(
                session_id,
                VmSyncDirection::Resolve,
                VmSyncTrigger::User,
                0,
                0,
                Vec::new(),
                started.elapsed(),
                Some(error.clone()),
            ),
        }
        result.map(|outcome| outcome.resolved)
    }

    async fn resolve_conflict_inner(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
        path: &str,
        keep_guest: bool,
    ) -> Result<ResolveOutcome, String> {
        if !safe_relative_path(path) {
            return Err(format!("đường dẫn xung đột không hợp lệ: {path}"));
        }
        let lock = self.vm_lock(session_id).await;
        let _guard = lock.lock().await;
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let rel = path.to_string();
        let ws_root = workspace.root().to_path_buf();
        let sid_for_mark = sid.clone();
        let sid_typed = windagent_protocol::v3::SessionId::from(sid.as_str());
        let ws_clone = Arc::clone(workspace);
        if keep_guest {
            // Nhập đúng một đường dẫn qua changeset.
            let built = tokio::task::spawn_blocking(move || -> Result<ImportBuild, String> {
                manager
                    .sync_guest_to_work(&sid)
                    .map_err(|e| e.to_string())?;
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let work_dir = paths.work_dir();
                let src = work_dir.join(&rel);
                let (to_copy, to_delete) = if src.symlink_metadata().is_ok() {
                    (vec![rel.clone()], Vec::new())
                } else {
                    (Vec::new(), vec![rel.clone()])
                };
                build_import_draft(
                    &ws_clone,
                    sid_typed,
                    &work_dir,
                    &to_copy,
                    &to_delete,
                    Vec::new(),
                )
            })
            .await
            .map_err(|e| format!("tác vụ giải quyết xung đột bị hủy: {e}"))??;
            let ImportBuild {
                draft,
                copied,
                deleted,
                ..
            } = built;
            if copied.is_empty() && deleted.is_empty() {
                return Ok(ResolveOutcome {
                    resolved: false,
                    files_changed: 0,
                    files_deleted: 0,
                });
            }
            let files_changed = copied.len() as u64;
            let files_deleted = deleted.len() as u64;
            let changeset = draft.build().map_err(|e| e.to_string())?;
            workspace
                .commit(changeset)
                .await
                .map_err(|e| e.to_string())?;
            let manager2 = Arc::clone(&self.manager);
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                manager2
                    .mark_imported(&sid_for_mark, &copied, &deleted)
                    .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("tác vụ đánh dấu giải quyết xung đột bị hủy: {e}"))??;
            Ok(ResolveOutcome {
                resolved: true,
                files_changed,
                files_deleted,
            })
        } else {
            // Giữ bản host: chép workspace → work\ (hoặc xóa work nếu host không có).
            let path_owned = path.to_string();
            let result = tokio::task::spawn_blocking(move || -> Result<Vec<String>, String> {
                let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
                let work_dir = paths.work_dir();
                let host_now = windagent_vm::manifest::file_sig(
                    &ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                );
                let dst = work_dir.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR));
                match host_now {
                    Some(_) => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst).map_err(|e| e.to_string())?;
                        }
                        if let Some(parent) = dst.parent() {
                            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                        }
                        std::fs::copy(
                            ws_root.join(path_owned.replace('/', std::path::MAIN_SEPARATOR_STR)),
                            &dst,
                        )
                        .map_err(|e| e.to_string())?;
                        Ok(vec![path_owned.clone()])
                    }
                    None => {
                        if let Ok(meta) = std::fs::symlink_metadata(&dst)
                            && !meta.is_dir()
                        {
                            std::fs::remove_file(&dst).map_err(|e| e.to_string())?;
                        }
                        Ok(Vec::new())
                    }
                }
            })
            .await
            .map_err(|e| format!("tác vụ giữ bản host bị hủy: {e}"))??;
            let files_changed = result.len() as u64;
            let files_deleted = u64::from(result.is_empty());
            let manager2 = Arc::clone(&self.manager);
            let sid2 = session_id.to_string();
            let rel2 = path.to_string();
            tokio::task::spawn_blocking(move || -> Result<(), String> {
                if result.is_empty() {
                    manager2
                        .mark_imported(&sid2, &[], &[rel2])
                        .map_err(|e| e.to_string())
                } else {
                    manager2
                        .mark_imported(&sid2, &result, &[])
                        .map_err(|e| e.to_string())
                }
            })
            .await
            .map_err(|e| format!("tác vụ đánh dấu giữ bản host bị hủy: {e}"))??;
            Ok(ResolveOutcome {
                resolved: true,
                files_changed,
                files_deleted,
            })
        }
    }

    /// Xuất thay đổi guest → `work\` theo yêu cầu người dùng, trả số mục
    /// thay đổi trong `work\` và ghi nhật ký đồng bộ (kể cả khi lỗi).
    pub async fn export_to_work(&self, session_id: &str) -> Result<u64, windagent_vm::VmError> {
        self.export_to_work_waiting(session_id, VM_RESOURCES_LOCK_WAIT)
            .await
    }

    async fn export_to_work_waiting(
        &self,
        session_id: &str,
        lock_wait: Duration,
    ) -> Result<u64, windagent_vm::VmError> {
        let started = Instant::now();
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let result: Result<(u64, u64, u64, Vec<String>), windagent_vm::VmError> =
            match self.lock_vm_waiting(session_id, lock_wait).await {
                Ok(_guard) => match tokio::task::spawn_blocking(
                    move || -> Result<(u64, u64, u64, Vec<String>), windagent_vm::VmError> {
                        manager.sync_guest_to_work(&sid)?;
                        let changes = manager.work_changes(&sid).unwrap_or_default();
                        let total = changes.len() as u64;
                        let files_deleted = changes
                            .iter()
                            .filter(|change| change.kind == WorkChangeKind::Deleted)
                            .count() as u64;
                        let files_changed = total.saturating_sub(files_deleted);
                        let conflicts = manager.manifest_conflicts(&sid);
                        Ok((total, files_changed, files_deleted, conflicts))
                    },
                )
                .await
                {
                    Ok(inner) => inner,
                    Err(e) => Err(windagent_vm::VmError::Nvx {
                        kind: None,
                        message: format!("tác vụ xuất VM bị hủy: {e}"),
                    }),
                },
                Err(message) => Err(windagent_vm::VmError::Nvx {
                    kind: None,
                    message,
                }),
            };
        match &result {
            Ok((_, changed, deleted, conflicts)) => self.record_sync(
                session_id,
                VmSyncDirection::Export,
                VmSyncTrigger::User,
                *changed,
                *deleted,
                conflicts.clone(),
                started.elapsed(),
                None,
            ),
            Err(e) => {
                let message = e.to_string();
                eprintln!("windagent-runtime-host: xuất thay đổi VM về work lỗi: {message}");
                self.record_sync(
                    session_id,
                    VmSyncDirection::Export,
                    VmSyncTrigger::User,
                    0,
                    0,
                    Vec::new(),
                    started.elapsed(),
                    Some(message),
                );
            }
        }
        result.map(|(total, _, _, _)| total)
    }

    /// Liệt kê thay đổi `work\` như một lần Import sẽ mang vào workspace, kèm
    /// xung đột — chạy khô `import_plan` + `build_import_draft`, không ghi gì
    /// và KHÔNG boot/đồng bộ máy ảo (đọc `work\` như lần đồng bộ gần nhất).
    pub async fn changes_preview(
        &self,
        session_id: &str,
        workspace: &Arc<windagent_workspace::Workspace>,
    ) -> Result<Vec<VmFileChange>, String> {
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let sid_typed = windagent_protocol::v3::SessionId::from(session_id);
        let ws_root = workspace.root().to_path_buf();
        let ws_clone = Arc::clone(workspace);
        tokio::task::spawn_blocking(move || -> Result<Vec<VmFileChange>, String> {
            let paths = manager.paths(&sid).map_err(|e| e.to_string())?;
            let work_dir = paths.work_dir();
            if !work_dir.is_dir() {
                return Ok(Vec::new());
            }
            let (plan, work_changes) = manager
                .import_plan_with_changes(&sid, &ws_root)
                .map_err(|e| e.to_string())?;
            let work_kinds: HashMap<String, WorkChangeKind> = work_changes
                .into_iter()
                .map(|change| (change.path, change.kind))
                .collect();
            let built = build_import_draft(
                &ws_clone,
                sid_typed,
                &work_dir,
                &plan.to_copy,
                &plan.to_delete,
                plan.conflicts,
            )?;
            let host_exists = |rel: &str| {
                ws_root
                    .join(rel.replace('/', std::path::MAIN_SEPARATOR_STR))
                    .symlink_metadata()
                    .map(|meta| {
                        meta.is_file() && !meta.file_type().is_symlink() && !is_reparse(&meta)
                    })
                    .unwrap_or(false)
            };
            let guest_size = |rel: &str| -> Option<u64> {
                let meta = std::fs::symlink_metadata(
                    work_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR)),
                )
                .ok()?;
                if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
                    None
                } else {
                    Some(meta.len())
                }
            };
            let mut files: Vec<VmFileChange> = Vec::new();
            for rel in &built.copied {
                let change = if host_exists(rel) {
                    VmFileChangeKind::Modified
                } else {
                    VmFileChangeKind::Added
                };
                files.push(VmFileChange {
                    path: rel.clone(),
                    change,
                    conflict: false,
                    guest_size: guest_size(rel).map(SafeU64::saturating),
                });
            }
            for rel in &built.deleted {
                files.push(VmFileChange {
                    path: rel.clone(),
                    change: VmFileChangeKind::Deleted,
                    conflict: false,
                    guest_size: None,
                });
            }
            for rel in &built.conflicts {
                let change = match work_kinds.get(rel) {
                    Some(WorkChangeKind::Added) => VmFileChangeKind::Added,
                    Some(WorkChangeKind::Modified) => VmFileChangeKind::Modified,
                    Some(WorkChangeKind::Deleted) => VmFileChangeKind::Deleted,
                    None if guest_size(rel).is_some() => VmFileChangeKind::Modified,
                    None => VmFileChangeKind::Deleted,
                };
                files.push(VmFileChange {
                    path: rel.clone(),
                    change,
                    conflict: true,
                    guest_size: guest_size(rel).map(SafeU64::saturating),
                });
            }
            files.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(files)
        })
        .await
        .map_err(|e| format!("tác vụ tính thay đổi VM bị hủy: {e}"))?
    }

    /// Nội dung hai phía cho một đường dẫn tương đối (workspace thật và
    /// `work\`) để UI dựng diff; không đi theo symlink/reparse, cắt ở 1 MiB
    /// hoặc báo nhị phân.
    pub async fn diff_files(
        &self,
        session_id: &str,
        workspace_root: &Path,
        path: &str,
    ) -> Result<VmDiffResult, ErrorCode> {
        if !valid_diff_path(path) {
            return Err(ErrorCode::InvalidParams);
        }
        let manager = Arc::clone(&self.manager);
        let sid = session_id.to_string();
        let ws_root = workspace_root.to_path_buf();
        let rel = path.to_string();
        tokio::task::spawn_blocking(move || build_vm_diff(&manager, &sid, &ws_root, &rel))
            .await
            .map_err(|e| {
                eprintln!("windagent-runtime-host: tác vụ đọc diff VM bị hủy: {e}");
                ErrorCode::Internal
            })?
            .map_err(|e| {
                eprintln!("windagent-runtime-host: đọc diff VM lỗi: {e}");
                ErrorCode::Internal
            })
    }

    /// Như [`Self::diff_files`] cho phiên máy ảo dùng chung: bản guest đọc từ
    /// `/agents/<sid>/work` trong guest qua `guestd` (tối đa 1 MiB).
    pub async fn shared_diff_files(
        &self,
        vm_name: &str,
        session_id: &str,
        workspace_root: &Path,
        path: &str,
    ) -> Result<VmDiffResult, ErrorCode> {
        if !valid_diff_path(path) {
            return Err(ErrorCode::InvalidParams);
        }
        let host_path = workspace_root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR));
        let host = if ancestors_are_plain_dirs(workspace_root, path) {
            read_diff_side(&host_path).map_err(|error| {
                eprintln!("windagent-runtime-host: đọc diff host lỗi: {error}");
                ErrorCode::Internal
            })?
        } else {
            DiffSide::Missing
        };
        let guest = match self
            .agent_vm
            .read_session_file(vm_name, session_id, path)
            .await
            .map_err(|error| {
                eprintln!("windagent-runtime-host: đọc diff guest dùng chung lỗi: {error}");
                ErrorCode::Internal
            })? {
            crate::vm::agent::SessionFileContent::Missing => DiffSide::Missing,
            crate::vm::agent::SessionFileContent::TooLarge => DiffSide::TooLarge,
            crate::vm::agent::SessionFileContent::Data(bytes) => {
                if bytes.contains(&0) {
                    DiffSide::Binary
                } else {
                    match String::from_utf8(bytes) {
                        Ok(text) => DiffSide::Text(text),
                        Err(_) => DiffSide::Binary,
                    }
                }
            }
        };
        Ok(diff_result_from_sides(path, host, guest))
    }
}

/// Cầu nối vòng tự co giãn AgentVm tới `VmService` qua Weak (không giữ
/// service sống mãi khi host đóng).
struct WeakAgentVmAutoscaleOps {
    service: std::sync::Weak<VmService>,
    vm_name: String,
}

impl AgentVmAutoscaleOps for WeakAgentVmAutoscaleOps {
    fn snapshot(&self) -> BoxFuture<'_, Result<AgentVmAutoscaleSnapshot, String>> {
        Box::pin(async move {
            let Some(service) = self.service.upgrade() else {
                return Ok(AgentVmAutoscaleSnapshot::default());
            };
            service.agent_vm.autoscale_snapshot(&self.vm_name).await
        })
    }

    fn set_online_cpus(&self, online: u32) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let Some(service) = self.service.upgrade() else {
                return Err("VmService đã đóng".to_string());
            };
            service
                .agent_vm
                .apply_online_processors(&self.vm_name, online)
                .await
        })
    }

    fn set_memory_mib(&self, total_mib: u64) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            let Some(service) = self.service.upgrade() else {
                return Err("VmService đã đóng".to_string());
            };
            service
                .agent_vm
                .apply_memory_mib(&self.vm_name, total_mib)
                .await
        })
    }
}

/// Kết quả một lần đồng bộ để ghi nhật ký.
#[derive(Default)]
struct SyncOutcome {
    files_changed: u64,
    files_deleted: u64,
    conflicts: Vec<String>,
}

/// Kết quả giải quyết xung đột (kèm số mục đã đổi để ghi nhật ký).
struct ResolveOutcome {
    resolved: bool,
    files_changed: u64,
    files_deleted: u64,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Hợp nhất ba chiều host→`work\` rồi đẩy xuống guest, kèm xóa tường minh
/// trong guest các tệp merge báo đã xóa khỏi `work\` (R2-3: chiều lên guest
/// không dùng `--delete` toàn cục nên tệp do job nền tạo ra được giữ).
/// Gọi khi đang cầm khóa VM của phiên.
fn merge_and_push_sync(
    manager: &VmManager,
    session_id: &str,
    workspace_root: &Path,
) -> Result<SyncOutcome, String> {
    let report = manager
        .merge_host_into_work(session_id, workspace_root)
        .map_err(|e| e.to_string())?;
    let outcome = SyncOutcome {
        files_changed: report.copied_to_work.len() as u64,
        files_deleted: report.deleted_from_work.len() as u64,
        conflicts: report.conflicts.clone(),
    };
    let sync = manager
        .sync_work_to_guest(session_id)
        .map_err(|e| e.to_string())?;
    if sync.exit_code != Some(0) {
        // Không chặn lệnh: rsync có thể trả 23/24 (chép một phần) mà guest vẫn
        // dùng được; lần exec sau chép lại vì mốc chưa được cập nhật.
        eprintln!(
            "windagent-runtime-host: sync_work_to_guest mã thoát {:?}: {}",
            sync.exit_code,
            String::from_utf8_lossy(&sync.stderr)
        );
    }
    if !report.deleted_from_work.is_empty() {
        manager
            .delete_in_guest(session_id, &report.deleted_from_work)
            .map_err(|e| e.to_string())?;
    }
    Ok(outcome)
}

/// Đồng bộ guest → `work\` rồi đếm đúng những gì CHÍNH lần đồng bộ này đổi
/// trong `work\` (chênh lệch hai ảnh chụp trước/sau), không phải tổng thay
/// đổi đang chờ nhập — nên exec không đổi gì ghi 0. Xung đột chỉ phát sinh khi
/// hợp nhất/nhập nên chiều này không ghi xung đột.
fn sync_guest_to_work_with_counts(
    manager: &VmManager,
    session_id: &str,
) -> Result<SyncOutcome, String> {
    let before = manager
        .work_tree_sig(session_id, None)
        .map_err(|e| e.to_string())?;
    let sync = manager
        .sync_guest_to_work(session_id)
        .map_err(|e| format!("sync_guest_to_work: {e}"))?;
    if sync.exit_code != Some(0) {
        return Err(format!(
            "sync_guest_to_work: mã thoát {:?}, hết hạn {}, bị hủy {}, bị từ chối {}: {}",
            sync.exit_code,
            sync.timed_out,
            sync.cancelled,
            sync.rejected,
            String::from_utf8_lossy(&sync.stderr)
        ));
    }
    let after = manager
        .work_tree_sig(session_id, Some(&before))
        .map_err(|e| e.to_string())?;
    let mut files_changed = 0u64;
    let mut files_deleted = 0u64;
    for change in windagent_vm::manifest::diff_trees(&before, &after) {
        match change.kind {
            WorkChangeKind::Deleted => files_deleted += 1,
            WorkChangeKind::Added | WorkChangeKind::Modified => files_changed += 1,
        }
    }
    Ok(SyncOutcome {
        files_changed,
        files_deleted,
        conflicts: Vec::new(),
    })
}

/// Đường dẫn hợp lệ cho `vm/diff`: dùng luật `safe_relative_path` hiện có và
/// chặn thêm đường dẫn tuyệt đối/ổ đĩa, đoạn rỗng hay `.`, mọi đoạn `.git`
/// (cả submodule) và `target`/`node_modules` ở gốc — không phân biệt hoa
/// thường vì NTFS mặc định không phân biệt.
fn valid_diff_path(name: &str) -> bool {
    if name.is_empty()
        || Path::new(name).is_absolute()
        || name.starts_with('/')
        || name.contains(':')
        || !safe_relative_path(name)
    {
        return false;
    }
    name.split('/').enumerate().all(|(index, part)| {
        !part.is_empty()
            && part != "."
            && !part.eq_ignore_ascii_case(".git")
            && !(index == 0
                && (part.eq_ignore_ascii_case("target")
                    || part.eq_ignore_ascii_case("node_modules")))
    })
}

/// Gốc và mọi thư mục trung gian từ `root` tới tệp `rel` đều là thư mục thật
/// (không symlink/junction/reparse) — nếu không, đường dẫn có thể dẫn ra
/// ngoài gốc (`work\` do guest kiểm soát). Thành phần chưa tồn tại thì dừng:
/// phía đó coi như thiếu tệp.
fn ancestors_are_plain_dirs(root: &Path, rel: &str) -> bool {
    let mut current = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    let mut dirs = vec![current.clone()];
    for part in &parts[..parts.len().saturating_sub(1)] {
        current.push(part);
        dirs.push(current.clone());
    }
    for dir in dirs {
        match std::fs::symlink_metadata(&dir) {
            Ok(meta) if meta.is_dir() && !meta.file_type().is_symlink() && !is_reparse(&meta) => {}
            Ok(_) => return false,
            Err(_) => return true,
        }
    }
    true
}

/// Giới hạn đọc nội dung một phía khi dựng diff (1 MiB).
const DIFF_MAX_BYTES: u64 = 1024 * 1024;

enum DiffSide {
    Missing,
    TooLarge,
    Binary,
    Text(String),
}

fn read_diff_side(path: &Path) -> Result<DiffSide, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Ok(DiffSide::Missing),
    };
    if meta.file_type().is_symlink() || is_reparse(&meta) || !meta.is_file() {
        return Ok(DiffSide::Missing);
    }
    if meta.len() > DIFF_MAX_BYTES {
        return Ok(DiffSide::TooLarge);
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("mở tệp diff lỗi: {e}"))?;
    let mut bytes = Vec::new();
    file.by_ref()
        .take(DIFF_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("đọc tệp diff lỗi: {e}"))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > DIFF_MAX_BYTES {
        return Ok(DiffSide::TooLarge);
    }
    if bytes.contains(&0) {
        return Ok(DiffSide::Binary);
    }
    match String::from_utf8(bytes) {
        Ok(text) => Ok(DiffSide::Text(text)),
        Err(_) => Ok(DiffSide::Binary),
    }
}

fn build_vm_diff(
    manager: &VmManager,
    session_id: &str,
    workspace_root: &Path,
    rel: &str,
) -> Result<VmDiffResult, String> {
    let paths = manager.paths(session_id).map_err(|e| e.to_string())?;
    let work_dir = paths.work_dir();
    let host_path = workspace_root.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let guest_path = work_dir.join(rel.replace('/', std::path::MAIN_SEPARATOR_STR));
    let host = if ancestors_are_plain_dirs(workspace_root, rel) {
        read_diff_side(&host_path)?
    } else {
        DiffSide::Missing
    };
    let guest = if ancestors_are_plain_dirs(&work_dir, rel) {
        read_diff_side(&guest_path)?
    } else {
        DiffSide::Missing
    };
    Ok(diff_result_from_sides(rel, host, guest))
}

fn diff_result_from_sides(rel: &str, host: DiffSide, guest: DiffSide) -> VmDiffResult {
    if matches!(host, DiffSide::TooLarge) || matches!(guest, DiffSide::TooLarge) {
        return VmDiffResult {
            path: rel.to_string(),
            host_text: None,
            guest_text: None,
            binary: false,
            too_large: true,
        };
    }
    if matches!(host, DiffSide::Binary) || matches!(guest, DiffSide::Binary) {
        return VmDiffResult {
            path: rel.to_string(),
            host_text: None,
            guest_text: None,
            binary: true,
            too_large: false,
        };
    }
    let host_text = match host {
        DiffSide::Text(text) => Some(text),
        _ => None,
    };
    let guest_text = match guest {
        DiffSide::Text(text) => Some(text),
        _ => None,
    };
    VmDiffResult {
        path: rel.to_string(),
        host_text,
        guest_text,
        binary: false,
        too_large: false,
    }
}

fn map_preset(p: windagent_protocol::v3::VmNetworkPreset) -> VmNetworkPreset {
    match p {
        windagent_protocol::v3::VmNetworkPreset::Default => VmNetworkPreset::Default,
        windagent_protocol::v3::VmNetworkPreset::ProxyOnly => VmNetworkPreset::ProxyOnly,
        windagent_protocol::v3::VmNetworkPreset::Offline => VmNetworkPreset::Offline,
    }
}

pub fn protocol_preset(p: VmNetworkPreset) -> windagent_protocol::v3::VmNetworkPreset {
    match p {
        VmNetworkPreset::Default => windagent_protocol::v3::VmNetworkPreset::Default,
        VmNetworkPreset::ProxyOnly => windagent_protocol::v3::VmNetworkPreset::ProxyOnly,
        VmNetworkPreset::Offline => windagent_protocol::v3::VmNetworkPreset::Offline,
    }
}

pub fn protocol_state(s: VmState) -> windagent_protocol::v3::VmState {
    match s {
        VmState::Creating => windagent_protocol::v3::VmState::Creating,
        VmState::Running => windagent_protocol::v3::VmState::Running,
        VmState::Stopped => windagent_protocol::v3::VmState::Stopped,
        VmState::Attaching => windagent_protocol::v3::VmState::Attaching,
        VmState::Error => windagent_protocol::v3::VmState::Error,
        VmState::NotCreated => windagent_protocol::v3::VmState::NotCreated,
    }
}

fn workspace_root_of(state: &crate::sessions::Sessions, actor: &SessionActor) -> Option<PathBuf> {
    let ws = state.workspace(&actor.workspace_id)?;
    Some(ws.workspace.root().to_path_buf())
}

/// Backend thực thi của một phiên: boot/gắn lại lười qua dịch vụ rồi chạy
/// lệnh bằng `windagent-vm` trong guest.
struct VmSessionExec {
    service: Arc<VmService>,
    session_id: String,
    workspace: Arc<windagent_workspace::Workspace>,
    /// Đặc tả lúc gắn (dùng khi chưa có bản ghi vm.json nào).
    spec: VmSpec,
}

impl VmExec for VmSessionExec {
    fn exec<'a>(
        &'a self,
        request: VmExecRequest,
        cancel: CancellationToken,
    ) -> BoxFuture<'a, Result<VmExecOutcome, String>> {
        Box::pin(async move {
            // M3: VM bị kill do quota → báo rõ nguyên nhân, không tự boot lại.
            if let Some(notice) = self.service.notice(&self.session_id).await {
                return Err(notice);
            }
            // R2-3: khóa theo VM bao trọn ensure → sync_before → exec →
            // sync_after. Sub-agent dùng chung VmExec này nên các exec song
            // song (tối đa 3) được tuần tự hóa — đồng bộ của B không xóa tệp
            // A vừa tạo trong /tmp/work. Hệ quả: lệnh trong một VM chạy tuần tự.
            let lock = self.service.vm_lock(&self.session_id).await;
            let _guard = lock.lock().await;
            self.service
                .ensure_running(&self.session_id, self.workspace.root(), &self.spec)
                .await?;
            self.service.start_autoscale_watch(&self.session_id).await;
            // Nhập sau exec gắn changeset vào đúng lượt và lệnh gọi công cụ.
            let origin = ImportOrigin {
                turn_id: request.turn_id.clone(),
                tool_call_id: request.tool_call_id.clone(),
            };
            if self.service.guestd_connected(&self.session_id) {
                // H2: đồng bộ hai chiều quanh MỖI exec để guest thấy sửa đổi
                // mới nhất từ công cụ tệp; guestd đồng bộ tăng dần nên không
                // cần fast path của nvx exec.
                self.service
                    .sync_before_exec(&self.session_id, self.workspace.root())
                    .await?;
                // Khóa VM chỉ quanh đồng bộ; exec guestd chạy nhiều lệnh
                // đồng thời được trên cùng phiên.
                drop(_guard);
                let service = Arc::clone(&self.service);
                let caller_session_id = request.session_id;
                let tool_call_id = request.tool_call_id;
                let call_id = tool_call_id.as_str().to_string();
                let cwd_guest = self.guest_cwd(&request.cwd_host);
                let command = request.command;
                let timeout = request.timeout;
                let progress = request.progress;
                let timeout_ms = u64::try_from(timeout.as_millis()).unwrap_or(u64::MAX);
                let spawn = SpawnRequest {
                    // request_id phải mới cho mỗi lần spawn (khóa idempotency
                    // của guestd); tool_call_id chỉ là tag/hiển thị.
                    request_id: new_guestd_request_id(),
                    command: command.clone(),
                    cwd: cwd_guest.clone(),
                    // GUI theo bản ghi VM (đúng cả sau khi host khởi động lại);
                    // chưa có bản ghi thì theo đặc tả lúc gắn.
                    env: guestd_spawn_env(
                        self.service
                            .manager
                            .record(&self.session_id)
                            .ok()
                            .flatten()
                            .map_or(self.spec.gui, |record| record.spec.gui),
                    ),
                    stdin: true,
                    pty: None,
                    timeout_ms: Some(timeout_ms),
                    tag: Some(call_id),
                };
                let (_exec_id, receiver, registration) = service.exec_registry.register(NewExec {
                    owner_session_id: self.session_id.clone(),
                    session_id: caller_session_id,
                    tool_call_id: Some(tool_call_id),
                    command,
                    cwd_guest,
                    started_ms: now_epoch_ms(),
                    guestd: true,
                });
                let result = service
                    .exec_via_guestd(
                        &self.session_id,
                        spawn,
                        timeout,
                        progress,
                        cancel,
                        Some(receiver),
                    )
                    .await;
                drop(registration);
                // Sau exec: guest → `work\` rồi nhập về workspace ngay trong
                // lượt để công cụ tệp phía host thấy thay đổi của guest.
                let lock = service.vm_lock(&self.session_id).await;
                let guard = lock.lock().await;
                let import_started = Instant::now();
                let imported = match service.sync_after_exec(&self.session_id).await {
                    Ok(()) => {
                        service
                            .import_locked(&self.session_id, &self.workspace, Some(&origin))
                            .await
                    }
                    Err(error) => Err(error),
                };
                service.record_import(
                    &self.session_id,
                    VmSyncTrigger::Exec,
                    &imported,
                    import_started.elapsed(),
                );
                drop(guard);
                return attach_sync_note(result, import_sync_note(imported));
            }
            // Fast path (P3.1): chỉ đồng bộ hai chiều quanh exec khi host
            // đã đổi (revision lệch mốc đã khớp), quyết định bắt buộc toàn
            // phần, hoặc chưa từng khớp. Lệnh không đổi gì trên host và
            // guest chạy đúng một exec kèm scan envelope; lệch revision
            // vẫn đẩy đầy đủ như H2.
            let cfg = SyncConfig::from_env();
            let mut sync = self.service.sync_state_snapshot(&self.session_id).await;
            let host_rev_at_start = self.workspace.revision();
            let has_conflicts = if cfg.fast_path {
                let manager = Arc::clone(&self.service.manager);
                let sid = self.session_id.clone();
                tokio::task::spawn_blocking(move || manager.manifest_conflicts(&sid))
                    .await
                    .map(|conflicts| !conflicts.is_empty())
                    .unwrap_or(true)
            } else {
                false
            };
            let decision = decide_sync(&sync, Instant::now(), &cfg, false, has_conflicts);
            let push = needs_push(&sync, host_rev_at_start, decision)
                || !cfg.fast_path
                || decision == SyncDecision::Full;
            if push {
                self.service
                    .sync_before_exec(&self.session_id, self.workspace.root())
                    .await?;
                sync.host_rev = self.workspace.revision();
                sync.execs = 0;
                sync.last_full = Instant::now();
                sync.force_full = false;
                self.service.store_sync_state(&self.session_id, sync).await;
            }
            // Chỉ quét khi không vừa đẩy (listing trong guest chưa gồm các
            // tệp vừa đẩy) và quyết định là Fast.
            let scan_id = if cfg.fast_path && decision == SyncDecision::Fast && !push {
                Some(self.service.next_scan_id())
            } else {
                None
            };
            let service = Arc::clone(&self.service);
            let manager = Arc::clone(&self.service.manager);
            let owner_session_id = self.session_id.clone();
            let caller_session_id = request.session_id;
            let tool_call_id = Some(request.tool_call_id);
            let progress = request.progress;
            let sid = self.session_id.clone();
            let cwd_guest = self.guest_cwd(&request.cwd_host);
            let command = request.command;
            let timeout = request.timeout;
            // R2-4: sync_after chạy trên MỌI nhánh sau khi exec đã bắt đầu
            // (kể cả lỗi/cancel) để thay đổi guest không bị kẹt tới lượt sau.
            let scan_for_exec = scan_id.clone();
            let result = tokio::task::spawn_blocking(move || -> Result<_, String> {
                // A2: đăng ký exec đang chạy; `_registration` là RAII nên gỡ
                // trên mọi đường thoát, kể cả panic.
                let (_exec_id, mut receiver, _registration) =
                    service.exec_registry.register(NewExec {
                        owner_session_id,
                        session_id: caller_session_id,
                        tool_call_id,
                        command: command.clone(),
                        cwd_guest: cwd_guest.clone(),
                        started_ms: now_epoch_ms(),
                        guestd: false,
                    });
                let cancel2 = cancel.clone();
                let cancelled = || cancel2.is_cancelled();
                let live = RefCell::new(LiveTail::new(Instant::now()));
                let replies: RefCell<HashMap<u64, PendingReply>> = RefCell::new(HashMap::new());
                let mut next_control_id = 0u64;
                let mut on_output = |_stderr: bool, chunk: &[u8]| {
                    live.borrow_mut().push(chunk);
                };
                let mut on_tick = || {
                    if let Some(preview) = live.borrow_mut().tick(Instant::now())
                        && let Some(tx) = &progress
                    {
                        let _ = tx.try_send(preview);
                    }
                };
                let mut poll_control = || -> Option<(u64, ExecCommand)> {
                    match receiver.try_recv() {
                        Ok(ExecRequest::Cancel { reply }) => {
                            next_control_id += 1;
                            let id = next_control_id;
                            replies.borrow_mut().insert(id, PendingReply::Cancel(reply));
                            Some((id, ExecCommand::Cancel))
                        }
                        Ok(ExecRequest::Stdin {
                            data,
                            close,
                            deadline,
                            reply,
                        }) => {
                            next_control_id += 1;
                            let id = next_control_id;
                            replies.borrow_mut().insert(id, PendingReply::Stdin(reply));
                            Some((
                                id,
                                ExecCommand::Stdin {
                                    data,
                                    close,
                                    deadline,
                                },
                            ))
                        }
                        Ok(ExecRequest::Resources {
                            online_cpus,
                            memory,
                            deadline,
                            reply,
                        }) => {
                            next_control_id += 1;
                            let id = next_control_id;
                            replies
                                .borrow_mut()
                                .insert(id, PendingReply::Resources(reply));
                            Some((
                                id,
                                ExecCommand::Resources {
                                    online_cpus,
                                    memory,
                                    deadline,
                                },
                            ))
                        }
                        Ok(ExecRequest::Service {
                            request,
                            deadline,
                            reply,
                        }) => {
                            next_control_id += 1;
                            let id = next_control_id;
                            replies
                                .borrow_mut()
                                .insert(id, PendingReply::Service(reply));
                            Some((id, ExecCommand::Service { request, deadline }))
                        }
                        Err(_) => None,
                    }
                };
                let mut on_control_result = |id: u64, result: ExecCommandResult| {
                    let pending = replies.borrow_mut().remove(&id);
                    match (pending, result) {
                        (
                            Some(PendingReply::Cancel(reply)),
                            ExecCommandResult::Cancel { cancelled },
                        ) => {
                            let _ = reply.send(cancelled);
                        }
                        (Some(PendingReply::Stdin(reply)), ExecCommandResult::Stdin { result }) => {
                            let _ = reply.send(result);
                        }
                        (
                            Some(PendingReply::Resources(reply)),
                            ExecCommandResult::Resources { result },
                        ) => {
                            let _ = reply.send(result);
                        }
                        (
                            Some(PendingReply::Service(reply)),
                            ExecCommandResult::Service { result },
                        ) => {
                            let _ = reply.send(result);
                        }
                        _ => {}
                    }
                };
                let mut hooks = ExecHooks {
                    cancelled: &cancelled,
                    on_output: &mut on_output,
                    on_tick: &mut on_tick,
                    poll_control: &mut poll_control,
                    on_control_result: &mut on_control_result,
                };
                match &scan_for_exec {
                    Some(id) => {
                        manager.exec_with_scan(&sid, &command, &cwd_guest, timeout, &mut hooks, id)
                    }
                    None => manager.exec_with(&sid, &command, &cwd_guest, timeout, &mut hooks),
                }
                .map_err(|e| e.to_string())
            })
            .await
            .map_err(|e| format!("tác vụ exec VM bị hủy: {e}"))
            .and_then(|r| r);
            let bad_outcome = match &result {
                Ok(outcome) => outcome.timed_out || outcome.cancelled || outcome.rejected,
                Err(_) => true,
            };
            // Nhập sau exec: đường nhanh chỉ khi scan complete; timeout/
            // hủy/bị từ chối/lỗi exec hoặc thiếu danh sách đều về đường
            // toàn phần ngay trong exec này (không chờ lượt sau).
            let mut did_full_post = false;
            let import_started = Instant::now();
            let imported = if bad_outcome {
                did_full_post = true;
                match self.service.sync_after_exec(&self.session_id).await {
                    Ok(()) => {
                        self.service
                            .import_locked(&self.session_id, &self.workspace, Some(&origin))
                            .await
                    }
                    Err(error) => Err(error),
                }
            } else if let Some(scan_id) = scan_id.clone() {
                let manager = Arc::clone(&self.service.manager);
                let sid = self.session_id.clone();
                let changes = tokio::task::spawn_blocking(move || {
                    let paths = manager.paths(&sid).ok()?;
                    Some(windagent_vm::manifest::read_guest_changes(
                        &paths.work_dir(),
                        &scan_id,
                    ))
                })
                .await
                .ok()
                .flatten();
                match changes {
                    Some(changes) if changes.complete && changes.is_empty() => Ok(ImportReport {
                        copied: 0,
                        deleted: 0,
                        conflicts: Vec::new(),
                        reasons: Default::default(),
                    }),
                    Some(changes) if changes.complete => {
                        self.service
                            .import_locked_paths(
                                &self.session_id,
                                &self.workspace,
                                Some(&origin),
                                &changes,
                            )
                            .await
                    }
                    _ => {
                        did_full_post = true;
                        match self.service.sync_after_exec(&self.session_id).await {
                            Ok(()) => {
                                self.service
                                    .import_locked(&self.session_id, &self.workspace, Some(&origin))
                                    .await
                            }
                            Err(error) => Err(error),
                        }
                    }
                }
            } else {
                did_full_post = true;
                match self.service.sync_after_exec(&self.session_id).await {
                    Ok(()) => {
                        self.service
                            .import_locked(&self.session_id, &self.workspace, Some(&origin))
                            .await
                    }
                    Err(error) => Err(error),
                }
            };
            self.service.record_import(
                &self.session_id,
                VmSyncTrigger::Exec,
                &imported,
                import_started.elapsed(),
            );
            // Cập nhật mốc đồng bộ: nhập thành công làm host/guest khớp ở
            // revision hiện tại (commit nhập cũng bump revision); còn
            // xung đột hoặc lỗi nhập thì ép toàn phần ở exec kế tiếp.
            match &imported {
                Ok(report) => {
                    if did_full_post {
                        sync.execs = 0;
                        sync.last_full = Instant::now();
                    } else {
                        sync.execs = sync.execs.saturating_add(1);
                    }
                    sync.force_full = !report.conflicts.is_empty();
                    sync.host_rev = self.workspace.revision();
                }
                Err(_) => {
                    sync.force_full = true;
                }
            }
            if bad_outcome {
                sync.force_full = true;
            }
            self.service.store_sync_state(&self.session_id, sync).await;
            let sync_note = import_sync_note(imported);
            let outcome = result.map_err(|error| match &sync_note {
                Some(note) => format!("{error}\n{note}"),
                None => error,
            })?;
            Ok(VmExecOutcome {
                sync_note,
                exit_code: outcome.exit_code,
                stdout: outcome.stdout,
                stderr: outcome.stderr,
                truncated: outcome.truncated,
                timed_out: outcome.timed_out,
                cancelled: outcome.cancelled,
                user_cancelled: outcome.user_cancelled,
                rejected: outcome.rejected,
                duration: outcome.duration,
            })
        })
    }

    fn guest_cwd(&self, cwd_host: &Path) -> String {
        match cwd_host.strip_prefix(self.workspace.display_root()) {
            Ok(rel) if rel.as_os_str().is_empty() => "/tmp/work".to_string(),
            Ok(rel) => {
                let joined = rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                format!("/tmp/work/{joined}")
            }
            Err(_) => "/tmp/work".to_string(),
        }
    }
}

/// Sao cây thư mục host → đích bằng cách không-đi-theo-symlink; bỏ qua
/// symlink/reparse và các thư mục nặng trong danh sách (trừ `.git` khi
/// `include_git` — staged lần đầu). Trả (số tệp, số byte).
pub fn mirror_tree(src: &Path, dst: &Path, include_git: bool) -> Result<(u64, u64), String> {
    let mut files = 0u64;
    let mut bytes = 0u64;
    let mut stack: Vec<PathBuf> = vec![src.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let rel = dir
            .strip_prefix(src)
            .map_err(|e| e.to_string())?
            .to_path_buf();
        let target_dir = dst.join(&rel);
        std::fs::create_dir_all(&target_dir).map_err(|e| e.to_string())?;
        let read = std::fs::read_dir(&dir).map_err(|e| e.to_string())?;
        for entry in read {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.file_type().is_symlink() || is_reparse(&meta) {
                continue;
            }
            if meta.is_dir() {
                let skip = MIRROR_SKIP_DIRS.contains(&name.as_str())
                    || (!include_git && name == ".git")
                    || name == ".windagent-synced";
                if !skip {
                    stack.push(path);
                }
            } else if meta.is_file() {
                if name == ".windagent-synced" {
                    continue;
                }
                let dest = target_dir.join(&name);
                std::fs::copy(&path, &dest).map_err(|e| e.to_string())?;
                files += 1;
                bytes += meta.len();
            }
        }
    }
    Ok((files, bytes))
}

fn is_reparse(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

/// Lượt và lệnh gọi công cụ mà một lần nhập sau exec thuộc về.
#[derive(Debug, Clone)]
struct ImportOrigin {
    turn_id: windagent_protocol::v3::TurnId,
    tool_call_id: windagent_protocol::v3::ToolCallId,
}

/// Ghi chú đồng bộ cho model sau một lần nhập (None khi không có gì đổi).
fn import_sync_note(imported: Result<ImportReport, String>) -> Option<String> {
    match imported {
        Ok(report) => report.sync_note(),
        Err(error) => {
            eprintln!("windagent-runtime-host: nhập thay đổi VM lỗi: {error}");
            Some(format!(
                "[windagent] VM sync: nhập thay đổi thất bại: {}",
                windagent_agent::tool_api::truncate_bytes(&error, 400).0
            ))
        }
    }
}

/// Gắn ghi chú đồng bộ vào kết quả exec (hoặc nối vào lỗi exec).
fn attach_sync_note(
    result: Result<VmExecOutcome, String>,
    note: Option<String>,
) -> Result<VmExecOutcome, String> {
    match result {
        Ok(mut outcome) => {
            outcome.sync_note = note;
            Ok(outcome)
        }
        Err(error) => Err(match note {
            Some(note) => format!("{error}\n{note}"),
            None => error,
        }),
    }
}

#[derive(Debug)]
pub struct ImportReport {
    pub copied: u64,
    pub deleted: u64,
    pub conflicts: Vec<String>,
    pub reasons: std::collections::BTreeMap<String, String>,
}

impl ImportReport {
    fn sync_note(&self) -> Option<String> {
        if self.copied == 0 && self.deleted == 0 && self.conflicts.is_empty() {
            return None;
        }
        let mut note = format!(
            "[windagent] VM sync: đã nhập {} tệp mới hoặc sửa, xóa {} tệp",
            self.copied, self.deleted
        );
        if let Some(path) = self.conflicts.first() {
            let reason = self
                .reasons
                .get(path)
                .map(String::as_str)
                .unwrap_or("host và guest cùng thay đổi");
            let detail = format!("{path} ({reason})");
            note.push_str(&format!(
                "; {} xung đột: {} — hãy đọc lại tệp",
                self.conflicts.len(),
                windagent_agent::tool_api::truncate_bytes(&detail, 400).0
            ));
        }
        Some(note)
    }
}

/// Mỗi op dùng draft riêng vì lỗi create/update/delete tiêu thụ cả draft.
/// Ghép các op hợp lệ để vẫn chỉ commit một lần, cùng phiên và nguồn.
struct ImportDraft(Vec<windagent_workspace::ChangeSetDraft>);

impl ImportDraft {
    fn build(self) -> Result<windagent_workspace::ChangeSet, String> {
        let mut drafts = self.0.into_iter();
        let mut changeset = drafts
            .next()
            .ok_or("không có thay đổi")?
            .build()
            .map_err(|e| e.to_string())?;
        for draft in drafts {
            changeset
                .ops
                .extend(draft.build().map_err(|e| e.to_string())?.ops);
        }
        Ok(changeset)
    }
}

/// Kết quả dựng changeset nhập VM (draft chưa commit + danh sách đã áp).
struct ImportBuild {
    draft: ImportDraft,
    copied: Vec<String>,
    deleted: Vec<String>,
    conflicts: Vec<String>,
    reasons: std::collections::BTreeMap<String, String>,
}

/// VersionToken hiện tại của một tệp workspace (qua read_text của workspace).
fn token_of(
    workspace: &windagent_workspace::Workspace,
    rel: &str,
) -> Result<windagent_protocol::v3::VersionToken, String> {
    let resolved = windagent_workspace::resolve(workspace, rel, None).map_err(|e| e.to_string())?;
    match windagent_workspace::read_text(workspace, &resolved).map_err(|e| e.to_string())? {
        windagent_workspace::ReadResult::Text(read) => Ok(read.version),
        windagent_workspace::ReadResult::Binary(_) => Err("tệp đích nhị phân".into()),
    }
}

/// Kiểm tra từng tệp độc lập, giữ nguyên đường dẫn để giải quyết xung đột.
fn build_import_draft(
    workspace: &Arc<windagent_workspace::Workspace>,
    sid_typed: windagent_protocol::v3::SessionId,
    work_dir: &Path,
    to_copy: &[String],
    to_delete: &[String],
    mut conflicts: Vec<String>,
) -> Result<ImportBuild, String> {
    use windagent_vm::manifest::IMPORT_MAX_FILE_BYTES;
    use windagent_workspace::{ChangeSetDraft, Edit};

    let work = work_dir
        .canonicalize()
        .map_err(|e| format!("{}: {e}", work_dir.display()))?;
    let mut drafts = Vec::new();
    let mut copied = Vec::new();
    let mut deleted = Vec::new();
    let mut reasons = std::collections::BTreeMap::new();
    let mut seen = std::collections::HashSet::new();
    let mut prepare = |rel: &str, delete: bool| -> Result<Option<ChangeSetDraft>, String> {
        if !safe_relative_path(rel) || !seen.insert(rel.to_lowercase()) {
            return Err("đường dẫn không hợp lệ hoặc trùng".into());
        }
        let local = rel.replace('/', std::path::MAIN_SEPARATOR_STR);
        let dest = workspace.root().join(&local);
        let token = match dest.symlink_metadata() {
            Ok(meta) => {
                if meta.is_symlink() || is_reparse(&meta) || !meta.is_file() {
                    return Err("đích không phải tệp thường".into());
                }
                if meta.len() > IMPORT_MAX_FILE_BYTES {
                    return Err("tệp đích vượt 16 MiB".into());
                }
                if cfg!(windows) && meta.permissions().readonly() {
                    return Err("tệp đích chỉ đọc".into());
                }
                Some(token_of(workspace, rel)?)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.to_string()),
        };
        let draft = ChangeSetDraft::new(Arc::clone(workspace))
            .source(windagent_protocol::v3::ChangeSource::Agent)
            .session(Some(sid_typed.clone()));
        if delete {
            return token
                .map(|t| draft.delete(rel, &t))
                .transpose()
                .map_err(|e| e.to_string());
        }
        let src = work.join(local);
        let meta = src.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_symlink() || is_reparse(&meta) || !meta.is_file() {
            return Err("nguồn không phải tệp thường".into());
        }
        if meta.len() > IMPORT_MAX_FILE_BYTES {
            return Err("tệp nguồn vượt 16 MiB".into());
        }
        let bytes = std::fs::read(src).map_err(|e| e.to_string())?;
        if bytes.contains(&0) {
            return Err("tệp nhị phân (NUL)".into());
        }
        let text = String::from_utf8(bytes).map_err(|_| "tệp nhị phân hoặc không phải UTF-8")?;
        if token.is_none() {
            // Tệp mới trong thư mục guest vừa tạo: dựng thư mục cha trên host
            // trước, vì ChangeSet chỉ tạo tệp khi thư mục cha đã tồn tại.
            if let Some(parent) = dest.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
        }
        match token {
            Some(token) => draft.update(rel, &token, Edit::Text(text)),
            None => draft.create(rel, text),
        }
        .map(Some)
        .map_err(|e| e.to_string())
    };
    for (paths, delete, applied) in [
        (to_copy, false, &mut copied),
        (to_delete, true, &mut deleted),
    ] {
        for rel in paths {
            match prepare(rel, delete) {
                Ok(Some(draft)) => {
                    drafts.push(draft);
                    applied.push(rel.clone());
                }
                Ok(None) => {}
                Err(reason) => {
                    conflicts.push(rel.clone());
                    reasons.insert(rel.clone(), format!("build_draft: {reason}"));
                }
            }
        }
    }
    Ok(ImportBuild {
        draft: ImportDraft(drafts),
        copied,
        deleted,
        conflicts,
        reasons,
    })
}

fn safe_relative_path(name: &str) -> bool {
    !windagent_vm::manifest::excluded_from_import(name)
        && !name.contains(['\\', ':'])
        && name.split('/').all(|part| !matches!(part, "" | "." | ".."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::guestd::tests::{WAIT, handshake_ok};
    use windagent_guestd_proto::{Event, ExitInfo, Frame, Op, Reply};

    #[tokio::test]
    async fn nhap_sau_exec_giu_khoa_va_ghi_nhan_xung_dot() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).expect("mkdir");
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let paths = service.manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        for path in ["edit", "gone", "both"] {
            std::fs::write(ws.join(path), "old").expect("write");
        }
        service.manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::write(ws.join("both"), "host").expect("write");
        for path in ["edit", "new", "both"] {
            std::fs::write(work.join(path), "guest").expect("write");
        }
        let request = ImportOrigin {
            turn_id: TurnId::from("t1"),
            tool_call_id: windagent_protocol::v3::ToolCallId::from("call-run_command"),
        };
        let lock = service.vm_lock("s1").await;
        let _guard = lock.lock().await;
        let report = tokio::time::timeout(
            Duration::from_secs(10),
            service.import_locked("s1", &workspace, Some(&request)),
        )
        .await
        .expect("không khóa hai lần")
        .expect("import");
        assert_eq!((report.copied, report.deleted), (2, 1));
        assert!(report.sync_note().expect("note").contains("both"));
        assert_eq!(service.manager.manifest_conflicts("s1"), ["both"]);
        assert_eq!(std::fs::read(ws.join("both")).expect("read"), b"host");
        assert_eq!(std::fs::read(ws.join("edit")).expect("read"), b"guest");
        assert!(ws.join("new").is_file() && !ws.join("gone").exists());
        let stored = workspace.changesets();
        assert_eq!(stored.len(), 1);
        assert_eq!(
            stored[0].changeset.tool_call_id.as_ref(),
            Some(&request.tool_call_id)
        );
        let next = service.manager.import_plan("s1", &ws).expect("plan");
        assert!(next.to_copy.is_empty() && next.to_delete.is_empty());
        assert_eq!(next.conflicts, ["both"]);
    }

    #[tokio::test]
    async fn import_loi_dong_bo_neu_ro_buoc_va_duong_dan() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = open_test_workspace(tmp.path(), &tmp.path().join("profile"));
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let err = service
            .import_from_work("s1", &ws)
            .await
            .expect_err("thiếu VM");
        assert!(
            err.contains("sync_guest_to_work") && err.contains("saved-vm.json"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn import_bo_qua_hai_van_tep_build_va_chi_ghi_thay_doi_that() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::write(ws.join("edit.txt"), b"old").expect("write");
        std::fs::write(ws.join("gone.txt"), b"old").expect("write");
        manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        let deps = work.join("packages/app/node_modules");
        std::fs::create_dir_all(&deps).expect("mkdir");
        for i in 0..20_000 {
            std::fs::write(deps.join(format!("{i}.js")), b"x").expect("write");
        }
        for dir in [
            "packages/app/target",
            "packages/.windagent-cache",
            ".git/objects",
        ] {
            std::fs::create_dir_all(work.join(dir)).expect("mkdir");
            std::fs::write(work.join(dir).join("ignored"), b"x").expect("write");
        }
        std::fs::write(work.join("edit.txt"), b"changed").expect("write");
        std::fs::write(work.join("new.txt"), b"new").expect("write");

        let start = std::time::Instant::now();
        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.to_copy, ["edit.txt", "new.txt"]);
        assert_eq!(plan.to_delete, ["gone.txt"]);
        let built = build_import_draft(
            &workspace,
            SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts,
        )
        .expect("draft");
        assert_eq!(built.copied, plan.to_copy);
        assert_eq!(built.deleted, plan.to_delete);
        assert!(built.conflicts.is_empty(), "{:?}", built.conflicts);
        let changeset = built.draft.build().expect("changeset");
        let elapsed = start.elapsed();
        assert!(elapsed < Duration::from_secs(30), "{elapsed:?}");
        assert_eq!(changeset.ops.len(), 3);
        workspace.commit(changeset).await.expect("commit");
        assert_eq!(
            std::fs::read(ws.join("edit.txt")).expect("read"),
            b"changed"
        );
        assert!(ws.join("new.txt").is_file() && !ws.join("gone.txt").exists());
    }

    #[tokio::test]
    async fn import_tep_loi_thanh_xung_dot_van_ghi_tep_tot() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::write(ws.join("large"), b"keep").expect("write");
        std::fs::write(ws.join("binary"), b"a\0b").expect("write");
        manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::File::create(work.join("large"))
            .expect("create")
            .set_len(windagent_vm::manifest::IMPORT_MAX_FILE_BYTES + 1)
            .expect("size");
        std::fs::write(work.join("good"), b"ok").expect("write");
        std::fs::write(work.join("has-nul.bin"), b"a\0b").expect("write");
        std::fs::write(work.join("raw"), [0xff]).expect("write");
        std::fs::create_dir_all(work.join("new")).expect("mkdir");
        std::fs::write(work.join("new/file"), b"x").expect("write");
        for cache in ["src/pkg.egg-info", ".pytest_cache/v", "src/__pycache__"] {
            std::fs::create_dir_all(work.join(cache)).expect("mkdir");
            std::fs::write(work.join(cache).join("f"), b"c").expect("write");
        }
        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.conflicts, ["large"]);
        assert!(
            !plan
                .to_copy
                .iter()
                .any(|p| p.contains("cache") || p.contains("egg-info")),
            "{:?}",
            plan.to_copy
        );
        assert!(plan.conflict_reasons["large"].contains("16 MiB"));
        let built = build_import_draft(
            &workspace,
            SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts,
        )
        .expect("draft");
        assert_eq!(built.copied, ["good", "new/file"]);
        assert!(built.deleted.is_empty());
        for path in ["binary", "has-nul.bin", "raw"] {
            assert!(
                built.conflicts.iter().any(|c| c == path),
                "{path}: {:?}",
                built.conflicts
            );
            assert!(built.reasons[path].contains("build_draft"));
        }
        workspace
            .commit(built.draft.build().expect("changeset"))
            .await
            .expect("commit");
        assert_eq!(std::fs::read(ws.join("good")).expect("read"), b"ok");
        assert_eq!(std::fs::read(ws.join("new/file")).expect("read"), b"x");
        assert_eq!(std::fs::read(ws.join("large")).expect("read"), b"keep");
        assert!(ws.join("binary").is_file());
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn import_duong_dan_dai_va_khong_xoa_tep_bi_khoa() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().expect("tmp");
        let manager = VmManager::new(VmRoot::new(tmp.path().to_owned()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        let ws = tmp.path().join("ws");
        let rel = format!("{}long.txt", "abcdefghij/".repeat(26));
        assert!(work.join(&rel).as_os_str().len() > 260);
        for dir in [&ws, &work] {
            std::fs::create_dir_all(dir.join(&rel).parent().expect("parent")).expect("mkdir");
            std::fs::write(dir.join("locked"), b"keep").expect("write");
        }
        manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        let _lock = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .share_mode(0)
            .open(work.join("locked"))
            .expect("lock");
        std::fs::write(work.join(&rel), b"ok").expect("write");
        let plan = manager.import_plan("s1", &ws).expect("plan");
        assert_eq!(plan.conflicts, ["locked"]);
        assert!(!plan.conflict_reasons["locked"].is_empty());
        assert!(plan.to_delete.is_empty());
        let built = build_import_draft(
            &workspace,
            SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts,
        )
        .expect("draft");
        assert_eq!(built.copied, std::slice::from_ref(&rel));
        workspace
            .commit(built.draft.build().expect("changeset"))
            .await
            .expect("commit");
        assert_eq!(std::fs::read(ws.join(rel)).expect("read"), b"ok");
        assert!(ws.join("locked").is_file());
    }

    #[test]
    fn mirror_va_import_khong_theo_symlink_o_muc_co_ban() {
        let tmp = std::env::temp_dir().join(format!("windagent-vm-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let work = tmp.join("work");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir");
        std::fs::create_dir_all(ws.join("target")).expect("mkdir");
        std::fs::write(ws.join("src/a.rs"), b"one").expect("write");
        std::fs::write(ws.join("target/junk"), b"x").expect("write");
        let (files, _) = mirror_tree(&ws, &work, false).expect("mirror");
        assert_eq!(files, 1);
        assert!(work.join("src/a.rs").is_file());
        assert!(!work.join("target").exists());
        // safe_relative_path chặn traversal và thư mục cấm.
        assert!(!safe_relative_path("../evil"));
        assert!(!safe_relative_path(".git/config"));
        assert!(!safe_relative_path("target/x"));
        assert!(safe_relative_path("src/a.rs"));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn full_sync_after_n_execs_or_timeout() {
        let now = Instant::now();
        let cfg = SyncConfig {
            fast_path: true,
            full_every: 20,
            full_secs: 600,
        };
        let fresh = SyncState {
            host_rev: 3,
            execs: 0,
            last_full: now,
            force_full: false,
        };
        assert_eq!(
            decide_sync(&fresh, now, &cfg, false, false),
            SyncDecision::Fast
        );
        // Đủ N exec kể từ lần toàn phần gần nhất → Full.
        let aged = SyncState { execs: 20, ..fresh };
        assert_eq!(
            decide_sync(&aged, now, &cfg, false, false),
            SyncDecision::Full
        );
        // Quá thời hạn kể từ lần toàn phần gần nhất → Full.
        assert_eq!(
            decide_sync(&fresh, now + Duration::from_secs(601), &cfg, false, false),
            SyncDecision::Full
        );
        // Exec trước timeout/hủy/bị từ chối → Full.
        assert_eq!(
            decide_sync(&fresh, now, &cfg, true, false),
            SyncDecision::Full
        );
        // Còn xung đột manifest → Full.
        assert_eq!(
            decide_sync(&fresh, now, &cfg, false, true),
            SyncDecision::Full
        );
        // Tắt fast path qua cấu hình → luôn Full như trước.
        let off = SyncConfig {
            fast_path: false,
            ..cfg
        };
        assert_eq!(
            decide_sync(&fresh, now, &off, false, false),
            SyncDecision::Full
        );
    }

    #[test]
    fn dirty_host_revision_pushes_before_exec() {
        let state = SyncState {
            host_rev: 7,
            execs: 1,
            last_full: Instant::now(),
            force_full: false,
        };
        assert!(
            !needs_push(&state, 7, SyncDecision::Fast),
            "host không đổi → không đẩy"
        );
        assert!(
            needs_push(&state, 8, SyncDecision::Fast),
            "revision lệch mốc đã khớp → phải đẩy trước exec"
        );
        assert!(
            needs_push(&state, 7, SyncDecision::Full),
            "quyết định toàn phần luôn đẩy"
        );
    }

    #[tokio::test]
    async fn fast_path_skips_sync_when_guest_unchanged() {
        // Guest không đổi gì (scan complete rỗng): không changeset, không
        // ghi đè workspace dù work\ còn thay đổi chưa được liệt kê — đó là
        // việc của lần đồng bộ toàn phần kế tiếp.
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).expect("mkdir");
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let paths = service.manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::write(ws.join("a.txt"), "old").expect("write");
        service.manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::write(work.join("a.txt"), "guest-unlisted").expect("write guest");

        let decision = decide_sync(
            &SyncState {
                host_rev: workspace.revision(),
                execs: 0,
                last_full: Instant::now(),
                force_full: false,
            },
            Instant::now(),
            &SyncConfig {
                fast_path: true,
                full_every: 20,
                full_secs: 600,
            },
            false,
            false,
        );
        assert_eq!(decision, SyncDecision::Fast);

        let empty = windagent_vm::manifest::GuestChanges {
            changed: Vec::new(),
            deleted: Vec::new(),
            complete: true,
        };
        let report = service
            .import_locked_paths("s1", &workspace, None, &empty)
            .await
            .expect("import paths");
        assert_eq!((report.copied, report.deleted), (0, 0));
        assert!(report.sync_note().is_none(), "không đổi gì thì không note");
        assert_eq!(
            std::fs::read(ws.join("a.txt")).expect("read"),
            b"old",
            "đường nhanh không được nhập thay đổi không liệt kê"
        );
        assert!(workspace.changesets().is_empty(), "không tạo changeset");
    }

    #[tokio::test]
    async fn import_locked_paths_imports_only_scanned_paths() {
        let tmp = tempfile::tempdir().expect("tmp");
        let ws = tmp.path().join("ws");
        std::fs::create_dir(&ws).expect("mkdir");
        let service = VmService::new(VmRoot::new(tmp.path().to_owned()));
        let paths = service.manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        for name in ["listed.txt", "unlisted.txt"] {
            std::fs::write(ws.join(name), "old").expect("write");
            std::fs::write(work.join(name), "old").expect("write work");
        }
        service.manager.stage_manifest("s1", &ws).expect("stage");
        let workspace = open_test_workspace(&ws, &tmp.path().join("profile"));
        std::fs::write(work.join("listed.txt"), "guest-listed").expect("write guest");
        std::fs::write(work.join("unlisted.txt"), "guest-unlisted").expect("write guest");

        let changes = windagent_vm::manifest::GuestChanges {
            changed: vec!["listed.txt".to_string()],
            deleted: Vec::new(),
            complete: true,
        };
        let report = service
            .import_locked_paths("s1", &workspace, None, &changes)
            .await
            .expect("import paths");
        assert_eq!((report.copied, report.deleted), (1, 0));
        assert_eq!(
            std::fs::read(ws.join("listed.txt")).expect("read"),
            b"guest-listed"
        );
        assert_eq!(
            std::fs::read(ws.join("unlisted.txt")).expect("read"),
            b"old",
            "tệp guest đổi nhưng không được scan liệt kê thì chưa nhập"
        );
    }

    fn open_test_workspace(ws: &Path, profile_dir: &Path) -> Arc<windagent_workspace::Workspace> {
        let profile = windagent_store::ProfileRoot::new(profile_dir.to_path_buf());
        let audit = Arc::new(windagent_store::AuditLog::open(profile.clone()).expect("audit"));
        windagent_workspace::WorkspaceRegistry::with_audit(profile, audit)
            .open(ws)
            .expect("open workspace")
    }

    #[tokio::test]
    async fn import_tao_changeset_khong_chay_git_tren_work() {
        // M1 + C1: import tạo ChangeSet qua Workspace::commit (review/undo
        // được), .git/config độc hại trong work\ không bao giờ được thực thi.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-import-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.clone()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(ws.join("src")).expect("mkdir");
        std::fs::write(ws.join("src/a.rs"), b"v1").expect("write");
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        mirror_tree(&ws, &work, true).expect("mirror");
        manager.stage_manifest("s1", &ws).expect("stage");

        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(work.join("src/a.rs"), b"v2-guest").expect("write");
        let marker = tmp.join("pwned");
        std::fs::create_dir_all(work.join(".git")).expect("mkdir");
        std::fs::write(
            work.join(".git/config"),
            format!("[core]\n\tfsmonitor = touch {}\n", marker.display()),
        )
        .expect("write evil config");

        let plan = manager.import_plan("s1", &ws).expect("plan");
        let built = build_import_draft(
            &workspace,
            windagent_protocol::v3::SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts.clone(),
        )
        .expect("build draft");
        assert_eq!(built.copied, vec!["src/a.rs".to_string()]);
        assert!(built.conflicts.is_empty(), "{:?}", built.conflicts);
        let changeset = built.draft.build().expect("changeset");
        let committed = workspace.commit(changeset).await.expect("commit");
        assert!(
            workspace.changeset(&committed.id).is_some(),
            "changeset nhập phải xem lại/hoàn tác được"
        );
        assert!(
            !marker.exists(),
            "host đã thực thi lệnh từ .git/config của guest"
        );
        assert_eq!(
            std::fs::read(ws.join("src/a.rs")).expect("read"),
            b"v2-guest"
        );
        manager
            .mark_imported("s1", &built.copied, &built.deleted)
            .expect("mark imported");
        let plan2 = manager.import_plan("s1", &ws).expect("plan 2");
        assert!(plan2.to_copy.is_empty() && plan2.to_delete.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn import_ba_chieu_khong_de_len_thay_doi_host() {
        // R2-1 qua draft: (a) host+guest cùng sửa khác nhau → xung đột, giữ bản
        // host; (b) guest xóa, host đã sửa → xung đột, không xóa bản host.
        // Draft không có op nào cho hai đường này.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-import3-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let ws = tmp.join("ws");
        let manager = VmManager::new(VmRoot::new(tmp.clone()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        std::fs::create_dir_all(&ws).expect("mkdir");
        std::fs::write(ws.join("both.rs"), b"v1").expect("write");
        std::fs::write(ws.join("gone.rs"), b"v1").expect("write");
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        mirror_tree(&ws, &work, true).expect("mirror");
        manager.stage_manifest("s1", &ws).expect("stage");

        std::thread::sleep(std::time::Duration::from_millis(5));
        std::fs::write(ws.join("both.rs"), b"host").expect("write");
        std::fs::write(work.join("both.rs"), b"guest").expect("write");
        std::fs::remove_file(work.join("gone.rs")).expect("guest xóa");
        std::fs::write(ws.join("gone.rs"), b"host-edited").expect("write");

        let plan = manager.import_plan("s1", &ws).expect("plan");
        let built = build_import_draft(
            &workspace,
            windagent_protocol::v3::SessionId::from("s1"),
            &work,
            &plan.to_copy,
            &plan.to_delete,
            plan.conflicts.clone(),
        )
        .expect("build draft");
        assert!(built.copied.is_empty() && built.deleted.is_empty());
        assert_eq!(
            built.conflicts,
            vec!["both.rs".to_string(), "gone.rs".to_string()]
        );
        assert_eq!(std::fs::read(ws.join("both.rs")).expect("read"), b"host");
        assert_eq!(
            std::fs::read(ws.join("gone.rs")).expect("read"),
            b"host-edited"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn lease_cu_duoc_thu_hoi_khi_thay_the_va_cleanup() {
        // M4: gắn lại phiên (lease mới) phải thu hồi token cũ; cleanup gỡ nốt
        // lease đang giữ. active_runs của loopback phản ánh đúng số token sống.
        use windagent_gateway::{
            Gateway, GatewayConfig, LoopbackGateway, MemoryCredentials, NoopUsageSink,
        };
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-lease-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).expect("mkdir");
        let gateway = Arc::new(
            Gateway::new(
                GatewayConfig::new(
                    tmp.join("models.user.json"),
                    windagent_protocol::Profile::Dev,
                ),
                Arc::new(MemoryCredentials::new()),
                Arc::new(NoopUsageSink),
            )
            .expect("gateway"),
        );
        let loopback = LoopbackGateway::new(gateway);
        let service = VmService::new(VmRoot::new(tmp.join("vmroot")));
        let run = || LoopbackRun {
            session_id: windagent_protocol::v3::SessionId::from("s1"),
            turn_id: windagent_protocol::v3::TurnId::from("vm-gateway-s1"),
            model: windagent_protocol::v3::ModelRef::auto(),
            cancel: CancellationToken::new(),
        };
        let lease1 = loopback.acquire(run()).await.expect("lease 1");
        service.store_lease("s1", lease1).await;
        assert_eq!(loopback.active_runs(), 1);
        let lease2 = loopback.acquire(run()).await.expect("lease 2");
        service.store_lease("s1", lease2).await;
        assert_eq!(
            loopback.active_runs(),
            1,
            "lease cũ phải bị thu hồi khi thay"
        );
        service.cleanup_session("s1").await;
        assert_eq!(loopback.active_runs(), 0);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn probe_tien_trinh_khong_mo_phien_dieu_khien_khi_vm_dang_ban() {
        // Guest chỉ chạy một execution một lúc; mở phiên điều khiển thứ hai
        // có thể kết thúc lệnh đang chạy. Khóa VM đang bị giữ (exec/đồng bộ)
        // thì probe trả `None` ngay, không chạm tới VM.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-probe-busy-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let service = VmService::new(VmRoot::new(tmp.join("data")));
        let sid = "g6probe1";
        let lock = service.vm_lock(sid).await;
        let guard = lock.lock().await;
        assert!(
            service.probe_processes(sid).await.expect("probe").is_none(),
            "đang giữ khóa VM thì không được probe"
        );
        drop(guard);
        // Rảnh: VM chưa từng chạy nên probe trả danh sách rỗng, không boot.
        assert_eq!(
            service.probe_processes(sid).await.expect("probe"),
            Some(Vec::new())
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn delete_session_vm_xoa_thu_muc_vm_khi_phien_bi_xoa() {
        // G6 rò rỉ VM: xóa phiên phải kill + gỡ thư mục máy ảo (gồm scratch)
        // và dọn map theo phiên. Không cần WHP: bản ghi vm.json giả, không có
        // saved-vm.json thì `kill` trong `delete` lỗi và bị bỏ qua, thư mục
        // vẫn bị gỡ.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-session-delete-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let sid = "g6del1";
        let paths = root.session_paths(sid).expect("paths");
        paths.create_dirs().expect("mkdir");
        let record = windagent_vm::VmSessionRecord {
            session_id: sid.to_string(),
            spec: VmSpec::default(),
            network_desc: String::new(),
            shares: Vec::new(),
            share_specs: Vec::new(),
            scratch_resized: false,
        };
        std::fs::write(
            paths.vm_json(),
            serde_json::to_vec_pretty(&record).expect("serialize record"),
        )
        .expect("write vm.json");
        std::fs::write(paths.scratch_img(), b"fake-scratch").expect("write scratch");
        std::fs::write(paths.work_dir().join("a.txt"), b"x").expect("write work");
        assert!(
            service.manager().record(sid).expect("record").is_some(),
            "bản ghi giả phải được nhận diện trước khi xóa"
        );
        service
            .notices
            .lock()
            .await
            .insert(sid.to_string(), "notice".to_string());
        let _lock = service.vm_lock(sid).await;
        assert!(service.exec_locks.lock().await.contains_key(sid));

        service.delete_session_vm(sid).await;

        assert!(!paths.dir().exists(), "thư mục VM của phiên phải bị xóa");
        assert!(!service.notices.lock().await.contains_key(sid));
        assert!(!service.exec_locks.lock().await.contains_key(sid));
        // Không còn bản ghi: gọi lại là no-op, không lỗi.
        service.delete_session_vm(sid).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn list_sessions_chi_giu_phien_co_ban_ghi_hoac_dang_gan_vm() {
        // Khung "Máy ảo": phiên có vm.json (đã boot ít nhất một lần) hoặc
        // đang gắn backend VM trong bộ nhớ được liệt kê, giữ thứ tự ứng
        // viên; phiên chạy trên host bị bỏ qua. Không cần WHP: không có
        // saved-vm.json nên trạng thái là NotCreated, không boot gì.
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-list-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let recorded = "g6list1";
        let paths = root.session_paths(recorded).expect("paths");
        paths.create_dirs().expect("mkdir");
        let record = windagent_vm::VmSessionRecord {
            session_id: recorded.to_string(),
            spec: VmSpec {
                root_workload: true,
                network: VmNetworkPreset::Offline,
                ..VmSpec::default()
            },
            network_desc: String::new(),
            shares: Vec::new(),
            share_specs: Vec::new(),
            scratch_resized: false,
        };
        std::fs::write(
            paths.vm_json(),
            serde_json::to_vec_pretty(&record).expect("serialize record"),
        )
        .expect("write vm.json");
        service
            .notices
            .lock()
            .await
            .insert(recorded.to_string(), "VM bị kill do vượt hạn".to_string());

        let listed = service
            .list_sessions(vec![
                ("g6host".to_string(), false),
                ("g6attached".to_string(), true),
                (recorded.to_string(), false),
            ])
            .await;

        let ids: Vec<&str> = listed.iter().map(|s| s.session_id.as_str()).collect();
        assert_eq!(ids, ["g6attached", recorded]);
        assert_eq!(listed[0].state, VmState::NotCreated);
        assert_eq!(listed[1].state, VmState::NotCreated);
        assert!(listed[1].root, "spec trong vm.json phải được phản ánh");
        assert_eq!(listed[1].preset, VmNetworkPreset::Offline);
        assert_eq!(
            listed[1].message.as_deref(),
            Some("VM bị kill do vượt hạn"),
            "thông báo nghiệp vụ của phiên phải đi kèm"
        );
        assert!(
            service.list_sessions(Vec::new()).await.is_empty(),
            "không có ứng viên thì danh sách rỗng"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn test_tmp(tag: &str) -> PathBuf {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        tmp
    }

    fn sample_sync_entry(stamp: u64) -> VmSyncEntry {
        VmSyncEntry {
            at_ms: SafeU64::new(stamp),
            direction: VmSyncDirection::HostToVm,
            trigger: VmSyncTrigger::TurnStart,
            files_changed: SafeU64::new(stamp),
            files_deleted: SafeU64::new(0),
            conflicts: Vec::new(),
            duration_ms: SafeU64::new(1),
            error: None,
        }
    }

    #[test]
    fn sync_log_ring_giu_500_muc_moi_nhat_va_xoa_theo_phien() {
        let log = SyncLog::default();
        for i in 0..505u64 {
            log.push("s1", sample_sync_entry(i));
        }
        let all = log.entries("s1", SYNC_LOG_CAP);
        assert_eq!(all.len(), 500, "vòng đệm chỉ giữ 500 mục");
        assert_eq!(all[0].at_ms.get(), 504, "mục mới nhất đứng đầu");
        assert_eq!(all[499].at_ms.get(), 5, "mục cũ nhất còn lại");
        log.push("s2", sample_sync_entry(1));
        assert_eq!(log.entries("s2", 10).len(), 1);
        log.clear("s1");
        assert!(log.entries("s1", 10).is_empty());
        assert_eq!(log.entries("s2", 10).len(), 1);
    }

    #[test]
    fn output_chunks_never_break_a_character() {
        let bytes = "Đã xong ✅".as_bytes();
        for cut in 0..=bytes.len() {
            let mut pending = bytes[..cut].to_vec();
            let mut text = take_text(&mut pending);
            pending.extend_from_slice(&bytes[cut..]);
            text.push_str(&take_text(&mut pending));
            assert_eq!(text, "Đã xong ✅", "cut at {cut}");
            assert!(pending.is_empty());
        }
        // Bytes that are no text at all are shown at once, except a possible start.
        let mut pending = vec![b'a', 0xff, b'b', 0xc4];
        assert_eq!(take_text(&mut pending), "a\u{fffd}b");
        assert_eq!(pending, [0xc4]);
    }

    #[tokio::test]
    async fn sync_log_gioi_han_limit_va_cleanup_xoa_bo_dem() {
        let tmp = test_tmp("sync-log-cleanup");
        let service = VmService::new(VmRoot::new(tmp.clone()));
        let mut sync_tap = service.subscribe_sync();
        for i in 0..3u64 {
            service.record_sync(
                "s1",
                VmSyncDirection::HostToVm,
                VmSyncTrigger::TurnStart,
                i,
                0,
                Vec::new(),
                Duration::from_millis(3),
                None,
            );
        }
        let mut tapped = Vec::new();
        for _ in 0..3 {
            tapped.push(
                tokio::time::timeout(WAIT, sync_tap.recv())
                    .await
                    .expect("sync tap timeout")
                    .expect("sync tap closed"),
            );
        }
        assert_eq!(tapped.len(), 3);
        assert!(
            tapped
                .iter()
                .all(|(session, entry)| session == "s1" && entry.files_changed.get() <= 2)
        );
        assert_eq!(service.sync_log("s1", 100).len(), 3);
        assert_eq!(service.sync_log("s1", 0).len(), 1, "limit kẹp dưới 1");
        assert_eq!(service.sync_log("s1", 2).len(), 2);
        assert_eq!(service.sync_log("s1", 1000).len(), 3);
        let newest = service.sync_log("s1", 10);
        assert_eq!(newest[0].files_changed.get(), 2);
        service.cleanup_session("s1").await;
        assert!(service.sync_log("s1", 10).is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn cac_diem_dong_bo_deu_ghi_nhat_ky_khong_can_whp() {
        let tmp = test_tmp("sync-points");
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(ws.join("a.rs"), b"host-v1").expect("write ws");
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        let paths = root.session_paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        mirror_tree(&ws, &paths.work_dir(), true).expect("mirror");
        service.manager().stage_manifest("s1", &ws).expect("stage");
        std::thread::sleep(Duration::from_millis(10));

        // Không có saved-vm.json → mọi lần đẩy/đồng bộ guest đều lỗi nhưng
        // nhật ký vẫn phải ghi đủ mục với direction/trigger đúng.
        assert!(service.sync_before_exec("s1", &ws).await.is_err());
        assert!(service.sync_after_exec("s1").await.is_err());
        assert!(
            service
                .sync_host_to_vm("s1", &ws, VmSyncTrigger::TurnStart)
                .await
                .is_err()
        );
        assert!(
            service
                .sync_vm_to_work("s1", VmSyncTrigger::TurnEnd)
                .await
                .is_err()
        );
        assert!(service.import_from_work("s1", &workspace).await.is_err());
        assert!(service.export_to_work("s1").await.is_err());
        assert!(
            service
                .resolve_conflict("s1", &workspace, "a.rs", false)
                .await
                .expect("giữ bản host không cần VM")
        );
        assert!(
            service
                .resolve_conflict("s1", &workspace, "../evil", true)
                .await
                .is_err()
        );

        let entries = service.sync_log("s1", 100);
        assert_eq!(entries.len(), 8, "{entries:?}");
        let has = |direction: VmSyncDirection, trigger: VmSyncTrigger, failed: bool| {
            entries.iter().any(|entry| {
                entry.direction == direction
                    && entry.trigger == trigger
                    && entry.error.is_some() == failed
            })
        };
        assert!(has(
            VmSyncDirection::HostToVm,
            VmSyncTrigger::TurnStart,
            true
        ));
        assert!(has(VmSyncDirection::VmToWork, VmSyncTrigger::TurnEnd, true));
        assert!(has(VmSyncDirection::HostToVm, VmSyncTrigger::Exec, true));
        assert!(has(VmSyncDirection::VmToWork, VmSyncTrigger::Exec, true));
        assert!(has(VmSyncDirection::Import, VmSyncTrigger::User, true));
        assert!(has(VmSyncDirection::Export, VmSyncTrigger::User, true));
        let resolved_ok = entries
            .iter()
            .find(|entry| entry.direction == VmSyncDirection::Resolve && entry.error.is_none())
            .expect("giải quyết giữ bản host phải ghi nhật ký thành công");
        assert_eq!(resolved_ok.trigger, VmSyncTrigger::User);
        assert_eq!(resolved_ok.files_changed.get(), 1);
        assert!(has(VmSyncDirection::Resolve, VmSyncTrigger::User, true));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn changes_preview_them_sua_xoa_va_xung_dot_khong_ghi_dia() {
        let tmp = test_tmp("changes-preview");
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        for (name, text) in [
            ("keep.rs", "keep"),
            ("mod.rs", "v1"),
            ("del.rs", "v1"),
            ("conflict.rs", "v1"),
        ] {
            std::fs::write(ws.join(name), text).expect("write ws");
        }
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        let paths = root.session_paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();
        mirror_tree(&ws, &work, true).expect("mirror");
        service.manager().stage_manifest("s1", &ws).expect("stage");
        std::thread::sleep(Duration::from_millis(10));

        std::fs::write(work.join("mod.rs"), b"v2-guest").expect("sửa guest");
        std::fs::write(work.join("added.rs"), b"new-guest").expect("thêm guest");
        std::fs::remove_file(work.join("del.rs")).expect("xóa guest");
        std::fs::write(ws.join("conflict.rs"), b"host-edit").expect("sửa host");
        std::fs::write(work.join("conflict.rs"), b"guest-edit").expect("sửa guest");

        let files = service
            .changes_preview("s1", &workspace)
            .await
            .expect("preview");
        let names: Vec<&str> = files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(
            names,
            ["added.rs", "conflict.rs", "del.rs", "mod.rs"],
            "phải sắp theo đường dẫn"
        );
        let get = |name: &str| {
            files
                .iter()
                .find(|file| file.path == name)
                .unwrap_or_else(|| panic!("thiếu {name}"))
        };
        let added = get("added.rs");
        assert_eq!(added.change, VmFileChangeKind::Added);
        assert!(!added.conflict);
        assert_eq!(added.guest_size.map(SafeU64::get), Some(9));
        let modified = get("mod.rs");
        assert_eq!(modified.change, VmFileChangeKind::Modified);
        assert!(!modified.conflict);
        assert_eq!(modified.guest_size.map(SafeU64::get), Some(8));
        let deleted = get("del.rs");
        assert_eq!(deleted.change, VmFileChangeKind::Deleted);
        assert!(!deleted.conflict);
        assert_eq!(deleted.guest_size, None);
        let conflict = get("conflict.rs");
        assert!(conflict.conflict);
        assert_eq!(conflict.change, VmFileChangeKind::Modified);
        assert_eq!(conflict.guest_size.map(SafeU64::get), Some(10));

        // Chạy khô: workspace thật không bị đổi.
        assert_eq!(
            std::fs::read(ws.join("conflict.rs")).expect("read"),
            b"host-edit"
        );
        assert_eq!(std::fs::read(ws.join("mod.rs")).expect("read"), b"v1");
        assert!(ws.join("del.rs").is_file());
        assert!(!ws.join("added.rs").exists());

        let empty = service
            .changes_preview("khong-co-vm", &workspace)
            .await
            .expect("phiên chưa có VM phải rỗng");
        assert!(empty.is_empty());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn diff_khong_di_qua_junction_o_thu_muc_trung_gian() {
        // `work\` do guest kiểm soát: một junction ở thư mục trung gian không
        // được dẫn `vm/diff` ra đọc tệp ngoài gốc.
        let tmp = test_tmp("diff-junction");
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        let paths = root.session_paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let outside = tmp.join("outside");
        std::fs::create_dir_all(&outside).expect("outside dir");
        std::fs::write(outside.join("secret.txt"), "secret").expect("outside file");
        let link = paths.work_dir().join("sub");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let status = std::process::Command::new("cmd")
                .creation_flags(0x0800_0000)
                .args([
                    "/d",
                    "/s",
                    "/c",
                    "mklink",
                    "/J",
                    &link.to_string_lossy(),
                    &outside.to_string_lossy(),
                ])
                .status()
                .expect("run mklink");
            assert!(status.success(), "mklink /J must succeed on Windows");
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(&outside, &link).expect("symlink");
        let result = service
            .diff_files("s1", &ws, "sub/secret.txt")
            .await
            .expect("diff");
        assert!(
            result.guest_text.is_none(),
            "không được đọc tệp qua junction: {:?}",
            result.guest_text
        );
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn diff_tu_choi_duong_dan_xau_va_cat_nhi_phan_qua_lon_thieu_phia() {
        let tmp = test_tmp("diff");
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        let paths = root.session_paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let work = paths.work_dir();

        std::fs::write(ws.join("normal.txt"), "host\n").expect("write");
        std::fs::write(work.join("normal.txt"), "guest\n").expect("write");
        std::fs::write(ws.join("only-host.txt"), "host-only").expect("write");
        std::fs::write(work.join("only-work.txt"), "guest-only").expect("write");
        std::fs::write(ws.join("nul.txt"), b"a\0b").expect("write");
        std::fs::write(work.join("nul.txt"), b"a\0b").expect("write");
        std::fs::write(work.join("raw.bin"), [0xffu8, 0xfe]).expect("write");
        std::fs::write(ws.join("big.txt"), b"small").expect("write");
        std::fs::write(work.join("big.txt"), vec![b'a'; 1024 * 1024 + 1]).expect("write big");

        for bad in [
            "../evil",
            "a/../b",
            ".git/config",
            "/etc/passwd",
            "C:/windows/win.ini",
            "a//b",
            "a/./b",
            "target/x",
            ".GIT/config",
            "sub/.git/config",
            "Node_Modules/x",
            "",
        ] {
            assert!(
                matches!(
                    service.diff_files("s1", &ws, bad).await,
                    Err(ErrorCode::InvalidParams)
                ),
                "phải từ chối đường dẫn: {bad:?}"
            );
        }

        let normal = service
            .diff_files("s1", &ws, "normal.txt")
            .await
            .expect("diff");
        assert_eq!(normal.host_text.as_deref(), Some("host\n"));
        assert_eq!(normal.guest_text.as_deref(), Some("guest\n"));
        assert!(!normal.binary && !normal.too_large);

        let host_only = service
            .diff_files("s1", &ws, "only-host.txt")
            .await
            .expect("diff");
        assert_eq!(host_only.host_text.as_deref(), Some("host-only"));
        assert_eq!(host_only.guest_text, None);
        let guest_only = service
            .diff_files("s1", &ws, "only-work.txt")
            .await
            .expect("diff");
        assert_eq!(guest_only.host_text, None);
        assert_eq!(guest_only.guest_text.as_deref(), Some("guest-only"));

        let nul = service
            .diff_files("s1", &ws, "nul.txt")
            .await
            .expect("diff");
        assert!(nul.binary);
        assert!(!nul.too_large);
        assert!(nul.host_text.is_none() && nul.guest_text.is_none());
        let raw = service
            .diff_files("s1", &ws, "raw.bin")
            .await
            .expect("diff");
        assert!(raw.binary);
        assert!(raw.host_text.is_none() && raw.guest_text.is_none());

        let big = service
            .diff_files("s1", &ws, "big.txt")
            .await
            .expect("diff");
        assert!(big.too_large);
        assert!(!big.binary);
        assert!(big.host_text.is_none() && big.guest_text.is_none());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn import_va_export_khi_khoa_vm_bi_giu_khong_cham_guest() {
        let tmp = test_tmp("import-lock");
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(ws.join("a.rs"), b"v1").expect("write ws");
        let workspace = open_test_workspace(&ws, &tmp.join("profile"));
        let paths = root.session_paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let (_id, mut rx, _guard) = register_fake(&service, "s1", "s1", "sleep 30", 1);
        let lock = service.vm_lock("s1").await;
        let vm_guard = lock.lock().await;
        let import_error = service
            .import_from_work_waiting("s1", &workspace, Duration::from_millis(50))
            .await
            .expect_err("khóa VM đang bị giữ thì import phải báo bận");
        assert!(
            import_error.contains("máy ảo đang chạy lệnh"),
            "thông báo rõ tiếng Việt: {import_error}"
        );
        let export_error = service
            .export_to_work_waiting("s1", Duration::from_millis(50))
            .await
            .expect_err("khóa VM đang bị giữ thì export phải báo bận");
        assert!(
            export_error.to_string().contains("máy ảo đang chạy lệnh"),
            "thông báo rõ tiếng Việt: {export_error}"
        );
        assert!(
            rx.try_recv().is_err(),
            "không được gửi yêu cầu nào vào exec đang chạy"
        );
        drop(vm_guard);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    struct FakeMemoryOps {
        label: &'static str,
        state: MemoryState,
        log: Arc<StdMutex<Vec<String>>>,
    }

    impl FakeMemoryOps {
        fn record(&self, event: &str) {
            self.log
                .lock()
                .expect("log poisoned")
                .push(format!("{}:{event}", self.label));
        }
    }

    impl MemoryOps for FakeMemoryOps {
        fn query(&self) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
            Box::pin(async move {
                self.record("query");
                tokio::task::yield_now().await;
                Ok(self.state)
            })
        }

        fn set_plugged(&self, bytes: u64) -> BoxFuture<'_, Result<MemoryState, VmOperationError>> {
            Box::pin(async move {
                self.record(&format!("plug:{bytes}"));
                tokio::task::yield_now().await;
                Ok(self.state)
            })
        }

        fn apply_guest(&self, change: MemoryChange) -> BoxFuture<'_, Result<(), VmOperationError>> {
            Box::pin(async move {
                self.record(&format!(
                    "guest:{}:{}",
                    change.action == MemoryAction::Add,
                    change.size
                ));
                tokio::task::yield_now().await;
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn hai_set_memory_dong_thoi_khong_xen_ke_buoc() {
        let service = test_service("memory-serial");
        let lock = service.resource_lock("s1").await;
        let log = Arc::new(StdMutex::new(Vec::new()));
        let state = MemoryState {
            capacity_bytes: 4096 << 20,
            active_bytes: 2048 << 20,
            plugged_bytes: 0,
        };
        let ops_a = FakeMemoryOps {
            label: "A",
            state,
            log: Arc::clone(&log),
        };
        let ops_b = FakeMemoryOps {
            label: "B",
            state,
            log: Arc::clone(&log),
        };
        let (result_a, result_b) = tokio::join!(
            set_memory_serialized(lock.as_ref(), &ops_a, 2560),
            set_memory_serialized(lock.as_ref(), &ops_b, 3072),
        );
        result_a.expect("A xong");
        result_b.expect("B xong");
        let events = log.lock().expect("log poisoned").clone();
        assert!(events.len() >= 4, "{events:?}");
        for label in ["A", "B"] {
            assert_eq!(
                events
                    .iter()
                    .filter(|event| event.starts_with(&format!("{label}:query")))
                    .count(),
                1,
                "mỗi lần set_memory query đúng một lần: {events:?}"
            );
        }
        let transitions = events
            .windows(2)
            .filter(|pair| pair[0].split(':').next() != pair[1].split(':').next())
            .count();
        assert_eq!(
            transitions, 1,
            "hai lần set_memory đồng thời không được xen kẽ bước: {events:?}"
        );
    }

    fn test_service(name: &str) -> VmService {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-{name}-{}-{}",
            std::process::id(),
            now_epoch_ms()
        ));
        VmService::new(VmRoot::new(tmp))
    }

    fn register_fake(
        service: &VmService,
        owner: &str,
        session: &str,
        command: &str,
        started_ms: u64,
    ) -> (
        String,
        tokio::sync::mpsc::UnboundedReceiver<ExecRequest>,
        ExecGuard,
    ) {
        service.exec_registry.register(NewExec {
            owner_session_id: owner.to_string(),
            session_id: SessionId::from(session),
            tool_call_id: Some(ToolCallId::from("call-1")),
            command: command.to_string(),
            cwd_guest: "/tmp/work".to_string(),
            started_ms,
            guestd: false,
        })
    }

    #[tokio::test]
    async fn exec_registry_dang_ky_danh_sach_va_go_dung_chu() {
        let service = test_service("reg-list");
        let (id_a, _rx_a, guard_a) = register_fake(&service, "s1", "s1", "sleep 2", 100);
        let (id_b, _rx_b, _guard_b) = register_fake(&service, "s1", "sub-1", "sleep 1", 50);
        let (_id_c, _rx_c, _guard_c) = register_fake(&service, "s2", "s2", "echo c", 10);
        assert_ne!(id_a, id_b, "exec_id phải duy nhất");
        let listed = service.list_execs("s1");
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert_eq!(listed[0].exec_id, id_b, "cũ trước (started_ms nhỏ hơn)");
        assert_eq!(listed[0].session_id, SessionId::from("sub-1"));
        assert_eq!(listed[0].tool_call_id, Some(ToolCallId::from("call-1")));
        assert_eq!(listed[0].cwd_guest, "/tmp/work");
        assert!(listed.iter().all(|entry| entry.stdin_open));
        assert_eq!(service.list_execs("s2").len(), 1);
        drop(guard_a);
        let listed = service.list_execs("s1");
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].exec_id, id_b);
    }

    #[test]
    fn exec_registry_go_dang_ky_khi_panic() {
        let service = test_service("reg-panic");
        let registry = service.exec_registry.clone();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _entry = registry.register(NewExec {
                owner_session_id: "p1".to_string(),
                session_id: SessionId::from("p1"),
                tool_call_id: None,
                command: "sleep 100".to_string(),
                cwd_guest: "/tmp/work".to_string(),
                started_ms: 1,
                guestd: false,
            });
            panic!("exec loop panics");
        }));
        assert!(result.is_err());
        assert!(
            service.list_execs("p1").is_empty(),
            "guard RAII phải gỡ đăng ký khi panic"
        );
    }

    #[tokio::test]
    async fn exec_cancel_dinh_tuyen_dung_exec_va_bao_not_found() {
        let service = test_service("cancel");
        let (id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
        let (id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
        let (id_other, _rxo, _go) = register_fake(&service, "s2", "s2", "cmd3", 3);

        let responder = tokio::spawn(async move {
            match rx2.recv().await {
                Some(ExecRequest::Cancel { reply }) => {
                    let _ = reply.send(true);
                }
                _ => panic!("expected cancel on exec2"),
            }
        });
        assert_eq!(service.cancel_exec("s1", &id2).await, Ok(true));
        responder.await.expect("responder");
        assert!(rx1.try_recv().is_err(), "exec1 không được nhận lệnh hủy");

        // Sai VM / không tồn tại -> NotFound.
        assert_eq!(
            service.cancel_exec("s2", &id1).await,
            Err(ErrorCode::NotFound)
        );
        assert_eq!(
            service.cancel_exec("s1", &id_other).await,
            Err(ErrorCode::NotFound)
        );
        assert_eq!(
            service.cancel_exec("s1", "missing-exec").await,
            Err(ErrorCode::NotFound)
        );

        // Exec đã chết (kênh đóng) -> cancelled:false.
        let (id_dead, rx_dead, _gdead) = register_fake(&service, "s1", "s1", "dead", 4);
        drop(rx_dead);
        assert_eq!(service.cancel_exec("s1", &id_dead).await, Ok(false));

        // Vòng exec đóng phản hồi giữa chừng -> cancelled:false.
        let (id_closed, mut rx_closed, _gclosed) = register_fake(&service, "s1", "s1", "closed", 5);
        let closer = tokio::spawn(async move {
            match rx_closed.recv().await {
                Some(ExecRequest::Cancel { reply }) => drop(reply),
                _ => panic!("expected cancel"),
            }
        });
        assert_eq!(service.cancel_exec("s1", &id_closed).await, Ok(false));
        closer.await.expect("closer");

        // Exec đã kết thúc và đã gỡ khỏi sổ: id hợp lệ -> cancelled:false,
        // nhưng hỏi từ VM khác vẫn NotFound.
        let (id_ended, rx_ended, guard_ended) = register_fake(&service, "s1", "s1", "ended", 6);
        drop(rx_ended);
        drop(guard_ended);
        assert_eq!(service.cancel_exec("s1", &id_ended).await, Ok(false));
        assert_eq!(
            service.cancel_exec("s2", &id_ended).await,
            Err(ErrorCode::NotFound)
        );
    }

    #[tokio::test]
    async fn exec_stdin_dinh_tuyen_va_cap_nhat_stdin_open() {
        let service = test_service("stdin");
        let (id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
        let (id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
        let responder = tokio::spawn(async move {
            match rx2.recv().await {
                Some(ExecRequest::Stdin {
                    data, close, reply, ..
                }) => {
                    assert_eq!(data, b"hello\n");
                    assert!(close);
                    let _ = reply.send(Ok((data.len(), false)));
                }
                _ => panic!("expected stdin on exec2"),
            }
        });
        assert_eq!(
            service
                .exec_stdin("s1", &id2, "hello\n".to_string(), true)
                .await,
            Ok((6, false))
        );
        responder.await.expect("responder");
        assert!(rx1.try_recv().is_err(), "exec1 không được nhận stdin");
        let listed = service.list_execs("s1");
        let entry1 = listed
            .iter()
            .find(|entry| entry.exec_id == id1)
            .expect("exec1");
        let entry2 = listed
            .iter()
            .find(|entry| entry.exec_id == id2)
            .expect("exec2");
        assert!(entry1.stdin_open, "stdin exec1 còn mở");
        assert!(!entry2.stdin_open, "stdin exec2 đã đóng");

        assert_eq!(
            service.exec_stdin("s2", &id1, "x".to_string(), false).await,
            Err(ErrorCode::NotFound)
        );
        assert_eq!(
            service
                .exec_stdin("s1", "missing-exec", "x".to_string(), false)
                .await,
            Err(ErrorCode::NotFound)
        );
    }

    #[tokio::test]
    async fn gioi_han_ghi_stdin_va_terminal_toi_da_64_kib() {
        let service = test_service("input-limit");
        let big = vec![b'x'; MAX_GUESTD_INPUT_BYTES + 1];
        let error = service
            .terminal_write("s1", "missing", &big)
            .await
            .expect_err("terminal_write quá 64 KiB phải lỗi");
        assert_eq!(error.code, ErrorCode::InvalidParams);
        assert!(
            error.message.contains(&MAX_GUESTD_INPUT_BYTES.to_string()),
            "thông điệp phải nêu giới hạn: {}",
            error.message
        );
        let at_limit = vec![b'x'; MAX_GUESTD_INPUT_BYTES];
        assert_eq!(
            service
                .terminal_write("s1", "missing", &at_limit)
                .await
                .expect_err("đúng giới hạn thì đi tiếp tới bước tìm terminal")
                .code,
            ErrorCode::NotFound
        );

        let big_stdin = "x".repeat(MAX_GUESTD_INPUT_BYTES + 1);
        assert_eq!(
            service
                .exec_stdin("s1", "missing-exec", big_stdin, false)
                .await,
            Err(ErrorCode::InvalidParams)
        );
        let at_limit_stdin = "x".repeat(MAX_GUESTD_INPUT_BYTES);
        assert_eq!(
            service
                .exec_stdin("s1", "missing-exec", at_limit_stdin, false)
                .await,
            Err(ErrorCode::NotFound)
        );
    }

    #[tokio::test]
    async fn guestd_script_sinh_request_id_moi_va_giu_tag_sync() {
        let service = Arc::new(test_service("guestd-sync-reqid"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (ids_tx, ids_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let mut ids = Vec::new();
            for index in 0..2 {
                let (id, op, _) = wire.expect_request(WAIT).await;
                let Op::Spawn(request) = op else {
                    panic!("mong đợi Spawn, nhận {op:?}");
                };
                assert_eq!(request.tag.as_deref(), Some("sync"));
                ids.push(request.request_id.clone());
                wire.reply_ok(
                    id,
                    Reply::Spawned {
                        exec_id: format!("sync-{index}"),
                        pid: 30 + index,
                        existing: false,
                    },
                )
                .await;
                wire.send(
                    Frame::Event(Event::Exit {
                        exec_id: format!("sync-{index}"),
                        exit: exit_info(Some(0), None),
                    }),
                    &[],
                )
                .await;
            }
            let _ = ids_tx.send(ids);
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        service
            .run_guestd_script(sid, "echo a", Duration::from_secs(5))
            .await
            .expect("script 1");
        service
            .run_guestd_script(sid, "echo b", Duration::from_secs(5))
            .await
            .expect("script 2");
        let ids = ids_rx.await.expect("ids");
        assert_eq!(ids.len(), 2);
        assert_ne!(ids[0], ids[1], "request_id mỗi lần spawn phải khác nhau");
        for id in &ids {
            assert!(uuid::Uuid::parse_str(id).is_ok(), "{id}");
        }
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[test]
    fn autoscale_tang_gap_doi_sau_3_mau_cao_lien_tiep_va_khong_vuot_possible() {
        let start = Instant::now();
        let mut state = AutoscaleState::default();
        let mut now = start;
        for sample in 0..2 {
            let (next, decision) = autoscale_step(&state, 75.1, 2, 8, now);
            assert_eq!(decision, None, "mẫu {sample} chưa đủ 3 mẫu");
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
        let (next, decision) = autoscale_step(&state, 80.0, 2, 8, now);
        assert_eq!(decision, Some(4), "3 mẫu > 75% phải nhân đôi 2 → 4");
        assert_eq!(
            next.cooldown_until,
            Some(now + AUTOSCALE_COOLDOWN),
            "phải bắt đầu cooldown 60 s"
        );
        assert_eq!(next.high_streak, 0, "đổi xong phải xoá chuỗi đếm");

        let mut state = AutoscaleState::default();
        let mut now = start;
        for _ in 0..2 {
            let (next, decision) = autoscale_step(&state, 90.0, 6, 8, now);
            assert_eq!(decision, None);
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
        let (_, decision) = autoscale_step(&state, 90.0, 6, 8, now);
        assert_eq!(decision, Some(8), "nhân đôi 6 → 12 phải kẹp về possible 8");

        // Đã ở possible: không còn quyết định đổi.
        let mut state = AutoscaleState::default();
        let mut now = start;
        for _ in 0..3 {
            let (next, decision) = autoscale_step(&state, 99.0, 8, 8, now);
            assert_eq!(decision, None);
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
    }

    #[test]
    fn autoscale_giam_mot_sau_30_mau_thap_va_toi_thieu_1() {
        let start = Instant::now();
        let mut state = AutoscaleState::default();
        let mut now = start;
        for sample in 0..29 {
            let (next, decision) = autoscale_step(&state, 24.9, 4, 8, now);
            assert_eq!(decision, None, "mẫu {sample} chưa đủ 30 mẫu");
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
        let (next, decision) = autoscale_step(&state, 20.0, 4, 8, now);
        assert_eq!(decision, Some(3), "30 mẫu < 25% phải bớt 1");
        assert_eq!(next.low_streak, 0);
        assert!(next.cooldown_until.is_some());

        let mut state = AutoscaleState::default();
        let mut now = start;
        for _ in 0..29 {
            let (next, decision) = autoscale_step(&state, 10.0, 2, 8, now);
            assert_eq!(decision, None, "mẫu trước mẫu thứ 30");
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
        let (_, decision) = autoscale_step(&state, 10.0, 2, 8, now);
        assert_eq!(decision, Some(1), "2 → 1");

        let mut state = AutoscaleState::default();
        let mut now = start;
        for _ in 0..30 {
            let (next, decision) = autoscale_step(&state, 1.0, 1, 8, now);
            assert_eq!(decision, None, "không được giảm dưới 1");
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
    }

    #[test]
    fn autoscale_cooldown_60s_va_nguong_bien_khong_doi() {
        let start = Instant::now();
        // 2 mẫu cao, 1 mẫu giữa → chuỗi đứt, không đổi.
        let mut state = AutoscaleState::default();
        let (state1, decision) = autoscale_step(&state, 90.0, 2, 8, start);
        assert_eq!(decision, None);
        let (state2, decision) =
            autoscale_step(&state1, 90.0, 2, 8, start + AUTOSCALE_SAMPLE_INTERVAL);
        assert_eq!(decision, None);
        let (state3, decision) =
            autoscale_step(&state2, 75.0, 2, 8, start + AUTOSCALE_SAMPLE_INTERVAL * 2);
        assert_eq!(decision, None);
        state = state3;
        assert_eq!(state.high_streak, 0, "đúng ngưỡng 75% không phải mẫu cao");
        let (state4, _) = autoscale_step(&state, 25.0, 4, 8, start + AUTOSCALE_SAMPLE_INTERVAL * 3);
        assert_eq!(state4.low_streak, 0, "đúng ngưỡng 25% không phải mẫu thấp");

        // Kích hoạt tăng tại T.
        let t_trigger = start + AUTOSCALE_SAMPLE_INTERVAL * 2;
        let mut state = AutoscaleState::default();
        let mut decision = None;
        for i in 0..3 {
            let (next, outcome) =
                autoscale_step(&state, 80.0, 2, 8, start + AUTOSCALE_SAMPLE_INTERVAL * i);
            state = next;
            decision = outcome;
        }
        assert_eq!(decision, Some(4));
        // Trong 60 s: các mẫu cao bị bỏ qua, không đổi và không tích luỹ chuỗi.
        for i in 1..=5 {
            let now = t_trigger + AUTOSCALE_SAMPLE_INTERVAL * i;
            let (next, outcome) = autoscale_step(&state, 90.0, 4, 8, now);
            assert_eq!(outcome, None, "còn trong cooldown tại {i}");
            assert_eq!(next.high_streak, 0);
            state = next;
        }
        // Hết cooldown tại +60 s: cần đủ 3 mẫu cao mới đổi tiếp.
        let t_after = t_trigger + AUTOSCALE_COOLDOWN;
        let (next, outcome) = autoscale_step(&state, 90.0, 4, 8, t_after);
        assert_eq!(outcome, None);
        let (next, outcome) =
            autoscale_step(&next, 90.0, 4, 8, t_after + AUTOSCALE_SAMPLE_INTERVAL);
        assert_eq!(outcome, None);
        let (_, outcome) =
            autoscale_step(&next, 90.0, 4, 8, t_after + AUTOSCALE_SAMPLE_INTERVAL * 2);
        assert_eq!(outcome, Some(8), "hết cooldown và đủ 3 mẫu thì tăng tiếp");
    }

    #[tokio::test]
    async fn set_resources_dinh_tuyen_qua_exec_moi_nhat_khi_co_lenh_dang_chay() {
        let service = test_service("resources-exec");
        let lock = service.vm_lock("s1").await;
        let guard = lock.lock().await;
        let (_id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
        let (_id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
        let expected = VmResourceState {
            online_cpus: 3,
            possible_cpus: 8,
            mem_total_kib: 2048 * 1024,
            mem_available_kib: 1024 * 1024,
        };
        let responder = tokio::spawn(async move {
            match rx2.recv().await {
                Some(ExecRequest::Resources {
                    online_cpus,
                    memory,
                    deadline,
                    reply,
                }) => {
                    assert_eq!(online_cpus, Some(3));
                    assert_eq!(memory, None);
                    assert!(deadline > Instant::now());
                    let _ = reply.send(Ok(expected));
                }
                _ => panic!("expected resources on latest exec"),
            }
        });
        assert_eq!(service.set_resources("s1", Some(3)).await, Ok(expected));
        responder.await.expect("responder");
        assert!(
            rx1.try_recv().is_err(),
            "exec cũ không được nhận yêu cầu tài nguyên"
        );
        drop(guard);
    }

    #[tokio::test]
    async fn set_resources_khi_vm_ranh_khong_gui_qua_exec_registry_va_bao_loi_ro() {
        let service = test_service("resources-idle");
        let (_id, mut rx, _g) = register_fake(&service, "s1", "s1", "idle-cmd", 1);
        // Không giữ khóa VM: đường rảnh chạy manager.set_resources; phiên
        // chưa có VM nên lỗi NotFound rõ ràng, không đụng tới exec registry.
        let result = service
            .set_resources_waiting("s1", Some(1), Duration::from_millis(50))
            .await;
        assert_eq!(result, Err(ErrorCode::NotFound));
        assert!(
            rx.try_recv().is_err(),
            "đường rảnh không được gửi yêu cầu qua control exec"
        );
    }

    #[tokio::test]
    async fn set_resources_khoa_ban_khong_co_exec_thu_lai_roi_timeout() {
        let service = test_service("resources-busy");
        let lock = service.vm_lock("s1").await;
        let guard = lock.lock().await;
        let result = service
            .set_resources_waiting("s1", Some(2), Duration::from_millis(50))
            .await;
        assert_eq!(result, Err(ErrorCode::Timeout));
        drop(guard);
    }

    #[tokio::test]
    async fn doi_ram_dinh_tuyen_qua_exec_moi_nhat_khi_co_lenh_dang_chay() {
        let service = test_service("memory-exec");
        let lock = service.vm_lock("s1").await;
        let guard = lock.lock().await;
        let (_id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
        let (_id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
        let change = MemoryChange::new(2 << 30, 128 << 20, MemoryAction::Add);
        let expected = VmResourceState {
            online_cpus: 2,
            possible_cpus: 2,
            mem_total_kib: 2176 * 1024,
            mem_available_kib: 1024 * 1024,
        };
        let responder = tokio::spawn(async move {
            match rx2.recv().await {
                Some(ExecRequest::Resources {
                    online_cpus,
                    memory,
                    deadline,
                    reply,
                }) => {
                    assert_eq!(online_cpus, None);
                    assert_eq!(memory, Some(change));
                    assert!(deadline > Instant::now());
                    let _ = reply.send(Ok(expected));
                }
                _ => panic!("expected memory resources on latest exec"),
            }
        });
        let state = service
            .apply_resource_waiting("s1", None, Some(change), Duration::from_millis(50))
            .await
            .expect("memory route");
        assert_eq!(state, expected);
        responder.await.expect("responder");
        assert!(
            rx1.try_recv().is_err(),
            "exec cũ không được nhận yêu cầu đổi RAM"
        );
        drop(guard);
    }

    #[tokio::test]
    async fn doi_ram_khi_vm_ranh_khong_gui_qua_exec_registry_va_bao_loi_ro() {
        let service = test_service("memory-idle");
        let (_id, mut rx, _g) = register_fake(&service, "s1", "s1", "idle-cmd", 1);
        let change = MemoryChange::new(2 << 30, 128 << 20, MemoryAction::Add);
        let error = service
            .apply_resource_waiting("s1", None, Some(change), Duration::from_millis(50))
            .await
            .expect_err("phiên chưa có VM");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(
            rx.try_recv().is_err(),
            "đường rảnh không được gửi yêu cầu qua control exec"
        );
    }

    #[tokio::test]
    async fn dich_vu_dinh_tuyen_qua_exec_moi_nhat_khi_co_lenh_dang_chay() {
        use windagent_vm::ServiceState;
        let service = test_service("service-exec");
        let lock = service.vm_lock("s1").await;
        let guard = lock.lock().await;
        let (_id1, mut rx1, _g1) = register_fake(&service, "s1", "s1", "cmd1", 1);
        let (_id2, mut rx2, _g2) = register_fake(&service, "s1", "s1", "cmd2", 2);
        let responder = tokio::spawn(async move {
            match rx2.recv().await {
                Some(ExecRequest::Service {
                    request: ServiceRequest::Start(spec),
                    deadline,
                    reply,
                }) => {
                    assert_eq!(spec.name, "display");
                    assert_eq!(spec.command, "echo hi");
                    assert_eq!(
                        spec.env,
                        vec![("WINDAGENT_DISPLAY_TOKEN".to_string(), "tok-abc".to_string())]
                    );
                    assert!(deadline > Instant::now());
                    let _ = reply.send(Ok(ServiceReply::State(ServiceState {
                        name: spec.name,
                        running: true,
                        pid: Some(42),
                        exit_code: None,
                        signal: None,
                    })));
                }
                _ => panic!("expected service start on latest exec"),
            }
            match rx2.recv().await {
                Some(ExecRequest::Service {
                    request: ServiceRequest::Stop { name, grace },
                    reply,
                    ..
                }) => {
                    assert_eq!(name, "display");
                    assert_eq!(grace, Duration::from_secs(5));
                    let _ = reply.send(Ok(ServiceReply::State(ServiceState {
                        name,
                        running: false,
                        pid: None,
                        exit_code: None,
                        signal: Some(15),
                    })));
                }
                _ => panic!("expected service stop on latest exec"),
            }
        });
        service
            .start_service_with_env(
                "s1",
                "display",
                "echo hi",
                &[("WINDAGENT_DISPLAY_TOKEN".to_string(), "tok-abc".to_string())],
            )
            .await
            .expect("start service via exec");
        service
            .stop_service("s1", "display")
            .await
            .expect("stop service via exec");
        responder.await.expect("responder");
        assert!(
            rx1.try_recv().is_err(),
            "exec cũ không được nhận yêu cầu dịch vụ"
        );
        drop(guard);
    }

    #[tokio::test]
    async fn dich_vu_khi_vm_ranh_khong_gui_qua_exec_registry() {
        let service = test_service("service-idle");
        let (_id, mut rx, _g) = register_fake(&service, "s1", "s1", "idle-cmd", 1);
        let error = service
            .start_service("s1", "display", "echo hi")
            .await
            .expect_err("phiên chưa có VM");
        assert_eq!(error.code, ErrorCode::NotFound);
        assert!(
            rx.try_recv().is_err(),
            "đường rảnh không được gửi yêu cầu dịch vụ qua control exec"
        );
    }

    #[test]
    fn capacity_ram_mac_dinh_theo_ram_host_va_tran() {
        assert_eq!(default_memory_capacity_mib(2048, 32_768), 8192);
        assert_eq!(
            default_memory_capacity_mib(4096, 16_384),
            12_288,
            "không vượt 75% RAM vật lý host"
        );
        assert_eq!(
            default_memory_capacity_mib(4096, 65_536),
            16_384,
            "trần 16384 MiB"
        );
        assert_eq!(default_memory_capacity_mib(1024, 65_536), 4096);
        assert_eq!(
            default_memory_capacity_mib(4096, 4096),
            4096,
            "host nhỏ thì ít nhất bằng RAM boot"
        );
        assert_eq!(
            default_memory_capacity_mib(1000, 0),
            1024,
            "bội 128 và không dưới RAM boot"
        );
        assert_eq!(default_memory_capacity_mib(2048, 5000), 3712);
    }

    #[test]
    fn effective_spec_lam_tron_ram_len_boi_128() {
        let session = VmSettings {
            ram_mib: SafeU64::new(1000),
            ram_max_mib: Some(SafeU64::new(2500)),
            ..VmSettings::default()
        };
        let spec = VmService::effective_spec(None, Some(&session));
        assert_eq!(spec.memory_mib, 1024, "RAM boot 1000 MiB làm tròn lên 1024");
        assert_eq!(
            spec.memory_capacity_mib,
            Some(2560),
            "capacity 2500 MiB làm tròn lên 2560"
        );
        let spec = VmService::effective_spec(None, None);
        assert!(spec.memory_mib.is_multiple_of(128));
    }

    #[test]
    fn effective_spec_dat_capacity_ram_va_root_mac_dinh_bat() {
        let spec = VmService::effective_spec(None, None);
        assert!(spec.root_workload, "root mặc định bật");
        assert!(spec.autoscale_memory, "tự co giãn RAM mặc định bật");
        let capacity = spec.memory_capacity_mib.expect("capacity");
        assert!(capacity >= spec.memory_mib);
        assert_eq!(capacity % 128, 0);

        let session = VmSettings {
            ram_mib: SafeU64::new(2048),
            ram_max_mib: Some(SafeU64::new(6144)),
            root_workload: false,
            ..VmSettings::default()
        };
        let spec = VmService::effective_spec(None, Some(&session));
        assert_eq!(spec.memory_mib, 2048);
        assert_eq!(spec.memory_capacity_mib, Some(6144));
        assert!(!spec.root_workload, "vẫn tắt root được");
    }

    #[test]
    fn autoscale_ram_tang_512_sau_3_mau_thap_va_khong_vuot_capacity() {
        let start = Instant::now();
        let mut state = MemoryAutoscaleState::default();
        let mut now = start;
        for sample in 0..2 {
            let (next, decision) = memory_autoscale_step(&state, 14.9, 2048, 4096, now);
            assert_eq!(decision, None, "mẫu {sample} chưa đủ 3 mẫu");
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
        }
        let (next, decision) = memory_autoscale_step(&state, 10.0, 2048, 4096, now);
        assert_eq!(decision, Some(2560), "3 mẫu < 15% phải tăng 512 MiB");
        assert_eq!(next.cooldown_until, Some(now + AUTOSCALE_COOLDOWN));
        assert_eq!(next.low_streak, 0);

        let mut state = MemoryAutoscaleState::default();
        let mut now = start;
        for _ in 0..3 {
            let (next, decision) = memory_autoscale_step(&state, 5.0, 3584, 4096, now);
            state = next;
            now += AUTOSCALE_SAMPLE_INTERVAL;
            if now >= start + AUTOSCALE_SAMPLE_INTERVAL * 3 {
                assert_eq!(decision, Some(4096), "không vượt capacity");
            }
        }

        // Đã ở capacity: không còn quyết định đổi.
        let start = Instant::now();
        let mut state = MemoryAutoscaleState::default();
        let mut decision = None;
        for i in 0..3 {
            let (next, outcome) = memory_autoscale_step(
                &state,
                1.0,
                4096,
                4096,
                start + AUTOSCALE_SAMPLE_INTERVAL * i,
            );
            state = next;
            decision = outcome;
        }
        assert_eq!(decision, None);
    }

    #[test]
    fn autoscale_ram_nguong_bien_cooldown_60s_va_khong_tu_giam() {
        let start = Instant::now();
        // Đúng 15% không phải mẫu thấp; chuỗi đứt khi có mẫu bình thường.
        let (state1, decision) =
            memory_autoscale_step(&MemoryAutoscaleState::default(), 14.0, 2048, 4096, start);
        assert_eq!(decision, None);
        let (state2, decision) =
            memory_autoscale_step(&state1, 14.0, 2048, 4096, start + AUTOSCALE_SAMPLE_INTERVAL);
        assert_eq!(decision, None);
        let (state3, decision) = memory_autoscale_step(
            &state2,
            15.0,
            2048,
            4096,
            start + AUTOSCALE_SAMPLE_INTERVAL * 2,
        );
        assert_eq!(decision, None);
        assert_eq!(state3.low_streak, 0);

        // Kích hoạt tại T.
        let mut state = MemoryAutoscaleState::default();
        let mut decision = None;
        for i in 0..3 {
            let (next, outcome) = memory_autoscale_step(
                &state,
                10.0,
                2048,
                4096,
                start + AUTOSCALE_SAMPLE_INTERVAL * i,
            );
            state = next;
            decision = outcome;
        }
        assert_eq!(decision, Some(2560));
        let trigger = start + AUTOSCALE_SAMPLE_INTERVAL * 2;
        // Trong 60 s cooldown: bỏ qua mẫu thấp, không tích luỹ chuỗi.
        for i in 1..=5 {
            let (next, outcome) = memory_autoscale_step(
                &state,
                10.0,
                2560,
                4096,
                trigger + AUTOSCALE_SAMPLE_INTERVAL * i,
            );
            assert_eq!(outcome, None, "còn trong cooldown tại {i}");
            assert_eq!(next.low_streak, 0);
            state = next;
        }
        let after = trigger + AUTOSCALE_COOLDOWN;
        let (next, outcome) = memory_autoscale_step(&state, 10.0, 2560, 4096, after);
        assert_eq!(outcome, None);
        let (next, outcome) =
            memory_autoscale_step(&next, 10.0, 2560, 4096, after + AUTOSCALE_SAMPLE_INTERVAL);
        assert_eq!(outcome, None);
        let (_, outcome) = memory_autoscale_step(
            &next,
            10.0,
            2560,
            4096,
            after + AUTOSCALE_SAMPLE_INTERVAL * 2,
        );
        assert_eq!(
            outcome,
            Some(3072),
            "hết cooldown và đủ 3 mẫu thì tăng tiếp"
        );

        // Nhiều RAM trống: KHÔNG tự giảm.
        let mut state = MemoryAutoscaleState::default();
        for i in 0..40 {
            let (next, outcome) = memory_autoscale_step(
                &state,
                99.0,
                3072,
                4096,
                start + AUTOSCALE_SAMPLE_INTERVAL * i,
            );
            assert_eq!(
                outcome, None,
                "kernel chưa hỗ trợ hotremove nên không tự giảm"
            );
            state = next;
        }
    }

    #[test]
    fn live_tail_chen_output_theo_thu_tu_va_gio_hoa_nhip() {
        let start = Instant::now();
        let mut tail = LiveTail::new(start);
        tail.push(b"out-1\n");
        tail.push(b"err-1\n");
        tail.push(b"out-2\n");
        assert!(
            tail.tick(start + Duration::from_millis(100)).is_none(),
            "chưa tới nhịp 250 ms"
        );
        let preview = tail
            .tick(start + PROGRESS_INTERVAL)
            .expect("phát preview đúng nhịp");
        assert_eq!(preview.tail, "out-1\nerr-1\nout-2\n");
        assert_eq!(preview.total_bytes, 18);
        assert!(
            tail.tick(start + PROGRESS_INTERVAL + Duration::from_millis(100))
                .is_none(),
            "không phát dày hơn 250 ms"
        );
        let later = tail.tick(start + PROGRESS_INTERVAL * 2).expect("chu kỳ kế");
        assert_eq!(later.total_bytes, 18);
    }

    #[test]
    fn live_tail_giu_dung_kich_thuoc_tail_bytes() {
        let start = Instant::now();
        let mut tail = LiveTail::new(start);
        let big = vec![b'a'; TAIL_BYTES + 100];
        tail.push(&big);
        let preview = tail.tick(start + PROGRESS_INTERVAL).expect("preview");
        assert_eq!(preview.tail.len(), TAIL_BYTES);
        assert_eq!(preview.total_bytes, (TAIL_BYTES + 100) as u64);
    }

    #[test]
    fn store_download_kiem_sha256_va_xoa_tep_sai() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-guitpl-download-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let good_hash = sha256_hex(b"cua-driver-bytes");
        let path = store_download(&tmp, "asset.tgz", b"cua-driver-bytes", &good_hash)
            .expect("hash khớp phải ghi tệp");
        assert_eq!(std::fs::read(&path).expect("read"), b"cua-driver-bytes");
        assert!(!tmp.join("asset.tgz.tmp").exists());
        assert!(file_matches_sha256(&path, &good_hash));
        assert!(!file_matches_sha256(&path, "00"));

        let bad = store_download(&tmp, "asset.tgz", b"khac", &good_hash);
        let message = bad.expect_err("hash sai phải báo lỗi");
        assert!(message.contains("SHA256"), "{message}");
        assert!(message.contains("không khớp"), "{message}");
        assert!(!tmp.join("asset.tgz").exists(), "tệp sai phải bị xóa");
        assert!(!tmp.join("asset.tgz.tmp").exists(), "tệp tạm phải bị xóa");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    struct FakeGuiTemplateOps {
        downloads: AtomicU64,
        builds: AtomicU64,
        gate: StdMutex<Option<tokio::sync::oneshot::Receiver<()>>>,
        fail: Option<String>,
    }

    impl FakeGuiTemplateOps {
        fn new() -> Self {
            Self {
                downloads: AtomicU64::new(0),
                builds: AtomicU64::new(0),
                gate: StdMutex::new(None),
                fail: None,
            }
        }
    }

    impl GuiTemplateOps for FakeGuiTemplateOps {
        fn download<'a>(&'a self, root: &'a VmRoot) -> BoxFuture<'a, Result<PathBuf, String>> {
            Box::pin(async move {
                self.downloads.fetch_add(1, Ordering::SeqCst);
                let receiver = self.gate.lock().expect("gate poisoned").take();
                if let Some(receiver) = receiver {
                    let _ = receiver.await;
                }
                Ok(root.data_root.join("fake-cua-driver.tar.gz"))
            })
        }

        fn build(
            &self,
            manager: &VmManager,
            _tarball: &Path,
            progress: &dyn Fn(&str),
        ) -> Result<GuiTemplateManifest, String> {
            self.builds.fetch_add(1, Ordering::SeqCst);
            progress("đang cài gói giả");
            if let Some(message) = &self.fail {
                return Err(message.clone());
            }
            let root = manager.root();
            std::fs::create_dir_all(windagent_vm::gui_template::templates_dir(root))
                .map_err(|e| e.to_string())?;
            std::fs::write(template_path(root), b"fake-template").map_err(|e| e.to_string())?;
            let manifest = GuiTemplateManifest {
                version: TEMPLATE_VERSION.to_string(),
                cua_driver_version: windagent_vm::gui_template::CUA_DRIVER_VERSION.to_string(),
                cua_driver_sha256: CUA_DRIVER_SHA256.to_string(),
                created_ms: 1,
                size_bytes: 13,
            };
            let bytes = serde_json::to_vec(&manifest).map_err(|e| e.to_string())?;
            std::fs::write(windagent_vm::gui_template::manifest_path(root), bytes)
                .map_err(|e| e.to_string())?;
            Ok(manifest)
        }
    }

    async fn wait_gui_template(
        service: &Arc<VmService>,
        done: impl Fn(&GuiTemplateState) -> bool,
    ) -> GuiTemplateInfo {
        for _ in 0..400 {
            let info = service.gui_template(false).await;
            if done(&info.state) {
                return info;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("chờ template GUI quá lâu");
    }

    #[tokio::test]
    async fn gui_template_chay_nen_chuyen_missing_building_ready_va_khong_build_dong_thoi() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-guitpl-service-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.join("data"));
        let (release, gate) = tokio::sync::oneshot::channel();
        let fake = Arc::new(FakeGuiTemplateOps::new());
        *fake.gate.lock().expect("gate poisoned") = Some(gate);
        let mut service = VmService::new(root.clone());
        service.gui_template_ops = fake.clone();
        let service = Arc::new(service);

        let initial = service.gui_template(false).await;
        assert_eq!(initial.state, GuiTemplateState::Missing);
        assert!(initial.version.is_none() && initial.path.is_none());

        let started = service.gui_template(true).await;
        assert!(matches!(started.state, GuiTemplateState::Building { .. }));
        for _ in 0..100 {
            if fake.downloads.load(Ordering::SeqCst) == 1 {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(fake.downloads.load(Ordering::SeqCst), 1);

        // Lần gọi build thứ hai khi đang build trả trạng thái hiện tại, không tải/build thêm.
        let again = service.gui_template(true).await;
        assert!(matches!(again.state, GuiTemplateState::Building { .. }));
        assert_eq!(fake.downloads.load(Ordering::SeqCst), 1);
        let _ = release.send(());
        let ready = wait_gui_template(&service, |state| *state == GuiTemplateState::Ready).await;
        assert_eq!(fake.builds.load(Ordering::SeqCst), 1);
        assert_eq!(ready.version.as_deref(), Some(TEMPLATE_VERSION));
        assert_eq!(ready.size_bytes, Some(13));
        assert!(ready.path.is_some());

        // Đã Ready thì build=true không chạy lại.
        let ready_again = service.gui_template(true).await;
        assert_eq!(ready_again.state, GuiTemplateState::Ready);
        assert_eq!(fake.builds.load(Ordering::SeqCst), 1);
        assert_eq!(fake.downloads.load(Ordering::SeqCst), 1);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn guestd_spawn_for_test(request_id: &str) -> SpawnRequest {
        SpawnRequest {
            request_id: request_id.to_string(),
            command: "echo hi".to_string(),
            cwd: "/tmp/work".to_string(),
            env: Vec::new(),
            stdin: false,
            pty: None,
            timeout_ms: Some(30_000),
            tag: Some(request_id.to_string()),
        }
    }

    fn exit_info(code: Option<i32>, signal: Option<i32>) -> ExitInfo {
        ExitInfo {
            code,
            signal,
            duration_ms: 1,
            timed_out: false,
        }
    }

    #[test]
    fn guestd_script_dich_vu_du_env_va_che_token_khi_log() {
        let token = "ab".repeat(32);
        let script = guestd_service_command(45678, &token, "s1");
        assert!(script.len() < 4096, "lệnh dịch vụ nvx tối đa 4096 byte");
        assert!(script.contains(&format!("{ENV_ADDR}=10.0.0.1:45678")));
        assert!(script.contains(&format!("{ENV_TOKEN}={token}")));
        assert!(script.contains(&format!("{ENV_SESSION}=s1")));
        assert!(
            script.contains(&format!("{GUEST_WORK_TARGET}/{SHARE_BINARY_REL}")),
            "{script}"
        );
        assert!(script.contains("exec env"));
        let safe = redact_guestd_secret(&script, &token);
        assert!(!safe.contains(&token), "log không được lộ token: {safe}");
        assert!(safe.contains("***"), "{safe}");
    }

    #[test]
    fn guestd_tim_binary_theo_thu_tu_va_bao_loi_tieng_viet() {
        let tmp = test_tmp("guestd-bin");
        let root = VmRoot::with_runtime_root(tmp.join("data"), tmp.join("runtime"));
        let env_bin = tmp.join("env-guestd");
        let runtime_bin = root.runtime_root.join("guest").join("windagent-guestd");
        std::fs::create_dir_all(runtime_bin.parent().expect("parent")).expect("mkdir");
        std::fs::write(&env_bin, b"env").expect("write env");
        std::fs::write(&runtime_bin, b"runtime").expect("write runtime");
        assert_eq!(
            guestd_binary_path_with(&root, Some(env_bin.clone())).expect("env wins"),
            env_bin
        );
        assert_eq!(
            guestd_binary_path_with(&root, None).expect("runtime"),
            runtime_bin
        );
        std::fs::remove_file(&runtime_bin).expect("remove runtime");
        let error = guestd_binary_path_with(&root, None).expect_err("không có binary");
        assert!(error.contains("Không tìm thấy binary"), "{error}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn guestd_chep_binary_vao_share_bo_qua_khi_cung_noi_dung() {
        let tmp = test_tmp("guestd-copy");
        let work = tmp.join("work");
        std::fs::create_dir_all(&work).expect("mkdir");
        let source = tmp.join("src-guestd");
        std::fs::write(&source, b"guestd-binary-v1").expect("write src");
        install_guestd_binary(&work, &source).expect("copy 1");
        let dest = work.join(SHARE_BINARY_REL);
        assert_eq!(
            std::fs::read(&dest).expect("read dest"),
            b"guestd-binary-v1"
        );
        // Cùng kích thước + nội dung: bỏ qua (không ghi đè dù đích chỉ đọc).
        let mut perms = std::fs::metadata(&dest).expect("meta").permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&dest, perms).expect("set readonly");
        install_guestd_binary(&work, &source).expect("skip same");
        let mut perms = std::fs::metadata(&dest).expect("meta").permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&dest, perms).expect("set writable");
        std::fs::write(&source, b"guestd-binary-v2").expect("write src 2");
        install_guestd_binary(&work, &source).expect("copy 2");
        assert_eq!(
            std::fs::read(&dest).expect("read dest"),
            b"guestd-binary-v2"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn guestd_bo_qua_preset_offline_va_thieu_binary_voi_ly_do() {
        let tmp = test_tmp("guestd-fallback");
        let root = VmRoot::new(tmp.join("data"));
        let service = VmService::new(root.clone());
        let mut offline = VmSpec {
            network: VmNetworkPreset::Offline,
            ..VmSpec::default()
        };
        assert!(
            !service
                .prepare_guestd_binding("s1", &mut offline, false)
                .await
        );
        assert_eq!(offline.guestd_port, None);
        assert!(!service.guestd.status("s1").connected);
        assert_eq!(
            service.guestd_state("s1").reason.as_deref(),
            Some("Preset mạng này chặn kênh daemon guest")
        );
        for network in [VmNetworkPreset::Offline, VmNetworkPreset::ProxyOnly] {
            let spec = VmSpec {
                network,
                ..VmSpec::default()
            };
            let (state, _) = service.guestd_feature_state("s1", &spec);
            assert_eq!(state, None);
            let features = crate::vm::features::vm_features(&crate::vm::features::FeatureInputs {
                state: VmState::Running,
                root: true,
                processors: 2,
                memory_mib: 2048,
                memory_capacity_mib: Some(4096),
                gui: false,
                gui_template_ready: false,
                gui_session: GuiSessionState::Off,
                display_connected: false,
                guestd: state,
                guestd_limitation: None,
                network,
            });
            let guestd = features
                .iter()
                .find(|feature| feature.name == windagent_protocol::v3::VmFeatureName::Guestd)
                .expect("guestd feature");
            assert!(!guestd.supported && !guestd.active);
            assert_eq!(
                guestd.limitation.as_deref(),
                Some("Preset mạng này chặn kênh daemon guest")
            );
        }

        let missing_binary = guestd_binary_path_with(&root, None).expect_err("không có binary");
        assert!(
            missing_binary.contains("Không tìm thấy binary"),
            "{missing_binary}"
        );
        let features = crate::vm::features::vm_features(&crate::vm::features::FeatureInputs {
            state: VmState::Running,
            root: true,
            processors: 2,
            memory_mib: 2048,
            memory_capacity_mib: Some(4096),
            gui: false,
            gui_template_ready: false,
            gui_session: GuiSessionState::Off,
            display_connected: false,
            guestd: None,
            guestd_limitation: Some(missing_binary),
            network: VmNetworkPreset::Default,
        });
        let guestd = features
            .iter()
            .find(|feature| feature.name == windagent_protocol::v3::VmFeatureName::Guestd)
            .expect("guestd feature");
        assert!(!guestd.supported && !guestd.active);
        assert!(
            guestd
                .limitation
                .as_deref()
                .unwrap_or_default()
                .contains("Không tìm thấy binary")
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn guestd_hai_exec_dong_thoi_nhan_dung_output_va_exit() {
        let service = Arc::new(test_service("guestd-concurrent"));
        let sid = "s1";
        let mut output_tap = service.subscribe_exec_output();
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            for _ in 0..2 {
                let (id, op, _) = wire.expect_request(WAIT).await;
                let Op::Spawn(req) = op else {
                    panic!("mong đợi Spawn, nhận {op:?}");
                };
                wire.reply_ok(
                    id,
                    Reply::Spawned {
                        exec_id: format!("e-{}", req.request_id),
                        pid: 10,
                        existing: false,
                    },
                )
                .await;
            }
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-r1".into(),
                    stream: Stream::Stdout,
                    offset: 0,
                }),
                b"one ",
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "e-r2".into(),
                    stream: Stream::Stderr,
                    offset: 0,
                }),
                b"err",
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e-r1".into(),
                    exit: exit_info(Some(0), None),
                }),
                &[],
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e-r2".into(),
                    exit: exit_info(Some(7), None),
                }),
                &[],
            )
            .await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        let (first, second) = tokio::join!(
            service.exec_via_guestd(
                sid,
                guestd_spawn_for_test("r1"),
                Duration::from_secs(10),
                None,
                CancellationToken::new(),
                None,
            ),
            service.exec_via_guestd(
                sid,
                guestd_spawn_for_test("r2"),
                Duration::from_secs(10),
                None,
                CancellationToken::new(),
                None,
            ),
        );
        let first = first.expect("exec r1");
        let second = second.expect("exec r2");
        assert_eq!(first.stdout, b"one ");
        assert!(first.stderr.is_empty());
        assert_eq!(first.exit_code, Some(0));
        assert!(second.stdout.is_empty());
        assert_eq!(second.stderr, b"err");
        assert_eq!(second.exit_code, Some(7));
        let mut tapped = Vec::new();
        for _ in 0..2 {
            tapped.push(
                tokio::time::timeout(WAIT, output_tap.recv())
                    .await
                    .expect("output tap timeout")
                    .expect("output tap closed"),
            );
        }
        assert!(
            tapped.contains(&("s1".to_string(), "e-r1".to_string(), "one ".to_string())),
            "{tapped:?}"
        );
        assert!(
            tapped.contains(&("s1".to_string(), "e-r2".to_string(), "err".to_string())),
            "{tapped:?}"
        );
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[tokio::test]
    async fn guestd_cancel_gui_signal_term_va_tra_user_cancelled() {
        let service = Arc::new(test_service("guestd-cancel"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (spawned_tx, spawned_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 1,
                    existing: false,
                },
            )
            .await;
            let _ = spawned_tx.send(());
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Signal { exec_id, signal } => {
                    assert_eq!(exec_id, "e1");
                    assert_eq!(signal, Signal::Term);
                }
                other => panic!("mong đợi Signal, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e1".into(),
                    exit: exit_info(None, Some(15)),
                }),
                &[],
            )
            .await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
        let exec_service = Arc::clone(&service);
        let exec_task = tokio::spawn(async move {
            exec_service
                .exec_via_guestd(
                    sid,
                    guestd_spawn_for_test("r-cancel"),
                    Duration::from_secs(10),
                    None,
                    CancellationToken::new(),
                    Some(control_rx),
                )
                .await
        });
        spawned_rx.await.expect("spawned");
        let (reply_tx, reply_rx) = oneshot::channel();
        control_tx
            .send(ExecRequest::Cancel { reply: reply_tx })
            .expect("gửi cancel");
        assert!(reply_rx.await.expect("cancel reply"));
        let outcome = exec_task.await.expect("task").expect("outcome");
        assert!(outcome.user_cancelled);
        assert_eq!(outcome.exit_code, None);
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[tokio::test]
    async fn guestd_stdin_di_qua_write_stdin() {
        let service = Arc::new(test_service("guestd-stdin"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (spawned_tx, spawned_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 2,
                    existing: false,
                },
            )
            .await;
            let _ = spawned_tx.send(());
            let (id, op, payload) = wire.expect_request(WAIT).await;
            match op {
                Op::WriteStdin { exec_id, close } => {
                    assert_eq!(exec_id, "e1");
                    assert!(close);
                    assert_eq!(payload, b"hi\n");
                }
                other => panic!("mong đợi WriteStdin, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "e1".into(),
                    exit: exit_info(Some(0), None),
                }),
                &[],
            )
            .await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
        let exec_service = Arc::clone(&service);
        let exec_task = tokio::spawn(async move {
            exec_service
                .exec_via_guestd(
                    sid,
                    guestd_spawn_for_test("r-stdin"),
                    Duration::from_secs(10),
                    None,
                    CancellationToken::new(),
                    Some(control_rx),
                )
                .await
        });
        spawned_rx.await.expect("spawned");
        let (reply_tx, reply_rx) = oneshot::channel();
        control_tx
            .send(ExecRequest::Stdin {
                data: b"hi\n".to_vec(),
                close: true,
                deadline: Instant::now() + Duration::from_secs(2),
                reply: reply_tx,
            })
            .expect("gửi stdin");
        assert_eq!(
            reply_rx.await.expect("stdin reply"),
            Ok((3, false)),
            "stdin chấp nhận đủ byte và đóng"
        );
        let outcome = exec_task.await.expect("task").expect("outcome");
        assert_eq!(outcome.exit_code, Some(0));
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[tokio::test]
    async fn guestd_tai_nguyen_va_dich_vu_tra_loi_duong_ranh() {
        let service = Arc::new(test_service("guestd-control"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (spawned_tx, spawned_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 5,
                    existing: false,
                },
            )
            .await;
            let _ = spawned_tx.send(());
            let _ = wire.recv(Duration::from_secs(3)).await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        let (control_tx, control_rx) = tokio::sync::mpsc::unbounded_channel();
        let exec_service = Arc::clone(&service);
        let exec_task = tokio::spawn(async move {
            exec_service
                .exec_via_guestd(
                    sid,
                    guestd_spawn_for_test("r-control"),
                    Duration::from_secs(10),
                    None,
                    CancellationToken::new(),
                    Some(control_rx),
                )
                .await
        });
        spawned_rx.await.expect("spawned");
        for _ in 0..100 {
            if service.guestd.has_handle(sid, "e1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let (reply_tx, reply_rx) = oneshot::channel();
        control_tx
            .send(ExecRequest::Resources {
                online_cpus: Some(2),
                memory: None,
                deadline: Instant::now() + Duration::from_secs(2),
                reply: reply_tx,
            })
            .expect("gửi resources");
        let resources_error = reply_rx
            .await
            .expect("resources reply")
            .expect_err("resources phải tra lời đường rảnh");
        assert!(resources_error.contains("đường rảnh"), "{resources_error}");
        let (reply_tx, reply_rx) = oneshot::channel();
        control_tx
            .send(ExecRequest::Service {
                request: ServiceRequest::List,
                deadline: Instant::now() + Duration::from_secs(2),
                reply: reply_tx,
            })
            .expect("gửi service");
        let service_error = reply_rx
            .await
            .expect("service reply")
            .expect_err("service phải tra lời đường rảnh");
        assert!(service_error.contains("đường rảnh"), "{service_error}");
        service.guestd.unregister_session(sid).await;
        let _ = exec_task.await;
        guest.await.expect("guest không panic");
    }

    #[tokio::test]
    async fn guestd_lost_tra_loi_ro_va_khong_tu_chay_lai() {
        let service = Arc::new(test_service("guestd-lost"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (spawned_tx, spawned_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::Spawn(_)), "mong đợi Spawn: {op:?}");
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "e1".into(),
                    pid: 3,
                    existing: false,
                },
            )
            .await;
            let _ = spawned_tx.send(());
            let _ = wire.recv(Duration::from_secs(3)).await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        let exec_service = Arc::clone(&service);
        let exec_task = tokio::spawn(async move {
            exec_service
                .exec_via_guestd(
                    sid,
                    guestd_spawn_for_test("r-lost"),
                    Duration::from_secs(10),
                    None,
                    CancellationToken::new(),
                    None,
                )
                .await
        });
        spawned_rx.await.expect("spawned");
        for _ in 0..100 {
            if service.guestd.has_handle(sid, "e1") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            service.guestd.has_handle(sid, "e1"),
            "handle phải đã được tạo"
        );
        service.guestd.unregister_session(sid).await;
        let error = exec_task
            .await
            .expect("task")
            .expect_err("Lost phải trả lỗi");
        assert!(error.contains("Mất kết nối daemon guest"), "{error}");
        assert!(error.contains("không được tự chạy lại"), "{error}");
        guest.await.expect("guest không panic");
    }

    #[tokio::test]
    async fn guestd_sync_before_khong_day_duong_dan_dang_dirty_len_guest() {
        let tmp = test_tmp("guestd-sync-before");
        let root = VmRoot::new(tmp.join("data"));
        let service = Arc::new(VmService::new(root.clone()));
        let sid = "s1";
        let paths = root.session_paths(sid).expect("paths");
        paths.create_dirs().expect("mkdir");
        let ws = tmp.join("ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        std::fs::write(ws.join("a.txt"), b"v1").expect("write ws");
        std::fs::write(paths.work_dir().join("a.txt"), b"v1").expect("write work");
        service.manager().stage_manifest(sid, &ws).expect("stage");
        std::thread::sleep(Duration::from_millis(10));
        std::fs::write(ws.join("a.txt"), b"host-edit").expect("host sửa");
        std::fs::write(paths.work_dir().join("a.txt"), b"guest-edit").expect("guest sửa");

        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::DrainChanges { watch_id } => assert_eq!(watch_id, "w1"),
                other => panic!("mong đợi DrainChanges, nhận {other:?}"),
            }
            wire.reply_ok(
                id,
                Reply::Changes {
                    paths: vec!["a.txt".to_string()],
                    overflow: false,
                },
            )
            .await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::SyncCopy(request) = op else {
                panic!("mong đợi SyncCopy, nhận {op:?}");
            };
            wire.reply_ok(
                id,
                Reply::Synced(SyncCopyResult {
                    copied: 1,
                    deleted: 0,
                    errors: Vec::new(),
                }),
            )
            .await;
            request
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        service.update_guestd_state(sid, |state| {
            state.watch_id = Some("w1".to_string());
            state.boot_id = Some("boot-1".to_string());
        });
        service
            .sync_host_to_vm_guestd(sid, &ws, VmSyncTrigger::Exec)
            .await
            .expect("sync_before");
        let pulled = guest.await.expect("guest");
        assert_eq!(pulled.src_root, "/tmp/work");
        assert_eq!(pulled.dst_root, "/work");
        assert_eq!(pulled.paths, vec!["a.txt".to_string()]);
        assert!(
            pulled.dst_root != "/tmp/work",
            "đường dẫn guest đang đổi không được đẩy ngược lại /tmp/work"
        );
        let entries = service.sync_log(sid, 10);
        assert!(entries.iter().any(|entry| {
            entry.direction == VmSyncDirection::HostToVm
                && entry.trigger == VmSyncTrigger::Exec
                && entry.error.is_none()
        }));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn guestd_watch_overflow_chay_rsync_toan_cay_qua_spawn_va_bat_lai_watch() {
        let tmp = test_tmp("guestd-overflow");
        let root = VmRoot::new(tmp.join("data"));
        let service = Arc::new(VmService::new(root.clone()));
        let sid = "s1";
        let paths = root.session_paths(sid).expect("paths");
        paths.create_dirs().expect("mkdir");
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::DrainChanges { watch_id } => assert_eq!(watch_id, "w1"),
                other => panic!("mong đợi DrainChanges, nhận {other:?}"),
            }
            wire.reply_ok(
                id,
                Reply::Changes {
                    paths: vec!["x".to_string()],
                    overflow: true,
                },
            )
            .await;
            // Watch mới bật TRƯỚC rsync toàn cây (không mất thay đổi trong lúc rsync).
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::WatchStop { watch_id } => assert_eq!(watch_id, "w1"),
                other => panic!("mong đợi WatchStop, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::WatchStart { root, exclude_dirs } => {
                    assert_eq!(root, "/tmp/work");
                    for name in ["target", "node_modules", ".windagent-cache", ".windagent"] {
                        assert!(
                            exclude_dirs.iter().any(|dir| dir == name),
                            "thiếu exclude {name}: {exclude_dirs:?}"
                        );
                    }
                }
                other => panic!("mong đợi WatchStart, nhận {other:?}"),
            }
            wire.reply_ok(
                id,
                Reply::Watching {
                    watch_id: "w2".into(),
                },
            )
            .await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(request) = op else {
                panic!("mong đợi Spawn rsync, nhận {op:?}");
            };
            assert!(request.command.contains("rsync"), "{}", request.command);
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "sync-1".into(),
                    pid: 4,
                    existing: false,
                },
            )
            .await;
            wire.send(
                Frame::Event(Event::Exit {
                    exec_id: "sync-1".into(),
                    exit: exit_info(Some(0), None),
                }),
                &[],
            )
            .await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        service.update_guestd_state(sid, |state| {
            state.watch_id = Some("w1".to_string());
            state.boot_id = Some("boot-1".to_string());
        });
        service
            .sync_vm_to_work_guestd(sid, VmSyncTrigger::Exec)
            .await
            .expect("sync_after overflow");
        guest.await.expect("guest không panic");
        assert_eq!(
            service.guestd_state(sid).watch_id.as_deref(),
            Some("w2"),
            "watch phải được bật lại khi đồng bộ toàn cây"
        );
        let entries = service.sync_log(sid, 10);
        assert!(entries.iter().any(|entry| {
            entry.direction == VmSyncDirection::VmToWork
                && entry.trigger == VmSyncTrigger::Exec
                && entry.error.is_none()
        }));
        service.guestd.unregister_session(sid).await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn dinh_tuyen_exec_moi_nhat_bo_qua_exec_guestd() {
        let service = test_service("guestd-route");
        let (_nvx_id, mut nvx_rx, _nvx_guard) = register_fake(&service, "s1", "s1", "nvx-cmd", 1);
        let (_guestd_id, mut guestd_rx, _guestd_guard) = service.exec_registry.register(NewExec {
            owner_session_id: "s1".to_string(),
            session_id: SessionId::from("s1"),
            tool_call_id: Some(ToolCallId::from("call-g")),
            command: "guestd-cmd".to_string(),
            cwd_guest: "/tmp/work".to_string(),
            started_ms: 100,
            guestd: true,
        });
        let control = service
            .exec_registry
            .latest_control("s1")
            .expect("phải có exec nvx cũ");
        let (reply_tx, _reply_rx) = oneshot::channel();
        control
            .send(ExecRequest::Cancel { reply: reply_tx })
            .expect("gửi vào control nvx");
        assert!(
            matches!(nvx_rx.try_recv(), Ok(ExecRequest::Cancel { .. })),
            "exec nvx phải nhận yêu cầu, không phải exec guestd mới hơn"
        );
        assert!(
            guestd_rx.try_recv().is_err(),
            "control của exec guestd không được dùng định tuyến tài nguyên/dịch vụ"
        );
    }

    #[tokio::test]
    async fn gui_template_build_loi_di_vao_trang_thai_failed_tieng_viet() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-guitpl-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.join("data"));
        let fake = Arc::new(FakeGuiTemplateOps {
            fail: Some("thiếu thư viện X11 khi kiểm cua-driver".to_string()),
            ..FakeGuiTemplateOps::new()
        });
        let mut service = VmService::new(root);
        service.gui_template_ops = fake;
        let service = Arc::new(service);
        let started = service.gui_template(true).await;
        assert!(matches!(started.state, GuiTemplateState::Building { .. }));
        let failed = wait_gui_template(&service, |state| {
            matches!(state, GuiTemplateState::Failed { .. })
        })
        .await;
        assert_eq!(
            failed.message.as_deref(),
            Some("thiếu thư viện X11 khi kiểm cua-driver")
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn guestd_token_luu_doc_nguyen_tu_va_bo_file_hong() {
        let tmp = test_tmp("guestd-token");
        let manager = VmManager::new(VmRoot::new(tmp.join("data")));
        let token = "ab".repeat(32);
        write_guestd_token(&manager, "s1", &token).expect("ghi token");
        let path = manager
            .paths("s1")
            .expect("paths")
            .dir()
            .join(GUESTD_TOKEN_FILE);
        assert_eq!(
            std::fs::read_to_string(&path).expect("đọc token").trim(),
            token
        );
        assert!(
            !std::fs::read_dir(path.parent().expect("parent"))
                .expect("read dir")
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().contains(".tmp")),
            "ghi nguyên tử không để lại tệp tạm"
        );
        assert_eq!(
            read_guestd_token(&manager, "s1").as_deref(),
            Some(token.as_str())
        );
        std::fs::write(&path, "khong-phai-token").expect("ghi file hỏng");
        assert_eq!(read_guestd_token(&manager, "s1"), None);
        assert!(write_guestd_token(&manager, "s1", "ngan").is_err());
        remove_guestd_token(&manager, "s1");
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn guestd_gan_lai_dung_token_cu_va_cho_noi_lai_khong_doi_dich_vu() {
        let tmp = test_tmp("guestd-reattach");
        let root = VmRoot::new(tmp.join("data"));
        let first_service = VmService::new(root.clone());
        let first = first_service
            .bind_guestd_session("s1", None, false)
            .await
            .expect("bind lần đầu");
        assert_eq!(
            read_guestd_token(&first_service.manager, "s1").as_deref(),
            Some(first.token.as_str())
        );
        first_service.guestd.unregister_session("s1").await;

        let service = VmService::new(root.clone());
        let restored = service
            .bind_guestd_session("s1", Some(first.port), true)
            .await
            .expect("bind lại bằng token đã lưu");
        assert_eq!(restored.port, first.port);
        assert_eq!(restored.token, first.token, "phải dùng lại đúng token cũ");
        assert!(service.guestd_state("s1").reused_token);

        let port = restored.port;
        let token = restored.token.clone();
        let guest = tokio::spawn(async move {
            let _wire = handshake_ok(port, "s1", &token, "boot-1", 0).await;
            tokio::time::sleep(Duration::from_millis(200)).await;
        });
        assert!(
            service.wait_guestd_reused_token("s1", WAIT).await,
            "daemon nối lại kịp thì không được khởi động lại dịch vụ"
        );
        assert!(service.guestd_connected("s1"));
        guest.abort();
        service.guestd.unregister_session("s1").await;

        // Token tệp bị xóa khi dọn phiên VM.
        let path = service
            .manager
            .paths("s1")
            .expect("paths")
            .dir()
            .join(GUESTD_TOKEN_FILE);
        assert!(path.exists());
        service.cleanup_session("s1").await;
        assert!(!path.exists(), "cleanup_session phải xóa token guestd");

        // Quá hạn thì trả false và tắt cờ tái sử dụng để caller chạy lại dịch vụ.
        let service = VmService::new(root);
        write_guestd_token(&service.manager, "s1", &first.token).expect("ghi lại token");
        let restored = service
            .bind_guestd_session("s1", Some(first.port), true)
            .await
            .expect("bind lại lần nữa");
        assert!(service.guestd_state("s1").reused_token);
        assert!(
            !service
                .wait_guestd_reused_token("s1", Duration::from_millis(50))
                .await
        );
        assert!(!service.guestd_state("s1").reused_token);
        assert_eq!(restored.token, first.token);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn guestd_vm_boot_moi_cap_token_moi_va_khong_cho_15_giay() {
        let tmp = test_tmp("guestd-fresh-boot");
        let root = VmRoot::new(tmp.join("data"));
        let first_service = VmService::new(root.clone());
        let first = first_service
            .bind_guestd_session("s1", None, false)
            .await
            .expect("bind lần đầu");
        first_service.guestd.unregister_session("s1").await;

        // VM vừa dừng/boot lại (was_running = false): không đọc token đã lưu.
        let service = VmService::new(root.clone());
        let fresh = service
            .bind_guestd_session("s1", Some(first.port), false)
            .await
            .expect("bind sau boot mới");
        assert_eq!(fresh.port, first.port, "giữ cổng đã mở trong firewall");
        assert_ne!(fresh.token, first.token, "VM boot mới phải nhận token mới");
        assert!(!service.guestd_state("s1").reused_token);
        assert_eq!(
            read_guestd_token(&service.manager, "s1").as_deref(),
            Some(fresh.token.as_str()),
            "tệp token phải được cập nhật token mới"
        );
        let started = Instant::now();
        assert!(
            !service
                .wait_guestd_reused_token("s1", Duration::from_secs(15))
                .await
        );
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "không được chờ daemon cũ khi VM vừa boot mới: {:?}",
            started.elapsed()
        );
        service.guestd.unregister_session("s1").await;
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[tokio::test]
    async fn guestd_ket_noi_lai_sau_han_duoc_dung_luon_khong_dung_dich_vu() {
        let service = Arc::new(test_service("guestd-adopt"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        service.update_guestd_state(sid, |state| {
            state.reused_token = true;
            state.reason = Some("lỗi cũ".to_string());
            state.failed_for_run = true;
        });
        assert!(
            !service
                .wait_guestd_reused_token(sid, Duration::from_millis(30))
                .await
        );
        let guest = tokio::spawn(async move {
            let _wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            tokio::time::sleep(Duration::from_secs(2)).await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        service.update_guestd_state(sid, |state| {
            state.watch_id = Some("w1".to_string());
            state.boot_id = Some("boot-1".to_string());
            state.failed_for_run = true;
        });
        assert!(
            service.adopt_connected_guestd(sid).await,
            "daemon vừa nối lại phải được dùng luôn"
        );
        let state = service.guestd_state(sid);
        assert_eq!(state.reason, None);
        assert!(!state.failed_for_run);
        guest.abort();
        service.guestd.unregister_session(sid).await;
    }

    #[tokio::test]
    async fn dong_moi_terminal_cua_moi_phien_khi_host_tat() {
        let service = test_service("close-all-terminals");
        for sid in ["s1", "s2"] {
            service.terminals.lock().expect("terminals").insert(
                sid.to_string(),
                HashMap::from([(
                    format!("term-{sid}"),
                    TerminalSlot {
                        exec_id: None,
                        buffer: Arc::new(StdMutex::new(TerminalBuffer::new(64))),
                        task: None,
                        shared_vm: None,
                    },
                )]),
            );
        }
        service.close_all_terminals_all_sessions().await;
        assert!(
            service.terminals.lock().expect("terminals").is_empty(),
            "mọi terminal của mọi phiên phải được đóng"
        );
    }

    #[test]
    fn guestd_request_id_moi_la_uuid_cho_moi_lan_spawn() {
        let first = new_guestd_request_id();
        let second = new_guestd_request_id();
        assert_ne!(first, second);
        assert!(uuid::Uuid::parse_str(&first).is_ok(), "{first}");
        assert!(uuid::Uuid::parse_str(&second).is_ok(), "{second}");
    }

    #[allow(clippy::too_many_arguments)]
    fn sample_record(
        exec_id: &str,
        request_id: &str,
        tag: Option<&str>,
        command: &str,
        started_ms: u64,
        state: ExecState,
        stdout_len: u64,
        stderr_len: u64,
    ) -> windagent_guestd_proto::ExecRecord {
        windagent_guestd_proto::ExecRecord {
            exec_id: exec_id.to_string(),
            request_id: request_id.to_string(),
            tag: tag.map(str::to_string),
            pid: 42,
            command: command.to_string(),
            cwd: "/tmp/work".to_string(),
            started_ms,
            state,
            stdout_len,
            stderr_len,
            pty: false,
            stdin_open: true,
        }
    }

    #[tokio::test]
    async fn guestd_exec_detached_hien_trong_list_doc_output_va_forget() {
        let service = Arc::new(test_service("guestd-detached"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let records = vec![
            sample_record(
                "e-running",
                "old-run",
                Some("call-old-run"),
                "sleep 30",
                100,
                ExecState::Running,
                5,
                2,
            ),
            sample_record(
                "e-exited",
                "old-done",
                Some("call-old-done"),
                "echo hi",
                200,
                ExecState::Exited(exit_info(Some(0), None)),
                3,
                0,
            ),
            sample_record(
                "e-term",
                "old-term",
                Some(TERMINAL_TAG),
                "bash",
                300,
                ExecState::Running,
                0,
                0,
            ),
            sample_record(
                "e-sync",
                "old-sync",
                Some("sync"),
                "rsync",
                400,
                ExecState::Exited(exit_info(Some(0), None)),
                0,
                0,
            ),
        ];
        let guest_records = records.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            for _ in 0..6 {
                let (id, op, _) = wire.expect_request(WAIT).await;
                match op {
                    Op::ListExecs => {
                        wire.reply_ok(
                            id,
                            Reply::Execs {
                                execs: guest_records.clone(),
                            },
                        )
                        .await;
                    }
                    Op::Attach {
                        exec_id,
                        stdout_offset,
                        stderr_offset,
                    } => {
                        assert_eq!(exec_id, "e-exited");
                        assert_eq!((stdout_offset, stderr_offset), (1, 0));
                        wire.reply_ok(
                            id,
                            Reply::Attached {
                                state: ExecState::Exited(exit_info(Some(0), None)),
                                dropped_stdout: 0,
                                dropped_stderr: 0,
                            },
                        )
                        .await;
                        wire.send(
                            Frame::Event(Event::Output {
                                exec_id: "e-exited".into(),
                                stream: Stream::Stdout,
                                offset: 1,
                            }),
                            b"i\n",
                        )
                        .await;
                        wire.send(
                            Frame::Event(Event::Exit {
                                exec_id: "e-exited".into(),
                                exit: exit_info(Some(0), None),
                            }),
                            &[],
                        )
                        .await;
                    }
                    Op::Forget { exec_id } => {
                        assert_eq!(exec_id, "e-exited");
                        wire.reply_ok(id, Reply::Done).await;
                    }
                    other => panic!("op bất ngờ: {other:?}"),
                }
            }
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");

        let listed = service.list_execs_all(sid).await;
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed.iter().all(|entry| entry.detached));
        assert!(!listed.iter().any(|entry| entry.exec_id == "e-term"));
        assert!(!listed.iter().any(|entry| entry.exec_id == "e-sync"));
        let running = listed
            .iter()
            .find(|entry| entry.exec_id == "e-running")
            .expect("e-running");
        assert_eq!(running.state, VmExecState::Running);
        assert_eq!(running.exit_code, None);
        assert!(running.stdin_open);
        let exited = listed
            .iter()
            .find(|entry| entry.exec_id == "e-exited")
            .expect("e-exited");
        assert_eq!(exited.state, VmExecState::Exited);
        assert_eq!(exited.exit_code, Some(0));
        assert!(!exited.stdin_open);

        let output = service
            .exec_output(sid, "e-exited", 2)
            .await
            .expect("exec_output");
        assert_eq!(output.text, "i\n");
        assert!(output.truncated, "3 byte > max_bytes 2");
        assert_eq!(output.state, VmExecState::Exited);
        assert_eq!(output.exit_code, Some(0));

        let error = service
            .exec_forget(sid, "e-running")
            .await
            .expect_err("lệnh đang chạy không được bỏ");
        assert_eq!(error.code, ErrorCode::InvalidParams, "{}", error.message);
        assert!(service.exec_forget(sid, "e-exited").await.expect("forget"));
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[tokio::test]
    async fn guestd_huy_exec_detached_gui_signal_term_roi_kill() {
        let service = Arc::new(test_service("guestd-detached-cancel"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let record = sample_record(
                "e-detached",
                "old-1",
                Some("call-old"),
                "sleep 30",
                100,
                ExecState::Running,
                0,
                0,
            );
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(matches!(op, Op::ListExecs), "{op:?}");
            wire.reply_ok(
                id,
                Reply::Execs {
                    execs: vec![record],
                },
            )
            .await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            assert!(
                matches!(
                    op,
                    Op::Signal {
                        signal: Signal::Term,
                        ..
                    }
                ),
                "{op:?}"
            );
            wire.reply_ok(id, Reply::Done).await;
            let (id, op, _) = wire.expect_request(Duration::from_secs(4)).await;
            assert!(
                matches!(
                    op,
                    Op::Signal {
                        signal: Signal::Kill,
                        ..
                    }
                ),
                "{op:?}"
            );
            wire.reply_ok(id, Reply::Done).await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        assert!(
            service
                .cancel_exec(sid, "e-detached")
                .await
                .expect("cancel")
        );
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[tokio::test]
    async fn terminal_loi_khi_khong_co_guestd_va_khong_tim_thay() {
        let service = test_service("terminal-noguestd");
        let error = service
            .terminal_open("s1", 80, 24)
            .await
            .expect_err("chưa có guestd");
        assert_eq!(error.code, ErrorCode::InvalidParams);
        assert!(
            error
                .message
                .contains("Terminal cần daemon guest (phiên root, mạng Default)"),
            "{}",
            error.message
        );
        assert_eq!(
            service
                .terminal_read("s1", "missing", 0)
                .await
                .expect_err("không có terminal")
                .code,
            ErrorCode::NotFound
        );
    }

    #[tokio::test]
    async fn terminal_mo_doc_ghi_resize_dong_va_gioi_han_bon() {
        let service = Arc::new(test_service("terminal-flow"));
        let sid = "s1";
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            let Op::Spawn(request) = op else {
                panic!("mong đợi Spawn, nhận {op:?}");
            };
            assert_eq!(request.cwd, "/tmp/work");
            assert!(
                request.command.contains("/bin/bash -l") && request.command.contains("/bin/sh -l"),
                "{}",
                request.command
            );
            assert_eq!(request.pty, Some(PtySize { rows: 24, cols: 80 }));
            assert!(request.stdin);
            assert_eq!(request.tag.as_deref(), Some(TERMINAL_TAG));
            assert!(request.env.iter().any(|(key, _)| key == "PATH"));
            wire.reply_ok(
                id,
                Reply::Spawned {
                    exec_id: "term-e1".into(),
                    pid: 77,
                    existing: false,
                },
            )
            .await;
            wire.send(
                Frame::Event(Event::Output {
                    exec_id: "term-e1".into(),
                    stream: Stream::Stdout,
                    offset: 0,
                }),
                b"hello\r\n",
            )
            .await;
            let (id, op, payload) = wire.expect_request(WAIT).await;
            match op {
                Op::WriteStdin { exec_id, close } => {
                    assert_eq!(exec_id, "term-e1");
                    assert!(!close);
                    assert_eq!(payload, b"ls\n");
                }
                other => panic!("mong đợi WriteStdin, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Resize {
                    exec_id,
                    rows,
                    cols,
                } => {
                    assert_eq!(exec_id, "term-e1");
                    assert_eq!((rows, cols), (40, 120));
                }
                other => panic!("mong đợi Resize, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
            let (id, op, _) = wire.expect_request(WAIT).await;
            match op {
                Op::Signal { exec_id, signal } => {
                    assert_eq!(exec_id, "term-e1");
                    assert_eq!(signal, Signal::Term);
                }
                other => panic!("mong đợi Signal, nhận {other:?}"),
            }
            wire.reply_ok(id, Reply::Done).await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        let terminal_id = service.terminal_open(sid, 80, 24).await.expect("open");
        let deadline = Instant::now() + WAIT;
        let chunk = loop {
            let chunk = service
                .terminal_read(sid, &terminal_id, 0)
                .await
                .expect("read");
            if !chunk.data.is_empty() {
                break chunk;
            }
            assert!(Instant::now() < deadline, "chưa nhận output terminal");
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        assert_eq!(chunk.data, b"hello\r\n");
        assert_eq!(chunk.next_offset, 7);
        assert!(!chunk.exited);
        let empty = service
            .terminal_read(sid, &terminal_id, 7)
            .await
            .expect("read cuối");
        assert!(empty.data.is_empty());
        assert_eq!(empty.next_offset, 7);
        service
            .terminal_write(sid, &terminal_id, b"ls\n")
            .await
            .expect("write");
        service
            .terminal_resize(sid, &terminal_id, 120, 40)
            .await
            .expect("resize");
        service
            .terminal_close(sid, &terminal_id)
            .await
            .expect("close");
        assert_eq!(
            service
                .terminal_read(sid, &terminal_id, 0)
                .await
                .expect_err("đã đóng")
                .code,
            ErrorCode::NotFound
        );
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;

        // Giới hạn tối đa 4 terminal mỗi phiên (terminal thứ 5 bị từ chối
        // trước khi gửi Spawn tới guest).
        let service = Arc::new(test_service("terminal-limit"));
        let binding = service.guestd.bind_session(sid).await.expect("bind");
        let port = binding.port;
        let token = binding.token.clone();
        let (release_tx, release_rx) = oneshot::channel();
        let guest = tokio::spawn(async move {
            let mut wire = handshake_ok(port, sid, &token, "boot-1", 0).await;
            for index in 0..4 {
                let (id, op, _) = wire.expect_request(WAIT).await;
                assert!(matches!(op, Op::Spawn(_)), "{op:?}");
                wire.reply_ok(
                    id,
                    Reply::Spawned {
                        exec_id: format!("term-{index}"),
                        pid: 100 + index,
                        existing: false,
                    },
                )
                .await;
            }
            let _ = release_rx.await;
        });
        service
            .guestd
            .wait_connected(sid, WAIT)
            .await
            .expect("connected");
        for _ in 0..4 {
            service
                .terminal_open(sid, 80, 24)
                .await
                .expect("mở 4 terminal");
        }
        let error = service
            .terminal_open(sid, 80, 24)
            .await
            .expect_err("terminal thứ 5 phải bị từ chối");
        assert!(
            error.message.contains("tối đa 4 terminal"),
            "{}",
            error.message
        );
        let _ = release_tx.send(());
        guest.await.expect("guest không panic");
        service.guestd.unregister_session(sid).await;
    }

    #[test]
    fn bo_dem_terminal_vong_offset_tuyet_doi_va_kep_offset() {
        let mut buffer = TerminalBuffer::new(8);
        assert_eq!(buffer.total(), 0);
        buffer.push(b"abc");
        assert_eq!(buffer.total(), 3);
        assert_eq!(buffer.read(0, 2), (b"ab".to_vec(), 2));
        assert_eq!(buffer.read(2, 10), (b"c".to_vec(), 3));
        assert_eq!(buffer.read(3, 10), (Vec::new(), 3));
        assert_eq!(buffer.read(99, 10), (Vec::new(), 3));
        buffer.push(b"defgh");
        assert_eq!(buffer.total(), 8);
        assert_eq!(buffer.read(0, 100), (b"abcdefgh".to_vec(), 8));
        buffer.push(b"ijkl");
        // Vòng 8 byte giữ 4 byte cuối: offset tuyệt đối vẫn tăng tới 12.
        assert_eq!(buffer.total(), 12);
        assert_eq!(buffer.read(0, 100), (b"efghijkl".to_vec(), 12));
        assert_eq!(buffer.read(5, 2), (b"fg".to_vec(), 7));
        buffer.mark_exited(Some(0));
        assert!(buffer.exited);
        assert_eq!(buffer.exit_code, Some(0));
    }

    #[tokio::test]
    async fn close_display_dong_relay_va_tra_lease_ve_agent() {
        let service = test_service("close-display");
        let screen_port = service
            .display()
            .bind_session("s1", None, true)
            .await
            .expect("bind");
        assert_ne!(screen_port, 0);
        service.display().open("s1").await.expect("open");
        service
            .display()
            .set_lease("s1", crate::vm::display::DisplayLeaseHolder::Human)
            .await
            .expect("lease human");
        assert!(service.display().is_open("s1"));
        service.close_display("s1").await;
        assert!(!service.display().is_open("s1"));
        assert_eq!(
            service.display().lease("s1"),
            crate::vm::display::DisplayLeaseHolder::Agent
        );
    }

    #[tokio::test]
    async fn service_running_bao_loi_khi_phien_chua_co_may_ao() {
        let service = test_service("service-running-missing");
        let error = service
            .service_running("s1", "display")
            .await
            .expect_err("VM chưa tạo thì không có dịch vụ");
        assert!(
            error.message.contains("chưa chạy"),
            "thông điệp rõ tiếng Việt: {}",
            error.message
        );
    }
}
