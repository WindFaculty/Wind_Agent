//! `VmManager`: vòng đời máy ảo theo phiên (ADR-G6-001 đợt V1) — port từ
//! `vmctl` P8 đã chứng minh trên máy thật:
//!
//! - Boot bằng `vm::create/spawn` (layered Ubuntu + scratch ext4 riêng),
//!   chờ agent sẵn sàng và gửi bảng ánh xạ đường dẫn trước khi dùng.
//! - Gắn lại bằng `saved-vm.json` (attach ~0,2 ms đo ở P4) — tiến trình
//!   host mới gắn lại được ngay cả sau khi host cũ chết.
//! - Exec: attach mới mỗi lệnh, `Agent::exec` qua `/bin/sh -c`, thu
//!   stdout/stderr/mã thoát tách riêng, có timeout + callback hủy.
//! - Dừng êm qua agent (`vm::stop`), kill trực tiếp theo PID đã lưu.
//!
//! Mọi API ở đây là đồng bộ (nvx đồng bộ); phía async (runtime-host) bọc
//! bằng `spawn_blocking`.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nvx::host::agent::{
    Agent, AgentErrorKind, Environment, ExecEvent, Execution, MemoryAction, MemoryChange,
    ResourceRequest, ServiceReply, ServiceRequest, ServiceSpec, Workload,
};
use nvx::host::config::{
    Boot, ConsoleAttachment, LayeredRoot, RootConfig, UpperConfig, VmConfig as NvxVmConfig,
};
use nvx::host::filesystem::ReservedTargets;
use nvx::host::process::{Opened, Process};
use nvx::host::vm::{self, VmDir};
use nvx::protocol::root::{Journal, OverlayMode, RootImage};
use nvx::protocol::view::{MachineIdMode, View};
use nvx::uuid::Uuid;

use crate::admission::{AdmissionPolicy, VmRequest, VmUsage, admission_decision};
use crate::error::{VmError, VmResult};
use crate::export::{ShareSpec, build_export_plan, create_private_session_dir, create_share_dirs};
use crate::network::build_network;
use crate::orphans::{Orphan, OrphanHost, openvmm_pids_for_dir, scan_orphans};
use crate::paths::{SessionPaths, VmRoot};
use crate::runtime::{IMAGE_UUID, boot_command_line, build_runtime, probe};
use crate::saved::{
    GUEST_SANDBOX_WORKDIR, GUEST_WORK_TARGET, OutputsFile, SavedFile, hex, load_saved_vm,
    peek_saved_process, save_saved_vm, write_atomic,
};
use crate::spec::{VmNetworkPreset, VmSessionRecord, VmSpec, VmState, VmStatus};
use crate::winproc::{
    HostProcess, ProcHandle, QuotaDecision, dir_size_bytes, disk_free_bytes, host_memory,
    list_processes, quota_decision, terminate_process,
};

mod manifest_ops;

/// Giới hạn thu thập output trong một exec VM (khớp sink 50 MiB của host).
pub const MAX_COLLECT_BYTES: usize = 50 * 1024 * 1024;
const BOOT_READY_TIMEOUT: Duration = Duration::from_secs(180);
const EXEC_SLICE: Duration = Duration::from_millis(250);
/// Spec dịch vụ nền của WindAgent: luôn chung namespace PID/UTS/mount với exec
/// nvx. VM là ranh giới an toàn; namespace riêng trong guest chỉ khiến dịch vụ
/// (phiên GUI, màn hình, guestd) không thấy tiến trình và cửa sổ của lệnh agent.
pub fn service_spec(name: &str, script: &str) -> ServiceSpec {
    ServiceSpec::new(name, script).with_shared_namespaces()
}

/// Như [`service_spec`] nhưng kèm biến môi trường riêng của dịch vụ (vd.
/// token xác thực màn hình; không xuất hiện trong dòng lệnh).
#[must_use]
pub fn service_spec_with_env(name: &str, script: &str, env: &[(String, String)]) -> ServiceSpec {
    let mut spec = service_spec(name, script);
    for (key, value) in env {
        spec = spec.with_env(key.clone(), value.clone());
    }
    spec
}

/// Chuỗi đánh dấu dòng lệnh của probe tiến trình để loại chính nó khỏi kết quả.
pub const PROCESS_PROBE_MARKER: &str = "WINDAGENT_PROC_PROBE";
/// Kích thước một khối RAM của guest (OpenVMM hotplug dùng bội 128 MiB).
pub const MEMORY_BLOCK_BYTES: u64 = 128 << 20;

/// Một bước trong kế hoạch đổi RAM đang chạy: hoặc đặt phần đã cắm ở host
/// (cổng quản lý OpenVMM), hoặc gửi một thay đổi khối cho guest agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryPlanStep {
    SetPlugged(u64),
    Guest(MemoryChange),
}

/// Kiểm tra tổng RAM mục tiêu (MiB) và trả số byte phần RAM mở rộng cần cắm.
pub fn memory_plugged_target(state: &nvx::host::vmm::MemoryState, total_mib: u64) -> VmResult<u64> {
    let target = total_mib
        .checked_mul(1 << 20)
        .ok_or_else(|| VmError::invalid(format!("RAM {total_mib} MiB quá lớn")))?;
    let in_range = target >= state.active_bytes && target <= state.capacity_bytes;
    let on_block_grid = target >= state.active_bytes
        && (target - state.active_bytes).is_multiple_of(MEMORY_BLOCK_BYTES);
    if !in_range || !on_block_grid {
        return Err(VmError::invalid(format!(
            "RAM {total_mib} MiB không hợp lệ: phải bằng {} MiB (RAM đang hoạt động) cộng bội 128 MiB, trong [{}, {}] MiB",
            state.active_bytes >> 20,
            state.active_bytes >> 20,
            state.capacity_bytes >> 20
        )));
    }
    Ok(target - state.active_bytes)
}

/// Độ dài tối đa (byte) của đường dẫn socket AF_UNIX mà OpenVMM chấp nhận
/// trên Windows (`sun_path` 108 byte, trừ ký tự kết thúc và chừa biên).
const AF_UNIX_PATH_BUDGET: usize = 100;

/// Thư mục đặt socket quản lý OpenVMM khi đường dẫn mặc định trong thư mục VM
/// quá dài cho AF_UNIX: `%LOCALAPPDATA%\WindAgent\vs`, dự phòng thư mục
/// tạm của người dùng. Cả hai đều chỉ người dùng hiện tại truy cập được; nvx
/// đặt tên socket theo SHA-256 của thư mục VM nên không trùng giữa các VM.
fn socket_directory_for(vm_dir: &Path) -> Option<PathBuf> {
    let default_len = vm_dir.join("openvmm-mgmt.sock").as_os_str().len();
    if default_len <= AF_UNIX_PATH_BUDGET {
        return None;
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|base| PathBuf::from(base).join("WindAgent").join("vs"))
        .filter(|dir| dir.join("0123456789abcdef.m.sock").as_os_str().len() <= AF_UNIX_PATH_BUDGET)
        .or_else(|| Some(std::env::temp_dir().join("windagent-vs")))
}

/// Quyết định trước khi boot khi `saved-vm.json` đã có mặt.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SavedBootDecision {
    ReuseRunning,
    AllowBoot,
    RefuseLegacyRunning,
}

fn decide_boot_with_saved(
    state: VmState,
    machine_dir: &Path,
    processes: &[HostProcess],
) -> SavedBootDecision {
    match state {
        VmState::Running => SavedBootDecision::ReuseRunning,
        VmState::Stopped => SavedBootDecision::AllowBoot,
        _ => {
            if openvmm_pids_for_dir(processes, machine_dir).is_empty() {
                SavedBootDecision::AllowBoot
            } else {
                SavedBootDecision::RefuseLegacyRunning
            }
        }
    }
}

fn legacy_running_error() -> VmError {
    VmError::conflict(
        "Máy ảo đang chạy bằng gói của phiên bản trước; cần buộc dừng máy rồi mở lại để tránh hỏng đĩa.",
    )
}

/// nvx chỉ boot vào thư mục VM chưa có output nào, còn một lần boot đã xong
/// thì để lại nhật ký, kết cục và socket. Giữ nhật ký cũ dưới tên
/// `openvmm.previous.log` để còn tra, xóa phần còn lại. Lần boot trước chưa
/// chắc đã chết thì không đụng gì: nvx sẽ tự từ chối boot trùng.
fn clear_last_boot(paths: &SessionPaths) -> VmResult<()> {
    let vm_dir = paths.vm_dir();
    let mut leftovers = vec![
        vm_dir.join("outcome.json"),
        vm_dir.join("openvmm-mgmt.sock"),
        vm_dir.join("vsock.sock"),
    ];
    if paths.saved_vm_json().is_file() {
        let Ok((file, _)) = load_saved_vm(paths) else {
            return Ok(());
        };
        if !matches!(Process::open(&file.process), Ok(Opened::Exited(_))) {
            return Ok(());
        }
        // Đường dẫn đọc từ tệp đã lưu: chỉ nhận socket nằm đúng chỗ mình đặt.
        let socket_dir = socket_directory_for(&vm_dir);
        leftovers.extend(
            [file.outputs.management, file.outputs.vsock]
                .into_iter()
                .flatten()
                .filter(|path| socket_dir.is_some() && path.parent() == socket_dir.as_deref()),
        );
    }
    let log = vm_dir.join("openvmm.log");
    match std::fs::rename(&log, vm_dir.join("openvmm.previous.log")) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    for path in leftovers {
        match std::fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    Ok(())
}

/// Các bước đổi RAM theo đúng thứ tự an toàn: tăng thì host cắm trang trước
/// rồi guest nạp/online từng khối; giảm thì guest nhả khối theo thứ tự ngược
/// trước, chỉ khi guest xong mới rút trang ở host.
///
/// Khi tăng hoặc giữ nguyên, bước guest phủ toàn bộ vùng đã cắm (không chỉ
/// phần mới): guest bỏ qua khối đã online, nên lần gọi sau tự vá trường hợp
/// host đã cắm nhưng guest nạp lỗi giữa chừng.
pub fn memory_plan(
    state: &nvx::host::vmm::MemoryState,
    total_mib: u64,
) -> VmResult<Vec<MemoryPlanStep>> {
    let want = memory_plugged_target(state, total_mib)?;
    let have = state.plugged_bytes;
    if want == 0 && have == 0 {
        return Ok(Vec::new());
    }
    let mut steps = Vec::new();
    if want >= have {
        if want > have {
            steps.push(MemoryPlanStep::SetPlugged(want));
        }
        for (base, size) in nvx::host::vmm::expansion_ranges(*state, 0, want) {
            steps.push(MemoryPlanStep::Guest(MemoryChange::new(
                base,
                size,
                MemoryAction::Add,
            )));
        }
    } else {
        let mut ranges = nvx::host::vmm::expansion_ranges(*state, want, have);
        ranges.reverse();
        for (base, size) in ranges {
            steps.push(MemoryPlanStep::Guest(MemoryChange::new(
                base,
                size,
                MemoryAction::Remove,
            )));
        }
        steps.push(MemoryPlanStep::SetPlugged(want));
    }
    Ok(steps)
}

/// Ngưỡng tràn script của exec: nvx giới hạn mỗi phần tử argv ở 4096 byte
/// (không ký tự NUL), nên script dài hơn ngưỡng an toàn này không inline
/// qua `-c` mà tràn ra tệp trong share `/work` (xem [`exec_argv`]).
const EXEC_INLINE_LIMIT_BYTES: usize = 3072;

/// Thư mục tương đối trong share `work\` chứa script exec tràn. Thư mục
/// `.windagent-cache` bị loại khỏi đồng bộ hai chiều (rsync lẫn tar dự
/// phòng) và khỏi import về workspace nên script tràn không bao giờ lọt
/// vào `/tmp/work` hay workspace host.
const EXEC_SPILL_DIR: &str = ".windagent-cache/exec";

/// PATH cho lệnh exec: thứ tự chuẩn của shell Linux (`/usr/local/bin` đứng
/// trước `/usr/bin`) cộng các thư mục toolchain thường gặp. PATH mặc định của
/// guest agent đặt `/usr/bin` trước, nên công cụ cài vào `/usr/local/bin`
/// (wrapper venv, Node tải về) bị bản hệ thống che: benchmark ghi nhận
/// `python3` trỏ vào Python 3.14 hệ thống thay cho venv của repo.
const GUEST_EXEC_PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:\
/usr/local/go/bin:/root/go/bin:/usr/local/cargo/bin:/root/.cargo/bin:/root/.local/bin";

/// Biến môi trường đè lên mặc định của guest cho mọi lệnh exec. Mặc định
/// của guest agent là `TERM=linux` (console kernel) và không có locale:
/// công cụ coi đó là console không hỗ trợ Unicode (`is-unicode-supported`
/// trả false, snapshot test của clack ra ASCII). Lệnh exec không có TTY, nên
/// `TERM=dumb` (không màu, Unicode vẫn bật) và locale UTF-8 khớp với một
/// container chạy không TTY.
fn exec_environment() -> Vec<(String, String)> {
    [
        ("TERM", "dumb"),
        ("LANG", "C.UTF-8"),
        ("PATH", GUEST_EXEC_PATH),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// Script có cần tràn ra tệp không: độ dài theo byte vượt ngưỡng inline.
#[must_use]
fn exec_needs_spill(script: &str) -> bool {
    script.len() > EXEC_INLINE_LIMIT_BYTES
}

/// Dựng argv cho một exec: script ngắn giữ nguyên đường inline
/// `/bin/sh -c <script>`; script tràn (`spill` là tên tệp) chạy bằng
/// `/bin/sh <đường dẫn trong /work>` — `/work` là share sống gắn ở boot
/// nên tệp host ghi vào thấy ngay trong guest, không cần đồng bộ.
#[must_use]
fn exec_argv(script: &str, spill: Option<&str>) -> Vec<String> {
    match spill {
        Some(name) => vec![
            "/bin/sh".to_string(),
            format!("{GUEST_WORK_TARGET}/{EXEC_SPILL_DIR}/{name}"),
        ],
        None => vec!["/bin/sh".to_string(), "-c".to_string(), script.to_string()],
    }
}

/// Tên tệp tràn duy nhất: bộ đếm tiến trình + PID (đủ để các exec song
/// song và các tiến trình host khác nhau không đụng tên).
fn unique_exec_name() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("exec-{}-{n}.sh", std::process::id())
}

/// Tệp script tràn của một exec; xóa tệp khi drop để mọi đường thoát của
/// `VmManager::exec` (thành công, lỗi, timeout, hủy) đều dọn tệp.
struct SpillGuard {
    host_path: PathBuf,
}

impl SpillGuard {
    /// Tạo thư mục tràn trong `work_dir` và ghi script đúng nguyên văn
    /// (giữ LF), đóng tệp trước khi exec nên guest đọc đủ nội dung.
    fn write(work_dir: &Path, name: &str, script: &str) -> VmResult<Self> {
        let dir = work_dir.join(EXEC_SPILL_DIR);
        std::fs::create_dir_all(&dir)?;
        let host_path = dir.join(name);
        if let Err(e) = std::fs::write(&host_path, script.as_bytes()) {
            let _ = std::fs::remove_file(&host_path);
            return Err(e.into());
        }
        Ok(Self { host_path })
    }
}

impl Drop for SpillGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.host_path);
    }
}

/// Kết quả một lần exec trong guest.
#[derive(Debug, Clone)]
pub struct ExecOutcome {
    pub exit_code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Output bị cắt vì chạm trần thu thập.
    pub truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
    /// Người dùng hủy riêng lệnh qua `vm/exec_cancel` (lượt vẫn tiếp tục).
    pub user_cancelled: bool,
    /// Guest agent từ chối workload (không chạy được lệnh).
    pub rejected: bool,
    pub duration: Duration,
}

/// Yêu cầu điều khiển gửi vào vòng exec đang chạy.
#[derive(Debug)]
pub enum ExecCommand {
    /// Hủy riêng lệnh (không hủy cả lượt).
    Cancel,
    /// Ghi dữ liệu vào stdin của lệnh; `close` gửi EOF sau dữ liệu.
    Stdin {
        data: Vec<u8>,
        close: bool,
        /// Hạn chót cho việc ghi stdin.
        deadline: Instant,
    },
    /// Đổi số vCPU đang online (hoặc chỉ đọc trạng thái khi `None`) và/hoặc
    /// áp một thay đổi khối RAM mà không gián đoạn lệnh đang chạy.
    Resources {
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        deadline: Instant,
    },
    /// Gửi yêu cầu dịch vụ nền (start/stop/list/log) cho guest khi đang exec.
    Service {
        request: ServiceRequest,
        deadline: Instant,
    },
}

