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
use std::time::{Duration, Instant};

use nvx::host::agent::{Agent, AgentErrorKind, ExecEvent, Execution, Workload};
use nvx::host::config::{
    Boot, ConsoleAttachment, LayeredRoot, RootConfig, UpperConfig, VmConfig as NvxVmConfig,
};
use nvx::host::filesystem::ReservedTargets;
use nvx::host::process::{Opened, Process};
use nvx::host::vm::{self, VmDir};
use nvx::protocol::root::{Journal, OverlayMode, RootImage};
use nvx::protocol::view::{MachineIdMode, View};
use nvx::uuid::Uuid;

use crate::error::{VmError, VmResult};
use crate::export::{ShareSpec, build_export_plan, create_private_session_dir, create_share_dirs};
use crate::network::build_network;
use crate::paths::{SessionPaths, VmRoot};
use crate::runtime::{IMAGE_UUID, boot_command_line, build_runtime, probe};
use crate::saved::{
    GUEST_SANDBOX_WORKDIR, GUEST_WORK_TARGET, OutputsFile, SavedFile, hex, load_saved_vm,
    save_saved_vm, write_atomic,
};
use crate::spec::{VmNetworkPreset, VmSessionRecord, VmSpec, VmState, VmStatus};
use crate::winproc::{ProcHandle, QuotaDecision, dir_size_bytes, disk_free_bytes, quota_decision};

/// Giới hạn thu thập output trong một exec VM (khớp sink 50 MiB của host).
pub const MAX_COLLECT_BYTES: usize = 50 * 1024 * 1024;
const BOOT_READY_TIMEOUT: Duration = Duration::from_secs(180);
const EXEC_SLICE: Duration = Duration::from_millis(250);
/// Chuỗi đánh dấu dòng lệnh của probe tiến trình để loại chính nó khỏi kết quả.
pub const PROCESS_PROBE_MARKER: &str = "WINDAGENT_PROC_PROBE";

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
    cpu_samples: Mutex<HashMap<String, (Instant, u64)>>,
    /// Cache dung lượng `work\` cho vm/status (P2): status bị UI poll mỗi
    /// 1,5 giây, duyệt toàn cây mỗi lần là tốn I/O không cần thiết.
    work_size_cache: Mutex<HashMap<String, (Instant, u64)>>,
}

const WORK_SIZE_CACHE_TTL: Duration = Duration::from_secs(10);

