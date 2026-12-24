//! Host-owned process supervisor for M3a (DES-G5-101, ADR-G5-001, SEC-G5-001,
//! SEC-G5-002, REQ-M3A-001, NFR-M3A-002).
//!
//! Every long-lived child (MCP stdio servers, language servers) and short-lived
//! hook runs inside its own Windows Job Object created with
//! `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (no breakaway allowed),
//! `ACTIVE_PROCESS_LIMIT` (64), `CREATE_NO_WINDOW`, a whitelisted core
//! environment plus caller-declared variables, and a 32 KiB bounded stderr tail
//! ring buffer. Closing or dropping the Job kills the entire process tree.

use std::{
    collections::{HashMap, VecDeque},
    ffi::{OsStr, OsString},
    fmt,
    fs::File,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use crate::{
    job::{self, ChildPipes, CommandSpec, Job, JobLimits},
    sandbox::ACTIVE_PROCESS_LIMIT,
};
use serde_json::json;
use tokio::{sync::broadcast, task::JoinHandle};
use tokio_util::sync::CancellationToken;
use windagent_redaction::{redact_secrets, register_secret};

/// SEC-G5-002 / DES-G5-101 exact fixed core Windows environment whitelist.
pub const CORE_ENV_WHITELIST: &[&str] = &[
    "PATH",
    "PATHEXT",
    "COMSPEC",
    "SYSTEMROOT",
    "WINDIR",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TEMP",
    "TMP",
];

/// DES-G5-101: stderr is piped and drained into a 32 KiB tail ring buffer.
pub const STDERR_TAIL_BYTES: usize = 32 * 1024;

/// Upper bound for captured stdout of a short-lived hook process.
pub const SHORT_LIVED_STDOUT_MAX_BYTES: usize = 1024 * 1024;

/// Default exponential backoff initial delay for long-lived restarts.
pub const DEFAULT_RESTART_INITIAL_DELAY: Duration = Duration::from_secs(1);

/// Default upper cap for exponential backoff delay.
pub const DEFAULT_RESTART_MAX_DELAY: Duration = Duration::from_secs(30);

/// Default maximum consecutive restarts before giving up (`Failed`).
pub const DEFAULT_MAX_RESTARTS: u32 = 3;

/// Default uptime after which consecutive restart count resets to zero.
pub const DEFAULT_STABLE_RESET: Duration = Duration::from_secs(60);

const STATE_CHANNEL_CAPACITY: usize = 256;
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const DRAIN_TIMEOUT: Duration = Duration::from_millis(500);

/// Secret-like environment variable names rejected when declared as plain
/// values (SEC-G5-002 / DES-G5-101).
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

/// Kind of child process managed by [`ProcessSupervisor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProcessKind {
    Mcp,
    Lsp,
    Hook,
    /// A part of the app that runs in a process of its own.
    Service,
}

impl ProcessKind {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Lsp => "lsp",
            Self::Hook => "hook",
            Self::Service => "service",
        }
    }
}

/// Lifetime owner of a managed child process.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum OwnerScope {
    Profile,
    Workspace(String),
    Session(String),
}

/// Stable registry key per DES-G5-101.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ProcessKey {
    Mcp {
        server_id: String,
    },
    McpScoped {
        server_id: String,
        scope_key: String,
    },
    Lsp {
        workspace_id: String,
        language: String,
    },
    Hook {
        session_id: String,
        run_id: String,
    },
    Service {
        name: String,
    },
}

/// Every scope whose stop must reach a process with `key` and `owner`.
fn stop_scopes(key: &ProcessKey, owner: &OwnerScope) -> [OwnerScope; 2] {
    [owner.clone(), key.default_owner()]
}

impl ProcessKey {
    #[must_use]
    pub const fn kind(&self) -> ProcessKind {
        match self {
            Self::Mcp { .. } | Self::McpScoped { .. } => ProcessKind::Mcp,
            Self::Lsp { .. } => ProcessKind::Lsp,
            Self::Hook { .. } => ProcessKind::Hook,
            Self::Service { .. } => ProcessKind::Service,
        }
    }

    #[must_use]
    pub fn default_owner(&self) -> OwnerScope {
        match self {
            Self::Mcp { .. } | Self::McpScoped { .. } | Self::Service { .. } => OwnerScope::Profile,
            Self::Lsp { workspace_id, .. } => OwnerScope::Workspace(workspace_id.clone()),
            Self::Hook { session_id, .. } => OwnerScope::Session(session_id.clone()),
        }
    }

    #[must_use]
    pub fn label(&self) -> String {
        match self {
            Self::Mcp { server_id } => format!("mcp:{server_id}"),
            Self::McpScoped {
                server_id,
                scope_key,
            } => format!("mcp:{server_id}:{scope_key}"),
            Self::Lsp {
                workspace_id,
                language,
            } => format!("lsp:{workspace_id}:{language}"),
            Self::Hook { session_id, run_id } => format!("hook:{session_id}:{run_id}"),
            Self::Service { name } => format!("service:{name}"),
        }
    }
}

impl fmt::Display for ProcessKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.label())
    }
}

/// Caller-declared environment entries merged after [`CORE_ENV_WHITELIST`]
/// (DES-G5-101, SEC-G5-002).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ManagedEnv {
    pub extra: Vec<(String, ManagedEnvValue)>,
}

impl ManagedEnv {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn plain(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.extra
            .push((name.into(), ManagedEnvValue::Plain(value.into())));
        self
    }

    #[must_use]
    pub fn credential(mut self, name: impl Into<String>, target: impl Into<String>) -> Self {
        self.extra
            .push((name.into(), ManagedEnvValue::Credential(target.into())));
        self
    }
}

/// One declared environment value (DES-G5-101, SEC-G5-002).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedEnvValue {
    /// Non-secret value. Rejected when the variable name matches the secret
    /// denylist (`is_scrubbed_variable`).
    Plain(String),
    /// Credential Manager target name (`WindAgentV2.Dev/<provider>`), resolved
    /// into process memory only at spawn time.
    Credential(String),
}

/// Resolves [`ManagedEnvValue::Credential`] targets at spawn time.
pub trait EnvCredentialResolver: Send + Sync {
    fn read_secret(&self, target: &str) -> Result<Option<String>, SupervisorError>;
}

/// Audit sink for supervisor process lifecycle records.
pub trait SupervisorAudit: Send + Sync {
    fn append_process(&self, data: serde_json::Value);
}

/// Default credential resolver backed by `crates/foundation/platform/src/cred.rs`.
#[derive(Debug, Default)]
pub struct PlatformEnvCredentialResolver;

impl EnvCredentialResolver for PlatformEnvCredentialResolver {
    fn read_secret(&self, target: &str) -> Result<Option<String>, SupervisorError> {
        crate::cred::read(target)
            .map(|secret| secret.map(|value| value.as_str().to_owned()))
            .map_err(|error| SupervisorError::CredentialRead(error.to_string()))
    }
}

/// Exponential-backoff restart policy for long-lived children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RestartPolicy {
    pub initial_delay: Duration,
    pub max_delay: Duration,
    pub max_restarts: u32,
    pub stable_reset: Duration,
}

impl Default for RestartPolicy {
    fn default() -> Self {
        Self {
            initial_delay: DEFAULT_RESTART_INITIAL_DELAY,
            max_delay: DEFAULT_RESTART_MAX_DELAY,
            max_restarts: DEFAULT_MAX_RESTARTS,
            stable_reset: DEFAULT_STABLE_RESET,
        }
    }
}

impl RestartPolicy {
    #[must_use]
    pub const fn never() -> Self {
        Self {
            initial_delay: DEFAULT_RESTART_INITIAL_DELAY,
            max_delay: DEFAULT_RESTART_MAX_DELAY,
            max_restarts: 0,
            stable_reset: DEFAULT_STABLE_RESET,
        }
    }