/// Tài nguyên guest theo báo cáo của guest agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VmResourceState {
    pub online_cpus: u32,
    pub possible_cpus: u32,
    pub mem_total_kib: u64,
    pub mem_available_kib: u64,
}

impl From<nvx::host::agent::ResourceState> for VmResourceState {
    fn from(s: nvx::host::agent::ResourceState) -> Self {
        Self {
            online_cpus: s.online_cpus,
            possible_cpus: s.possible_cpus,
            mem_total_kib: s.mem_total_kib,
            mem_available_kib: s.mem_available_kib,
        }
    }
}

/// Kết quả một yêu cầu điều khiển, host nhận lại theo id yêu cầu.
#[derive(Debug)]
pub enum ExecCommandResult {
    /// `true` nếu lệnh còn chạy và đã gửi yêu cầu hủy cho guest.
    Cancel { cancelled: bool },
    /// Số byte stdin đã được nhận và stdin còn mở không.
    Stdin {
        result: Result<(usize, bool), String>,
    },
    /// Trạng thái tài nguyên sau khi guest áp dụng yêu cầu.
    Resources {
        result: Result<VmResourceState, String>,
    },
    /// Trả lời yêu cầu dịch vụ nền của guest (hoặc lỗi từ chối).
    Service {
        result: Result<ServiceReply, String>,
    },
}

/// Móc quan sát/điều khiển cho một lần exec (runtime-host dùng để phát live
/// preview, đăng ký exec và định tuyến hủy/stdin; các lời gọi khác bỏ trống).
pub struct ExecHooks<'a> {
    /// Hủy cả lượt (token của lượt).
    pub cancelled: &'a dyn Fn() -> bool,
    /// Mỗi chunk output: (`is_stderr`, bytes) theo đúng thứ tự đến.
    pub on_output: &'a mut dyn FnMut(bool, &[u8]),
    /// Gọi mỗi vòng slice (host phát preview theo nhịp 250 ms).
    pub on_tick: &'a mut dyn FnMut(),
    /// Lấy yêu cầu điều khiển kế tiếp (id, lệnh) nếu có.
    pub poll_control: &'a mut dyn FnMut() -> Option<(u64, ExecCommand)>,
    /// Trả kết quả cho yêu cầu điều khiển theo id.
    pub on_control_result: &'a mut dyn FnMut(u64, ExecCommandResult),
}

/// Một dòng tiến trình lấy từ probe trong guest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub ppid: Option<u32>,
    pub user: Option<String>,
    pub cpu_percent_x100: Option<u64>,
    pub rss_bytes: Option<u64>,
    pub elapsed_s: Option<u64>,
    pub command: String,
}

/// Yêu cầu ghi stdin đang chờ flow control từ guest.
struct PendingStdin {
    id: u64,
    data: Vec<u8>,
    offset: usize,
    close: bool,
    deadline: Instant,
}

/// Ghi tối đa dữ liệu stdin được guest nhận; `None` nghĩa là chờ
/// `StdinAcknowledged` ở vòng sau. Tôn trọng flow control của nvx: dừng khi
/// `send_stdin` nhận 0 byte, hết hạn deadline, hoặc execution kết thúc.
fn flush_stdin(
    execn: &mut Execution<'_>,
    pending: &mut PendingStdin,
) -> Option<Result<(usize, bool), String>> {
    if Instant::now() >= pending.deadline {
        return Some(Ok((pending.offset, true)));
    }
    while pending.offset < pending.data.len() {
        if Instant::now() >= pending.deadline {
            return Some(Ok((pending.offset, true)));
        }
        match execn.send_stdin(&pending.data[pending.offset..], pending.deadline) {
            Ok(0) => break,
            Ok(taken) => pending.offset += taken,
            Err(error) => {
                return Some(match error.kind() {
                    AgentErrorKind::Finished | AgentErrorKind::InvalidRequest => {
                        Ok((pending.offset, false))
                    }
                    // Hết hạn là điều kiện dừng bình thường: trả phần đã nhận.
                    AgentErrorKind::TimedOut => Ok((pending.offset, true)),
                    _ => Err(error.to_string()),
                });
            }
        }
    }
    if pending.offset < pending.data.len() {
        return None;
    }
    if pending.close {
        if let Err(error) = execn.close_stdin(pending.deadline) {
            return Some(match error.kind() {
                AgentErrorKind::Finished | AgentErrorKind::InvalidRequest => {
                    Ok((pending.offset, false))
                }
                AgentErrorKind::TimedOut => Ok((pending.offset, true)),
                _ => Err(error.to_string()),
            });
        }
        return Some(Ok((pending.offset, false)));
    }
    Some(Ok((pending.offset, true)))
}

/// Quản lý mọi máy ảo của một gốc dữ liệu.
pub struct VmManager {
    root: VmRoot,
    /// Thư mục cha của các VM do manager này quản lý: `sessions/` cho phiên
    /// (G6) hoặc `vms/` cho máy ảo dùng chung (G7).
    base: PathBuf,
    /// Nhãn tiếng Việt trong lỗi kiểm tra mã/tên.
    id_label: &'static str,
    /// Tên tệp đĩa trong thư mục mỗi VM (`scratch.img` hoặc `disk.img`).
    disk_file: &'static str,
    cpu_samples: Mutex<HashMap<String, (Instant, u64)>>,
    /// Cache dung lượng `work\` cho vm/status (P2): status bị UI poll mỗi
    /// 1,5 giây, duyệt toàn cây mỗi lần là tốn I/O không cần thiết.
    work_size_cache: Mutex<HashMap<String, (Instant, u64)>>,
    /// Khóa đọc-sửa-ghi `vm.json`: autoscale và các setter có thể ghi cùng
    /// lúc; một mutex chung là đủ rẻ và không chặn exec/sync.
    record_lock: Mutex<()>,
}

const WORK_SIZE_CACHE_TTL: Duration = Duration::from_secs(10);

impl VmManager {
    #[must_use]
    pub fn new(root: VmRoot) -> Self {
        let base = root.sessions_dir();
        Self::with_base(root, base, "mã phiên", crate::paths::SESSION_DISK_FILE)
    }

    /// Manager cho các máy ảo dùng chung (ADR-G7-004): cùng `root`, nhưng
    /// thư mục dữ liệu nằm ở `<data_root>/vms/<tên>/` với tệp đĩa `disk.img`.
    #[must_use]
    pub fn for_agent_vms(root: VmRoot) -> Self {
        let base = root.vms_dir();
        Self::with_base(root, base, "tên máy ảo", crate::paths::AGENT_VM_DISK_FILE)
    }

    fn with_base(
        root: VmRoot,
        base: PathBuf,
        id_label: &'static str,
        disk_file: &'static str,
    ) -> Self {
        Self {
            root,
            base,
            id_label,
            disk_file,
            cpu_samples: Mutex::new(HashMap::new()),
            work_size_cache: Mutex::new(HashMap::new()),
            record_lock: Mutex::new(()),
        }
    }

    #[must_use]
    pub fn root(&self) -> &VmRoot {
        &self.root
    }

    /// Kiểm tra máy chủ chạy được máy ảo không (WHP + gói).
    #[must_use]
    pub fn probe(&self) -> crate::runtime::ProbeResult {
        probe(&self.root)
    }

    pub fn paths(&self, session_id: &str) -> VmResult<SessionPaths> {
        SessionPaths::with_base(
            self.root.clone(),
            self.base.clone(),
            session_id,
            self.id_label,
            self.disk_file,
        )
    }

    /// Nới tệp scratch lên `gib` GiB (chỉ nới, không bao giờ thu nhỏ). Tệp
    /// chưa có thì tạo tệp thưa đúng kích thước. Trả kích thước byte sau khi
    /// nới. `nvx-init` tự nới ext4 tới hết tệp scratch lúc boot nên không cần
    /// chạy `resize2fs` trong guest.
    pub fn grow_scratch(&self, session_id: &str, gib: u64) -> VmResult<u64> {
        let target = gib
            .checked_mul(1024 * 1024 * 1024)
            .ok_or_else(|| VmError::invalid(format!("kích thước đĩa không hợp lệ: {gib} GiB")))?;
        let paths = self.paths(session_id)?;
        std::fs::create_dir_all(paths.dir())?;
        let scratch = paths.scratch_img();
        if scratch.is_file() {
            let len = std::fs::metadata(&scratch)?.len();
            if len >= target {
                return Ok(len);
            }
            let file = std::fs::OpenOptions::new().write(true).open(&scratch)?;
            mark_sparse(&file, &scratch);
            file.set_len(target)?;
            return Ok(target);
        }
        let file = std::fs::File::create(&scratch)?;
        mark_sparse(&file, &scratch);
        file.set_len(target)?;
        Ok(target)
    }

