//! Command execution inside a Job Object (DES-G3-032, SEC-G3-006), with the
//! restricted-token sandbox of DES-G4-070 and its persistent ACL grant.
//!
//! Git Bash, PowerShell (pwsh or Windows PowerShell) and cmd run with a scrubbed
//! environment. stdout and stderr are read incrementally into a combined head
//! (32 KiB) + tail (32 KiB) ring buffer and, up to 50 MiB, into the optional
//! [`OutputSink`]. Timeout or cancellation terminates the whole job.
//!
//! Decoding is UTF-8 lossy for all shells; an OEM code page fallback for cmd
//! is not implemented in M1 (output from modern tools is expected to be UTF-8).

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use windagent_platform::job::{self, CommandSpec, Job, JobLimits};
use windagent_platform::sandbox::{self, SandboxGrant};
use windagent_protocol::v3::{ContentRef, SandboxMode};

pub use windagent_policy::Shell;

pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
pub const MAX_TIMEOUT: Duration = Duration::from_secs(1800);
pub const ACTIVE_PROCESS_LIMIT: u32 = 64;
pub const JOB_MEMORY_LIMIT_BYTES: u64 = 4 * 1024 * 1024 * 1024;
pub const HEAD_BYTES: usize = 32 * 1024;
pub const TAIL_BYTES: usize = 32 * 1024;
pub const SINK_MAX_BYTES: usize = 50 * 1024 * 1024;
pub const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);

const POLL_INTERVAL: Duration = Duration::from_millis(25);
const DRAIN_TIMEOUT: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellFlavor {
    Bash,
    Pwsh,
    WindowsPowershell,
    Cmd,
}

impl ShellFlavor {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Pwsh => "pwsh",
            Self::WindowsPowershell => "powershell",
            Self::Cmd => "cmd",
        }
    }
}

/// Which sandbox backend actually ran the command (DES-G4-070/073).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxBackend {
    Restricted,
    JobOnly,
}

impl SandboxBackend {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Restricted => "restricted",
            Self::JobOnly => "job_only",
        }
    }
}

/// Per-run sandbox inputs. `RunSpec::new` leaves this as `None` (job_only) so
/// direct callers keep the M1 backend; `run_command` supplies the host
/// setting, which defaults to restricted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SandboxSpec {
    pub profile_root: PathBuf,
    /// Workspace (or worktree) root whose tree gets the persistent write grant.
    pub workspace_root: PathBuf,
    pub mode: SandboxMode,
    /// The user approved `network: true`; run job_only.
    pub network: bool,
    /// Test hook: force the restricted setup to fail and take the fallback.
    pub fail_restricted_for_test: bool,
}

/// One command run. `env_scrub` removes WindAgent and provider-key variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSpec {
    pub command: String,
    pub shell: Shell,
    pub cwd: PathBuf,
    pub timeout: Duration,
    pub env_scrub: bool,
    /// Job Object memory limit (SEC-G3-006 default is 4 GiB).
    pub job_memory_limit_bytes: u64,
    pub sandbox: Option<SandboxSpec>,
    /// Extra environment variables applied after the scrubbed environment and
    /// before sandbox preparation (e.g. `CARGO_TARGET_DIR` for orchestration
    /// workers, PH10).
    pub extra_env: Vec<(String, String)>,
    /// Chạy thẳng chương trình này với danh sách tham số, không qua shell
    /// (`command` chỉ còn để hiển thị). Trên Windows chỉ nhận `.exe`.
    pub direct: Option<(PathBuf, Vec<String>)>,
}

