//! Phần Linux của `windagent-guestd`: spawn tiến trình/PTY, waitpid +
//! timeout, gửi tín hiệu, inotify đệ quy, `SyncCopy`, `Health`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::CString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::path::{Component, Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use windagent_guestd_proto::{
    ErrorCode, ExitInfo, HealthInfo, OpError, PtySize, Signal, SpawnRequest, Stream,
    SyncCopyRequest, SyncCopyResult, valid_relative_path,
};

use crate::backend::{Backend, ExecObserver, WatchObserver};
use crate::sync_copy::{CopyOutcome, SyncCopyFs, run_sync_copy};

/// Giới hạn byte chờ trong hàng đợi ghi stdin/PTY của mỗi exec.
const MAX_PENDING_STDIN_BYTES: usize = 1024 * 1024;

struct ExecIo {
    master: Option<File>,
}

enum StdinWrite {
    Data(Vec<u8>),
    Close,
}

struct StdinQueueState {
    queued: VecDeque<StdinWrite>,
    pending_bytes: usize,
    accepting: bool,
    writer_done: bool,
    writer_error: Option<String>,
}

/// Hàng đợi ghi stdin/PTY của một exec: vòng đọc kết nối chỉ đẩy dữ liệu vào
/// đây rồi trả lời ngay, một luồng riêng thực hiện ghi (có thể chặn).
struct StdinQueue {
    state: Mutex<StdinQueueState>,
    ready: Condvar,
}

impl StdinQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(StdinQueueState {
                queued: VecDeque::new(),
                pending_bytes: 0,
                accepting: true,
                writer_done: false,
                writer_error: None,
            }),
            ready: Condvar::new(),
        }
    }

    fn enqueue(&self, data: &[u8], close: bool) -> Result<(), OpError> {
        let mut state = lock(&self.state);
        if let Some(error) = &state.writer_error {
            return Err(backend_error(
                ErrorCode::Internal,
                format!("ghi stdin lỗi trước đó: {error}"),
            ));
        }
        if state.writer_done || !state.accepting {
            return Err(backend_error(
                ErrorCode::InvalidArgument,
                "stdin của exec đã đóng".to_string(),
            ));
        }
        if state.pending_bytes.saturating_add(data.len()) > MAX_PENDING_STDIN_BYTES {
            return Err(backend_error(
                ErrorCode::Busy,
                format!(
                    "hàng đợi ghi stdin đã đầy (tối đa {MAX_PENDING_STDIN_BYTES} byte đang chờ)"
                ),
            ));
        }
        if !data.is_empty() {
            state.queued.push_back(StdinWrite::Data(data.to_vec()));
            state.pending_bytes += data.len();
        }
        if close {
            state.queued.push_back(StdinWrite::Close);
            state.accepting = false;
        }
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    fn stop(&self) {
        let mut state = lock(&self.state);
        state.accepting = false;
        state.queued.clear();
        state.pending_bytes = 0;
        self.ready.notify_all();
    }

    fn finish(&self, error: Option<String>) {
        let mut state = lock(&self.state);
        state.accepting = false;
        state.writer_done = true;
        state.pending_bytes = 0;
        if error.is_some() {
            state.writer_error = error;
        }
        self.ready.notify_all();
    }
}

enum StdinTarget {
    Pipe(Option<ChildStdin>),
    Pty(File),
}

impl StdinTarget {
    fn write_all(&mut self, data: &[u8]) -> io::Result<()> {
        match self {
            StdinTarget::Pipe(stdin) => match stdin.as_mut() {
                Some(stdin) => stdin.write_all(data),
                None => Err(io::Error::new(io::ErrorKind::InvalidInput, "stdin đã đóng")),
            },
            StdinTarget::Pty(master) => master.write_all(data),
        }
    }

    fn close(&mut self) -> io::Result<()> {
        match self {
            // Đóng pipe => tiến trình đọc stdin thấy EOF.
            StdinTarget::Pipe(stdin) => {
                *stdin = None;
                Ok(())
            }
            // PTY không có nửa ống stdin riêng; gửi Ctrl-D để báo EOF.
            StdinTarget::Pty(master) => master.write_all(&[0x04]),
        }
    }
}

fn spawn_stdin_writer(queue: Arc<StdinQueue>, mut target: StdinTarget) {
    thread::spawn(move || {
        let mut error = None;
        loop {
            let next = {
                let mut state = lock(&queue.state);
                loop {
                    if let Some(item) = state.queued.pop_front() {
                        break Some(item);
                    }
                    if !state.accepting {
                        break None;
                    }
                    state = match queue.ready.wait(state) {
                        Ok(guard) => guard,
                        Err(poisoned) => poisoned.into_inner(),
                    };
                }
            };
            let Some(item) = next else {
                break;
            };
            match item {
                StdinWrite::Data(data) => {
                    let result = target.write_all(&data);
                    {
                        let mut state = lock(&queue.state);
                        state.pending_bytes = state.pending_bytes.saturating_sub(data.len());
                    }
                    if let Err(e) = result {
                        error = Some(format!("ghi stdin: {e}"));
                        break;
                    }
                }
                StdinWrite::Close => {
                    if let Err(e) = target.close() {
                        error = Some(format!("gửi EOF stdin: {e}"));
                    }
                    break;
                }
            }
        }
        queue.finish(error);
    });
}

struct ExecHandle {
    pgid: i32,
    io: Arc<Mutex<ExecIo>>,
    stdin: Option<Arc<StdinQueue>>,
}

impl Drop for ExecHandle {
    fn drop(&mut self) {
        if let Some(queue) = &self.stdin {
            queue.stop();
        }
    }
}

struct LinuxWatch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    flush: Arc<WatchFlush>,
}

/// Rào chắn đồng bộ giữa `DrainChanges` và luồng đọc inotify: `requested`
/// tăng mỗi lần drain, luồng đặt `completed` khi đã đọc cạn hàng đợi (EAGAIN)
/// sau thời điểm yêu cầu, tức mọi sự kiện có trước drain đã vào tập dirty.
#[derive(Default)]
struct WatchFlush {
    state: Mutex<(u64, u64)>,
    done: Condvar,
}

/// Thời gian chờ tối đa của rào chắn (luồng watch bị kẹt thì vẫn trả lời).
const WATCH_FLUSH_TIMEOUT: Duration = Duration::from_millis(500);

impl WatchFlush {
    fn requested(&self) -> u64 {
        lock(&self.state).0
    }

    fn complete(&self, generation: u64) {
        let mut state = lock(&self.state);
        if state.1 < generation {
            state.1 = generation;
            self.done.notify_all();
        }
    }