    /// Backoff duration for 1-based `attempt` (`initial * 2^(attempt-1)` capped
    /// at `max_delay`).
    #[must_use]
    pub fn delay_for_attempt(&self, attempt: u32) -> Duration {
        if self.initial_delay.is_zero() || self.max_delay.is_zero() {
            return Duration::ZERO;
        }
        let shift = attempt.saturating_sub(1).min(30);
        let factor = 1u32 << shift;
        let scaled = self
            .initial_delay
            .checked_mul(factor)
            .unwrap_or(self.max_delay);
        scaled.min(self.max_delay)
    }
}

/// Lifecycle state transitions reported on [`ProcessSupervisor::subscribe`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProcessState {
    Starting,
    Running {
        pid: u32,
        restart_count: u32,
    },
    Restarting {
        attempt: u32,
        backoff: Duration,
        last_exit_code: Option<u32>,
    },
    Failed {
        attempts: u32,
        last_exit_code: Option<u32>,
        stderr_tail: String,
        reason: String,
    },
    Stopped,
}

/// Broadcast notification emitted whenever a long-lived child changes state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessStateEvent {
    pub key: ProcessKey,
    pub kind: ProcessKind,
    pub owner: OwnerScope,
    pub state: ProcessState,
}

/// Specification for spawning a long-lived MCP stdio or LSP child.
#[derive(Debug, Clone)]
pub struct LongLivedSpec {
    pub key: ProcessKey,
    pub owner: OwnerScope,
    pub program: String,
    pub args: Vec<String>,
    /// Optional verbatim arguments appended after the quoted program (useful
    /// for `cmd.exe` commands with custom quoting).
    pub raw_args: Option<String>,
    pub cwd: Option<PathBuf>,
    pub env: ManagedEnv,
    pub restart: RestartPolicy,
}

impl LongLivedSpec {
    #[must_use]
    pub fn mcp(
        server_id: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        let key = ProcessKey::Mcp {
            server_id: server_id.into(),
        };
        let owner = key.default_owner();
        Self {
            key,
            owner,
            program: program.into(),
            args,
            raw_args: None,
            cwd: None,
            env: ManagedEnv::default(),
            restart: RestartPolicy::default(),
        }
    }

    #[must_use]
    pub fn lsp(
        workspace_id: impl Into<String>,
        language: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
    ) -> Self {
        let key = ProcessKey::Lsp {
            workspace_id: workspace_id.into(),
            language: language.into(),
        };
        let owner = key.default_owner();
        Self {
            key,
            owner,
            program: program.into(),
            args,
            raw_args: None,
            cwd: None,
            env: ManagedEnv::default(),
            restart: RestartPolicy::default(),
        }
    }

    /// A service of the app. Whoever starts it also starts it again, because a
    /// new process needs a new handshake.
    #[must_use]
    pub fn service(name: &str, program: impl Into<String>, args: Vec<String>) -> Self {
        let key = ProcessKey::Service {
            name: name.to_string(),
        };
        let owner = key.default_owner();
        Self {
            key,
            owner,
            program: program.into(),
            args,
            raw_args: None,
            cwd: None,
            env: ManagedEnv::default(),
            restart: RestartPolicy::never(),
        }
    }

    #[must_use]
    pub fn with_owner(mut self, owner: OwnerScope) -> Self {
        self.owner = owner;
        self
    }

    #[must_use]
    pub fn with_raw_args(mut self, raw: impl Into<String>) -> Self {
        self.raw_args = Some(raw.into());
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_env(mut self, env: ManagedEnv) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn with_restart(mut self, restart: RestartPolicy) -> Self {
        self.restart = restart;
        self
    }
}

/// Piped stdio handles for a newly spawned or restarted child generation.
pub struct ChildIo {
    pub pid: u32,
    pub attempt: u32,
    pub stdin: File,
    pub stdout: File,
}

/// Handle returned by [`ProcessSupervisor::spawn_long_lived`].
///
/// The Job Object remains owned by the [`ProcessSupervisor`]; dropping this
/// handle only closes the caller's pipe ends unless [`ProcessSupervisor::close`]
/// (or scope/host stop) is invoked.
pub struct ManagedProcess {
    key: ProcessKey,
    pid: Arc<AtomicU32>,
    stdin: Option<File>,
    stdout: Option<File>,
    latest_io: Arc<Mutex<Option<ChildIo>>>,
    stderr: Arc<Mutex<StderrRing>>,
}

impl ManagedProcess {
    #[must_use]
    pub fn key(&self) -> &ProcessKey {
        &self.key
    }

    /// PID of the currently running (or most recently spawned) child.
    #[must_use]
    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::SeqCst)
    }

    /// Take the initial child's stdin pipe once.
    pub fn take_stdin(&mut self) -> Option<File> {
        self.stdin.take()
    }

    /// Take the initial child's stdout pipe once.
    pub fn take_stdout(&mut self) -> Option<File> {
        self.stdout.take()
    }

    /// Take the latest respawned child's stdio pipes, if the supervisor has
    /// restarted the process since the last call.
    pub fn take_latest_io(&self) -> Option<ChildIo> {
        self.latest_io.lock().ok().and_then(|mut slot| slot.take())
    }

    /// Redacted 32 KiB tail of the child's stderr.
    #[must_use]
    pub fn stderr_tail(&self) -> String {
        read_redacted_stderr(&self.stderr)
    }
}

/// Specification for running a short-lived hook process with timeout.
#[derive(Debug, Clone)]
pub struct ShortLivedSpec {
    pub key: ProcessKey,
    pub owner: OwnerScope,
    pub program: String,
    pub args: Vec<String>,
    pub raw_args: Option<String>,
    pub cwd: Option<PathBuf>,
    pub env: ManagedEnv,
    pub stdin: Option<Vec<u8>>,
    pub timeout: Duration,
    pub cancel: CancellationToken,
}

impl ShortLivedSpec {
    pub fn lsp_probe(
        key: ProcessKey,
        program: impl Into<String>,
        args: Vec<String>,
        timeout: Duration,
    ) -> Self {
        let owner = key.default_owner();
        Self {
            key,
            owner,
            program: program.into(),
            args,
            raw_args: None,
            cwd: None,
            env: ManagedEnv::default(),
            stdin: None,
            timeout,
            cancel: CancellationToken::new(),
        }
    }

    #[must_use]
    pub fn hook(
        session_id: impl Into<String>,
        run_id: impl Into<String>,
        program: impl Into<String>,
        args: Vec<String>,
        timeout: Duration,
    ) -> Self {
        let key = ProcessKey::Hook {
            session_id: session_id.into(),
            run_id: run_id.into(),
        };
        let owner = key.default_owner();
        Self {
            key,
            owner,
            program: program.into(),
            args,
            raw_args: None,
            cwd: None,
            env: ManagedEnv::default(),
            stdin: None,
            timeout,
            cancel: CancellationToken::new(),
        }
    }

    #[must_use]
    pub fn with_owner(mut self, owner: OwnerScope) -> Self {
        self.owner = owner;
        self
    }

    #[must_use]
    pub fn with_raw_args(mut self, raw: impl Into<String>) -> Self {
        self.raw_args = Some(raw.into());
        self
    }

    #[must_use]
    pub fn with_cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    #[must_use]
    pub fn with_env(mut self, env: ManagedEnv) -> Self {
        self.env = env;
        self
    }

    #[must_use]
    pub fn with_stdin(mut self, bytes: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(bytes.into());
        self
    }