impl RunSpec {
    #[must_use]
    pub fn new(command: impl Into<String>, shell: Shell, cwd: impl Into<PathBuf>) -> Self {
        Self {
            command: command.into(),
            shell,
            cwd: cwd.into(),
            timeout: DEFAULT_TIMEOUT,
            env_scrub: true,
            job_memory_limit_bytes: JOB_MEMORY_LIMIT_BYTES,
            sandbox: None,
            extra_env: Vec::new(),
            direct: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunStatus {
    Exited { code: i32 },
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub status: RunStatus,
    pub shell: ShellFlavor,
    pub duration: Duration,
    pub exit_code: Option<i32>,
    pub head: String,
    pub tail: String,
    pub total_bytes: u64,
    /// True when the inline head+tail lost bytes or the sink overflowed 50 MiB.
    pub truncated: bool,
    pub content_ref: Option<ContentRef>,
    pub root_pid: u32,
    /// Which backend ran the command; the tool result and audit record it.
    pub backend: SandboxBackend,
    /// Why the restricted path was not used, when it fell back.
    pub sandbox_note: Option<String>,
    /// Time spent applying the workspace's first-time grant in this run.
    pub first_grant_ms: Option<u64>,
}

/// Latest output tail for streaming previews.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputPreview {
    pub tail: String,
    pub total_bytes: u64,
}

/// Storage for the full output (up to [`SINK_MAX_BYTES`]). The store crate
/// implements this over the CAS once it exists.
pub trait OutputSink: Send + Sync {
    fn put_large(&self, bytes: &[u8]) -> Result<ContentRef, ExecError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecError {
    Spawn(String),
    Platform(String),
    Io(String),
    Sink(String),
    Unsupported(String),
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(message) => write!(formatter, "failed to start command: {message}"),
            Self::Platform(message) => write!(formatter, "platform error: {message}"),
            Self::Io(message) => write!(formatter, "I/O error: {message}"),
            Self::Sink(message) => write!(formatter, "output sink error: {message}"),
            Self::Unsupported(message) => write!(formatter, "unsupported: {message}"),
        }
    }
}

impl std::error::Error for ExecError {}

struct Capture {
    head: Vec<u8>,
    tail: VecDeque<u8>,
    sink: Vec<u8>,
    total: u64,
    sink_truncated: bool,
}

impl Capture {
    fn new() -> Self {
        Self {
            head: Vec::with_capacity(HEAD_BYTES),
            tail: VecDeque::with_capacity(TAIL_BYTES),
            sink: Vec::new(),
            total: 0,
            sink_truncated: false,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        let head_room = HEAD_BYTES.saturating_sub(self.head.len());
        if head_room > 0 {
            self.head
                .extend_from_slice(&bytes[..head_room.min(bytes.len())]);
        }
        for byte in bytes {
            if self.tail.len() == TAIL_BYTES {
                self.tail.pop_front();
            }
            self.tail.push_back(*byte);
        }
        if !self.sink_truncated {
            let sink_room = SINK_MAX_BYTES.saturating_sub(self.sink.len());
            let take = sink_room.min(bytes.len());
            self.sink.extend_from_slice(&bytes[..take]);
            if take < bytes.len() {
                self.sink_truncated = true;
            }
        }
    }

    fn tail_string(&self) -> String {
        let bytes: Vec<u8> = self.tail.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }
}

fn pump(mut stream: std::fs::File, capture: Arc<Mutex<Capture>>, done: Arc<AtomicUsize>) {
    let mut buffer = [0u8; 16 * 1024];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => {
                if let Ok(mut capture) = capture.lock() {
                    capture.push(&buffer[..read]);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    done.fetch_add(1, Ordering::SeqCst);
}

/// Use Git for Windows' launcher, which puts its own Unix tools on PATH.
/// A bare bash.exe on Windows can be a WSL launcher outside the job boundary.
#[cfg_attr(not(windows), allow(dead_code))]
fn git_bash() -> Option<&'static PathBuf> {
    // Keep the prompt, policy check and execution on the same interpreter,
    // even if a tool installs Git during this host's lifetime.
    static BASH: OnceLock<Option<PathBuf>> = OnceLock::new();
    BASH.get_or_init(|| {
        let installed = ["ProgramW6432", "ProgramFiles", "ProgramFiles(x86)"]
            .into_iter()
            .filter_map(std::env::var_os)
            .map(|dir| PathBuf::from(dir).join("Git"))
            .chain(
                std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("Programs/Git")),
            );
        let path = std::env::var_os("PATH").unwrap_or_default();
        let portable = std::env::split_paths(&path)
            .filter(|dir| dir.is_absolute() && dir.join("git.exe").is_file())
            .filter_map(|dir| dir.parent().map(PathBuf::from));
        find_git_bash(installed.chain(portable))
    })
    .as_ref()
}

#[cfg_attr(not(windows), allow(dead_code))]
fn find_git_bash(roots: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    roots
        .into_iter()
        .filter(|root| root.is_absolute() && root.join("usr/bin/bash.exe").is_file())
        .map(|root| root.join("bin/bash.exe"))
        .find(|launcher| launcher.is_file())
}

#[must_use]
pub fn default_shell() -> Shell {
    #[cfg(not(windows))]
    {
        Shell::Bash
    }
    #[cfg(windows)]
    {
        if git_bash().is_some() {
            Shell::Bash
        } else {
            Shell::Pwsh
        }
    }
}

#[cfg(not(windows))]
fn resolve_shell(shell: Shell) -> Result<(PathBuf, ShellFlavor), ExecError> {
    match shell {
        Shell::Bash => {
            for candidate in ["/bin/bash", "/usr/bin/bash"] {
                let path = PathBuf::from(candidate);
                if path.is_file() {
                    return Ok((path, ShellFlavor::Bash));
                }
            }
            if let Some(path) = find_on_path("bash") {
                return Ok((path, ShellFlavor::Bash));
            }
            let fallback = PathBuf::from("/bin/sh");
            if fallback.is_file() {
                return Ok((fallback, ShellFlavor::Bash));
            }
            Err(ExecError::Spawn(
                "Không tìm thấy /bin/bash hoặc /bin/sh trong môi trường Linux guest.".to_string(),
            ))
        }
        Shell::Pwsh => Err(ExecError::Unsupported(
            "Môi trường Linux guest chỉ hỗ trợ shell bash; không hỗ trợ pwsh.".to_string(),
        )),
        Shell::Cmd => Err(ExecError::Unsupported(
            "Môi trường Linux guest chỉ hỗ trợ shell bash; không hỗ trợ cmd.".to_string(),
        )),
    }
}

#[cfg(windows)]
fn resolve_shell(shell: Shell) -> Result<(PathBuf, ShellFlavor), ExecError> {
    match shell {
        Shell::Bash => git_bash()
            .map(|path| (path.clone(), ShellFlavor::Bash))
            .ok_or_else(|| ExecError::Spawn(
                "Không tìm thấy Git Bash. Chọn shell pwsh hoặc cmd, hoặc cài Git for Windows rồi khởi động lại WindAgent.".to_string(),
            )),
        Shell::Pwsh => {
            if let Some(path) = find_on_path("pwsh.exe") {
                return Ok((path, ShellFlavor::Pwsh));
            }
            let path = system_directory()
                .map(|directory| directory.join(r"System32\WindowsPowerShell\v1.0\powershell.exe"))
                .filter(|candidate| candidate.is_file())
                .ok_or_else(|| {
                    ExecError::Spawn("neither pwsh.exe nor powershell.exe was found".to_string())
                })?;
            Ok((path, ShellFlavor::WindowsPowershell))
        }
        Shell::Cmd => {
            if let Some(path) = std::env::var_os("COMSPEC")
                .map(PathBuf::from)
                .filter(|candidate| candidate.is_file())
            {
                return Ok((path, ShellFlavor::Cmd));
            }
            let path = system_directory()
                .map(|directory| directory.join(r"System32\cmd.exe"))
                .filter(|candidate| candidate.is_file())
                .ok_or_else(|| ExecError::Spawn("cmd.exe was not found".to_string()))?;
            Ok((path, ShellFlavor::Cmd))
        }
    }
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|directory| directory.join(program))
        .find(|candidate| candidate.is_file())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn system_directory() -> Option<PathBuf> {
    std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
}

fn command_spec(spec: &RunSpec, program: PathBuf) -> CommandSpec {
    let is_posix_sh = program
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name == "sh");
    let command = CommandSpec::new(program).current_dir(&spec.cwd);
    match spec.shell {
        Shell::Bash if is_posix_sh => command.args(["-c", spec.command.as_str()]),
        Shell::Bash => command.args(["--noprofile", "--norc", "-c", "--", spec.command.as_str()]),
        Shell::Pwsh => command.args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            spec.command.as_str(),
        ]),
        // cmd.exe has its own quoting rules; the whole command is passed raw
        // inside the /c quotes so internal quotes and operators survive.
        Shell::Cmd => command.raw_args(format!("/d /s /c \"{}\"", spec.command)),
    }
}