    fn wait(&self) {
        let mut state = lock(&self.state);
        state.0 += 1;
        let target = state.0;
        let deadline = Instant::now() + WATCH_FLUSH_TIMEOUT;
        while state.1 < target {
            let now = Instant::now();
            if now >= deadline {
                return;
            }
            state = match self.done.wait_timeout(state, deadline - now) {
                Ok((guard, _)) => guard,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
    }
}

pub struct LinuxBackend {
    next_exec: AtomicU64,
    execs: Arc<Mutex<HashMap<String, ExecHandle>>>,
    watches: Mutex<HashMap<String, LinuxWatch>>,
    started: Instant,
}

fn backend_error(code: ErrorCode, message: impl Into<String>) -> OpError {
    OpError {
        code,
        message: message.into(),
    }
}

impl Default for LinuxBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl LinuxBackend {
    pub fn new() -> Self {
        Self {
            next_exec: AtomicU64::new(1),
            execs: Arc::new(Mutex::new(HashMap::new())),
            watches: Mutex::new(HashMap::new()),
            started: Instant::now(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn set_cloexec(fd: libc::c_int) {
    unsafe {
        libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
    }
}

fn dup_fd(fd: libc::c_int) -> io::Result<File> {
    let d = unsafe { libc::dup(fd) };
    if d < 0 {
        return Err(io::Error::last_os_error());
    }
    set_cloexec(d);
    // SAFETY: d là fd hợp lệ vừa dup và giờ thuộc sở hữu của File.
    Ok(unsafe { File::from_raw_fd(d) })
}

fn build_command(request: &SpawnRequest) -> Command {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c").arg(&request.command);
    // Thông tin kết nối của daemon (có token phiên) không bao giờ lọt vào
    // môi trường của lệnh agent.
    for name in [
        windagent_guestd_proto::ENV_ADDR,
        windagent_guestd_proto::ENV_TOKEN,
        windagent_guestd_proto::ENV_SESSION,
    ] {
        cmd.env_remove(name);
    }
    if !request.cwd.is_empty() {
        cmd.current_dir(&request.cwd);
    }
    for (k, v) in &request.env {
        cmd.env(k, v);
    }
    cmd
}

fn spawn_error(e: io::Error) -> OpError {
    let code = match e.kind() {
        io::ErrorKind::InvalidInput | io::ErrorKind::NotFound => ErrorCode::InvalidArgument,
        _ => ErrorCode::Internal,
    };
    backend_error(code, format!("không chạy được lệnh: {e}"))
}

fn pump_reader(mut source: File, exec_id: String, stream: Stream, observer: Arc<dyn ExecObserver>) {
    let mut buf = [0u8; 64 * 1024];
    loop {
        match source.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => observer.output(&exec_id, stream, &buf[..n]),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
}

fn spawn_reader_pipe<R: Read + Send + 'static>(
    mut source: R,
    exec_id: String,
    stream: Stream,
    observer: Arc<dyn ExecObserver>,
) -> JoinHandle<()> {
    thread::spawn(move || {
        let mut buf = [0u8; 64 * 1024];
        loop {
            match source.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => observer.output(&exec_id, stream, &buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

enum WaitResult {
    Status(libc::c_int),
    Failed,
}

/// Chờ tiến trình bằng `waitpid`, áp timeout: SIGTERM cả group rồi sau 2 s
/// SIGKILL. Trả `(kết quả chờ, timed_out)`.
fn supervise_process(pid: i32, timeout_ms: Option<u64>, started: Instant) -> (WaitResult, bool) {
    let timeout = timeout_ms.map(Duration::from_millis);
    let mut term_sent = false;
    let mut kill_sent = false;
    let mut kill_deadline: Option<Instant> = None;

    loop {
        let mut status: libc::c_int = 0;
        let r = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
        if r == pid {
            return (WaitResult::Status(status), term_sent);
        }
        if r < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            eprintln!("[guestd] waitpid({pid}) lỗi: {err}");
            return (WaitResult::Failed, term_sent);
        }

        let now = Instant::now();
        if !term_sent {
            if let Some(to) = timeout
                && started.elapsed() >= to
            {
                unsafe {
                    libc::killpg(pid, libc::SIGTERM);
                }
                term_sent = true;
                kill_deadline = Some(now + Duration::from_secs(2));
            }
        } else if !kill_sent
            && let Some(deadline) = kill_deadline
            && now >= deadline
        {
            unsafe {
                libc::killpg(pid, libc::SIGKILL);
            }
            kill_sent = true;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn exit_info_from_wait(result: WaitResult, timed_out: bool, duration_ms: u64) -> ExitInfo {
    match result {
        WaitResult::Status(status) => {
            let (code, signal) = if libc::WIFEXITED(status) {
                (Some(libc::WEXITSTATUS(status)), None)
            } else if libc::WIFSIGNALED(status) {
                (None, Some(libc::WTERMSIG(status)))
            } else {
                (None, None)
            };
            ExitInfo {
                code,
                signal,
                duration_ms,
                timed_out,
            }
        }
        WaitResult::Failed => ExitInfo {
            code: None,
            signal: None,
            duration_ms,
            timed_out,
        },
    }
}

impl Backend for LinuxBackend {
    fn new_exec_id(&self) -> String {
        let n = self.next_exec.fetch_add(1, Ordering::SeqCst);
        let mut b = [0u8; 3];
        if File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut b))
            .is_err()
        {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0);
            let mixed = nanos ^ ((std::process::id() as u64) << 32) ^ n;
            b = [
                (mixed & 0xff) as u8,
                ((mixed >> 8) & 0xff) as u8,
                ((mixed >> 16) & 0xff) as u8,
            ];
        }
        format!("e-{n}-{:02x}{:02x}{:02x}", b[0], b[1], b[2])
    }

    fn spawn(
        &self,
        exec_id: &str,
        request: &SpawnRequest,
        observer: Arc<dyn ExecObserver>,
    ) -> Result<u32, OpError> {
        let started = Instant::now();
        let timeout_ms = request.timeout_ms;

        if let Some(size) = request.pty {
            let (child, master, reader_master, writer_master) = spawn_pty(request, size)?;
            let pid = child.id() as i32;
            let io = Arc::new(Mutex::new(ExecIo {
                master: Some(master),
            }));
            let stdin = Arc::new(StdinQueue::new());
            spawn_stdin_writer(Arc::clone(&stdin), StdinTarget::Pty(writer_master));
            lock(&self.execs).insert(
                exec_id.to_string(),
                ExecHandle {
                    pgid: pid,
                    io,
                    stdin: Some(stdin),
                },
            );

            let reader_handle = {
                let exec_id = exec_id.to_string();
                let observer = observer.clone();
                thread::spawn(move || pump_reader(reader_master, exec_id, Stream::Stdout, observer))
            };

            let execs = Arc::clone(&self.execs);
            let id = exec_id.to_string();
            let obs = observer;
            thread::spawn(move || {
                let (wait, timed_out) = supervise_process(pid, timeout_ms, started);
                let _ = reader_handle.join();
                let duration_ms = started.elapsed().as_millis() as u64;
                let info = exit_info_from_wait(wait, timed_out, duration_ms);
                obs.exited(&id, info);
                lock(&execs).remove(&id);
            });

            return Ok(pid as u32);
        }

        let mut cmd = build_command(request);
        if request.stdin {
            cmd.stdin(Stdio::piped());
        } else {
            cmd.stdin(Stdio::null());
        }
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        // SAFETY: closure chỉ gọi setsid (async-signal-safe) sau fork.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let mut child = cmd.spawn().map_err(spawn_error)?;
        let pid = child.id() as i32;
        let child_stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let io = Arc::new(Mutex::new(ExecIo { master: None }));
        let stdin = child_stdin.map(|child_stdin| {
            let queue = Arc::new(StdinQueue::new());
            spawn_stdin_writer(Arc::clone(&queue), StdinTarget::Pipe(Some(child_stdin)));
            queue
        });
        lock(&self.execs).insert(
            exec_id.to_string(),
            ExecHandle {
                pgid: pid,
                io,
                stdin,
            },
        );

        let mut readers = Vec::new();
        if let Some(stdout) = stdout {
            readers.push(spawn_reader_pipe(
                stdout,
                exec_id.to_string(),
                Stream::Stdout,
                observer.clone(),
            ));
        }
        if let Some(stderr) = stderr {
            readers.push(spawn_reader_pipe(
                stderr,
                exec_id.to_string(),
                Stream::Stderr,
                observer.clone(),
            ));
        }

        let execs = Arc::clone(&self.execs);
        let id = exec_id.to_string();
        let obs = observer;
        thread::spawn(move || {
            let (wait, timed_out) = supervise_process(pid, timeout_ms, started);
            for h in readers {
                let _ = h.join();
            }
            let duration_ms = started.elapsed().as_millis() as u64;
            let info = exit_info_from_wait(wait, timed_out, duration_ms);
            obs.exited(&id, info);
            lock(&execs).remove(&id);
        });

        Ok(pid as u32)
    }

    fn write_stdin(&self, exec_id: &str, data: &[u8], close: bool) -> Result<(), OpError> {
        let queue = {
            let execs = lock(&self.execs);
            let Some(handle) = execs.get(exec_id) else {
                return Err(backend_error(
                    ErrorCode::NotFound,
                    format!("không có exec '{exec_id}'"),
                ));
            };
            handle.stdin.clone()
        };
        let Some(queue) = queue else {
            return Err(backend_error(
                ErrorCode::InvalidArgument,
                format!("exec '{exec_id}' không mở stdin"),
            ));
        };
        queue.enqueue(data, close)
    }

    fn signal(&self, exec_id: &str, signal: Signal) -> Result<(), OpError> {
        let pgid = {
            let execs = lock(&self.execs);
            match execs.get(exec_id) {
                Some(h) => h.pgid,
                None => {
                    return Err(backend_error(
                        ErrorCode::NotFound,
                        format!("không có exec '{exec_id}'"),
                    ));
                }
            }
        };
        let sig = match signal {
            Signal::Int => libc::SIGINT,
            Signal::Term => libc::SIGTERM,
            Signal::Kill => libc::SIGKILL,
        };
        let rc = unsafe { libc::killpg(pgid, sig) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            return Err(backend_error(
                ErrorCode::Internal,
                format!("không gửi được tín hiệu: {err}"),
            ));
        }
        Ok(())
    }

    fn resize(&self, exec_id: &str, size: PtySize) -> Result<(), OpError> {
        let io = {
            let execs = lock(&self.execs);
            let Some(handle) = execs.get(exec_id) else {
                return Err(backend_error(
                    ErrorCode::NotFound,
                    format!("không có exec '{exec_id}'"),
                ));
            };
            Arc::clone(&handle.io)
        };
        let guard = lock(&io);
        let Some(master) = guard.master.as_ref() else {
            return Err(backend_error(
                ErrorCode::InvalidArgument,
                format!("exec '{exec_id}' không dùng PTY"),
            ));
        };
        let ws = libc::winsize {
            ws_row: size.rows,
            ws_col: size.cols,
            ws_xpixel: 0,
            ws_ypixel: 0,
        };
        let rc = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &ws) };
        if rc != 0 {
            return Err(backend_error(
                ErrorCode::Internal,
                format!("không đổi kích thước PTY: {}", io::Error::last_os_error()),
            ));
        }
        Ok(())
    }

    fn watch_start(
        &self,
        watch_id: &str,
        root: &str,
        exclude_dirs: &[String],
        observer: Arc<dyn WatchObserver>,
    ) -> Result<(), OpError> {
        let root_path = PathBuf::from(root);
        let meta = fs::metadata(&root_path).map_err(|e| {
            let code = if e.kind() == io::ErrorKind::NotFound {
                ErrorCode::NotFound
            } else {
                ErrorCode::InvalidArgument
            };
            backend_error(code, format!("không đọc được root watch '{root}': {e}"))
        })?;
        if !meta.is_dir() {
            return Err(backend_error(
                ErrorCode::InvalidArgument,
                format!("root watch không phải thư mục: '{root}'"),
            ));
        }

        let exclude: HashSet<String> = exclude_dirs.iter().cloned().collect();
        let stop = Arc::new(AtomicBool::new(false));

        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            // Không tạo được inotify: báo overflow để host đồng bộ toàn cây.
            observer.overflow(watch_id);
            let flush = Arc::new(WatchFlush::default());
            flush.complete(u64::MAX);
            lock(&self.watches).insert(
                watch_id.to_string(),
                LinuxWatch {
                    stop,
                    thread: None,
                    flush,
                },
            );
            return Ok(());
        }

        let mut wd_map: HashMap<i32, String> = HashMap::new();
        let mut ignored = Vec::new();
        add_dir_watch(
            fd,
            &root_path,
            "",
            &exclude,
            &mut wd_map,
            &observer,
            watch_id,
            false,
            &mut ignored,
        );

        let flush = Arc::new(WatchFlush::default());
        let thread_flush = Arc::clone(&flush);
        let thread_stop = Arc::clone(&stop);
        let thread_observer = observer;
        let thread_watch_id = watch_id.to_string();
        let thread_root = root_path;
        let handle = thread::spawn(move || {
            watch_loop(
                fd,
                thread_root,
                wd_map,
                exclude,
                thread_watch_id,
                thread_observer,
                thread_stop,
                &thread_flush,
            );
            // Luồng đã dừng: không để drain nào chờ nữa.
            thread_flush.complete(u64::MAX);
            unsafe {
                libc::close(fd);
            }
        });

        lock(&self.watches).insert(
            watch_id.to_string(),
            LinuxWatch {
                stop,
                thread: Some(handle),
                flush,
            },
        );
        Ok(())
    }

    fn watch_stop(&self, watch_id: &str) -> Result<(), OpError> {
        let watch = lock(&self.watches).remove(watch_id);
        let Some(mut watch) = watch else {
            return Err(backend_error(
                ErrorCode::NotFound,
                format!("không có watch '{watch_id}'"),
            ));
        };
        watch.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = watch.thread.take() {
            let _ = handle.join();
        }
        Ok(())
    }

    fn watch_flush(&self, watch_id: &str) {
        let flush = lock(&self.watches)
            .get(watch_id)
            .map(|watch| Arc::clone(&watch.flush));
        if let Some(flush) = flush {
            flush.wait();
        }
    }

    fn sync_copy(&self, request: &SyncCopyRequest) -> SyncCopyResult {
        run_sync_copy(request, &LinuxSyncFs)
    }

    fn health(&self, running_execs: u32) -> HealthInfo {
        let uptime_ms = fs::read_to_string("/proc/uptime")
            .ok()
            .and_then(|s| parse_uptime_ms(&s))
            .unwrap_or_else(|| self.started.elapsed().as_millis() as u64);
        let (mem_total_kib, mem_available_kib) = fs::read_to_string("/proc/meminfo")
            .map(|s| parse_meminfo(&s))
            .unwrap_or((0, 0));
        let load1_x100 = fs::read_to_string("/proc/loadavg")
            .map(|s| parse_load1_x100(&s))
            .unwrap_or(0);
        let online_cpus = fs::read_to_string("/sys/devices/system/cpu/online")
            .map(|s| parse_online_cpus(&s))
            .unwrap_or(0);
        let online_cpus = if online_cpus == 0 {
            thread::available_parallelism()
                .map(|n| n.get() as u32)
                .unwrap_or(1)
        } else {
            online_cpus
        };
        HealthInfo {
            uptime_ms,
            running_execs,
            mem_total_kib,
            mem_available_kib,
            load1_x100,
            online_cpus,
        }
    }
}

// ---------------------------------------------------------------- PTY

fn spawn_pty(
    request: &SpawnRequest,
    size: PtySize,
) -> Result<(std::process::Child, File, File, File), OpError> {
    let mut master_fd: libc::c_int = -1;
    let mut slave_fd: libc::c_int = -1;
    let ws = libc::winsize {
        ws_row: size.rows,
        ws_col: size.cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let rc = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null(),
            &ws,
        )
    };
    if rc != 0 {
        return Err(backend_error(
            ErrorCode::Internal,
            format!("openpty thất bại: {}", io::Error::last_os_error()),
        ));
    }
    set_cloexec(master_fd);
    set_cloexec(slave_fd);
    // SAFETY: master_fd/slave_fd vừa mở hợp lệ.
    let master = unsafe { File::from_raw_fd(master_fd) };
    let reader_master = match master.try_clone() {
        Ok(f) => f,
        Err(e) => {
            unsafe {
                libc::close(slave_fd);
            }
            return Err(backend_error(
                ErrorCode::Internal,
                format!("không nhân bản được fd pty: {e}"),
            ));
        }
    };
    let writer_master = match master.try_clone() {
        Ok(f) => f,
        Err(e) => {
            unsafe {
                libc::close(slave_fd);
            }
            return Err(backend_error(
                ErrorCode::Internal,
                format!("không nhân bản được fd pty: {e}"),
            ));
        }
    };

    let stdin_slave = dup_fd(slave_fd).map_err(|e| {
        unsafe {
            libc::close(slave_fd);
        }
        backend_error(ErrorCode::Internal, format!("dup slave pty: {e}"))
    })?;
    let stdout_slave = dup_fd(slave_fd).map_err(|e| {
        unsafe {
            libc::close(slave_fd);
        }
        backend_error(ErrorCode::Internal, format!("dup slave pty: {e}"))
    })?;
    let stderr_slave = dup_fd(slave_fd).map_err(|e| {
        unsafe {
            libc::close(slave_fd);
        }
        backend_error(ErrorCode::Internal, format!("dup slave pty: {e}"))
    })?;

    let mut cmd = build_command(request);
    cmd.stdin(Stdio::from(stdin_slave));
    cmd.stdout(Stdio::from(stdout_slave));
    cmd.stderr(Stdio::from(stderr_slave));
    // SAFETY: chỉ gọi setsid/ioctl (async-signal-safe) sau fork. `slave_fd`
    // vẫn mở trong tiến trình con tại thời điểm pre_exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(slave_fd, libc::TIOCSCTTY as _, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            unsafe {
                libc::close(slave_fd);
            }
            return Err(spawn_error(e));
        }
    };
    // Đóng bản slave phía cha (cmd + Stdio được drop cuối hàm) để reader
    // nhận EIO/EOF khi tiến trình con thoát.
    unsafe {
        libc::close(slave_fd);
    }
    drop(cmd);
    Ok((child, master, reader_master, writer_master))
}

// ---------------------------------------------------------------- watch

fn path_to_cstring(path: &Path) -> Option<CString> {
    CString::new(path.as_os_str().as_bytes()).ok()
}

fn join_rel(parent: &str, name: &str) -> String {
    if parent.is_empty() {
        name.to_string()
    } else {
        format!("{parent}/{name}")
    }
}

fn abs_from_rel(root: &Path, rel: &str) -> PathBuf {
    if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    }
}

#[allow(clippy::too_many_arguments)]
fn add_dir_watch(
    fd: libc::c_int,
    abs: &Path,
    rel: &str,
    exclude: &HashSet<String>,
    wd_map: &mut HashMap<i32, String>,
    observer: &Arc<dyn WatchObserver>,
    watch_id: &str,
    mark_existing: bool,
    out: &mut Vec<String>,
) {
    let Some(cpath) = path_to_cstring(abs) else {
        observer.overflow(watch_id);
        return;
    };
    let mask = libc::IN_CREATE
        | libc::IN_DELETE
        | libc::IN_MODIFY
        | libc::IN_CLOSE_WRITE
        | libc::IN_ATTRIB
        | libc::IN_MOVED_FROM
        | libc::IN_MOVED_TO
        | libc::IN_DELETE_SELF
        | libc::IN_MOVE_SELF
        | libc::IN_EXCL_UNLINK;
    let wd = unsafe { libc::inotify_add_watch(fd, cpath.as_ptr(), mask) };
    if wd < 0 {
        // Hết watch hoặc lỗi inotify: host nên đồng bộ toàn cây.
        observer.overflow(watch_id);
        return;
    }
    wd_map.insert(wd, rel.to_string());
    if mark_existing && !rel.is_empty() {
        out.push(rel.to_string());
    }

    let entries = match fs::read_dir(abs) {
        Ok(e) => e,
        Err(_) => {
            observer.overflow(watch_id);
            return;
        }
    };
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let name = name_os.to_string_lossy().to_string();
        if exclude.contains(&name) {
            continue;
        }
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let child_rel = join_rel(rel, &name);
        if mark_existing {
            out.push(child_rel.clone());
        }
        if file_type.is_dir() {
            add_dir_watch(
                fd,
                &entry.path(),
                &child_rel,
                exclude,
                wd_map,
                observer,
                watch_id,
                mark_existing,
                out,
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn watch_loop(
    fd: libc::c_int,
    root: PathBuf,
    mut wd_map: HashMap<i32, String>,
    exclude: HashSet<String>,
    watch_id: String,
    observer: Arc<dyn WatchObserver>,
    stop: Arc<AtomicBool>,
    flush: &WatchFlush,
) {
    let mut buf = [0u8; 16 * 1024];
    while !stop.load(Ordering::SeqCst) {
        // Thế hệ rào chắn đọc TRƯỚC read: EAGAIN sau đó nghĩa là mọi sự kiện
        // xếp hàng trước yêu cầu này đã được xử lý ở các vòng trước.
        let generation = flush.requested();
        let n = unsafe { libc::read(fd, buf.as_mut_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EAGAIN) {
                flush.complete(generation);
                thread::sleep(Duration::from_millis(25));
                continue;
            }
            if err.raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            observer.overflow(&watch_id);
            break;
        }
        if n == 0 {
            thread::sleep(Duration::from_millis(25));
            continue;
        }

        let bytes = &buf[..n as usize];
        let header_size = std::mem::size_of::<libc::inotify_event>();
        let mut offset = 0usize;
        let mut dirty: Vec<String> = Vec::new();

        while offset + header_size <= bytes.len() {
            // SAFETY: `bytes` đủ header_size byte tại `offset`; copy ra struct.
            let ev = unsafe {
                std::ptr::read_unaligned(bytes.as_ptr().add(offset) as *const libc::inotify_event)
            };
            let name_len = ev.len as usize;
            let name_start = offset + header_size;
            let name_end = name_start.saturating_add(name_len).min(bytes.len());
            let raw_name = &bytes[name_start.min(bytes.len())..name_end];
            let end = raw_name
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(raw_name.len());
            let name = String::from_utf8_lossy(&raw_name[..end]).to_string();
            offset = name_end;

            if ev.mask & libc::IN_Q_OVERFLOW != 0 {
                observer.overflow(&watch_id);
                continue;
            }
            if ev.mask & libc::IN_IGNORED != 0 {
                wd_map.remove(&ev.wd);
                continue;
            }
            let Some(dir_rel) = wd_map.get(&ev.wd).cloned() else {
                continue;
            };
            if !name.is_empty() && exclude.contains(&name) {
                continue;
            }

            let rel_path = if name.is_empty() {
                dir_rel.clone()
            } else {
                join_rel(&dir_rel, &name)
            };

            if ev.mask & (libc::IN_CREATE | libc::IN_MOVED_TO) != 0
                && ev.mask & libc::IN_ISDIR != 0
                && !name.is_empty()
            {
                let new_rel = join_rel(&dir_rel, &name);
                let abs = abs_from_rel(&root, &new_rel);
                let mut extra = Vec::new();
                add_dir_watch(
                    fd,
                    &abs,
                    &new_rel,
                    &exclude,
                    &mut wd_map,
                    &observer,
                    &watch_id,
                    true,
                    &mut extra,
                );
                dirty.extend(extra);
            }

            if !rel_path.is_empty() {
                dirty.push(rel_path);
            }
            if dirty.len() >= 256 {
                observer.paths_dirty(&watch_id, std::mem::take(&mut dirty));
            }
        }
        if !dirty.is_empty() {
            observer.paths_dirty(&watch_id, dirty);
        }
    }
}

// ---------------------------------------------------------------- health

fn parse_uptime_ms(text: &str) -> Option<u64> {
    let first = text.split_whitespace().next()?;
    let secs: f64 = first.parse().ok()?;
    if secs < 0.0 {
        return None;
    }
    Some((secs * 1000.0) as u64)
}

fn parse_meminfo(text: &str) -> (u64, u64) {
    let mut total = 0u64;
    let mut available = 0u64;
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:")
            && let Some(v) = rest.split_whitespace().next().and_then(|s| s.parse().ok())
        {
            total = v;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:")
            && let Some(v) = rest.split_whitespace().next().and_then(|s| s.parse().ok())
        {
            available = v;
        }
    }
    (total, available)
}

fn parse_load1_x100(text: &str) -> u32 {
    let Some(first) = text.split_whitespace().next() else {
        return 0;
    };
    let Ok(load) = first.parse::<f64>() else {
        return 0;
    };
    if load <= 0.0 {
        0
    } else {
        (load * 100.0).round().min(u32::MAX as f64) as u32
    }
}

fn parse_online_cpus(text: &str) -> u32 {
    let mut count = 0u32;
    for part in text.trim().split(',') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>())
                && end >= start
            {
                count = count.saturating_add(end - start + 1);
            }
        } else if part.parse::<u32>().is_ok() {
            count = count.saturating_add(1);
        }
    }
    count
}

// ---------------------------------------------------------------- sync_copy

struct LinuxSyncFs;

fn check_safe_parent(dst_root: &Path, rel: &str) -> Result<Option<PathBuf>, String> {
    let mut cur = dst_root.to_path_buf();
    let path = Path::new(rel);
    if let Some(parent) = path.parent() {
        for comp in parent.components() {
            let Component::Normal(name) = comp else {
                return Err("đường dẫn tương đối không hợp lệ".to_string());
            };
            cur.push(name);
            match fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(format!(
                        "thành phần cha '{}' là symlink, không ghi xuyên qua",
                        cur.display()
                    ));
                }
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    return Err(format!("'{}' không phải thư mục", cur.display()));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    return Ok(None);
                }
                Err(e) => {
                    return Err(format!("không kiểm tra được '{}': {e}", cur.display()));
                }
            }
        }
    }
    Ok(Some(dst_root.join(path)))
}