    #[must_use]
    pub fn with_cancel(mut self, cancel: CancellationToken) -> Self {
        self.cancel = cancel;
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortLivedStatus {
    Exited { code: i32 },
    TimedOut,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortLivedOutput {
    pub status: ShortLivedStatus,
    pub exit_code: Option<i32>,
    pub stdout: String,
    pub stderr_tail: String,
    pub stdout_truncated: bool,
    pub duration: Duration,
    pub root_pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SupervisorError {
    InvalidKind(String),
    InvalidEnvName(String),
    SecretInPlainEnv(String),
    CredentialMissing(String),
    CredentialRead(String),
    ProgramNotFound(String),
    InvalidEnvValue(String),
    ScopeStopped,
    Shutdown,
    Platform(String),
    Io(String),
}

impl fmt::Display for SupervisorError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidKind(message) => write!(formatter, "invalid process kind: {message}"),
            Self::InvalidEnvName(name) => write!(formatter, "invalid environment variable: {name}"),
            Self::SecretInPlainEnv(name) => write!(
                formatter,
                "secret environment variable {name} must use a credential reference"
            ),
            Self::CredentialMissing(target) => {
                write!(formatter, "credential not found: {target}")
            }
            Self::CredentialRead(message) => write!(formatter, "credential error: {message}"),
            Self::ProgramNotFound(program) => write!(formatter, "program not found: {program}"),
            Self::InvalidEnvValue(name) => {
                write!(formatter, "invalid value for environment variable: {name}")
            }
            Self::ScopeStopped => {
                formatter.write_str("owner scope was stopped while the process was starting")
            }
            Self::Shutdown => formatter.write_str("process supervisor is shutting down"),
            Self::Platform(message) => write!(formatter, "platform error: {message}"),
            Self::Io(message) => write!(formatter, "I/O error: {message}"),
        }
    }
}

impl std::error::Error for SupervisorError {}

/// Bounded tail ring buffer for stderr (DES-G5-101: 32 KiB).
struct StderrRing {
    capacity: usize,
    bytes: VecDeque<u8>,
}

impl StderrRing {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            bytes: VecDeque::with_capacity(capacity.min(4096)),
        }
    }

    fn push(&mut self, data: &[u8]) {
        if self.capacity == 0 || data.is_empty() {
            return;
        }
        if data.len() >= self.capacity {
            self.bytes.clear();
            self.bytes.extend(&data[data.len() - self.capacity..]);
            return;
        }
        let overflow = self
            .bytes
            .len()
            .saturating_add(data.len())
            .saturating_sub(self.capacity);
        for _ in 0..overflow {
            self.bytes.pop_front();
        }
        self.bytes.extend(data);
    }

    fn as_lossy_string(&self) -> String {
        let slice: Vec<u8> = self.bytes.iter().copied().collect();
        String::from_utf8_lossy(&slice).into_owned()
    }
}

fn read_redacted_stderr(ring: &Arc<Mutex<StderrRing>>) -> String {
    let raw = ring
        .lock()
        .map(|guard| guard.as_lossy_string())
        .unwrap_or_default();
    redact_secrets(&raw).0
}