/// `.bat`/`.cmd` bị Windows chuyển qua `cmd.exe`, nơi `&` và `%VAR%` trong
/// tham số được diễn giải lại; vì vậy chỉ nhận đúng `.exe`.
fn direct_spec(spec: &RunSpec, program: &Path, args: &[String]) -> Result<CommandSpec, ExecError> {
    let exe = program
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"));
    if !program.is_absolute() || (cfg!(windows) && !exe) {
        return Err(ExecError::Unsupported(format!(
            "chỉ chạy trực tiếp được tệp thực thi có đường dẫn tuyệt đối: {}",
            program.display()
        )));
    }
    Ok(CommandSpec::new(program.to_path_buf())
        .current_dir(&spec.cwd)
        .args(args.iter().map(String::as_str)))
}

pub fn is_scrubbed_variable(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    name.starts_with("WINDAGENT")
        || name.ends_with("_API_KEY")
        || name.starts_with("OPENROUTER")
        || name.starts_with("NVIDIA_API")
        || name.starts_with("ANTHROPIC")
        || name.starts_with("OPENAI")
        || name.ends_with("_TOKEN")
        || name.contains("_SECRET")
        || name.contains("PASSWORD")
        || name.ends_with("_PAT")
        || name == "DATABASE_URL"
        || name.starts_with("AWS_")
        || name.starts_with("AZURE_")
        || name.starts_with("GH_")
        || name.starts_with("GITHUB_")
        || name == "NPM_TOKEN"
}