fn ensure_safe_parent_dir(dst_root: &Path, rel: &str) -> Result<PathBuf, String> {
    let mut cur = dst_root.to_path_buf();
    let path = Path::new(rel);
    if let Some(parent) = path.parent() {
        for comp in parent.components() {
            let Component::Normal(name) = comp else {
                return Err("đường dẫn tương đối không hợp lệ".to_string());
            };
            cur.push(name);
            match fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() => {
                    return Err(format!(
                        "thành phần cha '{}' là symlink, không ghi xuyên qua",
                        cur.display()
                    ));
                }
                Ok(m) if m.is_dir() => {}
                Ok(_) => {
                    return Err(format!("'{}' không phải thư mục", cur.display()));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&cur)
                        .map_err(|e| format!("không tạo được thư mục '{}': {e}", cur.display()))?;
                }
                Err(e) => {
                    return Err(format!("không kiểm tra được '{}': {e}", cur.display()));
                }
            }
        }
    }
    Ok(dst_root.join(path))
}

fn delete_at(dst_root: &Path, rel: &str) -> Result<(), String> {
    let Some(target) = check_safe_parent(dst_root, rel)? else {
        return Ok(());
    };
    match fs::symlink_metadata(&target) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
            fs::remove_dir_all(&target)
                .map_err(|e| format!("không xóa được thư mục '{}': {e}", target.display()))?;
        }
        Ok(_) => {
            fs::remove_file(&target)
                .map_err(|e| format!("không xóa được '{}': {e}", target.display()))?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("không kiểm tra được '{}': {e}", target.display())),
    }
    Ok(())
}