    /// Đọc bản ghi cấu hình phiên (`vm.json`) nếu có.
    pub fn record(&self, session_id: &str) -> VmResult<Option<VmSessionRecord>> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.read_record(session_id)
    }

    fn read_record(&self, session_id: &str) -> VmResult<Option<VmSessionRecord>> {
        let paths = self.paths(session_id)?;
        let path = paths.vm_json();
        if !path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&path)?;
        let record: VmSessionRecord = serde_json::from_str(&text)
            .map_err(|e| VmError::invalid(format!("vm.json hỏng: {e}")))?;
        Ok(Some(record))
    }

    fn write_record(&self, record: &VmSessionRecord) -> VmResult<()> {
        let paths = self.paths(&record.session_id)?;
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|e| VmError::invalid(format!("không tuần tự hóa vm.json được: {e}")))?;
        write_atomic(&paths.vm_json(), &bytes)
    }

    fn save_record(&self, record: &VmSessionRecord) -> VmResult<()> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.write_record(record)
    }

    fn update_spec_locked(
        &self,
        session_id: &str,
        update: impl FnOnce(&mut VmSpec),
    ) -> VmResult<VmSpec> {
        let paths = self.paths(session_id)?;
        let mut record = self
            .read_record(session_id)?
            .ok_or_else(|| VmError::NotFound(paths.vm_json()))?;
        update(&mut record.spec);
        record.spec.validate().map_err(VmError::invalid)?;
        self.write_record(&record)?;
        Ok(record.spec)
    }

    fn update_spec(&self, session_id: &str, update: impl FnOnce(&mut VmSpec)) -> VmResult<VmSpec> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.update_spec_locked(session_id, update)
    }

    /// Lưu số vCPU online mong muốn vào `vm.json` để áp lại khi boot lại.
    pub fn set_online_processors(&self, session_id: &str, online: Option<u32>) -> VmResult<()> {
        self.update_spec(session_id, |spec| spec.online_processors = online)?;
        Ok(())
    }

    /// Lưu công tắc tự co giãn vCPU của phiên vào `vm.json`.
    pub fn set_autoscale_cpu(&self, session_id: &str, enabled: bool) -> VmResult<()> {
        self.update_spec(session_id, |spec| spec.autoscale_cpu = enabled)?;
        Ok(())
    }

    /// Lưu công tắc tự co giãn RAM của phiên vào `vm.json`.
    pub fn set_autoscale_memory(&self, session_id: &str, enabled: bool) -> VmResult<()> {
        self.update_spec(session_id, |spec| spec.autoscale_memory = enabled)?;
        Ok(())
    }

    /// Cập nhật cổng màn hình của phiên vào `vm.json` nếu bản ghi đã có
    /// (chưa boot thì đặc tả lần boot đầu đã mang cổng mới).
    pub fn set_screen_port(&self, session_id: &str, port: u16) -> VmResult<()> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.read_record(session_id)?.is_none() {
            return Ok(());
        }
        self.update_spec_locked(session_id, |spec| spec.screen_port = Some(port))?;
        Ok(())
    }

    /// Cập nhật cổng listener guestd của phiên vào `vm.json` nếu bản ghi đã
    /// có (chưa boot thì đặc tả lần boot đầu đã mang cổng mới).
    pub fn set_guestd_port(&self, session_id: &str, port: u16) -> VmResult<()> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.read_record(session_id)?.is_none() {
            return Ok(());
        }
        self.update_spec_locked(session_id, |spec| spec.guestd_port = Some(port))?;
        Ok(())
    }

    /// Cập nhật dung lượng đĩa mong muốn (GiB) vào `vm.json` nếu bản ghi đã có
    /// (dùng cho `resize_disk` của máy ảo dùng chung; không nới tệp đĩa).
    pub fn set_scratch_gib(&self, session_id: &str, gib: u64) -> VmResult<()> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.read_record(session_id)?.is_none() {
            return Ok(());
        }
        self.update_spec_locked(session_id, |spec| spec.scratch_gib = gib)?;
        Ok(())
    }

    /// Cập nhật tài nguyên mong muốn của máy ảo dùng chung (vCPU, RAM, dung
    /// lượng tối đa) vào `vm.json` nếu bản ghi đã có; ghi một lần để kiểm tra
    /// quan hệ `memory_mib <= capacity` đúng trên kết quả cuối.
    pub fn set_agent_resources(
        &self,
        session_id: &str,
        processors: Option<u32>,
        memory_mib: Option<u64>,
        capacity_mib: Option<u64>,
    ) -> VmResult<()> {
        let _guard = self
            .record_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.read_record(session_id)?.is_none() {
            return Ok(());
        }
        self.update_spec_locked(session_id, |spec| {
            if let Some(processors) = processors {
                spec.processors = processors;
            }
            if let Some(memory_mib) = memory_mib {
                spec.memory_mib = memory_mib;
            }
            if let Some(capacity_mib) = capacity_mib {
                spec.memory_capacity_mib = Some(capacity_mib);
            }
            if let Some(online) = spec.online_processors
                && online > spec.processors
            {
                spec.online_processors = Some(spec.processors);
            }
        })?;
        Ok(())
    }

    /// Chạy dịch vụ nền trong guest ngoài exec slot (guest service của fork
    /// nvx): cùng người dùng/root fs/mạng với exec nhưng sống tới khi dừng hoặc
    /// VM tắt. Người gọi phải giữ khoá VM (không có exec đang chạy). Dịch vụ
    /// luôn chạy chung namespace PID/mount với exec (xem [`service_spec`]).
    pub fn start_service(&self, session_id: &str, name: &str, script: &str) -> VmResult<()> {
        self.start_service_with_env(session_id, name, script, &[])
    }

    /// Như [`Self::start_service`] nhưng truyền thêm biến môi trường cho tiến
    /// trình dịch vụ trong guest (không đưa vào dòng lệnh/không log).
    pub fn start_service_with_env(
        &self,
        session_id: &str,
        name: &str,
        script: &str,
        env: &[(String, String)],
    ) -> VmResult<()> {
        let request = ServiceRequest::start(service_spec_with_env(name, script, env));
        if let ServiceReply::State(state) =
            self.apply_service_request(session_id, &request, SERVICE_TIMEOUT)?
        {
            eprintln!(
                "[windagent-vm] service {name} trong {session_id}: running={} pid={:?}",
                state.running, state.pid
            );
        }
        Ok(())
    }

    /// Dừng dịch vụ nền đã chạy bằng [`Self::start_service`] (SIGTERM, sau 5 s
    /// thì SIGKILL).
    pub fn stop_service(&self, session_id: &str, name: &str) -> VmResult<()> {
        let request = ServiceRequest::stop(name, Duration::from_secs(5));
        self.apply_service_request(session_id, &request, SERVICE_TIMEOUT)?;
        Ok(())
    }

    /// Gửi một yêu cầu dịch vụ nền tới guest agent lúc rảnh (người gọi phải
    /// giữ khoá VM — xem [`Self::start_service`]).
    pub fn apply_service_request(
        &self,
        session_id: &str,
        request: &ServiceRequest,
        timeout: Duration,
    ) -> VmResult<ServiceReply> {
        let (mut agent, deadline) = self.idle_agent(session_id, timeout)?;
        match request {
            ServiceRequest::Start(spec) => {
                Ok(ServiceReply::State(agent.start_service(spec, deadline)?))
            }
            ServiceRequest::Stop { name, grace } => Ok(ServiceReply::State(
                agent.stop_service(name, *grace, deadline)?,
            )),
            ServiceRequest::List => Ok(ServiceReply::States(agent.services(deadline)?)),
            ServiceRequest::Log { name, max_bytes } => Ok(ServiceReply::Log(
                agent.service_log(name, *max_bytes, deadline)?,
            )),
        }
    }

    /// Danh sách dịch vụ nền của guest và trạng thái từng dịch vụ.
    pub fn services(&self, session_id: &str) -> VmResult<Vec<nvx::host::agent::ServiceState>> {
        let (mut agent, deadline) = self.idle_agent(session_id, SERVICE_TIMEOUT)?;
        Ok(agent.services(deadline)?)
    }

    /// Tối đa `max_bytes` cuối nhật ký (stdout+stderr) của một dịch vụ nền.
    pub fn service_log(&self, session_id: &str, name: &str, max_bytes: u32) -> VmResult<Vec<u8>> {
        let (mut agent, deadline) = self.idle_agent(session_id, SERVICE_TIMEOUT)?;
        Ok(agent.service_log(name, max_bytes, deadline)?)
    }

    /// Kết nối guest agent của VM đang chạy khi KHÔNG có exec nào (kết nối điều
    /// khiển thứ hai sẽ giết exec đang chạy): người gọi phải giữ khoá VM.
    fn idle_agent(&self, session_id: &str, timeout: Duration) -> VmResult<(Agent, Instant)> {
        let paths = self.paths(session_id)?;
        let (file, saved) = load_saved_vm(&paths)?;
        let spec = file.spec.clone().unwrap_or_default();
        let runtime = build_runtime(&self.root, &spec, false)?;
        let deadline = Instant::now() + timeout;
        let attached = vm::attach(&saved, &runtime, deadline)?;
        let mut agent = Agent::new(attached.connection);
        agent.ping(deadline)?;
        Ok((agent, deadline))
    }

    /// Kích thước đĩa của máy ảo như guest nhìn thấy. Ảnh mẫu có thể lớn hơn
    /// mức xin trong đặc tả, và đĩa không bao giờ bị thu nhỏ.
    #[must_use]
    pub fn disk_total_bytes(&self, session_id: &str, spec: &VmSpec) -> u64 {
        let image = self
            .paths(session_id)
            .ok()
            .and_then(|paths| std::fs::metadata(paths.scratch_img()).ok())
            .map_or(0, |meta| meta.len());
        image.max(spec.scratch_bytes())
    }

    /// Trạng thái hiện tại của phiên (không boot gì cả).
    pub fn status(&self, session_id: &str) -> VmResult<VmStatus> {
        let paths = self.paths(session_id)?;
        let record = self.record(session_id)?;
        let spec = record.as_ref().map(|r| r.spec.clone()).unwrap_or_default();
        let conflicts = self.manifest_conflicts(session_id);
        let base = VmStatus {
            session_id: session_id.to_string(),
            state: VmState::NotCreated,
            pid: None,
            cpu_percent: None,
            ram_bytes: None,
            scratch_used_bytes: paths
                .scratch_img()
                .is_file()
                .then(|| crate::winproc::file_size_on_disk(&paths.scratch_img())),
            work_used_bytes: Some(self.work_used_cached(session_id, &paths.work_dir())),
            preset: spec.network,
            root: spec.root_workload,
            message: if conflicts.is_empty() {
                None
            } else {
                Some(format!(
                    "xung đột đồng bộ ở {} tệp (giữ bản trong máy ảo): {}",
                    conflicts.len(),
                    conflicts.join(", ")
                ))
            },
        };
        if !paths.saved_vm_json().is_file() {
            return Ok(base);
        }
        let (file, _saved) = match load_saved_vm(&paths) {
            Ok(v) => v,
            Err(e) => {
                return Ok(VmStatus {
                    state: VmState::Error,
                    message: Some(e.to_string()),
                    ..base
                });
            }
        };
        let rt = match build_runtime(&self.root, &spec, false) {
            Ok(rt) => rt,
            Err(e) => {
                return Ok(VmStatus {
                    state: VmState::Error,
                    message: Some(e.to_string()),
                    ..base
                });
            }
        };
        let saved = _saved;
        match vm::verify(&saved, &rt.identity) {
            Ok(proc) => {
                let pid = proc.reference().pid;
                let (cpu_percent, ram_bytes) = self.sample_cpu(session_id, pid);
                Ok(VmStatus {
                    state: VmState::Running,
                    pid: Some(pid),
                    cpu_percent,
                    ram_bytes,
                    message: if file.root_mode {
                        Some("máy ảo root (console)".to_string())
                    } else {
                        base.message.clone()
                    },
                    ..base
                })
            }
            Err(e) if e.kind() == nvx::ErrorKind::Exited => Ok(VmStatus {
                state: VmState::Stopped,
                ..base
            }),
            Err(e) => Ok(VmStatus {
                state: VmState::Error,
                message: Some(format!("{e} (kind={})", e.kind().as_str())),
                ..base
            }),
        }
    }

    fn sample_cpu(&self, session_id: &str, pid: u32) -> (Option<f64>, Option<u64>) {
        let Some(handle) = ProcHandle::open(pid) else {
            return (None, None);
        };
        let Some(sample) = handle.sample() else {
            return (None, None);
        };
        let now = Instant::now();
        let mut map = self.cpu_samples.lock().expect("cpu_samples poisoned");
        let cpu_percent = match map.get(session_id) {
            Some(&(prev_at, prev_cpu)) => {
                let wall_100ns = (now.duration_since(prev_at).as_nanos() / 100) as f64;
                if wall_100ns > 0.0 {
                    Some(100.0 * sample.cpu_100ns.saturating_sub(prev_cpu) as f64 / wall_100ns)
                } else {
                    None
                }
            }
            None => None,
        };
        map.insert(session_id.to_string(), (now, sample.cpu_100ns));
        (cpu_percent, Some(sample.ws_bytes))
    }

    /// Tạo bảo đảm máy ảo đang chạy cho phiên: đang sống thì gắn lại, chưa
    /// có (hoặc đã chết) thì boot mới trên cùng scratch/work. Sau boot đầu
    /// trên scratch mới sẽ chuẩn bị `/tmp/work` từ `/work`.
    pub fn ensure_vm(
        &self,
        session_id: &str,
        spec: &VmSpec,
        shares: &[ShareSpec],
    ) -> VmResult<VmStatus> {
        spec.validate().map_err(VmError::invalid)?;
        let paths = self.paths(session_id)?;
        // Đã sống rồi? Gắn lại và dùng ngay; khi trạng thái khác Running/Stopped
        // (vd. đổi gói sau cập nhật), kiểm tra tiến trình OpenVMM của đúng thư
        // mục máy còn sống không để không boot máy thứ hai lên cùng đĩa ext4.
        if paths.saved_vm_json().is_file() {
            let current = self.status(session_id)?;
            let processes = if matches!(current.state, VmState::Running | VmState::Stopped) {
                Vec::new()
            } else {
                list_processes()
            };
            match decide_boot_with_saved(current.state, &paths.dir(), &processes) {
                SavedBootDecision::ReuseRunning => return Ok(current),
                SavedBootDecision::AllowBoot => {}
                SavedBootDecision::RefuseLegacyRunning => {
                    return Err(legacy_running_error());
                }
            }
        }
        match self.probe() {
            crate::runtime::ProbeResult::Available => {}
            crate::runtime::ProbeResult::Unavailable(m) => {
                return Err(VmError::unavailable(m));
            }
        }
        // Kiểm soát nạp trước khi boot mới (không áp dụng khi chỉ gắn lại
        // VM đang chạy — nhánh trên đã trả về sớm).
        let running = self.running_usages(Some(session_id));
        let request = VmRequest {
            memory_mib: spec.memory_mib,
            vcpus: spec.online_processors.unwrap_or(spec.processors),
        };
        if let Err(refusal) = admission_decision(
            host_memory(),
            &running,
            request,
            AdmissionPolicy::from_env(),
        ) {
            return Err(VmError::InvalidConfig(refusal.message));
        }
        // Validate mạng + share TRƯỚC khi tạo thư mục nào (như vmctl).
        let network = build_network(spec)?;
        let runtime = build_runtime(&self.root, spec, false)?;
        let built = build_export_plan(
            shares,
            ReservedTargets::CONTAINER_ROOT,
            &paths.vm_dir(),
            Some(&paths.scratch_img()),
            &paths.saved_vm_json(),
        )?;
        // Chặn làm đầy ổ trước khi tạo scratch mới.
        if !paths.scratch_img().is_file() {
            ensure_disk_space(&paths.dir(), spec.scratch_bytes())?;
        }
        // Thư mục phiên riêng tư trước mọi thứ khác: caller có thể đã tạo
        // work\ bằng create_dir_all kế thừa ACE — create_dirs dựng lại cây
        // theo quyền riêng tư mà nvx VmDir yêu cầu (đo thật qua E2E runtime-host).
        paths.create_dirs()?;
        create_share_dirs(&built)?;
        let needs_resize = ensure_scratch(&paths, spec, &self.root)?;
        let boot_line = boot_command_line(spec, false)?;
        let image_uuid = Uuid::parse(IMAGE_UUID)
            .ok_or_else(|| VmError::invalid("IMAGE_UUID không hợp lệ trong mã nguồn"))?;
        let hostname: Vec<u8> = session_id
            .bytes()
            .filter(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .take(48)
            .collect();
        let config = NvxVmConfig {
            processors: spec.processors,
            memory_mib: spec.memory_mib,
            root: RootConfig::Layered(LayeredRoot {
                image: self.root.runtime_root.join("guest/ubuntu-distro.erofs"),
                format: RootImage::erofs(Some(image_uuid)),
                gpt_first_partition_bound: None,
                upper: UpperConfig::Scratch {
                    path: paths.scratch_img(),
                    journal: Journal::Allowed,
                },
                overlay: OverlayMode::TrustedLowers,
            }),
            view: View {
                hostname: if hostname.is_empty() {
                    b"windagent".to_vec()
                } else {
                    hostname
                },
                machine_id: MachineIdMode::Generated,
            },
            network,
            filesystem: built.plan,
            console: ConsoleAttachment::Disconnected,
            boot: Some(Boot {
                command_line: boot_line,
                memory_capacity_mib: spec
                    .memory_capacity_mib
                    .filter(|capacity| *capacity > spec.memory_mib),
                capture: None,
            }),
            management: spec
                .memory_capacity_mib
                .is_some_and(|capacity| capacity > spec.memory_mib),
            vsock: false,
            socket_directory: socket_directory_for(&paths.vm_dir()),
        };
        let network_desc = format!(
            "{:?}",
            config.network.as_ref().map(|n| (
                n.guest_network.map(|g| g.to_string()),
                n.policy.egress,
                n.policy.proxy.map(|p| p.port)
            ))
        );
        let maps = config.mapping_table();
        create_private_session_dir(&paths.vm_dir())?;
        clear_last_boot(&paths)?;
        let dir = VmDir::open(&paths.vm_dir())?;
        let launched = vm::spawn(vm::create(&runtime, &config, None, &dir)?)?;
        let proc_ref = launched.process.reference().clone();
        let file = SavedFile {
            vm_dir: paths.vm_dir(),
            endpoint: launched.outputs.endpoint.clone(),
            capability_hex: hex(launched.capability.as_bytes()),
            process: proc_ref.clone(),
            runtime: runtime.identity.clone(),
            outputs: OutputsFile::from(&launched.outputs),
            scratch: paths.scratch_img(),
            uid: if spec.root_workload { 0 } else { 65534 },
            gid: if spec.root_workload { 0 } else { 65534 },
            spec: Some(spec.clone()),
            network_desc: network_desc.clone(),
            guest_network: crate::network::GUEST_NETWORK_CIDR.to_string(),
            root_mode: false,
            shares: built.descriptions.clone(),
        };
        save_saved_vm(&paths, &file)?;
        let record = VmSessionRecord {
            session_id: session_id.to_string(),
            spec: spec.clone(),
            network_desc,
            shares: built.descriptions.clone(),
            share_specs: shares.to_vec(),
            scratch_resized: !needs_resize,
        };
        self.save_record(&record)?;
        // Chờ agent sẵn sàng + gửi bảng ánh xạ (vmctl up) — lỗi ở đây để
        // lại VM đang chạy và saved-vm.json đã lưu để gắn lại/sửa sau.
        // (HostMap là kiểu riêng tư của nvx nên truyền hành vi qua closure.)
        let deadline = Instant::now() + BOOT_READY_TIMEOUT;
        wait_ready(&launched, deadline, |agent, budget| {
            if maps.is_empty() {
                return Ok(());
            }
            agent.map_host_paths(&maps, budget).map_err(|e| {
                format!(
                    "map_host_paths thất bại cho {} ánh xạ (kind={:?}): {e}",
                    maps.len(),
                    e.kind()
                )
            })
        }).map_err(|(exited, e)| {
            if exited {
                let tail = self
                    .log_tail(session_id, 6)
                    .unwrap_or_default()
                    .join("\n");
                return VmError::Nvx {
                    kind: None,
                    message: format!("{e}; tiến trình VM đã thoát khi boot. Cuối nhật ký OpenVMM:\n{tail}"),
                };
            }
            VmError::Nvx {
                kind: None,
                message: format!(
                    "{e}; VM pid={} vẫn đang chạy (saved-vm.json đã lưu) — dùng vm/stop hoặc gắn lại sau",
                    proc_ref.pid
                ),
            }
        })?;
        drop(launched); // chỉ đóng handle tiến trình; VM tiếp tục sống (P4).
        // nvx-init đã tự nới scratch lúc boot; không chạy resize2fs trong guest
        // nữa (trường `scratch_resized` trong bản ghi được giữ để tương thích).
        // Chuẩn bị thư mục làm việc trong guest ở MỖI lần boot mới (đường
        // này chỉ chạy khi vừa spawn — reattach VM đang sống đã return sớm):
        // /tmp/work có thể là tmpfs mất sau reboot, và các thay đổi guest đã
        // được đồng bộ về work\ sau mỗi exec nên chép lại từ work\ là đủ.
        match self.exec(
            session_id,
            &prepare_workdir_script(),
            "/",
            Duration::from_secs(120),
            &|| false,
        ) {
            Ok(out) => {
                eprintln!(
                    "[windagent-vm] chuẩn bị {}: exit={:?} {}",
                    GUEST_SANDBOX_WORKDIR,
                    out.exit_code,
                    String::from_utf8_lossy(&out.stderr)
                );
            }
            Err(e) => {
                eprintln!("[windagent-vm] chuẩn bị {} lỗi: {e}", GUEST_SANDBOX_WORKDIR);
            }
        }
        // Khôi phục số vCPU online mong muốn sau lần boot mới (hotplug).
        if let Some(online) = spec.online_processors
            && online < spec.processors
        {
            match self.set_resources(session_id, Some(online), Duration::from_secs(10)) {
                Ok(state) => eprintln!(
                    "[windagent-vm] áp online_processors={online} sau boot: online={}",
                    state.online_cpus
                ),
                Err(e) => eprintln!(
                    "[windagent-vm] áp online_processors={online} sau boot lỗi (bỏ qua): {e}"
                ),
            }
        }
        self.status(session_id)
    }

    /// Chạy một lệnh trong guest qua `/bin/sh -c` (script dài hơn
    /// `EXEC_INLINE_LIMIT_BYTES` tràn ra tệp trong `/work` và chạy bằng
    /// `/bin/sh <tệp>`). `cwd_guest` trống = thư mục làm việc của workload.
    /// Giới hạn và ngữ nghĩa: xem ADR-G6-001 (exec đang stream bị hủy khi
    /// host chết; job nền chạy dưới `setsid` thì sống tiếp — hành vi đã đo ở P4).
    pub fn exec(
        &self,
        session_id: &str,
        command: &str,
        cwd_guest: &str,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
    ) -> VmResult<ExecOutcome> {
        let mut on_output = |_: bool, _: &[u8]| {};
        let mut on_tick = || {};
        let mut poll_control = || -> Option<(u64, ExecCommand)> { None };
        let mut on_control_result = |_: u64, _: ExecCommandResult| {};
        let mut hooks = ExecHooks {
            cancelled,
            on_output: &mut on_output,
            on_tick: &mut on_tick,
            poll_control: &mut poll_control,
            on_control_result: &mut on_control_result,
        };
        self.exec_with(session_id, command, cwd_guest, timeout, &mut hooks)
    }

    /// Như [`Self::exec`] nhưng có móc quan sát/điều khiển (live output, hủy
    /// riêng lệnh, ghi stdin). Vòng lặp blocking sở hữu `Execution`, nên mọi
    /// yêu cầu điều khiển được lấy qua `hooks.poll_control` mỗi `EXEC_SLICE`.
    pub fn exec_with(
        &self,
        session_id: &str,
        command: &str,
        cwd_guest: &str,
        timeout: Duration,
        hooks: &mut ExecHooks<'_>,
    ) -> VmResult<ExecOutcome> {
        self.exec_impl(session_id, command, cwd_guest, timeout, hooks, None)
    }

    /// Như [`Self::exec_with`] nhưng bọc lệnh trong scan envelope: sau khi
    /// lệnh chạy (trong subshell để `exit` của người dùng không cắt scan),
    /// liệt kê `/tmp/work`, so với listing của exec trước để suy ra changed/
    /// deleted, chép đúng các tệp changed về share `/work` và ghi
    /// `<scan_id>.changed`/`.deleted` vào `/work/.windagent-cache/exec/`
    /// cho host đọc. Mã thoát trả về là của người dùng (`exit "$rc"` cuối
    /// envelope). Timeout/hủy giữa chừng không ghi danh sách → host coi
    /// như scan không complete và đồng bộ toàn phần.
    pub fn exec_with_scan(
        &self,
        session_id: &str,
        command: &str,
        cwd_guest: &str,
        timeout: Duration,
        hooks: &mut ExecHooks<'_>,
        scan_id: &str,
    ) -> VmResult<ExecOutcome> {
        self.exec_impl(
            session_id,
            command,
            cwd_guest,
            timeout,
            hooks,
            Some(scan_id),
        )
    }

    fn exec_impl(
        &self,
        session_id: &str,
        command: &str,
        cwd_guest: &str,
        timeout: Duration,
        hooks: &mut ExecHooks<'_>,
        scan_id: Option<&str>,
    ) -> VmResult<ExecOutcome> {
        let paths = self.paths(session_id)?;
        if !paths.saved_vm_json().is_file() {
            return Err(VmError::NotFound(paths.saved_vm_json()));
        }
        let (file, saved) = load_saved_vm(&paths)?;
        let spec = file.spec.clone().unwrap_or_default();
        let runtime = build_runtime(&self.root, &spec, false)?;
        let deadline = Instant::now() + timeout;
        let started = Instant::now();
        let attached = vm::attach(&saved, &runtime, deadline)?;
        let mut agent = Agent::new(attached.connection);
        agent.ping(deadline)?;
        let command = match scan_id {
            Some(id) => scan_envelope(command, id),
            None => command.to_string(),
        };
        let script = if cwd_guest.is_empty() || cwd_guest == "/" {
            command
        } else {
            format!("cd {} || exit 126; {}", shell_quote(cwd_guest), command)
        };
        // Script dài hơn ngưỡng inline của nvx thì tràn ra tệp trong share
        // `/work` (gồm cả tiền tố `cd` ở trên) và chạy từ tệp đó; guard giữ
        // tệp sống tới cuối hàm và xóa ở mọi đường thoát (success/lỗi/
        // timeout/hủy đều qua drop khi return).
        let spill_name = exec_needs_spill(&script).then(unique_exec_name);
        let _spill_guard = spill_name
            .as_deref()
            .map(|name| SpillGuard::write(&paths.work_dir(), name, &script))
            .transpose()?;
        let mut workload = Workload::new(exec_argv(&script, spill_name.as_deref()));
        // Môi trường exec chuẩn (PATH có /usr/local/bin, TERM=dumb, UTF-8).
        // Phiên GUI nhận thêm DISPLAY/D-Bus/accessibility và tắt telemetry;
        // biến GUI thay biến cùng tên.
        let mut env = exec_environment();
        if spec.gui {
            for (key, value) in crate::gui_session::gui_exec_env() {
                env.retain(|(existing, _)| *existing != key);
                env.push((key, value));
            }
        }
        workload.environment = Environment::Layered(env);
        let mut execn = agent.exec(&workload, deadline)?;
        let mut out: Vec<u8> = Vec::new();
        let mut err_out: Vec<u8> = Vec::new();
        let mut captured: usize = 0;
        let mut truncated = false;
        let mut user_cancelled = false;
        let mut pending_stdin: Option<PendingStdin> = None;
        let mut stdin_queue: VecDeque<PendingStdin> = VecDeque::new();
        let mut pending_resources: VecDeque<u64> = VecDeque::new();
        let mut pending_services: VecDeque<u64> = VecDeque::new();
        macro_rules! reply_pending_stdin {
            ($accepted:expr, $open:expr) => {{
                if let Some(pending) = pending_stdin.take() {
                    (hooks.on_control_result)(
                        pending.id,
                        ExecCommandResult::Stdin {
                            result: Ok(($accepted, $open)),
                        },
                    );
                }
                while let Some(pending) = stdin_queue.pop_front() {
                    (hooks.on_control_result)(
                        pending.id,
                        ExecCommandResult::Stdin {
                            result: Ok((0, false)),
                        },
                    );
                }
            }};
        }
        macro_rules! finish {
            ($exit_code:expr, $timed_out:expr, $cancelled:expr, $rejected:expr) => {{
                while let Some(id) = pending_resources.pop_front() {
                    (hooks.on_control_result)(
                        id,
                        ExecCommandResult::Resources {
                            result: Err("lệnh đã kết thúc trước khi guest trả lời".to_string()),
                        },
                    );
                }
                while let Some(id) = pending_services.pop_front() {
                    (hooks.on_control_result)(
                        id,
                        ExecCommandResult::Service {
                            result: Err("lệnh đã kết thúc trước khi guest trả lời".to_string()),
                        },
                    );
                }
                let accepted = pending_stdin.as_ref().map_or(0, |pending| pending.offset);
                reply_pending_stdin!(accepted, false);
                return Ok(ExecOutcome {
                    exit_code: $exit_code,
                    stdout: std::mem::take(&mut out),
                    stderr: std::mem::take(&mut err_out),
                    truncated,
                    timed_out: $timed_out,
                    cancelled: $cancelled,
                    user_cancelled,
                    rejected: $rejected,
                    duration: started.elapsed(),
                });
            }};
        }
        loop {
            if (hooks.cancelled)() {
                finish!(None, false, true, false);
            }
            while let Some((id, command)) = (hooks.poll_control)() {
                match command {
                    ExecCommand::Cancel => {
                        let cancel_deadline = Instant::now() + Duration::from_secs(5);
                        let cancelled = match execn.cancel(cancel_deadline) {
                            Ok(()) => {
                                user_cancelled = true;
                                true
                            }
                            Err(_) => false,
                        };
                        (hooks.on_control_result)(id, ExecCommandResult::Cancel { cancelled });
                    }
                    ExecCommand::Stdin {
                        data,
                        close,
                        deadline,
                    } => {
                        stdin_queue.push_back(PendingStdin {
                            id,
                            data,
                            offset: 0,
                            close,
                            deadline,
                        });
                    }
                    ExecCommand::Resources {
                        online_cpus,
                        memory,
                        deadline,
                    } => {
                        let request = ResourceRequest::new(online_cpus);
                        let request = match memory {
                            Some(change) => request.with_memory(change),
                            None => request,
                        };
                        match execn.request_resources(&request, deadline) {
                            Ok(()) => pending_resources.push_back(id),
                            Err(e) => (hooks.on_control_result)(
                                id,
                                ExecCommandResult::Resources {
                                    result: Err(e.to_string()),
                                },
                            ),
                        }
                    }
                    ExecCommand::Service { request, deadline } => {
                        match execn.request_service(request, deadline) {
                            Ok(()) => pending_services.push_back(id),
                            Err(e) => (hooks.on_control_result)(
                                id,
                                ExecCommandResult::Service {
                                    result: Err(e.to_string()),
                                },
                            ),
                        }
                    }
                }
            }
            if pending_stdin.is_none() {
                pending_stdin = stdin_queue.pop_front();
            }
            if let Some(pending) = pending_stdin.as_mut()
                && let Some(result) = flush_stdin(&mut execn, pending)
            {
                let id = pending.id;
                pending_stdin = None;
                (hooks.on_control_result)(id, ExecCommandResult::Stdin { result });
            }
            let slice_end = std::cmp::min(Instant::now() + EXEC_SLICE, deadline);
            match execn.next_event(Some(slice_end)) {
                Ok(ExecEvent::Stdout(chunk)) => {
                    (hooks.on_output)(false, &chunk);
                    captured += chunk.len();
                    if captured <= MAX_COLLECT_BYTES {
                        out.extend_from_slice(&chunk);
                    } else {
                        truncated = true;
                    }
                }
                Ok(ExecEvent::Stderr(chunk)) => {
                    (hooks.on_output)(true, &chunk);
                    captured += chunk.len();
                    if captured <= MAX_COLLECT_BYTES {
                        err_out.extend_from_slice(&chunk);
                    } else {
                        truncated = true;
                    }
                }
                Ok(ExecEvent::Exit { status, .. }) => {
                    finish!(Some(status), false, false, false);
                }
                Ok(ExecEvent::Rejected { .. }) => {
                    finish!(None, false, false, true);
                }
                Ok(ExecEvent::Resources(result)) => {
                    if let Some(id) = pending_resources.pop_front() {
                        let result = result.map(VmResourceState::from).map_err(|r| {
                            format!(
                                "guest từ chối đổi tài nguyên: {} ({})",
                                r.category, r.status
                            )
                        });
                        (hooks.on_control_result)(id, ExecCommandResult::Resources { result });
                    }
                }
                Ok(ExecEvent::Service(result)) => {
                    if let Some(id) = pending_services.pop_front() {
                        let result = result.map_err(|r| {
                            format!(
                                "guest từ chối yêu cầu dịch vụ: {} ({})",
                                r.category, r.status
                            )
                        });
                        (hooks.on_control_result)(id, ExecCommandResult::Service { result });
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    if e.kind() == AgentErrorKind::TimedOut {
                        if Instant::now() >= deadline {
                            finish!(None, true, false, false);
                        }
                    } else {
                        let accepted = pending_stdin.as_ref().map_or(0, |pending| pending.offset);
                        reply_pending_stdin!(accepted, false);
                        return Err(VmError::from(e));
                    }
                }
            }
            if let Some(pending) = pending_stdin.as_mut()
                && let Some(result) = flush_stdin(&mut execn, pending)
            {
                let id = pending.id;
                pending_stdin = None;
                (hooks.on_control_result)(id, ExecCommandResult::Stdin { result });
            }
            if pending_stdin.is_none() {
                pending_stdin = stdin_queue.pop_front();
            }
            (hooks.on_tick)();
        }
    }

    /// Đổi số vCPU online (hoặc chỉ đọc khi `None`) lúc guest agent đang
    /// rảnh. Người gọi phải giữ khóa VM: một kết nối điều khiển thứ hai khi
    /// đang có execution sẽ giết execution đó — khi đang exec, dùng
    /// [`ExecCommand::Resources`] qua `exec_with`.
    pub fn set_resources(
        &self,
        session_id: &str,
        online_cpus: Option<u32>,
        timeout: Duration,
    ) -> VmResult<VmResourceState> {
        self.apply_resource_request(session_id, online_cpus, None, timeout)
    }

    /// Gửi một yêu cầu tài nguyên (vCPU và/hoặc một khối RAM) tới guest agent
    /// lúc rảnh. Người gọi phải giữ khóa VM (xem [`Self::set_resources`]).
    pub fn apply_resource_request(
        &self,
        session_id: &str,
        online_cpus: Option<u32>,
        memory: Option<MemoryChange>,
        timeout: Duration,
    ) -> VmResult<VmResourceState> {
        let (mut agent, deadline) = self.idle_agent(session_id, timeout)?;
        let request = ResourceRequest::new(online_cpus);
        let request = match memory {
            Some(change) => request.with_memory(change),
            None => request,
        };
        Ok(agent.set_resources(&request, deadline)?.into())
    }

    /// Đặt phần RAM mở rộng đã cắm (bội 128 MiB, tối đa capacity − RAM boot)
    /// qua cổng quản lý của OpenVMM. Guest phải tự nhận/nhả các khối (virtio-mem
    /// hoặc `memory/probe` + online); host chỉ commit/decommit trang.
    pub fn set_plugged_memory(
        &self,
        session_id: &str,
        plugged_bytes: u64,
        timeout: Duration,
    ) -> VmResult<nvx::host::vmm::MemoryState> {
        let paths = self.paths(session_id)?;
        let (file, _saved) = load_saved_vm(&paths)?;
        let socket = file.outputs.management.clone().ok_or_else(|| {
            VmError::invalid("máy ảo này không boot với dung lượng RAM dự trữ (capacity)")
        })?;
        let deadline = Instant::now() + timeout;
        Ok(nvx::host::vmm::set_expansion_plugged(
            &socket,
            plugged_bytes,
            deadline,
        )?)
    }

    /// Đặt tổng RAM guest (MiB) khi đang chạy, trong khoảng [RAM boot, capacity],
    /// bội 128 MiB. Tăng: host cắm trang rồi guest agent nạp + online các khối
    /// mới. Giảm: guest agent offline các khối trước (theo thứ tự ngược), chỉ khi
    /// guest nhả xong mới rút trang ở host — guest không bao giờ mất RAM đang
    /// dùng. Kernel chưa có `MEMORY_HOTREMOVE` thì giảm báo lỗi và không đổi gì.
    /// Người gọi phải giữ khoá VM (không có exec đang chạy).
    pub fn set_memory(
        &self,
        session_id: &str,
        total_mib: u64,
        timeout: Duration,
    ) -> VmResult<nvx::host::vmm::MemoryState> {
        let state = self.query_memory(session_id, timeout)?;
        let steps = memory_plan(&state, total_mib)?;
        if steps.is_empty() {
            return Ok(state);
        }
        let mut final_state = state;
        for step in steps {
            match step {
                MemoryPlanStep::SetPlugged(bytes) => {
                    final_state = self.set_plugged_memory(session_id, bytes, timeout)?;
                }
                MemoryPlanStep::Guest(change) => {
                    self.apply_resource_request(session_id, None, Some(change), timeout)
                        .map_err(|e| match change.action {
                            MemoryAction::Remove => VmError::invalid(format!(
                                "guest chưa nhả được RAM tại {:#x} (+{} MiB): {e}. Kernel cần MEMORY_HOTREMOVE để giảm RAM khi đang chạy",
                                change.base,
                                change.size >> 20
                            )),
                            MemoryAction::Add => e,
                        })?;
                }
            }
        }
        Ok(final_state)
    }

    /// Đọc capacity/active/plugged qua cổng quản lý của OpenVMM.
    pub fn query_memory(
        &self,
        session_id: &str,
        timeout: Duration,
    ) -> VmResult<nvx::host::vmm::MemoryState> {
        let paths = self.paths(session_id)?;
        let (file, _saved) = load_saved_vm(&paths)?;
        let socket = file.outputs.management.clone().ok_or_else(|| {
            VmError::invalid("máy ảo này không boot với dung lượng RAM dự trữ (capacity)")
        })?;
        Ok(nvx::host::vmm::query_memory(
            &socket,
            Instant::now() + timeout,
        )?)
    }

    /// Dừng êm qua guest agent (grace 30 s, tối đa `timeout`).
    pub fn stop(&self, session_id: &str, timeout: Duration) -> VmResult<VmStatus> {
        let paths = self.paths(session_id)?;
        let (file, saved) = load_saved_vm(&paths)?;
        let spec = file.spec.clone().unwrap_or_default();
        let runtime = build_runtime(&self.root, &spec, false)?;
        let deadline = Instant::now() + timeout.max(Duration::from_secs(60));
        let attached = match vm::attach(&saved, &runtime, deadline) {
            Ok(a) => a,
            Err(e) if e.kind() == nvx::ErrorKind::Exited => {
                return self.status(session_id);
            }
            Err(e) => return Err(VmError::from(e)),
        };
        let mut agent = Some(Agent::new(attached.connection));
        if let Err(e) = agent.as_mut().expect("agent").ping(deadline) {
            eprintln!("[windagent-vm] ping trước khi dừng thất bại (vẫn tiếp tục): {e}");
        }
        let grace = Instant::now() + Duration::from_secs(30);
        let outputs = nvx::host::vm::VmOutputs::from(&file.outputs);
        vm::stop(
            &attached.process,
            &outputs,
            |d| match agent.as_mut().map(|a| a.stop(d)) {
                Some(Ok(())) => true,
                Some(Err(e)) => {
                    eprintln!("[windagent-vm] agent stop thất bại: {e}");
                    false
                }
                None => false,
            },
            grace,
            deadline,
        )?;
        self.cpu_samples
            .lock()
            .expect("cpu_samples poisoned")
            .remove(session_id);
        self.status(session_id)
    }

    /// Kill cứng tiến trình OpenVMM của máy ảo này: ưu tiên handle từ
    /// `saved-vm.json` (không kiểm tra danh tính runtime), dự phòng tìm đúng
    /// tiến trình `openvmm.exe` có dòng lệnh trỏ vào thư mục máy.
    pub fn kill(&self, session_id: &str) -> VmResult<VmStatus> {
        let paths = self.paths(session_id)?;
        let mut killed_any = false;
        let saved_err = match load_saved_vm(&paths) {
            Ok((file, _saved)) => match Process::open(&file.process) {
                Ok(Opened::Running(proc)) => match proc.kill() {
                    Ok(()) => {
                        killed_any = true;
                        None
                    }
                    Err(error) => Some(VmError::from(error)),
                },
                Ok(Opened::Exited(_)) => None,
                Err(error) => Some(VmError::from(error)),
            },
            Err(error) => Some(error),
        };
        if !killed_any {
            let processes = list_processes();
            let pids = openvmm_pids_for_dir(&processes, &paths.dir());
            if !pids.is_empty() {
                let mut failed = Vec::new();
                for pid in pids {
                    if !terminate_process(pid) {
                        failed.push(pid);
                    }
                }
                if !failed.is_empty() {
                    let list = failed
                        .iter()
                        .map(u32::to_string)
                        .collect::<Vec<_>>()
                        .join(", ");
                    return Err(VmError::conflict(format!(
                        "Không buộc dừng được tiến trình OpenVMM (pid {list}) của máy ảo {session_id}."
                    )));
                }
            } else if let Some(error) = saved_err {
                return Err(error);
            }
        }
        self.cpu_samples
            .lock()
            .expect("cpu_samples poisoned")
            .remove(session_id);
        self.status(session_id)
    }

    /// Đổi tài nguyên: dừng êm rồi boot lại trên cùng dữ liệu (P6 R2).
    pub fn resize(&self, session_id: &str, new_spec: &VmSpec) -> VmResult<VmStatus> {
        new_spec.validate().map_err(VmError::invalid)?;
        let record = match self.record(session_id)? {
            Some(r) => r,
            None => return Err(VmError::NotFound(self.paths(session_id)?.vm_json())),
        };
        if let Err(error) = self.stop(session_id, Duration::from_secs(120)) {
            return Err(VmError::Nvx {
                kind: None,
                message: format!(
                    "không dừng được máy ảo phiên {session_id} trước khi đổi cấu hình: {error}"
                ),
            });
        }
        let stopped = self.status(session_id)?;
        if stopped.state == VmState::Running {
            return Err(VmError::Nvx {
                kind: None,
                message: format!(
                    "máy ảo phiên {session_id} vẫn đang chạy sau khi yêu cầu dừng; chưa đổi cấu hình (dùng vm/stop hoặc vm/kill rồi thử lại)"
                ),
            });
        }
        self.ensure_vm(session_id, new_spec, &record.share_specs)
    }

    /// Đổi preset mạng (cần boot lại để áp chính sách mới).
    pub fn set_network(
        &self,
        session_id: &str,
        preset: VmNetworkPreset,
        gateway_port: Option<u16>,
        proxy_port: Option<u16>,
    ) -> VmResult<VmStatus> {
        let record = match self.record(session_id)? {
            Some(r) => r,
            None => return Err(VmError::NotFound(self.paths(session_id)?.vm_json())),
        };
        let mut spec = record.spec.clone();
        spec.network = preset;
        if gateway_port.is_some() {
            spec.gateway_port = gateway_port;
        }
        if proxy_port.is_some() {
            spec.proxy_port = proxy_port;
        }
        self.resize(session_id, &spec)
    }

    /// Xóa máy ảo của phiên. `delete_data` do người dùng xác nhận ở tầng UI:
    /// false = chỉ dừng và giữ nguyên thư mục, true = xóa cả thư mục phiên
    /// trong `sessions/` (đã kiểm tra containment trước khi xóa).
    pub fn delete(&self, session_id: &str, delete_data: bool) -> VmResult<VmStatus> {
        let paths = self.paths(session_id)?;
        let _ = self.kill(session_id);
        if delete_data {
            let dir = paths.dir();
            if self.base.join(session_id) != dir || !paths.contains(&dir) {
                return Err(VmError::invalid(
                    "từ chối xóa: thư mục phiên nằm ngoài thư mục sessions đã cấu hình",
                ));
            }
            if dir.exists() {
                std::fs::remove_dir_all(&dir)?;
            }
            return Ok(VmStatus {
                session_id: session_id.to_string(),
                state: VmState::NotCreated,
                pid: None,
                cpu_percent: None,
                ram_bytes: None,
                scratch_used_bytes: None,
                work_used_bytes: None,
                preset: VmNetworkPreset::Default,
                root: false,
                message: None,
            });
        }
        self.status(session_id)
    }

    /// Đồng bộ guest → `/work`: rsync nếu có, không thì tar. `--delete` ở
    /// chiều này là an toàn (chỉ xóa trong `work\` phía host, workspace thật
    /// không bị đụng) và giúp lan truyền xóa từ guest. Thư mục build bị loại
    /// khỏi cả hai chiều (R2-2) để không chép `target`/`node_modules` nhiều
    /// GB qua virtio-fs sau mỗi exec. Nhánh tar so danh sách tệp để lan truyền xóa.
    pub fn sync_guest_to_work(&self, session_id: &str) -> VmResult<ExecOutcome> {
        self.exec(
            session_id,
            &sync_guest_to_work_script(),
            "/",
            Duration::from_secs(600),
            &|| false,
        )
    }

    /// Đồng bộ `/work` → guest (R2-3): KHÔNG `--delete` — tệp do guest/job
    /// nền tạo trong `/tmp/work` phải được giữ. Các tệp phía host đã xóa
    /// được tầng trên xóa tường minh trong guest bằng `delete_in_guest`
    /// theo danh sách merge báo cáo.
    pub fn sync_work_to_guest(&self, session_id: &str) -> VmResult<ExecOutcome> {
        self.exec(
            session_id,
            &sync_work_to_guest_script(),
            "/",
            Duration::from_secs(600),
            &|| false,
        )
    }

    /// Xóa tường minh các đường dẫn tương đối trong guest (ds merge báo đã
    /// xóa khỏi `work\`). Đường dẫn được trích shell-quote từng phần tử.
    pub fn delete_in_guest(&self, session_id: &str, paths: &[String]) -> VmResult<ExecOutcome> {
        let safe: Vec<&String> = paths
            .iter()
            .filter(|p| {
                !p.is_empty()
                    && !p.starts_with('/')
                    && p.split('/').all(|c| !c.is_empty() && c != ".." && c != ".")
            })
            .collect();
        if safe.is_empty() {
            return Ok(ExecOutcome {
                exit_code: Some(0),
                stdout: Vec::new(),
                stderr: Vec::new(),
                truncated: false,
                timed_out: false,
                cancelled: false,
                user_cancelled: false,
                rejected: false,
                duration: Duration::ZERO,
            });
        }
        let joined = safe
            .iter()
            .map(|p| shell_quote(p))
            .collect::<Vec<_>>()
            .join(" ");
        self.exec(
            session_id,
            &format!("rm -f -- {joined}"),
            GUEST_SANDBOX_WORKDIR,
            Duration::from_secs(120),
            &|| false,
        )
    }

    /// Danh sách tệp thay đổi trong `work\` nhìn từ host. Tính bằng manifest
    /// phía host (C1: tuyệt đối không chạy git trên thư mục guest kiểm soát).
    pub fn changed_files_in_work(&self, session_id: &str) -> Vec<String> {
        self.work_changes(session_id)
            .map(|changes| changes.into_iter().map(|c| c.path).collect())
            .unwrap_or_default()
    }

    /// Đuôi log OpenVMM của phiên (để UI xem).
    pub fn log_tail(&self, session_id: &str, max_lines: usize) -> VmResult<Vec<String>> {
        let paths = self.paths(session_id)?;
        let (file, _saved) = load_saved_vm(&paths)?;
        let text = std::fs::read_to_string(&file.outputs.log).unwrap_or_default();
        let lines: Vec<String> = text
            .lines()
            .rev()
            .take(max_lines)
            .map(str::to_string)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        Ok(lines)
    }

    /// Đuôi nhật ký OpenVMM của VM (`vm/console`). Không boot gì. Console
    /// khởi động (serial) cố ý để `Disconnected`: theo nvx (3.3 Consoles), một
    /// listener giữ output của guest tới khi có client đọc, nên không có ai đọc
    /// (host khởi động lại, luồng đọc lỗi) có thể làm guest chờ.
    pub fn console_tail(&self, session_id: &str, max_bytes: usize) -> VmResult<(String, bool)> {
        let paths = self.paths(session_id)?;
        if !paths.saved_vm_json().is_file() {
            return Ok((String::new(), false));
        }
        let (file, _saved) = load_saved_vm(&paths)?;
        let (bytes, truncated) = read_tail_bytes(&file.outputs.log, max_bytes)?;
        Ok((String::from_utf8_lossy(&bytes).into_owned(), truncated))
    }

    /// Probe tiến trình trong guest (chỉ đọc, timeout 5 s), không đồng bộ
    /// tệp. Mở một phiên điều khiển mới như mọi exec: guest chỉ chạy một
    /// execution một lúc, nên người gọi PHẢI giữ khóa VM của phiên (không có
    /// exec nào đang chạy) — xem `VmService::probe_processes`. Khi VM không
    /// chạy trả danh sách rỗng, không boot gì.
    pub fn probe_processes(&self, session_id: &str) -> VmResult<Vec<ProcessInfo>> {
        if self.status(session_id)?.state != VmState::Running {
            return Ok(Vec::new());
        }
        let outcome = self.exec(
            session_id,
            &processes_probe_script(),
            "/",
            Duration::from_secs(5),
            &|| false,
        )?;
        let text = String::from_utf8_lossy(&outcome.stdout);
        Ok(parse_process_probe(&text))
    }

    /// Quyết định quota `work\` cho phiên (đường kill ở tầng trên khi vượt).
    /// Đo trực tiếp (độ chính xác cho đường kill) và làm mới cache cho status.
    pub fn quota(&self, session_id: &str, limit_bytes: u64) -> VmResult<QuotaDecision> {
        let paths = self.paths(session_id)?;
        let used = dir_size_bytes(&paths.work_dir());
        self.work_size_cache
            .lock()
            .expect("work_size_cache poisoned")
            .insert(session_id.to_string(), (Instant::now(), used));
        Ok(quota_decision(used, limit_bytes))
    }

    /// Dung lượng `work\` từ cache TTL ngắn cho đường status/poll (P2);
    /// hết hạn hoặc chưa có thì đo và cất cache.
    fn work_used_cached(&self, session_id: &str, work_dir: &Path) -> u64 {
        {
            let cache = self
                .work_size_cache
                .lock()
                .expect("work_size_cache poisoned");
            if let Some(&(at, bytes)) = cache.get(session_id)
                && at.elapsed() < WORK_SIZE_CACHE_TTL
            {
                return bytes;
            }
        }
        let used = dir_size_bytes(work_dir);
        self.work_size_cache
            .lock()
            .expect("work_size_cache poisoned")
            .insert(session_id.to_string(), (Instant::now(), used));
        used
    }

    /// Các VM đang chạy của data root này (bỏ qua `exclude`), kèm RAM đang
    /// cấp và số vCPU online lấy từ bản ghi + trạng thái đã có.
    #[must_use]
    pub fn running_usages(&self, exclude: Option<&str>) -> Vec<VmUsage> {
        let mut usages = Vec::new();
        let Ok(entries) = std::fs::read_dir(&self.base) else {
            return usages;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(session_id) = name.to_str() else {
                continue;
            };
            if !crate::paths::valid_session_id(session_id) || exclude == Some(session_id) {
                continue;
            }
            let Ok(status) = self.status(session_id) else {
                continue;
            };
            if status.state != VmState::Running {
                continue;
            }
            let spec = self
                .record(session_id)
                .ok()
                .flatten()
                .map(|record| record.spec)
                .unwrap_or_default();
            usages.push(VmUsage {
                session_id: session_id.to_string(),
                memory_mib: self.allocated_memory_mib(session_id, &spec),
                vcpus: spec.online_processors.unwrap_or(spec.processors),
            });
        }
        usages.sort_by(|left, right| left.session_id.cmp(&right.session_id));
        usages
    }

    /// Có máy ảo nào của thư mục này đang chạy không. Rẻ hơn
    /// [`Self::running_usages`]: chỉ xét máy có tiến trình đã lưu.
    #[must_use]
    pub fn any_running(&self) -> bool {
        let Ok(entries) = std::fs::read_dir(&self.base) else {
            return false;
        };
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            name.to_str().is_some_and(|session_id| {
                crate::paths::valid_session_id(session_id) && self.is_running(session_id)
            })
        })
    }

    fn is_running(&self, session_id: &str) -> bool {
        let Ok(paths) = self.paths(session_id) else {
            return false;
        };
        if !paths.saved_vm_json().is_file() {
            return false;
        }
        // Reject exited VMs before calling DPAPI or loading runtime digests.
        if let Ok(Some(process)) = peek_saved_process(&paths)
            && !matches!(Process::open(&process), Ok(Opened::Running(_)))
        {
            return false;
        }
        let Ok((file, saved)) = load_saved_vm(&paths) else {
            return false;
        };
        if !matches!(Process::open(&file.process), Ok(Opened::Running(_))) {
            return false;
        }
        let spec = self.record(session_id).ok().flatten().map(|r| r.spec);
        build_runtime(&self.root, &spec.unwrap_or_default(), false)
            .is_ok_and(|runtime| vm::verify(&saved, &runtime.identity).is_ok())
    }

    /// RAM đang cấp của phiên: tổng phần đã cắm nếu query được qua cổng
    /// quản lý OpenVMM, ngược lại là `memory_mib` trong bản ghi.
    fn allocated_memory_mib(&self, session_id: &str, spec: &VmSpec) -> u64 {
        if spec
            .memory_capacity_mib
            .is_some_and(|capacity| capacity > spec.memory_mib)
            && let Ok(memory) = self.query_memory(session_id, Duration::from_secs(1))
        {
            return memory.active_bytes.saturating_add(memory.plugged_bytes) >> 20;
        }
        spec.memory_mib
    }

    /// Quét (và tùy chọn dọn) máy ảo mồ côi của data root này. Mặc định
    /// `apply = false` chỉ liệt kê; `apply = true` mới kill/xóa mục có đủ
    /// bằng chứng sở hữu. Các phiên có mã bắt đầu bằng một tiền tố trong
    /// `protected_prefixes` (vd. `guitpl-` khi build template GUI đang chạy)
    /// luôn được giữ nguyên.
    pub fn find_orphans(
        &self,
        live_session_ids: &std::collections::HashSet<String>,
        protected_prefixes: &[String],
        apply: bool,
    ) -> VmResult<Vec<Orphan>> {
        let host = ManagerOrphanHost {
            manager: self,
            processes: list_processes(),
        };
        Ok(scan_orphans(
            &host,
            &self.root.data_root,
            &std::env::temp_dir(),
            live_session_ids,
            protected_prefixes,
            apply,
        ))
    }

    fn saved_vm_pid(&self, session_id: &str) -> Option<u32> {
        let paths = self.paths(session_id).ok()?;
        if !paths.saved_vm_json().is_file() {
            return None;
        }
        let (file, _saved) = load_saved_vm(&paths).ok()?;
        Some(file.process.pid)
    }
}