/// Variables non-interactive Bash reads before running the command: `BASH_ENV`
/// is sourced and `BASH_FUNC_*` imports functions. Only `run_command` removes
/// them; MCP, LSP and external agents keep them, and `ENV=production` stays a
/// legal plain-value setting there.
fn is_bash_startup_variable(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    matches!(
        name.as_str(),
        "BASH_ENV" | "ENV" | "BASHOPTS" | "SHELLOPTS" | "CDPATH"
    ) || name.starts_with("BASH_FUNC_")
}

fn scrubbed_environment_from<I>(variables: I) -> Vec<(std::ffi::OsString, std::ffi::OsString)>
where
    I: IntoIterator<Item = (std::ffi::OsString, std::ffi::OsString)>,
{
    variables
        .into_iter()
        .filter(|(name, _)| !is_scrubbed_variable(name))
        .collect()
}

/// Environment for any child process: WindAgent and provider-key variables are
/// removed (SEC-G3-006, SEC-G3-008).
#[must_use]
pub fn scrubbed_environment_vars() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    scrubbed_environment_from(std::env::vars_os())
}

/// Environment for `run_command`: the shared scrub plus Bash startup variables.
fn scrubbed_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    scrubbed_environment_from(std::env::vars_os())
        .into_iter()
        .filter(|(name, _)| !is_bash_startup_variable(name))
        .collect()
}

/// Run one command. `sink` receives the complete output (up to 50 MiB) once the
/// command finishes; `progress` receives the latest tail at most every 250 ms.
pub async fn run_command(
    spec: RunSpec,
    sink: Option<&dyn OutputSink>,
    cancel: CancellationToken,
    mut progress: impl FnMut(OutputPreview),
) -> Result<CommandResult, ExecError> {
    let (command, flavor) = match &spec.direct {
        Some((program, args)) => (direct_spec(&spec, program, args)?, ShellFlavor::Pwsh),
        None => {
            let (program, flavor) = resolve_shell(spec.shell)?;
            (command_spec(&spec, program), flavor)
        }
    };
    let mut environment = environment_for_spec(&spec);
    let limits = JobLimits {
        kill_on_close: true,
        active_process_limit: Some(ACTIVE_PROCESS_LIMIT),
        job_memory_limit_bytes: Some(spec.job_memory_limit_bytes),
        ui_restrictions: true,
    };
    let job = Job::create(limits).map_err(platform_error)?;

    let mut backend = SandboxBackend::JobOnly;
    let mut sandbox_note = None;
    let mut sandbox_run = None;
    if let Some(config) = &spec.sandbox {
        let is_revoked = if config.mode == SandboxMode::Restricted || spec.shell == Shell::Bash {
            match sandbox::is_workspace_write_revoked(&config.profile_root, &config.workspace_root)
            {
                Ok(revoked) => revoked,
                Err(error) => {
                    return Err(ExecError::Platform(format!(
                        "không thể xác minh quyền ghi workspace có bị thu hồi hay không: {error}"
                    )));
                }
            }
        } else {
            false
        };
        // Git Bash's MSYS runtime cannot create its signal pipe with a
        // write-restricted token. Never retry a user command less restricted.
        if spec.shell == Shell::Bash && (is_revoked || config.mode != SandboxMode::JobOnly) {
            return Err(ExecError::Unsupported(
                "Git Bash cần quyền job_only và workspace chưa bị thu hồi quyền ghi. Dùng tool đọc hoặc chọn shell pwsh trong restricted.".to_string()
            ));
        }
        let env = environment.get_or_insert_with(|| std::env::vars_os().collect());
        match decide_sandbox_execution(
            config.mode,
            config.network,
            is_revoked,
            config.fail_restricted_for_test,
            |read_only| prepare_sandbox(config, env, read_only),
        )? {
            SandboxExecution::JobOnly { note } => {
                if let Some(message) = note {
                    eprintln!("windagent: {message}");
                    sandbox_note = Some(message);
                }
            }
            SandboxExecution::Restricted(run) => {
                match job.set_process_memory_limit(sandbox::PROCESS_MEMORY_LIMIT_BYTES) {
                    Ok(()) => {
                        backend = SandboxBackend::Restricted;
                        sandbox_run = Some(run);
                    }
                    Err(error) => return Err(platform_error(error)),
                }
            }
        }
    }

    let spawned = match &sandbox_run {
        Some(run) => {
            sandbox::spawn_restricted_in_job_piped(&command, &job, run, environment.as_deref())
        }
        None => job::spawn_in_job_piped(&command, &job, environment.as_deref()),
    };
    let mut child = match spawned {
        Ok(child) => child,
        Err(error) => return Err(platform_error(error)),
    };
    let root_pid = child.pid;

    let capture = Arc::new(Mutex::new(Capture::new()));
    let done = Arc::new(AtomicUsize::new(0));
    let stdout = child
        .take_stdout()
        .ok_or_else(|| ExecError::Io("stdout pipe was already taken".to_string()))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| ExecError::Io("stderr pipe was already taken".to_string()))?;
    spawn_reader(stdout, Arc::clone(&capture), Arc::clone(&done))?;
    spawn_reader(stderr, Arc::clone(&capture), Arc::clone(&done))?;

    let started = Instant::now();
    let timeout = spec.timeout.min(MAX_TIMEOUT);
    let deadline = started + timeout;
    let mut next_progress = started + PROGRESS_INTERVAL;
    let status = loop {
        if let Some(code) = child.try_wait().map_err(platform_error)? {
            break RunStatus::Exited { code: code as i32 };
        }
        let now = Instant::now();
        if cancel.is_cancelled() {
            let _ = job.terminate(1);
            break RunStatus::Cancelled;
        }
        if now >= deadline {
            let _ = job.terminate(1);
            break RunStatus::TimedOut;
        }
        if now >= next_progress {
            if let Some(preview) = current_preview(&capture) {
                progress(preview);
            }
            next_progress = now + PROGRESS_INTERVAL;
        }
        let wake_in = deadline.saturating_duration_since(now).min(POLL_INTERVAL);
        tokio::select! {
            () = cancel.cancelled() => {}
            () = tokio::time::sleep(wake_in) => {}
        };
    };

    // Readers hit EOF once every child handle is closed; after a terminate the
    // job closes them immediately. Give the pipes a bounded drain window.
    let drain_deadline = Instant::now() + DRAIN_TIMEOUT;
    while done.load(Ordering::SeqCst) < 2 && Instant::now() < drain_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let duration = started.elapsed();
    let exit_code = match status {
        RunStatus::Exited { code } => Some(code),
        RunStatus::TimedOut | RunStatus::Cancelled => None,
    };

    let capture = capture
        .lock()
        .map_err(|_| ExecError::Io("output lock poisoned".to_string()))?;
    let total_usize = usize::try_from(capture.total).unwrap_or(usize::MAX);
    let head_len = capture.head.len();
    let tail_len = total_usize.saturating_sub(head_len).min(TAIL_BYTES);
    let tail_bytes: Vec<u8> = capture
        .tail
        .iter()
        .skip(capture.tail.len().saturating_sub(tail_len))
        .copied()
        .collect();
    let truncated = total_usize > head_len + tail_len || capture.sink_truncated;
    let content_ref = match sink {
        Some(sink) if !capture.sink.is_empty() => Some(sink.put_large(&capture.sink)?),
        _ => None,
    };
    let first_grant_ms = sandbox_run.as_ref().and_then(SandboxGrant::first_grant_ms);
    // Kill leftover descendants before the scratch dir disappears.
    drop(job);
    drop(sandbox_run);
    Ok(CommandResult {
        status,
        shell: flavor,
        duration,
        exit_code,
        head: String::from_utf8_lossy(&capture.head).into_owned(),
        tail: String::from_utf8_lossy(&tail_bytes).into_owned(),
        total_bytes: capture.total,
        truncated,
        content_ref,
        root_pid,
        backend,
        sandbox_note,
        first_grant_ms,
    })
}