fn temp_sibling(parent: &Path, tag: &str) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    parent.join(format!(
        ".windagent-guestd-{}-{n}.{tag}",
        std::process::id()
    ))
}

fn replace_destination(tmp: &Path, dst: &Path) -> Result<(), String> {
    if let Ok(m) = fs::symlink_metadata(dst)
        && m.is_dir()
        && !m.file_type().is_symlink()
    {
        fs::remove_dir_all(dst).map_err(|e| format!("không thay được thư mục đích: {e}"))?;
    }
    fs::rename(tmp, dst).map_err(|e| format!("không đổi tên vào đích: {e}"))
}

impl SyncCopyFs for LinuxSyncFs {
    fn copy_path(
        &self,
        src_root: &Path,
        dst_root: &Path,
        rel: &str,
    ) -> Result<CopyOutcome, String> {
        if !valid_relative_path(rel) {
            return Err("đường dẫn tương đối không hợp lệ".to_string());
        }
        let src = src_root.join(rel);
        let meta = match fs::symlink_metadata(&src) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                // Nguồn không tồn tại → coi như xóa ở đích.
                delete_at(dst_root, rel)?;
                return Ok(CopyOutcome::DeletedMissing);
            }
            Err(e) => return Err(format!("không đọc được nguồn '{}': {e}", src.display())),
        };
        let dst = ensure_safe_parent_dir(dst_root, rel)?;
        let file_type = meta.file_type();

        if file_type.is_symlink() {
            let target =
                fs::read_link(&src).map_err(|e| format!("không đọc được symlink nguồn: {e}"))?;
            let parent = dst
                .parent()
                .ok_or_else(|| "đường dẫn đích không có thư mục cha".to_string())?;
            let tmp = temp_sibling(parent, "lnk");
            let _ = fs::remove_file(&tmp);
            symlink(&target, &tmp).map_err(|e| format!("không tạo được symlink tạm: {e}"))?;
            if let Err(e) = replace_destination(&tmp, &dst) {
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
            return Ok(CopyOutcome::Copied);
        }

        if file_type.is_dir() {
            let mode = meta.mode() & 0o7777;
            match fs::symlink_metadata(&dst) {
                Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
                    let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(mode));
                }
                Ok(_) => {
                    replace_destination_type_remove(&dst)?;
                    fs::create_dir(&dst)
                        .map_err(|e| format!("không tạo được thư mục đích: {e}"))?;
                    let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(mode));
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    fs::create_dir(&dst)
                        .map_err(|e| format!("không tạo được thư mục đích: {e}"))?;
                    let _ = fs::set_permissions(&dst, fs::Permissions::from_mode(mode));
                }
                Err(e) => return Err(format!("không kiểm tra được đích: {e}")),
            }
            return Ok(CopyOutcome::Copied);
        }

        if !file_type.is_file() {
            return Err("loại tệp nguồn không được hỗ trợ".to_string());
        }

        let mut src_file = File::open(&src)
            .map_err(|e| format!("không mở được nguồn '{}': {e}", src.display()))?;
        let parent = dst
            .parent()
            .ok_or_else(|| "đường dẫn đích không có thư mục cha".to_string())?;
        let tmp = temp_sibling(parent, "tmp");
        let mode = meta.mode() & 0o7777;
        let mut tmp_file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)
            .map_err(|e| format!("không tạo được tệp tạm: {e}"))?;
        if let Err(e) = io::copy(&mut src_file, &mut tmp_file) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("không chép được nội dung: {e}"));
        }
        if let Err(e) = tmp_file.set_permissions(fs::Permissions::from_mode(mode)) {
            let _ = fs::remove_file(&tmp);
            return Err(format!("không đặt được mode: {e}"));
        }
        drop(tmp_file);
        if let Err(e) = replace_destination(&tmp, &dst) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(CopyOutcome::Copied)
    }

    fn delete_path(&self, dst_root: &Path, rel: &str) -> Result<(), String> {
        if !valid_relative_path(rel) {
            return Err("đường dẫn tương đối không hợp lệ".to_string());
        }
        delete_at(dst_root, rel)
    }
}