/// Nguồn bằng chứng thật cho dọn mồ côi: bảng tiến trình Win32, bản ghi VM
/// (`saved-vm.json`) và `TerminateProcess`.
struct ManagerOrphanHost<'a> {
    manager: &'a VmManager,
    processes: Vec<HostProcess>,
}

impl OrphanHost for ManagerOrphanHost<'_> {
    fn processes(&self) -> &[HostProcess] {
        &self.processes
    }

    fn record_pid(&self, session_id: &str) -> Option<u32> {
        self.manager.saved_vm_pid(session_id)
    }

    fn terminate(&self, pid: u32) -> bool {
        terminate_process(pid)
    }
}

/// Đọc `max_bytes` cuối của tệp (không nạp cả tệp lớn); trả nội dung và cờ
/// đã cắt.
fn read_tail_bytes(path: &Path, max_bytes: usize) -> VmResult<(Vec<u8>, bool)> {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((Vec::new(), false));
        }
        Err(error) => return Err(VmError::from(error)),
    };
    let len = file.metadata()?.len();
    let max = max_bytes as u64;
    let truncated = len > max;
    if truncated {
        file.seek(SeekFrom::Start(len - max))?;
    }
    let mut buffer = Vec::new();
    file.read_to_end(&mut buffer)?;
    if !truncated && buffer.len() > max_bytes {
        let cut = buffer.len() - max_bytes;
        buffer.drain(..cut);
        return Ok((buffer, true));
    }
    Ok((buffer, truncated))
}