fn sandbox_run_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!(
        "{}-{nanos}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn set_environment(
    environment: &mut Vec<(std::ffi::OsString, std::ffi::OsString)>,
    name: &str,
    value: &std::path::Path,
) {
    environment.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(name));
    environment.push((name.into(), value.as_os_str().to_os_string()));
}

fn set_environment_os(
    environment: &mut Vec<(std::ffi::OsString, std::ffi::OsString)>,
    name: &str,
    value: &str,
) {
    environment.retain(|(key, _)| !key.to_string_lossy().eq_ignore_ascii_case(name));
    environment.push((name.into(), value.into()));
}

/// Builds the child environment for a [`RunSpec`]: scrubbed (or inherited when
/// `env_scrub == false`) plus `extra_env` overrides applied last.
fn environment_for_spec(spec: &RunSpec) -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    let mut environment = if spec.env_scrub {
        Some(scrubbed_environment())
    } else {
        None
    };
    if !spec.extra_env.is_empty() {
        let env = environment.get_or_insert_with(|| std::env::vars_os().collect());
        for (name, value) in &spec.extra_env {
            set_environment_os(env, name, value);
        }
    }
    environment
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxExecution<T> {
    JobOnly { note: Option<String> },
    Restricted(T),
}

/// Decides how a command executes under sandbox rules (SEC-G5-009, DES-G5-013).
///
/// When `revoked` is true in `SandboxMode::Restricted`, the command MUST
/// prepare a read-only grant (without the workspace write ACE) and MUST fail
/// closed if preparation fails or is disabled; it never falls back to `JobOnly`.
/// Any non-revoked restricted setup failure is also refused.
pub fn decide_sandbox_execution<T>(
    mode: SandboxMode,
    network: bool,
    revoked: bool,
    fail_for_test: bool,
    prepare: impl FnOnce(bool) -> Result<T, String>,
) -> Result<SandboxExecution<T>, ExecError> {
    if mode == SandboxMode::Restricted && revoked {
        if fail_for_test {
            return Err(ExecError::Platform(
                "quyền ghi workspace đã bị thu hồi và sandbox chỉ đọc bị vô hiệu hóa".to_string(),
            ));
        }
        let grant = prepare(true).map_err(|error| {
            ExecError::Platform(format!(
                "quyền ghi workspace đã bị thu hồi và không chuẩn bị được sandbox chỉ đọc: {error}"
            ))
        })?;
        return Ok(SandboxExecution::Restricted(grant));
    }

    if mode != SandboxMode::Restricted || network {
        return Ok(SandboxExecution::JobOnly { note: None });
    }

    if fail_for_test {
        return Err(ExecError::Platform(
            "restricted sandbox bị vô hiệu hóa bởi test hook".to_string(),
        ));
    }

    prepare(false)
        .map(SandboxExecution::Restricted)
        .map_err(|error| {
            ExecError::Platform(format!("không chuẩn bị được restricted sandbox: {error}"))
        })
}