fn replace_destination_type_remove(dst: &Path) -> Result<(), String> {
    match fs::symlink_metadata(dst) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => {
            fs::remove_dir_all(dst).map_err(|e| format!("không xóa được thư mục đích cũ: {e}"))
        }
        Ok(_) => fs::remove_file(dst).map_err(|e| format!("không xóa được đích cũ: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("không kiểm tra được đích cũ: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{Receiver, Sender, channel};

    use windagent_guestd_proto::{ExecState, Reply};

    use crate::core::Core;

    #[derive(Debug)]
    enum Obs {
        Output(Stream, Vec<u8>),
        Exit(ExitInfo),
    }

    struct TestObserver {
        tx: Sender<Obs>,
    }

    impl ExecObserver for TestObserver {
        fn output(&self, _exec_id: &str, stream: Stream, bytes: &[u8]) {
            let _ = self.tx.send(Obs::Output(stream, bytes.to_vec()));
        }

        fn exited(&self, _exec_id: &str, exit: ExitInfo) {
            let _ = self.tx.send(Obs::Exit(exit));
        }
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            static N: AtomicU64 = AtomicU64::new(1);
            let n = N.fetch_add(1, Ordering::SeqCst);
            let path = std::env::temp_dir().join(format!(
                "windagent-guestd-test-{}-{}-{n}",
                std::process::id(),
                tag
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("tạo thư mục tạm");
            Self { path }
        }

        fn path_str(&self) -> String {
            self.path.to_string_lossy().to_string()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn request(command: &str, cwd: &str) -> SpawnRequest {
        SpawnRequest {
            request_id: "r-test".into(),
            command: command.into(),
            cwd: cwd.into(),
            env: vec![("WA_TEST".into(), "1".into())],
            stdin: false,
            pty: None,
            timeout_ms: None,
            tag: None,
        }
    }

    fn observe_with_timeout(
        backend: &LinuxBackend,
        exec_id: &str,
        request: &SpawnRequest,
    ) -> (u32, Receiver<Obs>) {
        let (tx, rx) = channel();
        let obs: Arc<dyn ExecObserver> = Arc::new(TestObserver { tx });
        let pid = backend.spawn(exec_id, request, obs).expect("spawn");
        (pid, rx)
    }

    fn collect_until_exit(
        rx: &Receiver<Obs>,
        timeout: Duration,
    ) -> (Vec<(Stream, Vec<u8>)>, ExitInfo) {
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "hết giờ chờ exec kết thúc");
            match rx.recv_timeout(left).expect("nhận sự kiện exec") {
                Obs::Output(s, b) => out.push((s, b)),
                Obs::Exit(e) => return (out, e),
            }
        }
    }

    fn stdout_text(chunks: &[(Stream, Vec<u8>)]) -> String {
        let mut bytes = Vec::new();
        for (stream, chunk) in chunks {
            if *stream == Stream::Stdout {
                bytes.extend_from_slice(chunk);
            }
        }
        String::from_utf8_lossy(&bytes).to_string()
    }

    #[test]
    fn exec_id_dung_dinh_dang() {
        let backend = LinuxBackend::new();
        let a = backend.new_exec_id();
        let b = backend.new_exec_id();
        assert_ne!(a, b);
        for id in [&a, &b] {
            let parts: Vec<&str> = id.split('-').collect();
            assert_eq!(parts.len(), 3, "{id}");
            assert_eq!(parts[0], "e");
            assert!(parts[1].parse::<u64>().is_ok(), "{id}");
            assert_eq!(parts[2].len(), 6, "{id}");
            assert!(parts[2].chars().all(|c| c.is_ascii_hexdigit()), "{id}");
        }
    }

    #[test]
    fn spawn_echo_va_exit_code() {
        let backend = LinuxBackend::new();
        let tmp = TempDir::new("echo");
        let req = request("echo hi; echo err >&2; exit 0", &tmp.path_str());
        let (_pid, rx) = observe_with_timeout(&backend, "e-1-aaaaaa", &req);
        let (out, exit) = collect_until_exit(&rx, Duration::from_secs(5));
        assert!(stdout_text(&out).contains("hi"));
        assert!(
            out.iter()
                .any(|(s, b)| *s == Stream::Stderr && String::from_utf8_lossy(b).contains("err"))
        );
        assert_eq!(exit.code, Some(0));
        assert_eq!(exit.signal, None);
        assert!(!exit.timed_out);

        let req = request("exit 7", &tmp.path_str());
        let (_pid, rx) = observe_with_timeout(&backend, "e-2-bbbbbb", &req);
        let (_, exit) = collect_until_exit(&rx, Duration::from_secs(5));
        assert_eq!(exit.code, Some(7));
    }

    #[test]
    fn spawn_stdin_ghi_va_dong() {
        let backend = LinuxBackend::new();
        let tmp = TempDir::new("stdin");
        let mut req = request("read line; echo got:$line", &tmp.path_str());
        req.stdin = true;
        let (_pid, rx) = observe_with_timeout(&backend, "e-3-cccccc", &req);
        backend
            .write_stdin("e-3-cccccc", b"abc\n", true)
            .expect("ghi stdin");
        let (out, exit) = collect_until_exit(&rx, Duration::from_secs(5));
        assert_eq!(stdout_text(&out), "got:abc\n");
        assert_eq!(exit.code, Some(0));
    }

    #[test]
    fn ghi_stdin_lon_khong_chan_dispatch_va_request_khac() {
        use windagent_guestd_proto::{Frame, FrameDecoder, Op, OpResult, Reply};

        let core = Arc::new(Core::new());
        let backend: Arc<dyn Backend> = Arc::new(LinuxBackend::new());
        let (tx, rx) = channel();
        let conn_id = core.register_connection(tx);
        let tmp = TempDir::new("stdin-nonblock");
        let mut req = request("exec sleep 30", &tmp.path_str());
        req.stdin = true;

        let drain = |rx: &Receiver<Vec<u8>>| -> Vec<(Frame, Vec<u8>)> {
            let mut decoder = FrameDecoder::new();
            let mut out = Vec::new();
            while let Ok(bytes) = rx.try_recv() {
                decoder.push(&bytes);
                while let Some(frame) = decoder.next_frame().expect("khung hợp lệ") {
                    out.push(frame);
                }
            }
            out
        };

        crate::dispatch::handle_request(&core, &backend, conn_id, 1, Op::Spawn(req), b"");
        let frames = drain(&rx);
        let exec_id = match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Spawned { exec_id, .. }),
                ..
            } => exec_id.clone(),
            other => panic!("không phải Spawned: {other:?}"),
        };

        // Tiến trình không đọc stdin: ghi 1 MiB phải trả lời ngay, không chặn
        // vòng dispatch để request khác (ListExecs) vẫn được phục vụ < 1 s.
        let payload = vec![b'x'; 1024 * 1024];
        let started = Instant::now();
        crate::dispatch::handle_request(
            &core,
            &backend,
            conn_id,
            2,
            Op::WriteStdin {
                exec_id: exec_id.clone(),
                close: false,
            },
            &payload,
        );
        let frames = drain(&rx);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "WriteStdin 1 MiB làm treo dispatch: {:?}",
            started.elapsed()
        );
        assert!(
            matches!(
                &frames[0].0,
                Frame::Response {
                    result: OpResult::Ok(Reply::Done),
                    ..
                }
            ),
            "mong đợi Done: {:?}",
            frames[0].0
        );

        let started = Instant::now();
        crate::dispatch::handle_request(&core, &backend, conn_id, 3, Op::ListExecs, b"");
        let frames = drain(&rx);
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "ListExecs bị chặn bởi ghi stdin: {:?}",
            started.elapsed()
        );
        match &frames[0].0 {
            Frame::Response {
                result: OpResult::Ok(Reply::Execs { execs }),
                ..
            } => assert!(execs.iter().any(|record| record.exec_id == exec_id)),
            other => panic!("không phải Execs: {other:?}"),
        }

        // Dọn tiến trình ngủ.
        crate::dispatch::handle_request(
            &core,
            &backend,
            conn_id,
            4,
            Op::Signal {
                exec_id,
                signal: Signal::Kill,
            },
            b"",
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if core
                .ledger_snapshot()
                .iter()
                .any(|record| matches!(record.state, ExecState::Exited(_)))
            {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn spawn_signal_va_timeout() {
        let backend = LinuxBackend::new();
        let tmp = TempDir::new("signal");
        let req = request("exec sleep 30", &tmp.path_str());
        let (_pid, rx) = observe_with_timeout(&backend, "e-4-dddddd", &req);
        thread::sleep(Duration::from_millis(50));
        backend
            .signal("e-4-dddddd", Signal::Term)
            .expect("gửi SIGTERM");
        let (_, exit) = collect_until_exit(&rx, Duration::from_secs(5));
        assert_eq!(exit.signal, Some(libc::SIGTERM));

        let mut req = request("exec sleep 30", &tmp.path_str());
        req.timeout_ms = Some(150);
        let (_pid, rx) = observe_with_timeout(&backend, "e-5-eeeeee", &req);
        let (_, exit) = collect_until_exit(&rx, Duration::from_secs(5));
        assert!(exit.timed_out);
        assert!(exit.duration_ms < 3000);
    }

    #[test]
    fn spawn_pty_tty_la_dev_pts() {
        let backend = LinuxBackend::new();
        let tmp = TempDir::new("pty");
        let mut req = request("tty", &tmp.path_str());
        req.pty = Some(PtySize { rows: 24, cols: 80 });
        let (_pid, rx) = observe_with_timeout(&backend, "e-6-ffffff", &req);
        // Resize trên PTY đang chạy (có thể đã thoát - chỉ cần không panic).
        let _ = backend.resize(
            "e-6-ffffff",
            PtySize {
                rows: 30,
                cols: 100,
            },
        );
        let (out, exit) = collect_until_exit(&rx, Duration::from_secs(5));
        let text = stdout_text(&out);
        assert!(text.contains("/dev/pts/"), "tty trả về: {text:?}");
        assert_eq!(exit.code, Some(0));
    }

    fn wait_for_dirty(
        core: &Core,
        watch_id: &str,
        seen: &mut HashSet<String>,
        pred: impl Fn(&HashSet<String>) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some((paths, _)) = core.drain_watch(watch_id) {
                seen.extend(paths);
            }
            if pred(seen) {
                return;
            }
            thread::sleep(Duration::from_millis(30));
        }
        panic!("không thấy thay đổi mong đợi; đã thấy: {seen:?}");
    }

    #[test]
    fn watch_flush_dua_tep_vua_ghi_vao_drain_ngay() {
        let backend = LinuxBackend::new();
        let tmp = TempDir::new("flush");
        let core = Arc::new(Core::new());
        core.insert_watch("wf".into());
        let observer: Arc<dyn WatchObserver> = Arc::clone(&core) as Arc<dyn WatchObserver>;
        backend
            .watch_start("wf", &tmp.path_str(), &[], observer)
            .expect("watch_start");
        // Lặp nhiều lần: ghi rồi drain NGAY (không ngủ) như sync_after sau
        // khi exec thoát; rào chắn phải đưa tệp vào kết quả mọi lần.
        for round in 0..20 {
            let name = format!("f{round}.txt");
            fs::write(tmp.path.join(&name), b"x").unwrap();
            backend.watch_flush("wf");
            let (paths, overflow) = core.drain_watch("wf").expect("drain");
            assert!(!overflow, "không được overflow");
            assert!(
                paths.contains(&name),
                "vòng {round}: thiếu {name} trong {paths:?}"
            );
        }
        // Watch không tồn tại: flush trả về ngay.
        let started = Instant::now();
        backend.watch_flush("khong-co");
        assert!(started.elapsed() < Duration::from_millis(100));
        backend.watch_stop("wf").expect("watch_stop");
        // Sau stop, flush không chờ (watch đã bị gỡ).
        let started = Instant::now();
        backend.watch_flush("wf");
        assert!(started.elapsed() < Duration::from_millis(100));
    }

    #[test]
    fn watch_tao_sua_xoa_thu_muc_moi_va_exclude() {
        let backend = LinuxBackend::new();
        let tmp = TempDir::new("watch");
        let core = Arc::new(Core::new());
        core.insert_watch("w1".into());
        let observer: Arc<dyn WatchObserver> = Arc::clone(&core) as Arc<dyn WatchObserver>;
        backend
            .watch_start(
                "w1",
                &tmp.path_str(),
                &["node_modules".into(), "skip".into()],
                observer,
            )
            .expect("watch_start");

        let mut seen = HashSet::new();

        // Tạo tệp.
        fs::write(tmp.path.join("a.txt"), b"1").unwrap();
        wait_for_dirty(&core, "w1", &mut seen, |s| s.contains("a.txt"));

        // Sửa tệp.
        seen.clear();
        fs::write(tmp.path.join("a.txt"), b"22").unwrap();
        wait_for_dirty(&core, "w1", &mut seen, |s| s.contains("a.txt"));

        // Xóa tệp.
        seen.clear();
        fs::remove_file(tmp.path.join("a.txt")).unwrap();
        wait_for_dirty(&core, "w1", &mut seen, |s| s.contains("a.txt"));

        // Thư mục mới lồng nhau + tệp bên trong.
        seen.clear();
        fs::create_dir(tmp.path.join("sub")).unwrap();
        fs::write(tmp.path.join("sub/b.txt"), b"x").unwrap();
        wait_for_dirty(&core, "w1", &mut seen, |s| {
            s.contains("sub") && s.contains("sub/b.txt")
        });

        // Exclude ở mọi cấp.
        let before = {
            let (paths, _) = core.drain_watch("w1").unwrap_or_default();
            paths
        };
        assert!(before.iter().all(|p| !p.contains("node_modules")));
        fs::create_dir_all(tmp.path.join("sub/skip")).unwrap();
        fs::write(tmp.path.join("sub/skip/khong.txt"), b"x").unwrap();
        fs::create_dir_all(tmp.path.join("node_modules")).unwrap();
        fs::write(tmp.path.join("node_modules/y.js"), b"x").unwrap();
        thread::sleep(Duration::from_millis(250));
        let (paths, _) = core.drain_watch("w1").unwrap_or_default();
        assert!(
            paths
                .iter()
                .all(|p| !p.contains("node_modules") && !p.contains("/skip")),
            "lọt đường dẫn bị exclude: {paths:?}"
        );

        // Sau watch_stop của backend, thay đổi mới không còn được ghi nhận
        // (bỏ id khỏi Core là việc của dispatch, xem `Op::WatchStop`).
        backend.watch_stop("w1").expect("watch_stop");
        thread::sleep(Duration::from_millis(100));
        let _ = core.drain_watch("w1");
        fs::write(tmp.path.join("sau-stop.txt"), b"x").unwrap();
        thread::sleep(Duration::from_millis(250));
        let (after, _) = core.drain_watch("w1").unwrap_or_default();
        assert!(after.is_empty(), "watch đã dừng mà vẫn ghi nhận: {after:?}");
    }

    #[test]
    fn sync_copy_file_mode_symlink_khong_ghi_xuyen_symlink_va_xoa() {
        let tmp = TempDir::new("synccopy");
        let src = tmp.path.join("src");
        let dst = tmp.path.join("dst");
        let outside = tmp.path.join("outside");
        fs::create_dir_all(&src).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::create_dir_all(&outside).unwrap();

        fs::write(src.join("a.txt"), b"noi dung").unwrap();
        fs::set_permissions(src.join("a.txt"), fs::Permissions::from_mode(0o640)).unwrap();
        symlink("a.txt", src.join("link")).unwrap();

        let req = SyncCopyRequest {
            src_root: src.to_string_lossy().to_string(),
            dst_root: dst.to_string_lossy().to_string(),
            paths: vec!["a.txt".into(), "link".into()],
            delete: vec![],
        };
        let res = backend_sync_copy(&req);
        assert_eq!(res.copied, 2, "{res:?}");
        assert!(res.errors.is_empty(), "{res:?}");
        assert_eq!(fs::read(dst.join("a.txt")).unwrap(), b"noi dung");
        let meta = fs::metadata(dst.join("a.txt")).unwrap();
        assert_eq!(meta.mode() & 0o7777, 0o640);
        let link_meta = fs::symlink_metadata(dst.join("link")).unwrap();
        assert!(link_meta.file_type().is_symlink());
        assert_eq!(
            fs::read_link(dst.join("link")).unwrap(),
            PathBuf::from("a.txt")
        );

        // Nguồn không tồn tại → xóa ở đích (tính vào deleted).
        fs::write(dst.join("cu.txt"), b"old").unwrap();
        fs::write(src.join("moi.txt"), b"new").unwrap();
        let req = SyncCopyRequest {
            src_root: src.to_string_lossy().to_string(),
            dst_root: dst.to_string_lossy().to_string(),
            paths: vec!["cu.txt".into(), "moi.txt".into()],
            delete: vec!["khong-co".into(), "thu-muc".into()],
        };
        fs::create_dir_all(dst.join("thu-muc/con")).unwrap();
        let res = backend_sync_copy(&req);
        assert_eq!(res.copied, 1, "{res:?}");
        assert_eq!(res.deleted, 3, "{res:?}");
        assert!(!dst.join("cu.txt").exists());
        assert!(!dst.join("thu-muc").exists());
        assert_eq!(fs::read(dst.join("moi.txt")).unwrap(), b"new");

        // Đường dẫn đích có thành phần cha là symlink → lỗi, không ghi xuyên.
        symlink(&outside, dst.join("escape")).unwrap();
        fs::create_dir_all(src.join("escape")).unwrap();
        fs::write(src.join("escape/evil.txt"), b"xau").unwrap();
        let req = SyncCopyRequest {
            src_root: src.to_string_lossy().to_string(),
            dst_root: dst.to_string_lossy().to_string(),
            paths: vec!["escape/evil.txt".into()],
            delete: vec![],
        };
        let res = backend_sync_copy(&req);
        assert_eq!(res.copied, 0, "{res:?}");
        assert_eq!(res.errors.len(), 1, "{res:?}");
        assert_eq!(res.errors[0].0, "escape/evil.txt");
        assert!(!outside.join("evil.txt").exists());
    }

    fn backend_sync_copy(req: &SyncCopyRequest) -> SyncCopyResult {
        LinuxBackend::new().sync_copy(req)
    }

    #[test]
    fn parse_health_co_ban() {
        assert_eq!(parse_uptime_ms("123.45 67.89\n"), Some(123_450));
        let (total, avail) =
            parse_meminfo("MemTotal:       2048 kB\nMemFree: 1 kB\nMemAvailable:    1024 kB\n");
        assert_eq!((total, avail), (2048, 1024));
        assert_eq!(parse_load1_x100("0.55 0.10 0.05 1/100 1\n"), 55);
        assert_eq!(parse_online_cpus("0-3\n"), 4);
        assert_eq!(parse_online_cpus("0-2,4"), 4);
        assert_eq!(parse_online_cpus("0"), 1);
    }

    #[test]
    fn health_doc_duoc_trong_linux_that() {
        let backend = LinuxBackend::new();
        let info = backend.health(3);
        assert_eq!(info.running_execs, 3);
        assert!(info.uptime_ms > 0);
        assert!(info.online_cpus > 0);
        // Không assert giá trị máy cụ thể; chỉ cần parse không lỗi.
        let _ = (info.mem_total_kib, info.mem_available_kib, info.load1_x100);
    }

    // Giữ import ExecState/Reply có chủ đích: test này không cần network.
    #[test]
    fn dispatch_ldoi_vao_linux_backend_chay_that() {
        let core = Arc::new(Core::new());
        let backend: Arc<dyn Backend> = Arc::new(LinuxBackend::new());
        let (tx, rx) = channel();
        let conn_id = core.register_connection(tx);
        let tmp = TempDir::new("dispatch");
        let req = request("echo xong", &tmp.path_str());
        crate::dispatch::handle_request(
            &core,
            &backend,
            conn_id,
            1,
            windagent_guestd_proto::Op::Spawn(req),
            b"",
        );
        // Đọc Response Spawned.
        let mut dec = windagent_guestd_proto::FrameDecoder::new();
        let mut spawned_id = None;
        let mut got_exit = false;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline && !got_exit {
            if let Ok(bytes) = rx.recv_timeout(Duration::from_millis(100)) {
                dec.push(&bytes);
                while let Some((frame, _)) = dec.next_frame().expect("decode") {
                    match frame {
                        windagent_guestd_proto::Frame::Response {
                            result:
                                windagent_guestd_proto::OpResult::Ok(Reply::Spawned { exec_id, .. }),
                            ..
                        } => spawned_id = Some(exec_id),
                        windagent_guestd_proto::Frame::Event(
                            windagent_guestd_proto::Event::Exit { .. },
                        ) => got_exit = true,
                        _ => {}
                    }
                }
            }
        }
        let exec_id = spawned_id.expect("Spawned");
        assert!(got_exit, "exec {exec_id} chưa exit");
        // Ledger đã chuyển sang Exited.
        let recs = core.ledger_snapshot();
        assert!(recs.iter().any(|r| matches!(r.state, ExecState::Exited(_))));
    }
}