/// Script POSIX sh đọc `/proc` (ưu tiên vì busybox `ps` có thể không có
/// `-o`); có fallback `ps -eo` / `ps` khi không đọc được `/proc`.
fn processes_probe_script() -> String {
    format!(
        r#"{marker}=1
if [ ! -r /proc/1/stat ]; then
  if ! ps -eo pid,ppid,user,pcpu,rss,etimes,args 2>/dev/null; then
    ps 2>/dev/null || true
  fi
  exit 0
fi
page=$(getconf PAGESIZE 2>/dev/null) || page=4096
case "$page" in ''|*[!0-9]*) page=4096;; esac
clk=$(getconf CLK_TCK 2>/dev/null) || clk=100
case "$clk" in ''|*[!0-9]*) clk=100;; esac
read -r up _ < /proc/uptime
up=${{up%%.*}}
case "$up" in ''|*[!0-9]*) up=0;; esac
self=$$
for d in /proc/[0-9]*; do
  pid=${{d#/proc/}}
  [ "$pid" = "$self" ] && continue
  [ -r "$d/stat" ] || continue
  IFS= read -r line < "$d/stat" || continue
  rest=${{line##*) }}
  set -- $rest
  [ $# -ge 22 ] || continue
  ppid=$2
  [ "$ppid" = "$self" ] && continue
  utime=$12
  stime=$13
  start=$20
  rss_pages=$22
  elapsed=$(( up - start / clk ))
  [ "$elapsed" -lt 0 ] && elapsed=0
  den=$elapsed
  [ "$den" -le 0 ] && den=1
  cpu=$(( (utime + stime) * 10000 / (den * clk) ))
  rss=$(( rss_pages * page ))
  [ "$rss" -lt 0 ] && rss=0
  uid=
  if [ -r "$d/status" ]; then
    while IFS= read -r st; do
      case "$st" in Uid:*) set -- $st; uid=$2; break;; esac
    done < "$d/status"
  fi
  user=-
  if [ -n "$uid" ] && [ -r /etc/passwd ]; then
    user=$uid
    while IFS=: read -r name _ id _; do
      if [ "$id" = "$uid" ]; then user=$name; break; fi
    done < /etc/passwd
  fi
  cmd=
  if [ -r "$d/cmdline" ]; then
    cmd=$(tr '\000\t\n\r' '    ' < "$d/cmdline" 2>/dev/null)
  fi
  if [ -z "$cmd" ]; then
    comm=${{line#*(}}
    comm=${{comm%)*}}
    cmd=$comm
  fi
  printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$pid" "$ppid" "$user" "$cpu" "$rss" "$elapsed" "$cmd"
done
"#,
        marker = PROCESS_PROBE_MARKER
    )
}

/// Phân tích output của probe tiến trình: dạng tab của script `/proc` hoặc
/// bảng `ps` có header (busybox `PID USER TIME COMMAND`, procps
/// `ps -eo ...` / `ps aux`).
#[must_use]
pub fn parse_process_probe(output: &str) -> Vec<ProcessInfo> {
    let mut rows: Vec<ProcessInfo> = Vec::new();
    let mut lines = output.lines().filter(|line| !line.trim().is_empty());
    let Some(first) = lines.next() else {
        return rows;
    };
    let canonical = first.contains('\t')
        && first
            .split('\t')
            .next()
            .and_then(|field| field.trim().parse::<u32>().ok())
            .is_some();
    if canonical {
        if let Some(info) = parse_proc_line(first)
            && !is_probe_command(&info.command)
        {
            rows.push(info);
        }
        for line in lines {
            if let Some(info) = parse_proc_line(line)
                && !is_probe_command(&info.command)
            {
                rows.push(info);
            }
        }
    } else if first
        .split_whitespace()
        .any(|name| name.eq_ignore_ascii_case("PID"))
    {
        for line in lines {
            if let Some(info) = parse_ps_line(first, line)
                && !is_probe_command(&info.command)
            {
                rows.push(info);
            }
        }
    }
    rows.sort_by_key(|row| row.pid);
    rows
}

fn is_probe_command(command: &str) -> bool {
    let trimmed = command.trim();
    trimmed.contains(PROCESS_PROBE_MARKER)
        || trimmed == "ps"
        || trimmed.starts_with("ps ")
        || trimmed.starts_with("/bin/ps ")
        || trimmed.starts_with("/usr/bin/ps ")
}

fn parse_proc_line(line: &str) -> Option<ProcessInfo> {
    let parts: Vec<&str> = line.splitn(7, '\t').collect();
    if parts.len() != 7 {
        return None;
    }
    let pid = parts[0].trim().parse::<u32>().ok()?;
    let ppid = parse_opt_u32(parts[1]);
    let user = opt_field(parts[2]);
    let cpu_percent_x100 = parse_opt_u64(parts[3]);
    let rss_bytes = parse_opt_u64(parts[4]);
    let elapsed_s = parse_opt_u64(parts[5]);
    let command = parts[6].trim_end().to_string();
    if command.is_empty() {
        return None;
    }
    Some(ProcessInfo {
        pid,
        ppid,
        user,
        cpu_percent_x100,
        rss_bytes,
        elapsed_s,
        command,
    })
}

fn parse_ps_line(header: &str, line: &str) -> Option<ProcessInfo> {
    let headers: Vec<String> = header
        .split_whitespace()
        .map(|name| name.to_ascii_uppercase())
        .collect();
    let mut rest = line.trim_start();
    let mut pid: Option<u32> = None;
    let mut ppid: Option<u32> = None;
    let mut user: Option<String> = None;
    let mut cpu_percent_x100: Option<u64> = None;
    let mut rss_bytes: Option<u64> = None;
    let mut elapsed_s: Option<u64> = None;
    let mut command = String::new();
    for name in &headers {
        if matches!(name.as_str(), "COMMAND" | "CMD" | "ARGS" | "COMM") {
            command = rest.trim_end().to_string();
            break;
        }
        let token = next_ps_token(&mut rest)?;
        match name.as_str() {
            "PID" => pid = token.parse::<u32>().ok(),
            "PPID" => ppid = parse_opt_u32(token),
            "USER" | "UID" => user = opt_field(token),
            "%CPU" | "CPU" | "PCPU" | "CPUPERCENT" => cpu_percent_x100 = parse_cpu_x100(token),
            "RSS" | "RSZ" => {
                rss_bytes = token
                    .parse::<u64>()
                    .ok()
                    .and_then(|kb| kb.checked_mul(1024))
            }
            "ETIME" | "ELAPSED" | "ETIMES" => elapsed_s = parse_elapsed(token),
            _ => {}
        }
    }
    let pid = pid?;
    if command.trim().is_empty() {
        return None;
    }
    Some(ProcessInfo {
        pid,
        ppid,
        user,
        cpu_percent_x100,
        rss_bytes,
        elapsed_s,
        command,
    })
}

fn next_ps_token<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let trimmed = rest.trim_start();
    if trimmed.is_empty() {
        return None;
    }
    let end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
    let token = &trimmed[..end];
    *rest = trimmed[end..].trim_start();
    Some(token)
}

fn opt_field(raw: &str) -> Option<String> {
    let value = raw.trim();
    if value.is_empty() || value == "-" {
        None
    } else {
        Some(value.to_string())
    }
}

fn parse_opt_u64(raw: &str) -> Option<u64> {
    let value = raw.trim();
    if value.is_empty() || value == "-" {
        None
    } else {
        value.parse::<u64>().ok()
    }
}

fn parse_opt_u32(raw: &str) -> Option<u32> {
    parse_opt_u64(raw).and_then(|value| u32::try_from(value).ok())
}

/// `%CPU` thập phân (ví dụ `12.3`) sang phần trăm nhân 100 (`1230`).
fn parse_cpu_x100(raw: &str) -> Option<u64> {
    let value = raw.trim();
    if value.is_empty() || value == "-" || value.starts_with('-') {
        return None;
    }
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, ""),
    };
    let whole: u64 = whole.parse().ok()?;
    let mut digits = fraction
        .bytes()
        .take(2)
        .filter(|byte| byte.is_ascii_digit())
        .map(|byte| u64::from(byte - b'0'));
    let first = digits.next().unwrap_or(0);
    let second = digits.next().unwrap_or(0);
    Some(
        whole
            .saturating_mul(100)
            .saturating_add(first * 10 + second),
    )
}