/// Ensure the persistent profile grant (and workspace grant when not read-only),
/// create the per-run scratch (which inherits the profile ACE), and point
/// TEMP/TMP and package caches inside it.
fn prepare_sandbox(
    config: &SandboxSpec,
    environment: &mut Vec<(std::ffi::OsString, std::ffi::OsString)>,
    read_only: bool,
) -> Result<SandboxGrant, String> {
    let run_id = sandbox_run_id();
    let grant = if read_only {
        SandboxGrant::prepare_read_only(&config.profile_root, &run_id)
    } else {
        SandboxGrant::prepare(&config.profile_root, &config.workspace_root, &run_id)
    }
    .map_err(|error| error.to_string())?;
    let cache = config.profile_root.join("sandbox").join("cache");
    set_environment(environment, "TEMP", grant.scratch());
    set_environment(environment, "TMP", grant.scratch());
    set_environment(environment, "BUN_INSTALL_CACHE_DIR", &cache.join("bun"));
    set_environment(environment, "npm_config_cache", &cache.join("npm"));
    Ok(grant)
}

fn spawn_reader(
    stream: std::fs::File,
    capture: Arc<Mutex<Capture>>,
    done: Arc<AtomicUsize>,
) -> Result<(), ExecError> {
    std::thread::Builder::new()
        .name("windagent-exec-reader".to_string())
        .spawn(move || pump(stream, capture, done))
        .map(|_| ())
        .map_err(|error| ExecError::Io(error.to_string()))
}

fn current_preview(capture: &Arc<Mutex<Capture>>) -> Option<OutputPreview> {
    let capture = capture.lock().ok()?;
    Some(OutputPreview {
        tail: capture.tail_string(),
        total_bytes: capture.total,
    })
}