impl VmManager {
    #[must_use]
    pub fn new(root: VmRoot) -> Self {
        Self {
            root,
            cpu_samples: Mutex::new(HashMap::new()),
            work_size_cache: Mutex::new(HashMap::new()),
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
        self.root.session_paths(session_id)
    }

    /// Đọc bản ghi cấu hình phiên (`vm.json`) nếu có.
    pub fn record(&self, session_id: &str) -> VmResult<Option<VmSessionRecord>> {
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

    fn save_record(&self, record: &VmSessionRecord) -> VmResult<()> {
        let paths = self.paths(&record.session_id)?;
        let bytes = serde_json::to_vec_pretty(record)
            .map_err(|e| VmError::invalid(format!("không tuần tự hóa vm.json được: {e}")))?;
        write_atomic(&paths.vm_json(), &bytes)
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
            scratch_used_bytes: std::fs::metadata(paths.scratch_img()).ok().map(|m| m.len()),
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
        // Đã sống rồi? Gắn lại và dùng ngay (không boot trùng).
        if paths.saved_vm_json().is_file() {
            let current = self.status(session_id)?;
            if current.state == VmState::Running {
                return Ok(current);
            }
        }
        match self.probe() {
            crate::runtime::ProbeResult::Available => {}
            crate::runtime::ProbeResult::Unavailable(m) => {
                return Err(VmError::unavailable(m));
            }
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
                memory_capacity_mib: None,
                capture: None,
            }),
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
        }).map_err(|e| {
            VmError::Nvx {
                kind: None,
                message: format!(
                    "{e}; VM pid={} vẫn đang chạy (saved-vm.json đã lưu) — dùng vm/stop hoặc gắn lại sau",
                    proc_ref.pid
                ),
            }
        })?;
        drop(launched); // chỉ đóng handle tiến trình; VM tiếp tục sống (P4).
        if needs_resize {
            match self.exec(
                session_id,
                "for d in /dev/vd* /dev/sd* /dev/xvd*; do if [ -b \"$d\" ]; then resize2fs \"$d\" 2>/dev/null || true; fi; done; true",
                "/",
                Duration::from_secs(60),
                &|| false,
            ) {
                Ok(out) => eprintln!(
                    "[windagent-vm] resize2fs trong guest: exit={:?} {}",
                    out.exit_code,
                    String::from_utf8_lossy(&out.stderr)
                ),
                Err(e) => eprintln!("[windagent-vm] resize2fs trong guest lỗi (bỏ qua): {e}"),
            }
            if let Ok(mut rec) = self.record(session_id)
                && let Some(r) = rec.as_mut()
            {
                r.scratch_resized = true;
                let _ = self.save_record(r);
            }
        }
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
        self.status(session_id)
    }

    /// Chạy một lệnh trong guest qua `/bin/sh -c`. `cwd_guest` trống = thư
    /// mục làm việc của workload. Giới hạn và ngữ nghĩa: xem ADR-G6-001
    /// (exec đang stream bị hủy khi host chết; job nền chạy dưới `setsid`
    /// thì sống tiếp — đó là hành vi đã đo ở P4).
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
        let script = if cwd_guest.is_empty() || cwd_guest == "/" {
            command.to_string()
        } else {
            format!("cd {} || exit 126; {}", shell_quote(cwd_guest), command)
        };
        let workload = Workload::new(["/bin/sh", "-c", script.as_str()]);
        let mut execn = agent.exec(&workload, deadline)?;
        let mut out: Vec<u8> = Vec::new();
        let mut err_out: Vec<u8> = Vec::new();
        let mut captured: usize = 0;
        let mut truncated = false;
        let mut user_cancelled = false;
        let mut pending_stdin: Option<PendingStdin> = None;
        let mut stdin_queue: VecDeque<PendingStdin> = VecDeque::new();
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

    /// Kill cứng tiến trình OpenVMM theo PID đã lưu.
    pub fn kill(&self, session_id: &str) -> VmResult<VmStatus> {
        let paths = self.paths(session_id)?;
        let (file, _saved) = load_saved_vm(&paths)?;
        match Process::open(&file.process)? {
            Opened::Exited(_) => {}
            Opened::Running(proc) => {
                proc.kill()?;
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
        let _ = self.stop(session_id, Duration::from_secs(120));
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
            if paths.root().sessions_dir().join(session_id) != dir || !paths.contains(&dir) {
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
    /// GB qua virtio-fs sau mỗi exec. Nhánh tar không lan truyền xóa — giới
    /// hạn đã biết khi image thiếu rsync.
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
const RSYNC_EXCLUDES: &str = "--exclude=/target/ --exclude=target/ --exclude=/node_modules/ --exclude=node_modules/ --exclude=.windagent-cache/";

fn sync_guest_to_work_script() -> String {
    format!(
        "if command -v rsync >/dev/null 2>&1; then rsync -a --delete {RSYNC_EXCLUDES} {GUEST_SANDBOX_WORKDIR}/ {GUEST_WORK_TARGET}/; else (cd {GUEST_SANDBOX_WORKDIR} && cp -a . {GUEST_WORK_TARGET}/); fi"
    )
}

fn sync_work_to_guest_script() -> String {
    format!(
        "mkdir -p {GUEST_SANDBOX_WORKDIR}; if command -v rsync >/dev/null 2>&1; then rsync -a {RSYNC_EXCLUDES} {GUEST_WORK_TARGET}/ {GUEST_SANDBOX_WORKDIR}/; else (cd {GUEST_WORK_TARGET} && cp -a . {GUEST_SANDBOX_WORKDIR}/); fi"
    )
}

/// Lưới guest dùng khi boot (khớp `network::GUEST_NETWORK_CIDR`).
fn prepare_workdir_script() -> String {
    format!(
        "mkdir -p {GUEST_SANDBOX_WORKDIR}; if command -v rsync >/dev/null 2>&1; then rsync -a {RSYNC_EXCLUDES} {GUEST_WORK_TARGET}/ {GUEST_SANDBOX_WORKDIR}/; else (cd {GUEST_WORK_TARGET} && cp -a . {GUEST_SANDBOX_WORKDIR}/); fi; true"
    )
}

fn wait_ready(
    launched: &nvx::host::vm::Launched,
    deadline: Instant,
    announce: impl Fn(&mut Agent, Instant) -> Result<(), String>,
) -> Result<(), String> {
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        let attempt_deadline = std::cmp::min(Instant::now() + Duration::from_secs(10), deadline);
        let ready = (|| -> Result<Agent, Box<dyn std::error::Error>> {
            let conn = launched.connect(attempt_deadline)?;
            let mut agent = Agent::new(conn);
            agent.ping(attempt_deadline)?;
            Ok(agent)
        })()
        .map_err(|e| e.to_string());
        match ready {
            Ok(mut agent) => {
                let budget = std::cmp::min(Instant::now() + Duration::from_secs(30), deadline);
                announce(&mut agent, budget)?;
                return Ok(());
            }
            Err(e) if Instant::now() < deadline => {
                eprintln!("[windagent-vm] kết nối/ping lần {attempt} thất bại ({e}); thử lại");
                std::thread::sleep(Duration::from_millis(250));
            }
            Err(e) => return Err(e),
        }
    }
}

/// Tạo scratch khi chưa có: sao ảnh mẫu (nếu có) rồi mở rộng tệp thưa tới
/// kích thước đích. Trả `true` nếu cần `resize2fs` trong guest.
fn ensure_scratch(paths: &SessionPaths, spec: &VmSpec, root: &VmRoot) -> VmResult<bool> {
    let scratch = paths.scratch_img();
    let target = spec.scratch_bytes();
    if scratch.is_file() {
        let len = std::fs::metadata(&scratch)?.len();
        if len < target {
            let f = std::fs::OpenOptions::new().write(true).open(&scratch)?;
            f.set_len(target)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let template = spec
        .scratch_template
        .clone()
        .filter(|p| p.is_file())
        .or_else(|| {
            let pkg_template = root.runtime_root.join("guest/ubuntu-smoke-scratch.ext4");
            pkg_template.is_file().then_some(pkg_template)
        });
    let needs_resize = if let Some(tpl) = template {
        std::fs::copy(&tpl, &scratch)?;
        std::fs::metadata(&tpl)?.len() < target
    } else {
        std::fs::File::create(&scratch)?;
        true
    };
    let f = std::fs::OpenOptions::new().write(true).open(&scratch)?;
    f.set_len(target)?;
    Ok(needs_resize)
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
    fn shell_quote_chuan() {
        assert_eq!(shell_quote("abc-1.txt"), "abc-1.txt");
        assert_eq!(shell_quote("a b"), "'a b'");
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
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
        }
        assert!(down.contains("rsync -a --delete"), "{down}");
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
}