/// Thời gian đã chạy của `ps`: `etimes` (giây), `mm:ss`, `hh:mm:ss` hoặc
/// `d-hh:mm:ss`.
fn parse_elapsed(raw: &str) -> Option<u64> {
    let value = raw.trim();
    if value.is_empty() || value == "-" {
        return None;
    }
    let (days, rest) = match value.split_once('-') {
        Some((days, rest)) => (days.parse::<u64>().ok()?, rest),
        None => (0, value),
    };
    let parts: Vec<u64> = rest
        .split(':')
        .map(|part| part.parse::<u64>().ok())
        .collect::<Option<Vec<_>>>()?;
    let seconds = match parts.as_slice() {
        [seconds] => *seconds,
        [minutes, seconds] => minutes * 60 + seconds,
        [hours, minutes, seconds] => hours * 3600 + minutes * 60 + seconds,
        _ => return None,
    };
    Some(days * 86_400 + seconds)
}

/// Loại trừ khi đồng bộ hai chiều (R2-2): thư mục build nặng không qua
/// virtio-fs; nhờ không có `--exclude` kèm `--delete-excluded`, các thư mục
/// này trong guest cũng được giữ nguyên khi đồng bộ ngược.
/// `.windagent` ở gốc là của host (binary guestd nằm ở đó); đường không có
/// rsync trong `incremental_sync_script` phải loại trừ đúng cùng danh sách.
const RSYNC_EXCLUDES: &str = "--exclude=/target/ --exclude=target/ --exclude=/node_modules/ --exclude=node_modules/ --exclude=.windagent-cache/ --exclude=/.windagent/";

// Mốc nằm ngoài cả hai cây. Lấy thời điểm trước khi quét để không bỏ sót
// thay đổi trong lúc chép, nhưng chỉ công bố mốc khi toàn bộ lệnh thành công.
fn incremental_sync_script(src: &str, dst: &str, to_work: bool) -> String {
    const FIND: &str = r"find . -mindepth 1 -type d \( -name target -o -name node_modules -o -name .windagent-cache -o -path ./.windagent \) -prune -o";
    let direction = if to_work { "down" } else { "up" };
    let scan = if to_work {
        // So tên phân cách NUL. Chỉ xóa tên lấy từ chính cây đích, không
        // dùng đường dẫn do guest ghi vào một manifest từ lần chạy trước.
        format!(
            r#"{FIND} -fprint0 "$tmp/current" "${{newer[@]}}" -print0 > "$tmp/changed"
sort -z "$tmp/current" > "$tmp/guest"
(
    cd {dst}
    {FIND} ! -type d -print0 | sort -z > "$tmp/work"
    comm -z -23 "$tmp/work" "$tmp/guest" | xargs -0 -r rm -f --
)"#
        )
    } else {
        format!(r#"{FIND} "${{newer[@]}}" -print0 > "$tmp/changed""#)
    };
    let script = format!(
        r#"export LC_ALL=C
stamp=/tmp/.windagent-sync-{direction}
tmp=$(mktemp -d /tmp/.windagent-sync.XXXXXXXX)
trap 'rm -rf -- "$tmp"' EXIT
# Lùi mốc 10 giây: mtime phía `work` do đồng hồ host ghi, mốc do guest ghi.
touch -d "@$(( $(date +%s) - 10 ))" "$tmp/start"
cd {src}
newer=()
if [ -f "$stamp" ]; then newer=(! -type d -newer "$stamp"); fi
{scan}
if [ -s "$tmp/changed" ]; then
    tar --format=posix -cf - --no-recursion --null -T "$tmp/changed" | tar -xf - -C {dst} --no-same-owner
fi
mv -f "$tmp/start" "$stamp""#
    );
    format!("bash -eo pipefail -c {}", shell_quote(&script))
}

/// Liệt kê cây guest cho scan envelope: bỏ thư mục build/cache và `.git`
/// đúng như import phía host loại trừ (`.windagent*` gồm cả cache tràn).
/// `%P\t%s\t%T@` = đường dẫn tương đối, kích thước, mtime — `comm` trên
/// hai listing đã sắp xếp cho ra changed/deleted; host băm lại từng đường
/// dẫn được liệt kê nên mtime chạm nhẹ chỉ tốn một lần kiểm tra.
const SCAN_FIND: &str = r"find /tmp/work -mindepth 1 \( -name target -o -name node_modules -o -name .windagent -o -name .windagent-cache -o -name .git \) -prune -o -type f -printf '%P\t%s\t%T@\n'";

/// Bọc lệnh người dùng trong scan envelope (xem `exec_with_scan`). Chỉ khi
/// chép thay đổi về `/work` thành công mới ghi hai tệp danh sách — host
/// phân biệt "lệnh không đổi gì" với "scan chạy dở" bằng việc thiếu tệp.
fn scan_envelope(command: &str, scan_id: &str) -> String {
    let stem = crate::manifest::sanitize_scan_id(scan_id);
    let stem = if stem.is_empty() {
        "scan"
    } else {
        stem.as_str()
    };
    format!(
        r#"export LC_ALL=C
scan=/tmp/.windagent-scan
mkdir -p "$scan" {GUEST_WORK_TARGET}/.windagent-cache/exec
listing="$scan/listing"
(
{command}
)
rc=$?
{SCAN_FIND} | sort > "$scan/now"
if [ -f "$listing" ]; then
  comm -23 "$listing" "$scan/now" | cut -f1 > "$scan/deleted" || true
  comm -13 "$listing" "$scan/now" | cut -f1 > "$scan/changed" || true
else
  cut -f1 "$scan/now" > "$scan/changed"
  : > "$scan/deleted"
fi
cp "$scan/now" "$listing"
while IFS= read -r p; do [ -n "$p" ] && rm -f -- "{GUEST_WORK_TARGET}/$p"; done < "$scan/deleted"
scan_ok=1
if [ -s "$scan/changed" ]; then
  (cd {GUEST_SANDBOX_WORKDIR} && tar -cf - --no-recursion -T "$scan/changed") | tar -xf - -C {GUEST_WORK_TARGET} --no-same-owner || scan_ok=0
fi
if [ "$scan_ok" = 1 ]; then
  cp "$scan/changed" "{GUEST_WORK_TARGET}/.windagent-cache/exec/{stem}.changed" && cp "$scan/deleted" "{GUEST_WORK_TARGET}/.windagent-cache/exec/{stem}.deleted"
fi
exit "$rc"
"#
    )
}

/// Toàn bộ envelope quét thay đổi cho một `scan_id` (lệnh mẫu `true`);
/// `exec_with_scan` dùng [`scan_envelope`] với lệnh thật.
#[must_use]
pub fn change_scan_script(id: &str) -> String {
    scan_envelope("true", id)
}

pub fn sync_guest_to_work_script() -> String {
    let fallback = incremental_sync_script(GUEST_SANDBOX_WORKDIR, GUEST_WORK_TARGET, true);
    format!(
        "if command -v rsync >/dev/null 2>&1; then rsync -a --delete {RSYNC_EXCLUDES} {GUEST_SANDBOX_WORKDIR}/ {GUEST_WORK_TARGET}/; \
         else {fallback}; fi"
    )
}

pub fn sync_work_to_guest_script() -> String {
    let fallback = incremental_sync_script(GUEST_WORK_TARGET, GUEST_SANDBOX_WORKDIR, false);
    format!(
        "mkdir -p {GUEST_SANDBOX_WORKDIR} && if command -v rsync >/dev/null 2>&1; then rsync -a {RSYNC_EXCLUDES} {GUEST_WORK_TARGET}/ {GUEST_SANDBOX_WORKDIR}/; else {fallback}; fi"
    )
}

/// Lưới guest dùng khi boot (khớp `network::GUEST_NETWORK_CIDR`).
fn prepare_workdir_script() -> String {
    format!(
        "rm -f /tmp/.windagent-sync-up /tmp/.windagent-sync-down && {} && \
         if [ -f /tmp/.windagent-sync-up ]; then touch -r /tmp/.windagent-sync-up /tmp/.windagent-sync-down; fi; \
         mkdir -p /tmp/.windagent-scan && ({} | sort > /tmp/.windagent-scan/listing) || true",
        sync_work_to_guest_script(),
        SCAN_FIND
    )
}

const SERVICE_TIMEOUT: Duration = Duration::from_secs(30);

fn wait_ready(
    launched: &nvx::host::vm::Launched,
    deadline: Instant,
    announce: impl Fn(&mut Agent, Instant) -> Result<(), String>,
) -> Result<(), (bool, String)> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let attempt_deadline = std::cmp::min(Instant::now() + Duration::from_secs(10), deadline);
        let ready = (|| -> Result<Agent, nvx::Error> {
            let conn = launched.connect(attempt_deadline)?;
            let mut agent = Agent::new(conn);
            agent.ping(attempt_deadline)?;
            Ok(agent)
        })();
        // Tiến trình VM đã thoát thì thử lại vô ích: báo ngay để người gọi
        // đọc outcome/log thay vì chờ hết hạn boot.
        if let Err(e) = &ready
            && e.kind() == nvx::ErrorKind::Exited
        {
            return Err((true, e.to_string()));
        }
        let ready = ready.map_err(|e| e.to_string());
        match ready {
            Ok(mut agent) => {
                let budget = std::cmp::min(Instant::now() + Duration::from_secs(30), deadline);
                announce(&mut agent, budget).map_err(|e| (false, e))?;
                return Ok(());
            }
            Err(e) if Instant::now() < deadline => {
                eprintln!("[windagent-vm] kết nối/ping lần {attempt} thất bại ({e}); thử lại");
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => return Err((false, e)),
        }
    }
}

