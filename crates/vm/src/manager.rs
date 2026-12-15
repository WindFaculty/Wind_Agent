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

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use nvx::host::agent::{Agent, AgentErrorKind, Environment, ExecEvent, Workload};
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
    /// Guest agent từ chối workload (không chạy được lệnh).
    pub rejected: bool,
    pub duration: Duration,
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
        self.exec_impl(session_id, command, cwd_guest, timeout, cancelled, None)
    }

    /// Như [`Self::exec`] nhưng bọc lệnh trong scan envelope: sau khi lệnh
    /// chạy (trong subshell để `exit` của người dùng không cắt scan), liệt
    /// kê `/tmp/work`, so với listing của exec trước để suy ra changed/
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
        cancelled: &dyn Fn() -> bool,
        scan_id: &str,
    ) -> VmResult<ExecOutcome> {
        self.exec_impl(
            session_id,
            command,
            cwd_guest,
            timeout,
            cancelled,
            Some(scan_id),
        )
    }

    fn exec_impl(
        &self,
        session_id: &str,
        command: &str,
        cwd_guest: &str,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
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
        workload.environment = Environment::Layered(exec_environment());
        let mut execn = agent.exec(&workload, deadline)?;
        let mut out: Vec<u8> = Vec::new();
        let mut err_out: Vec<u8> = Vec::new();
        let mut captured: usize = 0;
        let mut truncated = false;
        macro_rules! finish {
            ($exit_code:expr, $timed_out:expr, $cancelled:expr, $rejected:expr) => {
                return Ok(ExecOutcome {
                    exit_code: $exit_code,
                    stdout: std::mem::take(&mut out),
                    stderr: std::mem::take(&mut err_out),
                    truncated,
                    timed_out: $timed_out,
                    cancelled: $cancelled,
                    rejected: $rejected,
                    duration: started.elapsed(),
                })
            };
        }
        loop {
            if cancelled() {
                finish!(None, false, true, false);
            }
            let slice_end = std::cmp::min(Instant::now() + EXEC_SLICE, deadline);
            match execn.next_event(Some(slice_end)) {
                Ok(ExecEvent::Stdout(chunk)) => {
                    captured += chunk.len();
                    if captured <= MAX_COLLECT_BYTES {
                        out.extend_from_slice(&chunk);
                    } else {
                        truncated = true;
                    }
                }
                Ok(ExecEvent::Stderr(chunk)) => {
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
                        continue;
                    }
                    return Err(VmError::from(e));
                }
            }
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

/// Loại trừ khi đồng bộ hai chiều (R2-2): thư mục build nặng không qua
/// virtio-fs; nhờ không có `--exclude` kèm `--delete-excluded`, các thư mục
/// này trong guest cũng được giữ nguyên khi đồng bộ ngược.
const RSYNC_EXCLUDES: &str = "--exclude=/target/ --exclude=target/ --exclude=/node_modules/ --exclude=node_modules/ --exclude=.windagent-cache/";

// Mốc nằm ngoài cả hai cây. Lấy thời điểm trước khi quét để không bỏ sót
// thay đổi trong lúc chép, nhưng chỉ công bố mốc khi toàn bộ lệnh thành công.
fn incremental_sync_script(src: &str, dst: &str, to_work: bool) -> String {
    const FIND: &str = r"find . -mindepth 1 -type d \( -name target -o -name node_modules -o -name .windagent-cache \) -prune -o";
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

fn sync_guest_to_work_script() -> String {
    let fallback = incremental_sync_script(GUEST_SANDBOX_WORKDIR, GUEST_WORK_TARGET, true);
    format!(
        "if command -v rsync >/dev/null 2>&1; then rsync -a --delete {RSYNC_EXCLUDES} {GUEST_SANDBOX_WORKDIR}/ {GUEST_WORK_TARGET}/; \
         else {fallback}; fi"
    )
}

fn sync_work_to_guest_script() -> String {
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
}
