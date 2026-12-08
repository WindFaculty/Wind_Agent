//! Command execution inside a Job Object (DES-G3-032, SEC-G3-006).
//!
//! `pwsh -NoProfile -NonInteractive -Command <cmd>` (or `powershell.exe` when
//! `pwsh` is not installed) and `cmd /d /s /c "<cmd>"` run with a scrubbed
//! environment. stdout and stderr are read incrementally into a combined head
//! (32 KiB) + tail (32 KiB) ring buffer and, up to 50 MiB, into the optional
//! [`OutputSink`]. Timeout or cancellation terminates the whole job.
//!
//! Decoding is UTF-8 lossy for both shells; an OEM code page fallback for cmd
//! is not implemented in M1 (output from modern tools is expected to be UTF-8).

use std::collections::VecDeque;
use std::ffi::OsStr;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio_util::sync::CancellationToken;
use windagent_platform::job::{self, CommandSpec, Job, JobLimits};
use windagent_protocol::v3::ContentRef;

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
    Pwsh,
    WindowsPowershell,
    Cmd,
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

fn resolve_shell(shell: Shell) -> Result<(PathBuf, ShellFlavor), ExecError> {
    match shell {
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

fn system_directory() -> Option<PathBuf> {
    std::env::var_os("SystemRoot")
        .or_else(|| std::env::var_os("WINDIR"))
        .map(PathBuf::from)
}

fn command_spec(spec: &RunSpec, program: PathBuf) -> CommandSpec {
    let command = CommandSpec::new(program).current_dir(&spec.cwd);
    match spec.shell {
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

pub fn is_scrubbed_variable(name: &OsStr) -> bool {
    let name = name.to_string_lossy().to_ascii_uppercase();
    name.starts_with("WINDAGENT")
        || name.ends_with("_API_KEY")
        || name.starts_with("OPENROUTER")
        || name.starts_with("NVIDIA_API")
        || name.starts_with("ANTHROPIC")
        || name.starts_with("OPENAI")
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

fn scrubbed_environment() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    scrubbed_environment_from(std::env::vars_os())
}

/// Environment for any child process: WindAgent and provider-key variables are
/// removed (SEC-G3-006, SEC-G3-008).
#[must_use]
pub fn scrubbed_environment_vars() -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    scrubbed_environment()
}

/// Run one command. `sink` receives the complete output (up to 50 MiB) once the
/// command finishes; `progress` receives the latest tail at most every 250 ms.
pub async fn run_command(
    spec: RunSpec,
    sink: Option<&dyn OutputSink>,
    cancel: CancellationToken,
    mut progress: impl FnMut(OutputPreview),
) -> Result<CommandResult, ExecError> {
    let (program, flavor) = resolve_shell(spec.shell)?;
    let command = command_spec(&spec, program);
    let environment = if spec.env_scrub {
        Some(scrubbed_environment())
    } else {
        None
    };
    let limits = JobLimits {
        kill_on_close: true,
        active_process_limit: Some(ACTIVE_PROCESS_LIMIT),
        job_memory_limit_bytes: Some(spec.job_memory_limit_bytes),
        ui_restrictions: true,
    };
    let job = Job::create(limits).map_err(platform_error)?;
    let mut child =
        job::spawn_in_job_piped(&command, &job, environment.as_deref()).map_err(platform_error)?;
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
    })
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
}