/// Tạo scratch khi chưa có: sao ảnh mẫu (nếu có) rồi mở rộng tệp thưa tới
/// kích thước đích. Trả `true` nếu scratch cần được nới (nvx-init tự nới
/// filesystem lúc boot; cờ này được lưu vào bản ghi).
fn ensure_scratch(paths: &SessionPaths, spec: &VmSpec, root: &VmRoot) -> VmResult<bool> {
    let scratch = paths.scratch_img();
    let target = spec.scratch_bytes();
    if scratch.is_file() {
        let len = std::fs::metadata(&scratch)?.len();
        if len < target {
            let f = std::fs::OpenOptions::new().write(true).open(&scratch)?;
            mark_sparse(&f, &scratch);
            f.set_len(target)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let template = crate::gui_template::template_for(root, spec.gui)
        .or_else(|| spec.scratch_template.clone().filter(|p| p.is_file()))
        .or_else(|| {
            let pkg_template = root.runtime_root.join("guest/ubuntu-smoke-scratch.ext4");
            pkg_template.is_file().then_some(pkg_template)
        });
    let needs_resize = if let Some(tpl) = template {
        let template_len = std::fs::metadata(&tpl)?.len();
        crate::sparse::copy_sparse(&tpl, &scratch)?;
        if template_len < target {
            let f = std::fs::OpenOptions::new().write(true).open(&scratch)?;
            mark_sparse(&f, &scratch);
            f.set_len(target)?;
            true
        } else {
            // Template đã lớn bằng/hơn yêu cầu (vd. template GUI 16 GiB):
            // không cắt bớt làm hỏng filesystem đã được nới sẵn trong ảnh.
            false
        }
    } else {
        let f = std::fs::File::create(&scratch)?;
        mark_sparse(&f, &scratch);
        f.set_len(target)?;
        true
    };
    Ok(needs_resize)
}

/// Đánh dấu tệp là sparse trên NTFS trước khi mở rộng: nếu không,
/// `set_len` cấp phát đủ cluster và mỗi phiên chiếm trọn kích thước scratch
/// trên đĩa dù guest chưa ghi gì. Lỗi (vd. FAT/exFAT) chỉ ghi log.
fn mark_sparse(file: &std::fs::File, path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        const FSCTL_SET_SPARSE: u32 = 0x0009_00C4;
        let mut returned = 0u32;
        // SAFETY: handle hợp lệ trong suốt lời gọi; không có buffer vào/ra,
        // lời gọi đồng bộ (không OVERLAPPED).
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                FSCTL_SET_SPARSE,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            eprintln!(
                "[windagent-vm] không đánh dấu sparse được {}: {}",
                path.display(),
                std::io::Error::last_os_error()
            );
        }
    }
    #[cfg(not(windows))]
    let _ = (file, path);
}

/// Chặn tạo phiên khi ổ không đủ chỗ trống cho scratch mới (V5).
pub fn ensure_disk_space(dir: &Path, needed_bytes: u64) -> VmResult<()> {
    let probe_dir = if dir.exists() {
        dir.to_path_buf()
    } else {
        dir.ancestors()
            .find(|p| p.exists())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from("."))
    };
    if let Some(free) = disk_free_bytes(&probe_dir) {
        let margin = 512 * 1024 * 1024;
        if free < needed_bytes.saturating_add(margin) {
            return Err(VmError::unavailable(format!(
                "ổ đĩa không đủ chỗ trống: cần ít nhất {} MiB trống cho scratch mới, hiện còn {} MiB tại {}",
                (needed_bytes + margin) / (1024 * 1024),
                free / (1024 * 1024),
                probe_dir.display()
            )));
        }
    }
    Ok(())
}

/// Trích kiểm tra nhanh WHP (đại diện cho `probe_hypervisor`).
pub fn hypervisor_probe() -> Result<(), String> {
    nvx::host::runtime::probe_hypervisor(nvx::host::runtime::Hypervisor::Whp)
        .map_err(|e| e.to_string())
}