fn platform_error(error: windagent_platform::PlatformError) -> ExecError {
    ExecError::Platform(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsString;

    #[test]
    fn bash_discovery_requires_a_git_install_and_ignores_a_lone_launcher() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        std::fs::create_dir(root.join("bin")).unwrap();
        let launcher = root.join("bin/bash.exe");
        std::fs::write(&launcher, []).unwrap();
        assert!(find_git_bash([root.to_owned()]).is_none());
        std::fs::create_dir_all(root.join("usr/bin")).unwrap();
        std::fs::write(root.join("usr/bin/bash.exe"), []).unwrap();
        assert_eq!(find_git_bash([root.to_owned()]), Some(launcher));
    }

    #[test]
    fn environment_filter_removes_windagent_and_provider_keys() {
        let variables = vec![
            (OsString::from("PATH"), OsString::from(r"C:\Windows")),
            (
                OsString::from("WINDAGENT_ENCRYPTION_KEY"),
                OsString::from("secret"),
            ),
            (
                OsString::from("OPENROUTER_API_KEY"),
                OsString::from("secret"),
            ),
            (OsString::from("NVIDIA_API_KEY"), OsString::from("secret")),
            (
                OsString::from("ANTHROPIC_AUTH_TOKEN"),
                OsString::from("secret"),
            ),
            (OsString::from("OPENAI_BASE_URL"), OsString::from("value")),
            (OsString::from("SOME_API_KEY"), OsString::from("secret")),
            (OsString::from("MY_API_KEYSTORE"), OsString::from("kept")),
            (OsString::from("WINDIR"), OsString::from(r"C:\Windows")),
        ];
        let kept = scrubbed_environment_from(variables);
        let names: Vec<String> = kept
            .iter()
            .map(|(name, _)| name.to_string_lossy().to_string())
            .collect();
        assert_eq!(
            names,
            vec![
                "PATH".to_string(),
                "MY_API_KEYSTORE".to_string(),
                "WINDIR".to_string()
            ]
        );
    }

    #[test]
    fn environment_filter_is_case_insensitive() {
        assert!(!is_scrubbed_variable(OsStr::new("PATH")));
        assert!(is_scrubbed_variable(OsStr::new("openai_api_key")));
        assert!(is_scrubbed_variable(OsStr::new("windagent_test_secret")));
    }

    #[test]
    fn bash_startup_variables_are_removed_only_for_run_command() {
        for name in [
            "BASH_ENV",
            "bash_func_git%%",
            "SHELLOPTS",
            "BASHOPTS",
            "ENV",
            "CDPATH",
        ] {
            assert!(is_bash_startup_variable(OsStr::new(name)), "{name}");
            assert!(
                !is_scrubbed_variable(OsStr::new(name)),
                "{name} must stay shared-legal"
            );
        }
        assert!(!is_bash_startup_variable(OsStr::new("PATH")));
        let vars = [
            ("ENV", "production"),
            ("BASH_ENV", "/tmp/x"),
            ("PATH", "/bin"),
            ("OPENAI_API_KEY", "k"),
        ]
        .map(|(a, b)| (std::ffi::OsString::from(a), std::ffi::OsString::from(b)));
        let shared: Vec<_> = scrubbed_environment_from(vars.clone())
            .into_iter()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(shared, ["ENV", "BASH_ENV", "PATH"]);
        let for_bash: Vec<_> = scrubbed_environment_from(vars)
            .into_iter()
            .filter(|(name, _)| !is_bash_startup_variable(name))
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert_eq!(for_bash, ["PATH"]);
    }

    #[test]
    fn is_scrubbed_variable_covers_existing_and_m3a_patterns() {
        let cases: &[(&str, bool)] = &[
            // Existing patterns (must keep existing behavior)
            ("WINDAGENT_ENCRYPTION_KEY", true),
            ("windagent_home", true),
            ("SOME_API_KEY", true),
            ("custom_api_key", true),
            ("OPENROUTER_API_KEY", true),
            ("openrouter_key", true),
            ("NVIDIA_API_KEY", true),
            ("nvidia_api_token", true),
            ("ANTHROPIC_AUTH_TOKEN", true),
            ("anthropic_version", true),
            ("OPENAI_BASE_URL", true),
            ("openai_org", true),
            // New M3a patterns (SEC-G5-002 / TASK-G5-003)
            ("FAKE_API_TOKEN", true),
            ("auth_token", true),
            ("NPM_TOKEN", true),
            ("npm_token", true),
            ("CLIENT_SECRET", true),
            ("client_secret_value", true),
            ("MY_SECRET_KEY", true),
            ("my_secret", true),
            ("PASSWORD", true),
            ("DB_PASSWORD", true),
            ("postgres_password_file", true),
            ("MyPasswordHash", true),
            ("DEVOPS_PAT", true),
            ("personal_pat", true),
            ("DATABASE_URL", true),
            ("database_url", true),
            ("Database_Url", true),
            ("AWS_ACCESS_KEY_ID", true),
            ("aws_secret_access_key", true),
            ("AWS_REGION", true),
            ("AZURE_CLIENT_ID", true),
            ("azure_tenant_id", true),
            ("GH_TOKEN", true),
            ("gh_host", true),
            ("GITHUB_TOKEN", true),
            ("github_actions", true),
            ("GITHUB_PAT", true),
            // Must NOT be scrubbed (Bash startup variables are only removed for
            // run_command, so ENV=production stays valid for MCP and ACP agents)
            ("ENV", false),
            ("CDPATH", false),
            ("BASH_ENV", false),
            ("PATH", false),
            ("PATHEXT", false),
            ("HOMEPATH", false),
            ("COMSPEC", false),
            ("SYSTEMROOT", false),
            ("WINDIR", false),
            ("TEMP", false),
            ("TMP", false),
            ("USERPROFILE", false),
            ("APPDATA", false),
            ("LOCALAPPDATA", false),
            ("MY_API_KEYSTORE", false),
            ("MAX_TOKENS", false),
            ("TOKENIZER", false),
            ("SECRETARY", false),
            ("AWESOME_VAR", false),
            ("GHOST_MODE", false),
            ("DATABASE_URL_EXTRA", false),
            ("CUSTOM_DECLARED_VAR", false),
        ];

        for &(name, expected) in cases {
            assert_eq!(
                is_scrubbed_variable(OsStr::new(name)),
                expected,
                "unexpected scrub decision for {name}"
            );
        }
    }

    #[test]
    fn revoked_workspace_sandbox_decision_is_read_only_and_fail_closed() {
        // Revoked + prepare ok -> Restricted(read_only = true), never JobOnly.
        let mut saw_read_only = None;
        let ok = decide_sandbox_execution(SandboxMode::Restricted, false, true, false, |ro| {
            saw_read_only = Some(ro);
            Ok("ro-grant")
        })
        .expect("revoked + prepare ok must succeed");
        assert_eq!(saw_read_only, Some(true));
        assert_eq!(ok, SandboxExecution::Restricted("ro-grant"));

        // Even with network = true, a revoked restricted workspace must NOT fall back to JobOnly.
        let ok_net = decide_sandbox_execution(SandboxMode::Restricted, true, true, false, |ro| {
            assert!(ro);
            Ok("ro-grant-net")
        })
        .expect("revoked + network must still use read-only restricted");
        assert_eq!(ok_net, SandboxExecution::Restricted("ro-grant-net"));

        // Revoked + prepare fails -> refused (Err), never falls back to JobOnly.
        let refused =
            decide_sandbox_execution::<&str>(SandboxMode::Restricted, false, true, false, |_| {
                Err("acl boom".to_string())
            })
            .expect_err("revoked + prepare failure must refuse");
        assert!(refused.to_string().contains("acl boom"), "{refused}");

        // Revoked + fail_for_test -> refused (Err), never falls back to JobOnly.
        let refused_hook =
            decide_sandbox_execution::<&str>(SandboxMode::Restricted, false, true, true, |_| {
                Ok("unused")
            })
            .expect_err("revoked + test hook must refuse");
        assert!(
            matches!(refused_hook, ExecError::Platform(_)),
            "{refused_hook}"
        );

        // Non-revoked + prepare fails -> refused (Err), never falls back to JobOnly.
        let refused =
            decide_sandbox_execution::<&str>(SandboxMode::Restricted, false, false, false, |ro| {
                assert!(!ro);
                Err("transient".to_string())
            })
            .expect_err("non-revoked prepare failure must fail closed");
        assert!(refused.to_string().contains("transient"), "{refused}");

        // Non-revoked + fail-for-test hook -> refused (Err), never JobOnly.
        let refused_hook =
            decide_sandbox_execution::<&str>(SandboxMode::Restricted, false, false, true, |_| {
                Ok("unused")
            })
            .expect_err("non-revoked test hook must fail closed");
        assert!(
            refused_hook.to_string().contains("test hook"),
            "{refused_hook}"
        );

        // Unrestricted mode or an approved network job keeps the job_only path.
        let job_only =
            decide_sandbox_execution::<&str>(SandboxMode::JobOnly, false, false, false, |_| {
                Ok("unused")
            })
            .expect("job_only mode succeeds");
        assert!(matches!(job_only, SandboxExecution::JobOnly { note: None }));
    }

    fn env_value(env: &[(OsString, OsString)], name: &str) -> Option<String> {
        env.iter()
            .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.to_string_lossy().into_owned())
    }

    #[test]
    fn extra_env_overrides_scrubbed_and_inherited_environments() {
        let mut spec = RunSpec::new("echo hi", Shell::Pwsh, ".");
        spec.env_scrub = false;
        assert!(
            environment_for_spec(&spec).is_none(),
            "scrub=false, no extra env inherits the parent environment"
        );
        spec.extra_env = vec![("CARGO_TARGET_DIR".to_string(), "C:/t".to_string())];
        let inherited = environment_for_spec(&spec).expect("env present when extra_env is set");
        assert_eq!(
            env_value(&inherited, "CARGO_TARGET_DIR").as_deref(),
            Some("C:/t")
        );
        spec.env_scrub = true;
        let scrubbed = environment_for_spec(&spec).expect("scrubbed env");
        assert_eq!(
            env_value(&scrubbed, "CARGO_TARGET_DIR").as_deref(),
            Some("C:/t")
        );
        // Overriding is case-insensitive and keeps a single entry.
        spec.extra_env = vec![
            ("cargo_target_dir".to_string(), "C:/first".to_string()),
            ("CARGO_TARGET_DIR".to_string(), "C:/second".to_string()),
        ];
        let overridden = environment_for_spec(&spec).expect("scrubbed env");
        let matches = overridden
            .iter()
            .filter(|(key, _)| {
                key.to_string_lossy()
                    .eq_ignore_ascii_case("CARGO_TARGET_DIR")
            })
            .count();
        assert_eq!(matches, 1);
        assert_eq!(
            env_value(&overridden, "CARGO_TARGET_DIR").as_deref(),
            Some("C:/second")
        );
        // Other scrubbed variables are still present.
        assert!(env_value(&overridden, "PATH").is_some());
    }
}