fn spawn_stderr_drainer(
    mut stream: File,
    ring: Arc<Mutex<StderrRing>>,
    done: Option<Arc<AtomicBool>>,
) {
    let _ = std::thread::Builder::new()
        .name("windagent-supervisor-stderr".to_string())
        .spawn(move || {
            let mut buffer = [0u8; 8 * 1024];
            loop {
                match stream.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(read) => {
                        if let Ok(mut guard) = ring.lock() {
                            guard.push(&buffer[..read]);
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            if let Some(done) = done {
                done.store(true, Ordering::SeqCst);
            }
        });
}

/// A service is the app's own code: it starts process trees of its own and may
/// work with the windows of other programs.
fn supervisor_job_limits(kind: ProcessKind) -> JobLimits {
    let service = matches!(kind, ProcessKind::Service);
    JobLimits {
        kill_on_close: true,
        active_process_limit: (!service).then_some(ACTIVE_PROCESS_LIMIT),
        job_memory_limit_bytes: None,
        ui_restrictions: !service,
        ..JobLimits::default()
    }
}

/// Closes a Job Object so `KILL_ON_JOB_CLOSE` kills the entire process tree.
/// If another caller still holds a cloned `Arc<Job>` (via `job_for`), also
/// invokes `TerminateJobObject` so the tree dies immediately rather than
/// waiting for the external reference to drop.
fn close_job(job: Arc<Job>) {
    if Arc::strong_count(&job) > 1 {
        let _ = job.terminate(1);
    }
    drop(job);
}

struct ManagedEntry {
    generation: u64,
    kind: ProcessKind,
    owner: OwnerScope,
    job: Arc<Job>,
    pid: Arc<AtomicU32>,
    stderr: Arc<Mutex<StderrRing>>,
    cancel: CancellationToken,
    monitor: Option<JoinHandle<()>>,
    emit_stopped: bool,
}

impl ManagedEntry {
    fn shutdown_and_close(mut self, terminate_if_shared: bool) {
        self.cancel.cancel();
        if let Some(handle) = self.monitor.take() {
            handle.abort();
        }
        if terminate_if_shared {
            close_job(self.job);
        } else {
            // Pure handle drop on supervisor Drop: relies on KILL_ON_JOB_CLOSE.
            drop(self.job);
        }
    }
}

struct SupervisorInner {
    entries: Mutex<HashMap<ProcessKey, ManagedEntry>>,
    next_generation: AtomicU64,
    shutdown: CancellationToken,
    events: broadcast::Sender<ProcessStateEvent>,
    audit: Option<Arc<dyn SupervisorAudit>>,
    credentials: Arc<dyn EnvCredentialResolver>,
    /// Stop counter per owner scope; a spawn that races a scope stop sees the
    /// counter change and closes its own child (DES-G5-101, NFR-M3A-002).
    scope_epochs: Mutex<HashMap<OwnerScope, u64>>,
}

impl SupervisorInner {
    fn emit_state(
        &self,
        key: ProcessKey,
        kind: ProcessKind,
        owner: OwnerScope,
        state: ProcessState,
    ) {
        let _ = self.events.send(ProcessStateEvent {
            key,
            kind,
            owner,
            state,
        });
    }

    fn audit(&self, kind: ProcessKind, key: &ProcessKey, action: &str, extra: serde_json::Value) {
        let Some(audit) = &self.audit else {
            return;
        };
        let mut data = json!({
            "process_kind": kind.as_str(),
            "key": key.label(),
            "action": action,
        });
        if let (Some(target), Some(source)) = (data.as_object_mut(), extra.as_object()) {
            for (k, v) in source {
                target.insert(k.clone(), v.clone());
            }
        }
        audit.append_process(data);
    }

    fn resolve_environment(
        &self,
        managed: &ManagedEnv,
    ) -> Result<Vec<(OsString, OsString)>, SupervisorError> {
        resolve_env_from(std::env::vars_os(), managed, self.credentials.as_ref())
    }

    fn remove_and_close_matching(
        &self,
        action: &str,
        mut predicate: impl FnMut(&ProcessKey, &ManagedEntry) -> bool,
    ) {
        let removed: Vec<(ProcessKey, ManagedEntry)> = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let keys: Vec<ProcessKey> = entries
                .iter()
                .filter(|(key, entry)| predicate(key, entry))
                .map(|(key, _)| key.clone())
                .collect();
            let mut drained = Vec::with_capacity(keys.len());
            for key in keys {
                if let Some(entry) = entries.remove(&key) {
                    drained.push((key, entry));
                }
            }
            drained
        };

        for (key, entry) in removed {
            let kind = entry.kind;
            let owner = entry.owner.clone();
            let emit_stopped = entry.emit_stopped;
            entry.shutdown_and_close(true);
            self.audit(kind, &key, action, json!({}));
            if emit_stopped {
                self.emit_state(key, kind, owner, ProcessState::Stopped);
            }
        }
    }

    /// Sum of stop counters for every scope the process belongs to.
    fn scope_epoch(&self, scopes: &[OwnerScope]) -> u64 {
        let epochs = self
            .scope_epochs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        scopes
            .iter()
            .map(|scope| epochs.get(scope).copied().unwrap_or(0))
            .fold(0u64, u64::wrapping_add)
    }

    fn bump_scope(&self, scope: OwnerScope) {
        let mut epochs = self
            .scope_epochs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = epochs.entry(scope).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    fn drop_all_jobs_on_drop(&self) {
        let drained: Vec<(ProcessKey, ManagedEntry)> = {
            let mut entries = self
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entries.drain().collect()
        };
        for (key, entry) in drained {
            let kind = entry.kind;
            entry.shutdown_and_close(false);
            self.audit(
                kind,
                &key,
                "close_job",
                json!({ "reason": "supervisor_dropped" }),
            );
        }
    }
}

/// Host-owned process supervisor (DES-G5-101).
///
/// Owns all Job Object handles for MCP stdio servers, language servers and
/// hooks. Dropping the supervisor closes every Job handle, relying on
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` to terminate all process trees even
/// without an explicit shutdown call.
pub struct ProcessSupervisor {
    inner: Arc<SupervisorInner>,
}

impl Default for ProcessSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ProcessSupervisor {
    fn drop(&mut self) {
        self.inner.shutdown.cancel();
        self.inner.drop_all_jobs_on_drop();
    }
}

impl ProcessSupervisor {
    #[must_use]
    pub fn new() -> Self {
        Self::build(None, Arc::new(PlatformEnvCredentialResolver))
    }

    #[must_use]
    pub fn with_audit<A: SupervisorAudit + 'static>(audit: Arc<A>) -> Self {
        let audit: Arc<dyn SupervisorAudit> = audit;
        Self::build(Some(audit), Arc::new(PlatformEnvCredentialResolver))
    }

    #[must_use]
    pub fn with_credential_resolver(mut self, resolver: Arc<dyn EnvCredentialResolver>) -> Self {
        // Safe to rebuild before sharing; keeps audit log if attached.
        let audit = self.inner.audit.clone();
        self.inner = Arc::new(SupervisorInner {
            entries: Mutex::new(HashMap::new()),
            next_generation: AtomicU64::new(1),
            shutdown: CancellationToken::new(),
            events: broadcast::channel(STATE_CHANNEL_CAPACITY).0,
            audit,
            credentials: resolver,
            scope_epochs: Mutex::new(HashMap::new()),
        });
        self
    }

    fn build(
        audit: Option<Arc<dyn SupervisorAudit>>,
        credentials: Arc<dyn EnvCredentialResolver>,
    ) -> Self {
        let (events, _) = broadcast::channel(STATE_CHANNEL_CAPACITY);
        Self {
            inner: Arc::new(SupervisorInner {
                entries: Mutex::new(HashMap::new()),
                next_generation: AtomicU64::new(1),
                shutdown: CancellationToken::new(),
                events,
                audit,
                credentials,
                scope_epochs: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// Subscribe to long-lived process state transitions (which later phases
    /// project to `mcp/status` and `lsp/status`).
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<ProcessStateEvent> {
        self.inner.events.subscribe()
    }

    /// Returns an existing Job Object for `key` or creates and registers a new
    /// one with `KILL_ON_JOB_CLOSE` and `ACTIVE_PROCESS_LIMIT` (DES-G5-101).
    pub fn job_for(&self, key: &ProcessKey) -> Result<Arc<Job>, SupervisorError> {
        self.job_for_with_owner(key, key.default_owner())
    }

    /// Same as [`ProcessSupervisor::job_for`] with an explicit [`OwnerScope`].
    pub fn job_for_with_owner(
        &self,
        key: &ProcessKey,
        owner: OwnerScope,
    ) -> Result<Arc<Job>, SupervisorError> {
        if self.inner.shutdown.is_cancelled() {
            return Err(SupervisorError::Shutdown);
        }
        let mut entries = self
            .inner
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(existing) = entries.get(key) {
            return Ok(Arc::clone(&existing.job));
        }
        let job = Arc::new(
            Job::create(supervisor_job_limits(key.kind()))
                .map_err(|error| SupervisorError::Platform(error.to_string()))?,
        );
        let generation = self.inner.next_generation.fetch_add(1, Ordering::SeqCst);
        entries.insert(
            key.clone(),
            ManagedEntry {
                generation,
                kind: key.kind(),
                owner,
                job: Arc::clone(&job),
                pid: Arc::new(AtomicU32::new(0)),
                stderr: Arc::new(Mutex::new(StderrRing::new(STDERR_TAIL_BYTES))),
                cancel: self.inner.shutdown.child_token(),
                monitor: None,
                emit_stopped: false,
            },
        );
        drop(entries);
        self.inner.audit(key.kind(), key, "job_created", json!({}));
        Ok(job)
    }

    /// Spawns a long-lived child (`mcp` or `lsp`) inside a fresh Job Object
    /// with `KILL_ON_JOB_CLOSE`, `CREATE_NO_WINDOW`, piped stdio, whitelisted
    /// environment, stderr 32 KiB ring drainer, and exponential-backoff restart
    /// supervision.
    pub fn spawn_long_lived(&self, spec: LongLivedSpec) -> Result<ManagedProcess, SupervisorError> {
        if self.inner.shutdown.is_cancelled() {
            return Err(SupervisorError::Shutdown);
        }
        let kind = spec.key.kind();
        if matches!(kind, ProcessKind::Hook) {
            return Err(SupervisorError::InvalidKind(format!(
                "spawn_long_lived does not accept {}",
                kind.as_str()
            )));
        }

        // Replace any previous process registered under the same key.
        if self.contains(&spec.key) {
            self.close(&spec.key);
        }
        let scopes = stop_scopes(&spec.key, &spec.owner);
        let epoch_at_start = self.inner.scope_epoch(&scopes);

        let env = self.inner.resolve_environment(&spec.env)?;
        let command_spec = resolve_command_spec(
            &spec.program,
            &spec.args,
            spec.raw_args.as_deref(),
            spec.cwd.as_deref(),
            &env,
        )?;

        self.inner.emit_state(
            spec.key.clone(),
            kind,
            spec.owner.clone(),
            ProcessState::Starting,
        );

        let spawned = Job::create(supervisor_job_limits(kind))
            .map_err(|error| SupervisorError::Platform(error.to_string()))
            .and_then(|job| {
                let job = Arc::new(job);
                job::spawn_in_job_piped_stdin(&command_spec, &job, Some(&env))
                    .map(|child| (job, child))
                    .map_err(|error| SupervisorError::Platform(error.to_string()))
            });
        let (job, mut child) = match spawned {
            Ok(pair) => pair,
            Err(error) => {
                self.inner.emit_state(
                    spec.key.clone(),
                    kind,
                    spec.owner.clone(),
                    ProcessState::Failed {
                        attempts: 0,
                        last_exit_code: None,
                        stderr_tail: String::new(),
                        reason: error.to_string(),
                    },
                );
                return Err(error);
            }
        };

        let pid_value = child.pid;
        let stdin = child.take_stdin();
        let stdout = child.take_stdout();
        let stderr_ring = Arc::new(Mutex::new(StderrRing::new(STDERR_TAIL_BYTES)));
        if let Some(stderr_pipe) = child.take_stderr() {
            spawn_stderr_drainer(stderr_pipe, Arc::clone(&stderr_ring), None);
        }

        let pid_atomic = Arc::new(AtomicU32::new(pid_value));
        let latest_io = Arc::new(Mutex::new(None));
        let entry_cancel = self.inner.shutdown.child_token();
        let generation = self.inner.next_generation.fetch_add(1, Ordering::SeqCst);

        let entry = ManagedEntry {
            generation,
            kind,
            owner: spec.owner.clone(),
            job,
            pid: Arc::clone(&pid_atomic),
            stderr: Arc::clone(&stderr_ring),
            cancel: entry_cancel.clone(),
            monitor: None,
            emit_stopped: true,
        };

        {
            let mut entries = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.inner.shutdown.is_cancelled() {
                drop(entries);
                entry.shutdown_and_close(true);
                return Err(SupervisorError::Shutdown);
            }
            if self.inner.scope_epoch(&scopes) != epoch_at_start {
                drop(entries);
                entry.shutdown_and_close(true);
                self.inner.audit(
                    kind,
                    &spec.key,
                    "close_job",
                    json!({ "pid": pid_value, "reason": "scope_stopped" }),
                );
                self.inner.emit_state(
                    spec.key.clone(),
                    kind,
                    spec.owner.clone(),
                    ProcessState::Stopped,
                );
                return Err(SupervisorError::ScopeStopped);
            }
            if let Some(previous) = entries.insert(spec.key.clone(), entry) {
                previous.shutdown_and_close(true);
            }
        }

        self.inner.audit(
            kind,
            &spec.key,
            "spawn",
            json!({
                "pid": pid_value,
                "program": spec.program,
            }),
        );
        self.inner.emit_state(
            spec.key.clone(),
            kind,
            spec.owner.clone(),
            ProcessState::Running {
                pid: pid_value,
                restart_count: 0,
            },
        );

        // Spawn monitor only after the entry is registered and `Running` has
        // been emitted so event ordering and registry lookups cannot race.
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            let weak = Arc::downgrade(&self.inner);
            let spec_clone = spec.clone();
            let pid_clone = Arc::clone(&pid_atomic);
            let stderr_clone = Arc::clone(&stderr_ring);
            let latest_io_clone = Arc::clone(&latest_io);
            let monitor = handle.spawn(supervise_long_lived(
                weak,
                generation,
                spec_clone,
                child,
                pid_clone,
                stderr_clone,
                latest_io_clone,
                entry_cancel,
            ));
            let mut entries = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(entry) = entries.get_mut(&spec.key)
                && entry.generation == generation
            {
                entry.monitor = Some(monitor);
            } else {
                monitor.abort();
            }
        }

        Ok(ManagedProcess {
            key: spec.key,
            pid: pid_atomic,
            stdin,
            stdout,
            latest_io,
            stderr: stderr_ring,
        })
    }

    /// Runs a short-lived hook process in its own Job Object with timeout.
    ///
    /// On timeout, cancellation, scope stop, or future drop, the Job handle is
    /// closed so the entire process tree is terminated with no orphans.
    pub async fn run_short_lived(
        &self,
        spec: ShortLivedSpec,
    ) -> Result<ShortLivedOutput, SupervisorError> {
        if self.inner.shutdown.is_cancelled() {
            return Err(SupervisorError::Shutdown);
        }
        let kind = spec.key.kind();
        if !matches!(kind, ProcessKind::Hook | ProcessKind::Lsp) {
            return Err(SupervisorError::InvalidKind(format!(
                "run_short_lived only accepts hook or lsp probe, got {}",
                kind.as_str()
            )));
        }

        let scopes = stop_scopes(&spec.key, &spec.owner);
        let epoch_at_start = self.inner.scope_epoch(&scopes);
        let env = self.inner.resolve_environment(&spec.env)?;
        let command_spec = resolve_command_spec(
            &spec.program,
            &spec.args,
            spec.raw_args.as_deref(),
            spec.cwd.as_deref(),
            &env,
        )?;

        let job = Arc::new(
            Job::create(supervisor_job_limits(kind))
                .map_err(|error| SupervisorError::Platform(error.to_string()))?,
        );
        let mut child = if spec.stdin.is_some() {
            job::spawn_in_job_piped_stdin(&command_spec, &job, Some(&env))
        } else {
            job::spawn_in_job_piped(&command_spec, &job, Some(&env))
        }
        .map_err(|error| SupervisorError::Platform(error.to_string()))?;

        let root_pid = child.pid;
        let stderr_ring = Arc::new(Mutex::new(StderrRing::new(STDERR_TAIL_BYTES)));
        let entry_cancel = self.inner.shutdown.child_token();
        let generation = self.inner.next_generation.fetch_add(1, Ordering::SeqCst);

        {
            let mut entries = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.inner.shutdown.is_cancelled() {
                drop(entries);
                close_job(job);
                return Err(SupervisorError::Shutdown);
            }
            if self.inner.scope_epoch(&scopes) != epoch_at_start {
                drop(entries);
                close_job(job);
                self.inner.audit(
                    kind,
                    &spec.key,
                    "close_job",
                    json!({ "pid": root_pid, "reason": "scope_stopped" }),
                );
                return Err(SupervisorError::ScopeStopped);
            }
            if let Some(previous) = entries.insert(
                spec.key.clone(),
                ManagedEntry {
                    generation,
                    kind,
                    owner: spec.owner.clone(),
                    job: Arc::clone(&job),
                    pid: Arc::new(AtomicU32::new(root_pid)),
                    stderr: Arc::clone(&stderr_ring),
                    cancel: entry_cancel.clone(),
                    monitor: None,
                    emit_stopped: false,
                },
            ) {
                previous.shutdown_and_close(true);
            }
        }
        // Drop the local clone so the registry owns the sole Job handle.
        drop(job);

        // Ensures the Job is always closed even if this future is dropped early.
        let mut cleanup = ShortLivedCleanupGuard {
            inner: Arc::clone(&self.inner),
            key: spec.key.clone(),
            generation,
            armed: true,
        };

        let timeout_ms = u64::try_from(spec.timeout.as_millis()).unwrap_or(u64::MAX);
        self.inner.audit(
            kind,
            &spec.key,
            "spawn",
            json!({
                "pid": root_pid,
                "program": spec.program,
                "timeout_ms": timeout_ms,
            }),
        );

        if let (Some(stdin_bytes), Some(mut stdin_pipe)) = (spec.stdin, child.take_stdin()) {
            let _ = std::thread::Builder::new()
                .name("windagent-supervisor-stdin".to_string())
                .spawn(move || {
                    let _ = stdin_pipe.write_all(&stdin_bytes);
                    let _ = stdin_pipe.flush();
                });
        }

        let stdout_buf = Arc::new(Mutex::new((Vec::<u8>::new(), false)));
        let stdout_done = Arc::new(AtomicBool::new(false));
        if let Some(mut stdout_pipe) = child.take_stdout() {
            let buf = Arc::clone(&stdout_buf);
            let done = Arc::clone(&stdout_done);
            let _ = std::thread::Builder::new()
                .name("windagent-supervisor-stdout".to_string())
                .spawn(move || {
                    let mut chunk = [0u8; 8 * 1024];
                    loop {
                        match stdout_pipe.read(&mut chunk) {
                            Ok(0) => break,
                            Ok(read) => {
                                if let Ok(mut guard) = buf.lock() {
                                    let room =
                                        SHORT_LIVED_STDOUT_MAX_BYTES.saturating_sub(guard.0.len());
                                    let take = room.min(read);
                                    guard.0.extend_from_slice(&chunk[..take]);
                                    if take < read {
                                        guard.1 = true;
                                    }
                                }
                            }
                            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                            Err(_) => break,
                        }
                    }
                    done.store(true, Ordering::SeqCst);
                });
        } else {
            stdout_done.store(true, Ordering::SeqCst);
        }

        let stderr_done = Arc::new(AtomicBool::new(false));
        if let Some(stderr_pipe) = child.take_stderr() {
            spawn_stderr_drainer(
                stderr_pipe,
                Arc::clone(&stderr_ring),
                Some(Arc::clone(&stderr_done)),
            );
        } else {
            stderr_done.store(true, Ordering::SeqCst);
        }

        let started = Instant::now();
        let deadline = started + spec.timeout;
        let status = loop {
            if spec.cancel.is_cancelled() || entry_cancel.is_cancelled() {
                break ShortLivedStatus::Cancelled;
            }
            if let Some(code) = child
                .try_wait()
                .map_err(|error| SupervisorError::Platform(error.to_string()))?
            {
                // A scope stop or cancel that killed the Job between the check
                // above and try_wait still reports Cancelled.
                if spec.cancel.is_cancelled() || entry_cancel.is_cancelled() {
                    break ShortLivedStatus::Cancelled;
                }
                break ShortLivedStatus::Exited { code: code as i32 };
            }
            let now = Instant::now();
            if now >= deadline {
                break ShortLivedStatus::TimedOut;
            }
            let wake_in = deadline.saturating_duration_since(now).min(POLL_INTERVAL);
            tokio::select! {
                () = spec.cancel.cancelled() => {}
                () = entry_cancel.cancelled() => {}
                () = tokio::time::sleep(wake_in) => {}
            }
        };

        // Close the Job immediately on timeout/cancel (and after normal exit to
        // reap any stray descendants spawned by the hook).
        cleanup.close_now();

        let drain_deadline = Instant::now() + DRAIN_TIMEOUT;
        while (!stdout_done.load(Ordering::SeqCst) || !stderr_done.load(Ordering::SeqCst))
            && Instant::now() < drain_deadline
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        let duration = started.elapsed();
        let exit_code = match status {
            ShortLivedStatus::Exited { code } => Some(code),
            ShortLivedStatus::TimedOut | ShortLivedStatus::Cancelled => None,
        };
        let (stdout, stdout_truncated) = stdout_buf
            .lock()
            .map(|guard| (String::from_utf8_lossy(&guard.0).into_owned(), guard.1))
            .unwrap_or_default();
        let stderr_tail = read_redacted_stderr(&stderr_ring);

        let audit_action = match status {
            ShortLivedStatus::Exited { .. } => "exit",
            ShortLivedStatus::TimedOut => "timeout",
            ShortLivedStatus::Cancelled => "cancel",
        };
        self.inner.audit(
            kind,
            &spec.key,
            audit_action,
            json!({
                "pid": root_pid,
                "exit_code": exit_code,
                "duration_ms": u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
                "timeout_ms": timeout_ms,
            }),
        );

        Ok(ShortLivedOutput {
            status,
            exit_code,
            stdout,
            stderr_tail,
            stdout_truncated,
            duration,
            root_pid,
        })
    }

    /// Stops and closes the Job Object for one process key (DES-G5-101).
    pub fn close(&self, key: &ProcessKey) {
        self.inner
            .remove_and_close_matching("close_job", |candidate, _| candidate == key);
    }

    /// Stops and closes every process owned by `workspace_id` (workspace close).
    pub fn stop_workspace(&self, workspace_id: &str) {
        self.inner
            .bump_scope(OwnerScope::Workspace(workspace_id.to_owned()));
        self.inner
            .remove_and_close_matching("stop_workspace", |key, entry| {
                matches!(&entry.owner, OwnerScope::Workspace(id) if id == workspace_id)
                    || matches!(key, ProcessKey::Lsp { workspace_id: id, .. } if id == workspace_id)
            });
    }

    /// Stops and closes every process owned by `session_id` (session end).
    pub fn stop_session(&self, session_id: &str) {
        self.inner
            .bump_scope(OwnerScope::Session(session_id.to_owned()));
        self.inner
            .remove_and_close_matching("stop_session", |key, entry| {
                matches!(&entry.owner, OwnerScope::Session(id) if id == session_id)
                    || matches!(key, ProcessKey::Hook { session_id: id, .. } if id == session_id)
            });
    }

    /// Stops and closes every tracked Job Object (DES-G5-101).
    pub fn close_all(&self) {
        self.inner
            .remove_and_close_matching("close_all", |_, _| true);
    }

    /// Permanently shuts down the supervisor: cancels future spawns and closes
    /// all active Job Objects (called on host exit).
    pub fn shutdown(&self) {
        self.inner.shutdown.cancel();
        self.close_all();
    }

    /// Number of currently tracked process entries.
    #[must_use]
    pub fn active_count(&self) -> usize {
        self.inner
            .entries
            .lock()
            .map(|entries| entries.len())
            .unwrap_or(0)
    }

    /// Whether `key` currently has an active entry in the supervisor.
    #[must_use]
    pub fn contains(&self, key: &ProcessKey) -> bool {
        self.inner
            .entries
            .lock()
            .map(|entries| entries.contains_key(key))
            .unwrap_or(false)
    }

    /// Current PID tracked for `key`, if any.
    #[must_use]
    pub fn active_pid(&self, key: &ProcessKey) -> Option<u32> {
        let pid = self.inner.entries.lock().ok().and_then(|entries| {
            entries
                .get(key)
                .map(|entry| entry.pid.load(Ordering::SeqCst))
        })?;
        (pid != 0).then_some(pid)
    }

    /// Latest redacted 32 KiB stderr tail for `key`, if tracked.
    #[must_use]
    pub fn stderr_tail(&self, key: &ProcessKey) -> Option<String> {
        let ring = self
            .inner
            .entries
            .lock()
            .ok()
            .and_then(|entries| entries.get(key).map(|entry| Arc::clone(&entry.stderr)))?;
        Some(read_redacted_stderr(&ring))
    }
}

struct ShortLivedCleanupGuard {
    inner: Arc<SupervisorInner>,
    key: ProcessKey,
    generation: u64,
    armed: bool,
}

impl ShortLivedCleanupGuard {
    fn close_now(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        let removed = {
            let mut entries = self
                .inner
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let matches = entries
                .get(&self.key)
                .is_some_and(|entry| entry.generation == self.generation);
            if matches {
                entries.remove(&self.key)
            } else {
                None
            }
        };
        if let Some(entry) = removed {
            entry.shutdown_and_close(true);
        }
    }
}

impl Drop for ShortLivedCleanupGuard {
    fn drop(&mut self) {
        if self.armed {
            // The run future was dropped before completion (e.g. turn cancelled).
            self.close_now();
            self.inner.audit(
                ProcessKind::Hook,
                &self.key,
                "cancel",
                json!({ "reason": "future_dropped" }),
            );
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn supervise_long_lived(
    weak: Weak<SupervisorInner>,
    generation: u64,
    spec: LongLivedSpec,
    mut current_child: ChildPipes,
    pid_atomic: Arc<AtomicU32>,
    stderr_ring: Arc<Mutex<StderrRing>>,
    latest_io: Arc<Mutex<Option<ChildIo>>>,
    cancel: CancellationToken,
) {
    let kind = spec.key.kind();
    let mut consecutive_restarts: u32 = 0;
    let mut started_at = Instant::now();

    loop {
        let exit_code = loop {
            if cancel.is_cancelled() {
                return;
            }
            match current_child.try_wait() {
                Ok(Some(code)) => break Some(code),
                Ok(None) => {}
                Err(_) => break None,
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(POLL_INTERVAL) => {}
            }
        };

        if cancel.is_cancelled() {
            return;
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.shutdown.is_cancelled() {
            return;
        }

        if started_at.elapsed() >= spec.restart.stable_reset {
            consecutive_restarts = 0;
        }

        let next_attempt = consecutive_restarts.saturating_add(1);
        if next_attempt > spec.restart.max_restarts {
            // Threshold reached: remove entry (closes Job), emit Failed, stop.
            let removed = {
                let mut entries = inner
                    .entries
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if entries
                    .get(&spec.key)
                    .is_some_and(|entry| entry.generation == generation)
                {
                    entries.remove(&spec.key)
                } else {
                    None
                }
            };
            if let Some(mut entry) = removed {
                // Do not abort ourselves while finishing this task.
                entry.monitor = None;
                entry.shutdown_and_close(true);
            }
            let stderr_tail = read_redacted_stderr(&stderr_ring);
            let reason = if spec.restart.max_restarts == 0 {
                format!("process exited (code {exit_code:?}) with restarts disabled")
            } else {
                format!(
                    "process exited (code {exit_code:?}) after {} restart attempts",
                    spec.restart.max_restarts
                )
            };
            inner.audit(
                kind,
                &spec.key,
                "failed",
                json!({
                    "attempts": consecutive_restarts,
                    "exit_code": exit_code,
                    "reason": reason,
                }),
            );
            inner.emit_state(
                spec.key.clone(),
                kind,
                spec.owner.clone(),
                ProcessState::Failed {
                    attempts: consecutive_restarts,
                    last_exit_code: exit_code,
                    stderr_tail,
                    reason,
                },
            );
            return;
        }

        let backoff = spec.restart.delay_for_attempt(next_attempt);
        inner.audit(
            kind,
            &spec.key,
            "restarting",
            json!({
                "attempt": next_attempt,
                "backoff_ms": u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
                "exit_code": exit_code,
            }),
        );
        inner.emit_state(
            spec.key.clone(),
            kind,
            spec.owner.clone(),
            ProcessState::Restarting {
                attempt: next_attempt,
                backoff,
                last_exit_code: exit_code,
            },
        );
        // Drop strong reference before sleeping so supervisor Drop is never blocked.
        drop(inner);

        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(backoff) => {}
        }

        if cancel.is_cancelled() {
            return;
        }
        let Some(inner) = weak.upgrade() else {
            return;
        };
        if inner.shutdown.is_cancelled() {
            return;
        }

        inner.emit_state(
            spec.key.clone(),
            kind,
            spec.owner.clone(),
            ProcessState::Starting,
        );

        let respawned = (|| -> Result<(Arc<Job>, ChildPipes), SupervisorError> {
            let env = inner.resolve_environment(&spec.env)?;
            let command_spec = resolve_command_spec(
                &spec.program,
                &spec.args,
                spec.raw_args.as_deref(),
                spec.cwd.as_deref(),
                &env,
            )?;
            let job = Arc::new(
                Job::create(supervisor_job_limits(kind))
                    .map_err(|error| SupervisorError::Platform(error.to_string()))?,
            );
            let child = job::spawn_in_job_piped_stdin(&command_spec, &job, Some(&env))
                .map_err(|error| SupervisorError::Platform(error.to_string()))?;
            Ok((job, child))
        })();

        let (new_job, mut new_child) = match respawned {
            Ok(pair) => pair,
            Err(error) => {
                let removed = {
                    let mut entries = inner
                        .entries
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    if entries
                        .get(&spec.key)
                        .is_some_and(|entry| entry.generation == generation)
                    {
                        entries.remove(&spec.key)
                    } else {
                        None
                    }
                };
                if let Some(mut entry) = removed {
                    entry.monitor = None;
                    entry.shutdown_and_close(true);
                }
                let reason = format!("restart attempt {next_attempt} failed: {error}");
                inner.audit(
                    kind,
                    &spec.key,
                    "failed",
                    json!({
                        "attempts": next_attempt,
                        "reason": reason,
                    }),
                );
                inner.emit_state(
                    spec.key.clone(),
                    kind,
                    spec.owner.clone(),
                    ProcessState::Failed {
                        attempts: next_attempt,
                        last_exit_code: exit_code,
                        stderr_tail: read_redacted_stderr(&stderr_ring),
                        reason,
                    },
                );
                return;
            }
        };

        let new_pid = new_child.pid;

        // Swap the new Job into the registry under the lock; if this entry was
        // cancelled or replaced while spawning, drop new_job immediately so the
        // newly spawned process dies right away.
        let swapped_old_job = {
            let mut entries = inner
                .entries
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if cancel.is_cancelled() || inner.shutdown.is_cancelled() {
                None
            } else if let Some(entry) = entries.get_mut(&spec.key)
                && entry.generation == generation
            {
                let old = std::mem::replace(&mut entry.job, new_job);
                Some(old)
            } else {
                None
            }
        };

        let Some(old_job) = swapped_old_job else {
            // Entry was stopped concurrently; new_job was dropped above (or
            // drop it now if not inserted).
            return;
        };
        close_job(old_job);

        pid_atomic.store(new_pid, Ordering::SeqCst);
        if let Some(stderr_pipe) = new_child.take_stderr() {
            spawn_stderr_drainer(stderr_pipe, Arc::clone(&stderr_ring), None);
        }
        if let (Some(stdin), Some(stdout)) = (new_child.take_stdin(), new_child.take_stdout())
            && let Ok(mut slot) = latest_io.lock()
        {
            *slot = Some(ChildIo {
                pid: new_pid,
                attempt: next_attempt,
                stdin,
                stdout,
            });
        }

        consecutive_restarts = next_attempt;
        started_at = Instant::now();
        current_child = new_child;

        inner.audit(
            kind,
            &spec.key,
            "restarted",
            json!({
                "pid": new_pid,
                "attempt": consecutive_restarts,
            }),
        );
        inner.emit_state(
            spec.key.clone(),
            kind,
            spec.owner.clone(),
            ProcessState::Running {
                pid: new_pid,
                restart_count: consecutive_restarts,
            },
        );
    }
}

/// Builds a whitelisted child environment from `host_vars` plus `managed.extra`
/// (SEC-G5-002 / DES-G5-101).
///
/// - Only variables in [`CORE_ENV_WHITELIST`] are kept from `host_vars`,
///   matched ASCII case-insensitively and deduplicated.
/// - Declared entries in `managed.extra` are merged afterwards and override any
///   core variable with the same case-insensitive name.
/// - [`ManagedEnvValue::Plain`] entries whose name matches
///   [`is_scrubbed_variable`] are rejected per SEC-G5-002.
/// - [`ManagedEnvValue::Credential`] entries are resolved via `resolver` and
///   registered with [`register_secret`] so they never appear in logs or audit.
pub fn resolve_env_from<I>(
    host_vars: I,
    managed: &ManagedEnv,
    resolver: &dyn EnvCredentialResolver,
) -> Result<Vec<(OsString, OsString)>, SupervisorError>
where
    I: IntoIterator<Item = (OsString, OsString)>,
{
    let mut env: Vec<(OsString, OsString)> = Vec::new();
    for (name, value) in host_vars {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        if !CORE_ENV_WHITELIST.contains(&upper.as_str()) {
            continue;
        }
        if let Some(existing) = env
            .iter_mut()
            .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case(&upper))
        {
            *existing = (name, value);
        } else {
            env.push((name, value));
        }
    }

    for (name, value) in &managed.extra {
        if name.is_empty() || name.contains('=') || name.contains('\0') {
            return Err(SupervisorError::InvalidEnvName(name.clone()));
        }
        let resolved_value = match value {
            ManagedEnvValue::Plain(raw) => {
                if is_scrubbed_variable(OsStr::new(name)) {
                    return Err(SupervisorError::SecretInPlainEnv(name.clone()));
                }
                raw.clone()
            }
            ManagedEnvValue::Credential(target) => {
                let secret = resolver
                    .read_secret(target)?
                    .ok_or_else(|| SupervisorError::CredentialMissing(target.clone()))?;
                register_secret(&secret);
                secret
            }
        };
        if resolved_value.contains('\0') {
            return Err(SupervisorError::InvalidEnvValue(name.clone()));
        }
        env.retain(|(k, _)| !k.to_string_lossy().eq_ignore_ascii_case(name));
        env.push((OsString::from(name), OsString::from(resolved_value)));
    }

    Ok(env)
}

/// Resolves `program` (including `.cmd`/`.bat` shims via `PATH`/`PATHEXT`) and
/// constructs a [`CommandSpec`] with `no_window = true` (DES-G5-101).
pub fn resolve_command_spec(
    program: &str,
    args: &[String],
    raw_args: Option<&str>,
    cwd: Option<&Path>,
    env: &[(OsString, OsString)],
) -> Result<CommandSpec, SupervisorError> {
    let resolved = resolve_program(program, env)
        .ok_or_else(|| SupervisorError::ProgramNotFound(program.to_string()))?;

    let mut spec = if let Some(raw) = raw_args {
        CommandSpec::new(resolved).raw_args(raw)
    } else if is_cmd_shim(&resolved) {
        let comspec = find_comspec(env);
        let mut raw = format!("/d /s /c \"\"{}\"", resolved.to_string_lossy());
        for arg in args {
            raw.push(' ');
            raw.push_str(&quote_cmd_arg(arg));
        }
        raw.push('"');
        CommandSpec::new(comspec).raw_args(raw)
    } else {
        CommandSpec::new(resolved).args(args.iter().cloned())
    };
    spec.no_window = true;
    if let Some(dir) = cwd {
        spec = spec.current_dir(dir);
    }
    Ok(spec)
}

fn is_cmd_shim(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("cmd") || ext.eq_ignore_ascii_case("bat"))
}

fn quote_cmd_arg(value: &str) -> String {
    format!("\"{}\"", value.replace('"', ""))
}

fn env_lookup<'a>(env: &'a [(OsString, OsString)], name: &str) -> Option<&'a OsStr> {
    env.iter()
        .find(|(key, _)| key.to_string_lossy().eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_os_str())
}

fn find_comspec(env: &[(OsString, OsString)]) -> PathBuf {
    env_lookup(env, "COMSPEC")
        .map(PathBuf::from)
        .filter(|path| path.is_file())
        .or_else(|| {
            std::env::var_os("COMSPEC")
                .map(PathBuf::from)
                .filter(|path| path.is_file())
        })
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"))
}

fn resolve_program(program: &str, env: &[(OsString, OsString)]) -> Option<PathBuf> {
    let direct = PathBuf::from(program);
    if direct.is_file() {
        return Some(direct);
    }

    let pathext_os = env_lookup(env, "PATHEXT")
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATHEXT"));
    let mut extensions: Vec<String> = vec![String::new()];
    if cfg!(windows) {
        if let Some(raw) = pathext_os {
            for ext in raw.to_string_lossy().split(';') {
                let trimmed = ext.trim();
                if !trimmed.is_empty()
                    && !extensions
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(trimmed))
                {
                    extensions.push(trimmed.to_string());
                }
            }
        }
        for fallback in [".EXE", ".CMD", ".BAT"] {
            if !extensions
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(fallback))
            {
                extensions.push(fallback.to_string());
            }
        }
    }

    // If `program` already has a path separator, probe only its directory with PATHEXT.
    if program.contains('\\') || program.contains('/') {
        for ext in &extensions {
            let candidate = PathBuf::from(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        return None;
    }

    let path_os = env_lookup(env, "PATH")
        .map(OsStr::to_os_string)
        .or_else(|| std::env::var_os("PATH"))?;
    for directory in std::env::split_paths(&path_os) {
        for ext in &extensions {
            let candidate = directory.join(format!("{program}{ext}"));
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MapResolver(HashMap<String, String>);

    impl EnvCredentialResolver for MapResolver {
        fn read_secret(&self, target: &str) -> Result<Option<String>, SupervisorError> {
            Ok(self.0.get(target).cloned())
        }
    }

    #[test]
    fn resolve_env_keeps_only_core_whitelist_and_declared_vars() {
        let host = vec![
            (
                OsString::from("Path"),
                OsString::from(r"C:\Windows\System32"),
            ),
            (OsString::from("PATH"), OsString::from(r"C:\Tools")),
            (OsString::from("SystemRoot"), OsString::from(r"C:\Windows")),
            (OsString::from("TEMP"), OsString::from(r"C:\Temp")),
            (OsString::from("FAKE_API_TOKEN"), OsString::from("x")),
            (OsString::from("GITHUB_TOKEN"), OsString::from("y")),
            (OsString::from("UNRELATED_HOST_VAR"), OsString::from("z")),
        ];
        let mut creds = HashMap::new();
        creds.insert(
            "WindAgentV2.Dev/mcp.demo.github_token".to_string(),
            "ghp_resolved_secret_value_12345".to_string(),
        );
        let resolver = MapResolver(creds);
        let managed = ManagedEnv::new()
            .plain("DECLARED_VAR", "hello")
            .plain("temp", r"C:\CustomTemp")
            .credential("GITHUB_TOKEN", "WindAgentV2.Dev/mcp.demo.github_token");

        let resolved = resolve_env_from(host, &managed, &resolver).expect("resolve env");
        let map: HashMap<String, String> = resolved
            .iter()
            .map(|(k, v)| {
                (
                    k.to_string_lossy().to_ascii_uppercase(),
                    v.to_string_lossy().into_owned(),
                )
            })
            .collect();

        // Deduplicated case-insensitively: PATH appears once, TEMP overridden once.
        assert_eq!(resolved.len(), map.len());
        assert_eq!(map.get("PATH").map(String::as_str), Some(r"C:\Tools"));
        assert_eq!(
            map.get("SYSTEMROOT").map(String::as_str),
            Some(r"C:\Windows")
        );
        assert_eq!(map.get("TEMP").map(String::as_str), Some(r"C:\CustomTemp"));
        assert_eq!(map.get("DECLARED_VAR").map(String::as_str), Some("hello"));
        assert_eq!(
            map.get("GITHUB_TOKEN").map(String::as_str),
            Some("ghp_resolved_secret_value_12345")
        );
        assert!(!map.contains_key("FAKE_API_TOKEN"));
        assert!(!map.contains_key("UNRELATED_HOST_VAR"));

        // Resolved credential is registered with the redactor.
        let (redacted, changed) = redact_secrets("leaked ghp_resolved_secret_value_12345 here");
        assert!(changed);
        assert!(!redacted.contains("ghp_resolved_secret_value_12345"));
    }

    #[test]
    fn resolve_env_rejects_plain_secret_names_per_sec_g5_002() {
        let resolver = MapResolver(HashMap::new());
        for secret_name in [
            "GITHUB_TOKEN",
            "FAKE_API_TOKEN",
            "DB_PASSWORD",
            "AWS_SECRET_ACCESS_KEY",
        ] {
            let managed = ManagedEnv::new().plain(secret_name, "plain-value");
            let error = resolve_env_from(Vec::new(), &managed, &resolver).unwrap_err();
            assert_eq!(
                error,
                SupervisorError::SecretInPlainEnv(secret_name.to_string())
            );
        }
    }

    #[test]
    fn restart_policy_exponential_backoff_caps_at_max_delay() {
        let policy = RestartPolicy {
            initial_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(10),
            max_restarts: 5,
            stable_reset: Duration::from_secs(60),
        };
        assert_eq!(policy.delay_for_attempt(1), Duration::from_secs(1));
        assert_eq!(policy.delay_for_attempt(2), Duration::from_secs(2));
        assert_eq!(policy.delay_for_attempt(3), Duration::from_secs(4));
        assert_eq!(policy.delay_for_attempt(4), Duration::from_secs(8));
        assert_eq!(policy.delay_for_attempt(5), Duration::from_secs(10));
        assert_eq!(policy.delay_for_attempt(6), Duration::from_secs(10));
    }

    #[test]
    fn stderr_ring_keeps_only_the_tail_within_capacity() {
        let mut ring = StderrRing::new(8);
        ring.push(b"12345");
        assert_eq!(ring.as_lossy_string(), "12345");
        ring.push(b"67890");
        assert_eq!(ring.as_lossy_string(), "34567890");
        ring.push(b"abcdefghijkl");
        assert_eq!(ring.as_lossy_string(), "efghijkl");
    }
}