pub fn shell_quote(s: &str) -> String {
    if s.is_empty() {
        return "''".to_string();
    }
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_-./:=@%+,".contains(&b))
    {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_khong_dung_term_linux_va_co_locale_utf8() {
        let env = exec_environment();
        let get = |k: &str| env.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        assert_eq!(get("TERM"), Some("dumb"));
        assert_eq!(get("LANG"), Some("C.UTF-8"));
        let path = get("PATH").expect("PATH");
        let local = path.find("/usr/local/bin:").expect("/usr/local/bin");
        let usr = path.find(":/usr/bin:").expect("/usr/bin");
        assert!(local < usr, "{path}");
    }

    #[test]
    fn shell_quote_chuan() {
        assert_eq!(shell_quote("abc-1.txt"), "abc-1.txt");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
    }

    #[test]
    fn script_khong_rsync_chi_cap_nhat_moc_sau_khi_chep_thanh_cong() {
        let up = sync_work_to_guest_script();
        let down = sync_guest_to_work_script();
        for (script, direction) in [(&up, "up"), (&down, "down")] {
            assert!(script.contains(&format!("stamp=/tmp/.windagent-sync-{direction}")));
            assert!(script.contains("bash -eo pipefail"));
            assert!(
                script.contains("-name target -o -name node_modules -o -name .windagent-cache")
            );
            // Không loại `.windagent` thì chiều xuống xóa mất binary guestd.
            assert!(script.contains("-path ./.windagent"), "{script}");
            assert!(script.contains(r#"-newer "$stamp""#));
            assert!(script.contains(r#"--no-recursion --null -T "$tmp/changed""#));
            assert!(!script.contains("cp -a ."));
            let publish = script.find(r#"mv -f "$tmp/start" "$stamp""#).expect("mốc");
            assert!(publish > script.find("tar -xf").expect("giải nén"));
        }
        assert!(!up.contains("comm -z"));
        assert!(down.contains("comm -z -23") && down.contains("xargs -0 -r rm -f --"));
        assert!(prepare_workdir_script().contains("touch -r /tmp/.windagent-sync-up"));
    }

    #[test]
    fn boot_moi_don_output_cua_lan_boot_truoc_va_giu_nhat_ky_cu() {
        let base = std::env::temp_dir().join(format!("wa-vm-clear-{}", std::process::id()));
        let paths = VmRoot::with_runtime_root(base.join("data"), base.join("runtime"))
            .session_paths("s1")
            .expect("paths");
        let vm_dir = paths.vm_dir();
        std::fs::create_dir_all(&vm_dir).expect("mkdir");
        clear_last_boot(&paths).expect("lần boot đầu không có gì để dọn");
        for (name, text) in [
            ("openvmm.log", "lần hai"),
            ("openvmm.previous.log", "lần một"),
            ("outcome.json", "{}"),
            ("openvmm-mgmt.sock", ""),
        ] {
            std::fs::write(vm_dir.join(name), text).expect("write");
        }
        clear_last_boot(&paths).expect("dọn");
        let mut left: Vec<_> = std::fs::read_dir(&vm_dir)
            .expect("readdir")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["openvmm.previous.log"]);
        assert_eq!(
            std::fs::read_to_string(vm_dir.join("openvmm.previous.log")).expect("read"),
            "lần hai"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn script_dong_bo_loai_thu_muc_build_va_khong_xoa_o_chieu_len_guest() {
        // R2-2/R2-3: chiều guest→work được --delete (an toàn, chỉ xóa trong
        // work\); chiều work→guest tuyệt đối không --delete để không xóa tệp
        // do exec/job nền song song vừa tạo trong /tmp/work.
        let down = sync_guest_to_work_script();
        let up = sync_work_to_guest_script();
        for script in [&down, &up] {
            assert!(script.contains("--exclude=/target/"), "{script}");
            assert!(script.contains("--exclude=node_modules/"), "{script}");
            assert!(script.contains(".windagent-cache"), "{script}");
            assert!(script.contains("--exclude=/.windagent/"), "{script}");
        }
        assert!(down.contains("rsync -a --delete"), "{down}");
        assert!(
            down.contains("-name target -o -name node_modules -o -name .windagent-cache"),
            "{down}"
        );
        assert!(
            down.contains("-prune") && down.contains("--no-recursion"),
            "{down}"
        );
        assert!(!up.contains("--delete"), "{up}");
        assert!(prepare_workdir_script().contains("--exclude=/target/"));
    }

    #[test]
    fn parser_probe_proc_doc_tab_va_loai_chinh_probe() {
        let output = concat!(
            "1\t0\troot\t0\t2048\t120\t/sbin/init\n",
            "42\t1\tapp\t1234\t4096000\t30\tpython3 worker.py --flag\n",
            "99\t1\troot\t0\t0\t1\t/bin/sh -c WINDAGENT_PROC_PROBE=1; ...\n",
        );
        let rows = parse_process_probe(output);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].pid, 1);
        assert_eq!(rows[0].ppid, Some(0));
        assert_eq!(rows[0].user.as_deref(), Some("root"));
        assert_eq!(rows[0].cpu_percent_x100, Some(0));
        assert_eq!(rows[0].rss_bytes, Some(2048));
        assert_eq!(rows[0].elapsed_s, Some(120));
        assert_eq!(rows[0].command, "/sbin/init");
        assert_eq!(rows[1].pid, 42);
        assert_eq!(rows[1].cpu_percent_x100, Some(1234));
        assert_eq!(rows[1].rss_bytes, Some(4_096_000));
        assert_eq!(rows[1].elapsed_s, Some(30));
        assert_eq!(rows[1].command, "python3 worker.py --flag");
    }

    #[test]
    fn parser_probe_dinh_dang_busybox_ps() {
        // busybox `ps`: chỉ có PID USER TIME COMMAND (không `-o`).
        let output = "PID   USER     TIME  COMMAND\n  1 root      0:00 /sbin/init\n 42 app       0:01 /bin/sh -c sleep 10\n 99 root      0:00 ps\n";
        let rows = parse_process_probe(output);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].pid, 1);
        assert_eq!(rows[0].user.as_deref(), Some("root"));
        assert_eq!(rows[0].command, "/sbin/init");
        assert_eq!(rows[0].ppid, None);
        assert_eq!(rows[0].cpu_percent_x100, None);
        assert_eq!(rows[0].rss_bytes, None);
        assert_eq!(rows[0].elapsed_s, None);
        assert_eq!(rows[1].command, "/bin/sh -c sleep 10");
    }

    #[test]
    fn parser_probe_dinh_dang_procps_ps_eo() {
        let output = concat!(
            "  PID  PPID USER     %CPU   RSS ELAPSED COMMAND\n",
            "    1     0 root      0.0  2048 01:02:03 /sbin/init\n",
            "  123   100 app      12.3  4096    02:05 python3 worker.py --x\n",
            "  200     1 root      99.9  1024 1-02:03:04 /usr/bin/ps -eo pid,ppid,user,pcpu,rss,etimes,args\n",
        );
        let rows = parse_process_probe(output);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].pid, 1);
        assert_eq!(rows[0].ppid, Some(0));
        assert_eq!(rows[0].cpu_percent_x100, Some(0));
        assert_eq!(rows[0].rss_bytes, Some(2048 * 1024));
        assert_eq!(rows[0].elapsed_s, Some(3723));
        assert_eq!(rows[0].command, "/sbin/init");
        assert_eq!(rows[1].pid, 123);
        assert_eq!(rows[1].ppid, Some(100));
        assert_eq!(rows[1].user.as_deref(), Some("app"));
        assert_eq!(rows[1].cpu_percent_x100, Some(1230));
        assert_eq!(rows[1].rss_bytes, Some(4096 * 1024));
        assert_eq!(rows[1].elapsed_s, Some(125));
        assert_eq!(rows[1].command, "python3 worker.py --x");
    }

    #[test]
    fn parser_probe_ps_aux_va_thoi_gian_giay() {
        let output = concat!(
            "USER       PID %CPU %MEM    VSZ   RSS TTY      STAT START   TIME COMMAND\n",
            "root         1  0.5  0.1  12345  6789 ?        Ss   Dec17   0:01 /sbin/init\n",
            "app        555 25.0  2.0 200000 50000 ?        R    12:00   0:10 node server.js\n",
        );
        let rows = parse_process_probe(output);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].user.as_deref(), Some("root"));
        assert_eq!(rows[0].cpu_percent_x100, Some(50));
        assert_eq!(rows[0].rss_bytes, Some(6789 * 1024));
        assert_eq!(rows[1].pid, 555);
        assert_eq!(rows[1].cpu_percent_x100, Some(2500));
        assert_eq!(rows[1].command, "node server.js");
    }

    #[test]
    fn probe_script_co_marker_va_ho_tro_ps_du_phong() {
        let script = processes_probe_script();
        assert!(script.contains(PROCESS_PROBE_MARKER), "{script}");
        assert!(script.contains("/proc/[0-9]*"), "{script}");
        assert!(script.contains("ps -eo"), "{script}");
    }

    #[test]
    fn memory_plan_tang_cam_host_truoc_roi_moi_nap_guest() {
        let state = nvx::host::vmm::MemoryState {
            capacity_bytes: 4 << 30,
            active_bytes: 2 << 30,
            plugged_bytes: 0,
        };
        let steps = memory_plan(&state, 3072).expect("plan");
        assert_eq!(steps.first(), Some(&MemoryPlanStep::SetPlugged(1 << 30)));
        let guest: Vec<MemoryChange> = steps
            .iter()
            .filter_map(|step| match step {
                MemoryPlanStep::Guest(change) => Some(*change),
                MemoryPlanStep::SetPlugged(_) => None,
            })
            .collect();
        assert!(!guest.is_empty(), "phải có bước guest nạp/online khối");
        assert!(guest.iter().all(|c| c.action == MemoryAction::Add));
        assert_eq!(guest.iter().map(|c| c.size).sum::<u64>(), 1 << 30);
        assert!(
            steps
                .iter()
                .position(|s| matches!(s, MemoryPlanStep::Guest(_)))
                .unwrap()
                > 0,
            "host phải cắm trang trước guest"
        );
    }

    #[test]
    fn memory_plan_giam_guest_nha_nguoc_truoc_roi_moi_rut_host() {
        let state = nvx::host::vmm::MemoryState {
            capacity_bytes: 4 << 30,
            active_bytes: 2 << 30,
            plugged_bytes: 1536 << 20,
        };
        let steps = memory_plan(&state, 2560).expect("plan");
        let last = steps.last().copied().expect("có bước");
        assert_eq!(last, MemoryPlanStep::SetPlugged(512 << 20));
        let mut expected = nvx::host::vmm::expansion_ranges(state, 512 << 20, 1536 << 20);
        expected.reverse();
        let guest: Vec<MemoryChange> = steps
            .iter()
            .filter_map(|step| match step {
                MemoryPlanStep::Guest(change) => Some(*change),
                MemoryPlanStep::SetPlugged(_) => None,
            })
            .collect();
        assert_eq!(guest.len(), expected.len());
        for (change, (base, size)) in guest.iter().zip(expected) {
            assert_eq!(change.action, MemoryAction::Remove);
            assert_eq!((change.base, change.size), (base, size));
        }
        assert!(
            steps
                .iter()
                .take(steps.len() - 1)
                .all(|s| matches!(s, MemoryPlanStep::Guest(_))),
            "chưa guest nhả xong thì không được rút trang host"
        );
    }

    #[test]
    fn memory_plan_tu_choi_muc_tieu_ngoai_khoang_hoac_lech_khoi() {
        let state = nvx::host::vmm::MemoryState {
            capacity_bytes: 4 << 30,
            active_bytes: 2 << 30,
            plugged_bytes: 0,
        };
        assert!(memory_plan(&state, 1536).is_err());
        assert!(memory_plan(&state, 5120).is_err());
        assert!(memory_plan(&state, 3000).is_err());
        assert_eq!(memory_plan(&state, 2048).expect("không đổi"), Vec::new());
    }

    #[test]
    fn memory_plan_giu_nguyen_van_nap_lai_vung_da_cam_de_tu_va() {
        // Host đã cắm 1 GiB nhưng guest có thể nạp lỗi ở lần trước: gọi lại
        // cùng mục tiêu không cắm thêm mà gửi lại bước Add (guest idempotent).
        let state = nvx::host::vmm::MemoryState {
            capacity_bytes: 4 << 30,
            active_bytes: 2 << 30,
            plugged_bytes: 1 << 30,
        };
        let steps = memory_plan(&state, 3072).expect("plan");
        assert!(
            steps
                .iter()
                .all(|s| matches!(s, MemoryPlanStep::Guest(c) if c.action == MemoryAction::Add))
        );
        let total: u64 = steps
            .iter()
            .map(|s| match s {
                MemoryPlanStep::Guest(c) => c.size,
                MemoryPlanStep::SetPlugged(_) => 0,
            })
            .sum();
        assert_eq!(total, 1 << 30);
        // Tăng tiếp thì bước guest phủ cả phần đã cắm lẫn phần mới.
        let steps = memory_plan(&state, 3584).expect("plan");
        assert_eq!(steps.first(), Some(&MemoryPlanStep::SetPlugged(1536 << 20)));
        let total: u64 = steps
            .iter()
            .map(|s| match s {
                MemoryPlanStep::Guest(c) => c.size,
                MemoryPlanStep::SetPlugged(_) => 0,
            })
            .sum();
        assert_eq!(total, 1536 << 20);
    }

    #[test]
    fn ensure_scratch_chon_template_gui_roi_scratch_rieng_roi_mau_goi() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-ensure-scratch-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::with_runtime_root(tmp.clone(), tmp.join("runtime"));
        std::fs::create_dir_all(root.runtime_root.join("guest")).expect("runtime guest");
        std::fs::write(
            root.runtime_root.join("guest/ubuntu-smoke-scratch.ext4"),
            b"package-template",
        )
        .expect("package template");
        let gui_dir = crate::gui_template::templates_dir(&root);
        std::fs::create_dir_all(&gui_dir).expect("templates dir");
        std::fs::write(crate::gui_template::template_path(&root), b"gui-template")
            .expect("gui template");
        let manifest = crate::gui_template::GuiTemplateManifest {
            version: crate::gui_template::TEMPLATE_VERSION.to_string(),
            cua_driver_version: crate::gui_template::CUA_DRIVER_VERSION.to_string(),
            cua_driver_sha256: crate::gui_template::CUA_DRIVER_SHA256.to_string(),
            created_ms: 1,
            size_bytes: 12,
        };
        std::fs::write(
            crate::gui_template::manifest_path(&root),
            serde_json::to_vec(&manifest).expect("manifest"),
        )
        .expect("write manifest");
        let custom = tmp.join("custom.ext4");
        std::fs::write(&custom, b"custom-template").expect("custom template");
        let manager = VmManager::new(root.clone());
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("session dirs");
        let read_head = |len: usize| {
            let mut file = std::fs::File::open(paths.scratch_img()).expect("open scratch");
            let mut buf = vec![0u8; len];
            file.read_exact(&mut buf).expect("read head");
            buf
        };

        // gui=true + template GUI sẵn sàng → dùng template GUI (thắng custom/package).
        let spec_gui = VmSpec {
            gui: true,
            scratch_gib: 1,
            scratch_template: Some(custom.clone()),
            ..VmSpec::default()
        };
        ensure_scratch(&paths, &spec_gui, &root).expect("ensure gui");
        assert_eq!(read_head(b"gui-template".len()), b"gui-template");

        // gui=false → template riêng của spec thắng mẫu của gói.
        std::fs::remove_file(paths.scratch_img()).expect("remove scratch");
        let spec_custom = VmSpec {
            gui: false,
            scratch_gib: 1,
            scratch_template: Some(custom),
            ..VmSpec::default()
        };
        ensure_scratch(&paths, &spec_custom, &root).expect("ensure custom");
        assert_eq!(read_head(b"custom-template".len()), b"custom-template");

        // Không có template riêng → mẫu của gói nvx.
        std::fs::remove_file(paths.scratch_img()).expect("remove scratch");
        let spec_plain = VmSpec {
            gui: false,
            scratch_gib: 1,
            scratch_template: None,
            ..VmSpec::default()
        };
        ensure_scratch(&paths, &spec_plain, &root).expect("ensure package");
        assert_eq!(read_head(b"package-template".len()), b"package-template");

        // Phiên đã có scratch.img: giữ nguyên hành vi cũ (không ghi đè template).
        std::fs::remove_file(paths.scratch_img()).expect("remove scratch");
        std::fs::write(paths.scratch_img(), b"existing").expect("existing scratch");
        let spec_existing = VmSpec {
            gui: true,
            scratch_gib: 1,
            ..VmSpec::default()
        };
        ensure_scratch(&paths, &spec_existing, &root).expect("ensure existing");
        assert_eq!(read_head(b"existing".len()), b"existing");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn muc_tieu_ram_lech_khoi_128_mib_tinh_tu_ram_dang_hoat_dong_bi_tu_choi() {
        let active_1024 = nvx::host::vmm::MemoryState {
            capacity_bytes: 4096 << 20,
            active_bytes: 1024 << 20,
            plugged_bytes: 0,
        };
        assert!(memory_plugged_target(&active_1024, 1152).is_ok());
        assert!(memory_plugged_target(&active_1024, 1100).is_err());
        // Active không phải bội 128 (đặc tả cũ): mục tiêu phải cùng lệch khối.
        let active_1000 = nvx::host::vmm::MemoryState {
            capacity_bytes: 4096 << 20,
            active_bytes: 1000 << 20,
            plugged_bytes: 0,
        };
        assert!(
            memory_plugged_target(&active_1000, 1024).is_err(),
            "1024 - 1000 = 24 MiB không phải một khối 128 MiB"
        );
        assert!(memory_plugged_target(&active_1000, 1128).is_ok());
        let error = memory_plugged_target(&active_1000, 1024).expect_err("lệch khối");
        assert!(error.to_string().contains("bội 128"), "{error}");
    }

    #[test]
    fn update_spec_dong_thoi_khong_mat_truong_va_verbose() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-record-lock-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.clone());
        let manager = std::sync::Arc::new(VmManager::new(root.clone()));
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let record = VmSessionRecord {
            session_id: "s1".to_string(),
            spec: VmSpec::default(),
            network_desc: String::new(),
            shares: Vec::new(),
            share_specs: Vec::new(),
            scratch_resized: false,
        };
        std::fs::write(
            paths.vm_json(),
            serde_json::to_vec_pretty(&record).expect("serialize"),
        )
        .expect("write vm.json");

        let left = std::sync::Arc::clone(&manager);
        let t1 = std::thread::spawn(move || {
            for _ in 0..40 {
                left.set_autoscale_cpu("s1", false).expect("set cpu");
                left.set_online_processors("s1", Some(1))
                    .expect("set online");
            }
        });
        let right = std::sync::Arc::clone(&manager);
        let t2 = std::thread::spawn(move || {
            for _ in 0..40 {
                right.set_autoscale_memory("s1", false).expect("set mem");
                right.set_screen_port("s1", 5900).expect("set screen");
            }
        });
        t1.join().expect("join t1");
        t2.join().expect("join t2");
        let saved = manager.record("s1").expect("record").expect("some");
        assert!(!saved.spec.autoscale_cpu, "mất trường autoscale_cpu");
        assert!(!saved.spec.autoscale_memory, "mất trường autoscale_memory");
        assert_eq!(saved.spec.online_processors, Some(1));
        assert_eq!(saved.spec.screen_port, Some(5900));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn resize_bao_loi_khi_khong_dung_duoc_may_ao_thay_vi_kill_im_lang() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-resize-stop-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let root = VmRoot::new(tmp.clone());
        let manager = VmManager::new(root);
        let paths = manager.paths("s1").expect("paths");
        paths.create_dirs().expect("mkdir");
        let record = VmSessionRecord {
            session_id: "s1".to_string(),
            spec: VmSpec::default(),
            network_desc: String::new(),
            shares: Vec::new(),
            share_specs: Vec::new(),
            scratch_resized: false,
        };
        std::fs::write(
            paths.vm_json(),
            serde_json::to_vec_pretty(&record).expect("serialize"),
        )
        .expect("write vm.json");
        let error = manager
            .resize("s1", &VmSpec::default())
            .expect_err("không có saved-vm.json thì stop lỗi và phải báo rõ");
        assert!(
            error.to_string().contains("không dừng được"),
            "thông báo rõ lỗi dừng: {error}"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn dich_vu_nen_bao_loi_khi_phien_chua_co_vm() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-core-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let manager = VmManager::new(VmRoot::new(tmp));
        assert!(manager.start_service("s1", "display", "echo hi").is_err());
        assert!(manager.stop_service("s1", "display").is_err());
        assert!(
            manager
                .set_memory("s1", 4096, Duration::from_secs(1))
                .is_err()
        );
    }

    #[test]
    fn service_spec_with_env_them_bien_moi_truong_va_giu_chung_namespace() {
        let spec = service_spec_with_env(
            "display",
            "echo hi",
            &[("WINDAGENT_DISPLAY_TOKEN".to_string(), "tok".to_string())],
        );
        assert_eq!(spec.name, "display");
        assert_eq!(spec.command, "echo hi");
        assert_eq!(
            spec.env,
            vec![("WINDAGENT_DISPLAY_TOKEN".to_string(), "tok".to_string())]
        );
        assert!(
            spec.shared_namespaces,
            "dịch vụ màn hình dùng chung namespace"
        );
        assert!(
            !spec.command.contains("tok"),
            "token không nằm trong dòng lệnh"
        );
    }

    #[test]
    fn exec_argv_ngan_giu_inline_dai_chay_tu_tep_trong_work() {
        assert_eq!(
            exec_argv("echo hi", None),
            vec![
                "/bin/sh".to_string(),
                "-c".to_string(),
                "echo hi".to_string()
            ]
        );
        let long = "x".repeat(EXEC_INLINE_LIMIT_BYTES + 1);
        assert_eq!(
            exec_argv(&long, Some("exec-7-0.sh")),
            vec![
                "/bin/sh".to_string(),
                format!("{GUEST_WORK_TARGET}/.windagent-cache/exec/exec-7-0.sh")
            ]
        );
    }

    #[test]
    fn exec_needs_spill_dung_nguong_byte() {
        let at = "a".repeat(EXEC_INLINE_LIMIT_BYTES);
        assert!(!exec_needs_spill(&at), "đúng ngưỡng vẫn inline");
        let over = "a".repeat(EXEC_INLINE_LIMIT_BYTES + 1);
        assert!(exec_needs_spill(&over), "vượt một byte phải tràn");
        // Đếm theo byte, không theo ký tự: 'é' là 2 byte UTF-8.
        assert!(exec_needs_spill(&"é".repeat(EXEC_INLINE_LIMIT_BYTES)));
    }

    #[test]
    fn unique_exec_name_khac_nhau_lien_tiep() {
        assert_ne!(unique_exec_name(), unique_exec_name());
    }

    #[test]
    fn spill_guard_xoa_tep_khi_drop_va_giu_nguyen_noi_dung() {
        let base =
            std::env::temp_dir().join(format!("windagent-vm-spill-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).expect("tạo thư mục thử");
        let host_path = {
            let guard =
                SpillGuard::write(&base, "exec-x.sh", "echo hi\ncd /tmp\n").expect("ghi spill");
            assert!(guard.host_path.is_file());
            assert_eq!(
                std::fs::read_to_string(&guard.host_path).expect("đọc lại spill"),
                "echo hi\ncd /tmp\n"
            );
            guard.host_path.clone()
        };
        assert!(!host_path.exists(), "drop phải xóa tệp spill");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn manager_agent_vm_dung_vms_va_noid_tep_khong_thu_nho() {
        let tmp = std::env::temp_dir().join(format!(
            "windagent-vm-agent-vm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let root = VmRoot::new(tmp.clone());
        let manager = VmManager::for_agent_vms(root.clone());
        let paths = manager.paths("default").expect("paths");
        assert_eq!(paths.dir(), root.vms_dir().join("default"));
        assert_eq!(
            paths.scratch_img(),
            root.vms_dir().join("default").join("disk.img")
        );
        assert!(manager.paths("../x").is_err());

        let grown = manager.grow_scratch("default", 4).expect("nới");
        assert_eq!(grown, 4 * 1024 * 1024 * 1024);
        let len = std::fs::metadata(paths.scratch_img())
            .expect("tệp đĩa")
            .len();
        assert_eq!(len, grown);
        assert_eq!(
            manager.grow_scratch("default", 2).expect("không thu nhỏ"),
            grown
        );
        assert_eq!(
            std::fs::metadata(paths.scratch_img())
                .expect("tệp đĩa")
                .len(),
            grown
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn host_process(name: &str, pid: u32, command_line: &str) -> HostProcess {
        HostProcess {
            pid,
            name: name.to_string(),
            command_line: command_line.to_string(),
        }
    }

    #[test]
    fn decide_boot_with_saved_tu_choi_khi_loi_va_openvmm_cung_thu_muc_con_song() {
        let machine = Path::new(r"D:\Root_Agent\sessions\s1");
        let processes = vec![
            host_process(
                "openvmm.exe",
                4242,
                r"D:\Root_Agent\runtime\app-old\bin\openvmm.exe --vm-dir D:\Root_Agent\sessions\s1\vm",
            ),
            host_process(
                "openvmm.exe",
                9000,
                r"D:\Root_Agent\runtime\app-old\bin\openvmm.exe --vm-dir D:\Root_Agent\sessions\s10\vm",
            ),
        ];
        assert_eq!(
            decide_boot_with_saved(VmState::Error, machine, &processes),
            SavedBootDecision::RefuseLegacyRunning
        );
        let error = legacy_running_error();
        assert!(matches!(error, VmError::Conflict(_)), "{error:?}");
        let text = error.to_string();
        assert!(text.contains("phiên bản trước"), "{text}");
        assert!(text.contains("buộc dừng"), "{text}");

        let shared = Path::new(r"D:\Root_Agent\vms\default");
        let shared_procs = vec![host_process(
            "openvmm.exe",
            7777,
            r"D:\Root_Agent\runtime\app-old\bin\openvmm.exe --vm-dir D:\Root_Agent\vms\default\vm",
        )];
        assert_eq!(
            decide_boot_with_saved(VmState::Error, shared, &shared_procs),
            SavedBootDecision::RefuseLegacyRunning
        );
    }

    #[test]
    fn decide_boot_with_saved_cho_boot_khi_khong_con_openvmm_cua_may_nay() {
        let machine = Path::new(r"D:\Root_Agent\sessions\s1");
        let other_processes = vec![
            host_process(
                "openvmm.exe",
                100,
                r"C:\nvx\openvmm.exe --vm-dir D:\Root_Agent\sessions\s10\vm",
            ),
            host_process(
                "notepad.exe",
                101,
                r"notepad.exe D:\Root_Agent\sessions\s1\vm\openvmm.log",
            ),
        ];
        assert_eq!(
            decide_boot_with_saved(VmState::Error, machine, &[]),
            SavedBootDecision::AllowBoot
        );
        assert_eq!(
            decide_boot_with_saved(VmState::Error, machine, &other_processes),
            SavedBootDecision::AllowBoot
        );
        assert_eq!(
            decide_boot_with_saved(VmState::Running, machine, &[]),
            SavedBootDecision::ReuseRunning
        );
        assert_eq!(
            decide_boot_with_saved(VmState::Stopped, machine, &other_processes),
            SavedBootDecision::AllowBoot
        );
    }
}
