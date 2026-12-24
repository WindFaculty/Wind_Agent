//! External coding agents (DES-G3-034, SEC-G3-008): Codex CLI, Claude Code and
//! generic ACP agents over stdio.
//!
//! Every run gets its own Job Object and a scrubbed environment; the agent uses
//! its own login. Output is untrusted data and is streamed into a child session
//! as ordinary items.

pub mod acp;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use windagent_extension_api::{
    AcpAgentConfig, AcpAgentSource, AcpDeclarationPin, AcpInstallMethod,
};
use windagent_platform::job::{
    CommandSpec, Job, JobLimits, spawn_in_job_piped, spawn_in_job_piped_stdin,
};
use windagent_session_api::{ToolKind, ToolStatus};
use windagent_types::{ToolCallId, TurnId};

use windagent_agent::session::Session;
use windagent_agent_api::tool::truncate_bytes;
use windagent_exec::scrubbed_environment_vars;

pub const EXTERNAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Refuse CLI majors outside these lists until the adapter has been updated.
pub const CODEX_MAJORS: &[u64] = &[0, 1];
pub const CLAUDE_MAJORS: &[u64] = &[1, 2];
pub const ACP_PROTOCOL_VERSION: u64 = 1;
pub const STDERR_TAIL_BYTES: usize = 8 * 1024;
/// Environment variable carrying the per-run loopback bearer token for Codex.
pub const CODEX_TOKEN_ENV: &str = "WINDAGENT_GATEWAY_TOKEN";

/// Loopback gateway connection details injected into an external agent process
/// when `ExternalAgentSetting.model` is configured (DES-G4-022).
#[derive(Clone, PartialEq, Eq)]
pub struct ExternalLoopback {
    /// Loopback base URL without trailing slash (`http://127.0.0.1:<port>`).
    pub base_url: String,
    /// Ephemeral 256-bit base64url bearer token for this run only.
    pub token: String,
    /// Model alias exported to the external CLI (routing always uses the
    /// server-side token mapping regardless of the alias sent by the CLI).
    pub model_alias: String,
}

impl std::fmt::Debug for ExternalLoopback {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ExternalLoopback")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .field("model_alias", &self.model_alias)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentVersion {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub raw: String,
}

impl AgentVersion {
    #[must_use]
    pub fn label(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone)]
pub struct ExternalError(pub String);

impl std::fmt::Display for ExternalError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for ExternalError {}

#[derive(Debug, Clone, Default)]
pub struct ExternalRunResult {
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    pub cancelled: bool,
    pub timed_out: bool,
    pub final_text: String,
    pub stderr_tail: String,
    /// ACP `stopReason` of the finished prompt (H3); `None` for direct CLIs.
    pub stop_reason: Option<String>,
    /// Live ACP aggregator snapshot (DES-G5-312); `None` for direct CLIs.
    pub acp_activity: Option<AcpActivity>,
}

/// Live phase of an ACP delegated session (DES-G5-312).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ActivityPhase {
    #[default]
    Thinking,
    Tool,
    Blocked,
    Done,
}

/// One file's aggregated diff in an ACP session (DES-G5-312).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpDiffEntry {
    pub path: String,
    pub added_lines: u64,
    pub removed_lines: u64,
}

/// Usage reported by an ACP `usage_update` (DES-G5-311/312). Every field is
/// optional because agents disagree on which counters they send; absence is
/// reported as `None`, never as a fabricated zero.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpUsage {
    pub used: Option<u64>,
    pub size: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

/// Thin live aggregator over ACP `session/update` (DES-G5-312): the session
/// timeline stays the source of truth, this is only the manager projection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpActivity {
    pub phase: ActivityPhase,
    pub current_tool: Option<String>,
    pub diff_by_path: Vec<AcpDiffEntry>,
    pub usage: Option<AcpUsage>,
    current_tool_id: Option<String>,
    blocked_from: Option<ActivityPhase>,
    /// (toolCallId, normalised path) whose diff block was already counted:
    /// a `tool_call` and its `tool_call_update` must not count twice.
    diff_block_keys: std::collections::HashSet<(String, String)>,
    /// Fallback amounts (fs/write, rawInput) per (toolCallId, path), kept so
    /// a later diff block for the same tool+path replaces them (DES-G5-312
    /// fallback order: diff blocks, else fs/write, else rawInput).
    diff_fallbacks: std::collections::HashMap<(String, String), (u64, u64)>,
}

fn is_terminal_tool_status(status: ToolStatus) -> bool {
    matches!(
        status,
        ToolStatus::Completed | ToolStatus::Failed | ToolStatus::Denied | ToolStatus::Cancelled
    )
}

impl AcpActivity {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn on_thought_chunk(&mut self) {
        if self.phase != ActivityPhase::Done {
            self.phase = ActivityPhase::Thinking;
        }
    }

    pub fn on_tool_call(&mut self, id: &str, title: &str, status: ToolStatus) {
        if is_terminal_tool_status(status) {
            if self.current_tool_id.as_deref() == Some(id) {
                self.current_tool_id = None;
                self.current_tool = None;
            }
            if self.phase == ActivityPhase::Tool {
                self.phase = ActivityPhase::Thinking;
            }
        } else {
            self.current_tool_id = Some(id.to_string());
            self.current_tool = Some(title.to_string());
            if self.phase != ActivityPhase::Done {
                self.phase = ActivityPhase::Tool;
            }
        }
    }

    pub fn on_permission_pending(&mut self) {
        if self.phase != ActivityPhase::Blocked {
            self.blocked_from = Some(self.phase);
        }
        self.phase = ActivityPhase::Blocked;
    }

    pub fn on_permission_answered(&mut self) {
        if self.phase == ActivityPhase::Blocked {
            self.phase = self.blocked_from.take().unwrap_or(ActivityPhase::Thinking);
        }
    }

    pub fn on_stop_reason(&mut self) {
        self.phase = ActivityPhase::Done;
        self.current_tool = None;
        self.current_tool_id = None;
        self.blocked_from = None;
    }

    /// Usage parsed from a `usage_update` payload; fields the agent did not
    /// send stay `None`.
    pub fn record_usage(&mut self, update: &Value) {
        let get = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| update.get(*key).and_then(Value::as_u64))
        };
        self.usage = Some(AcpUsage {
            used: get(&["used"]),
            size: get(&["size"]),
            input_tokens: get(&["inputTokens", "input_tokens", "promptTokens"]),
            output_tokens: get(&["outputTokens", "output_tokens", "completionTokens"]),
            total_tokens: get(&["totalTokens", "total_tokens", "total"]),
        });
    }

    fn diff_key(tool_call_id: &str, path: &str) -> (String, String) {
        (
            tool_call_id.to_string(),
            path.replace('\\', "/").to_ascii_lowercase(),
        )
    }

    pub(crate) fn current_tool_id(&self) -> Option<&str> {
        self.current_tool_id.as_deref()
    }

    /// Records one diff block at most once per (tool call, path); replaces
    /// any fs/write/rawInput fallback recorded earlier for the same pair.
    pub(crate) fn record_diff_block(
        &mut self,
        tool_call_id: &str,
        path: &str,
        added_lines: u64,
        removed_lines: u64,
    ) {
        let key = Self::diff_key(tool_call_id, path);
        if !self.diff_block_keys.insert(key.clone()) {
            return;
        }
        if let Some((fallback_added, fallback_removed)) = self.diff_fallbacks.remove(&key) {
            let normalized = path.replace('\\', "/");
            if let Some(entry) = self
                .diff_by_path
                .iter_mut()
                .find(|entry| entry.path.eq_ignore_ascii_case(&normalized))
            {
                entry.added_lines = entry.added_lines.saturating_sub(fallback_added);
                entry.removed_lines = entry.removed_lines.saturating_sub(fallback_removed);
            }
        }
        self.record_diff(path, added_lines, removed_lines);
    }

    /// Fallback diff source (fs/write, then rawInput path): counted only
    /// when no diff block was seen for this (tool call, path).
    pub(crate) fn record_diff_fallback(
        &mut self,
        tool_call_id: &str,
        path: &str,
        added_lines: u64,
        removed_lines: u64,
    ) {
        let key = Self::diff_key(tool_call_id, path);
        if self.diff_block_keys.contains(&key) {
            return;
        }
        let accumulated = self.diff_fallbacks.entry(key).or_insert((0, 0));
        accumulated.0 = accumulated.0.saturating_add(added_lines);
        accumulated.1 = accumulated.1.saturating_add(removed_lines);
        self.record_diff(path, added_lines, removed_lines);
    }

    /// Merges one file's diff counts by path (slash-normalised).
    pub fn record_diff(&mut self, path: &str, added_lines: u64, removed_lines: u64) {
        let normalized = path.replace('\\', "/");
        if let Some(entry) = self
            .diff_by_path
            .iter_mut()
            .find(|entry| entry.path.eq_ignore_ascii_case(&normalized))
        {
            entry.added_lines = entry.added_lines.saturating_add(added_lines);
            entry.removed_lines = entry.removed_lines.saturating_add(removed_lines);
        } else {
            self.diff_by_path.push(AcpDiffEntry {
                path: normalized,
                added_lines,
                removed_lines,
            });
        }
    }
}

/// Background-run context for one delegated ACP session (SEC-G5-105). `None`
/// in [`AcpRunOptions`] means an interactive session with a present user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpBackground {
    /// Stable id (or name) of the delegated agent.
    pub agent_id: String,
    /// True when the schedule declared this agent in `delegate_agents`.
    pub declared: bool,
}

/// One stdio MCP server entry passed to an ACP `session/new` (`mcpServers`).
/// PH13 uses it for `windagent-orch` (`command` + `args` + env URL/token).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpMcpServer {
    pub name: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

impl AcpMcpServer {
    /// ACP `McpServerStdio` JSON: `{ name, command, args, env: [{name, value}] }`.
    #[must_use]
    pub fn to_acp_json(&self) -> Value {
        Value::Object(
            [
                ("name".to_string(), Value::String(self.name.clone())),
                (
                    "command".to_string(),
                    Value::String(self.command.to_string_lossy().into_owned()),
                ),
                (
                    "args".to_string(),
                    Value::Array(
                        self.args
                            .iter()
                            .map(|arg| Value::String(arg.clone()))
                            .collect(),
                    ),
                ),
                (
                    "env".to_string(),
                    Value::Array(
                        self.env
                            .iter()
                            .map(|(name, value)| json!({ "name": name, "value": value }))
                            .collect(),
                    ),
                ),
            ]
            .into_iter()
            .collect(),
        )
    }
}

/// Per-run ACP session options the host supplies without an RPC (DES-G5-311).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpRunOptions {
    /// Model id to select through the agent's `model` config option when the
    /// agent advertises one; otherwise the agent keeps its own model.
    pub model: Option<String>,
    /// Effort/reasoning level passed through the `effort`/`reasoning_effort`
    /// config option when the agent advertises one (PH13).
    pub effort: Option<String>,
    /// `Some` for a background (unattended) run.
    pub background: Option<AcpBackground>,
    /// MCP stdio servers attached to the ACP session (PH13 `windagent-orch`).
    pub mcp_servers: Vec<AcpMcpServer>,
    /// Orchestration worker session (PH13): never auto-authenticate and route
    /// permission asks through the worker approval guard.
    pub worker: bool,
    /// Extra environment entries merged after the scrubbed ACP environment
    /// (PH10 `CARGO_TARGET_DIR`).
    pub extra_env: Vec<(String, String)>,
    /// Worker sessions skip the interactive `authenticate` call; a login
    /// problem surfaces as a clear launch error from `session/new`/`prompt`.
    pub skip_authenticate: bool,
}

/// Everything an adapter may use. The session is the child's own session; its
/// turn was already started by the host.
pub struct ExternalContext {
    pub agent: String,
    pub version: AgentVersion,
    pub task: String,
    pub cwd: PathBuf,
    pub cancel: CancellationToken,
    pub session: Arc<Session>,
    pub turn_id: TurnId,
    pub workspace: Arc<dyn windagent_workspace_api::Workspace>,
    pub acp: Option<AcpAgentConfig>,
    /// ACP session options (model choice, background declaration); default
    /// is an interactive session. Ignored by the direct CLI adapters.
    pub acp_options: AcpRunOptions,
    /// Present when `ExternalAgentSetting.model` is set (route through the
    /// loopback gateway); `None` preserves M1 own-login behaviour.
    pub loopback: Option<ExternalLoopback>,
}

/// One executable found on PATH, possibly a `.cmd`/`.bat` shim (npm installs
/// Codex and Claude Code that way).
#[derive(Debug, Clone)]
pub struct FoundCommand {
    pub program: PathBuf,
    /// True when the program must be run through `cmd /d /s /c`.
    pub via_cmd: bool,
}

#[must_use]
pub fn find_command(name: &str) -> Option<FoundCommand> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    find_command_in_cwd(name, &default_search_dirs(), &cwd)
}

/// Search directories for executable lookup: `PATH` plus the per-user npm
/// prefix, which desktop processes often do not inherit from a shell (R7 Q6).
#[must_use]
pub fn default_search_dirs() -> Vec<PathBuf> {
    let mut dirs = std::env::var_os("PATH")
        .map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
        .unwrap_or_default();
    if cfg!(windows)
        && let Some(appdata) = std::env::var_os("APPDATA")
    {
        dirs.push(PathBuf::from(appdata).join("npm"));
    }
    dirs
}

#[must_use]
pub fn find_command_in(name: &str, dirs: &[PathBuf]) -> Option<FoundCommand> {
    find_command_in_cwd(
        name,
        dirs,
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
}

/// [`find_command_in`] with an explicit base for relative path-like names:
/// a direct hit is resolved against `cwd` (never the host process working
/// directory, which differs between probe, gate and run callers), and a bare
/// name is only ever found through `dirs`, so PATH hits do not depend on
/// `cwd` at all.
#[must_use]
pub fn find_command_in_cwd(name: &str, dirs: &[PathBuf], cwd: &Path) -> Option<FoundCommand> {
    let direct = Path::new(name);
    let pathlike = direct.is_absolute() || name.contains('/') || name.contains('\\');
    if pathlike {
        let candidate = if direct.is_absolute() {
            direct.to_path_buf()
        } else {
            cwd.join(direct)
        };
        if candidate.is_file() {
            let via_cmd = matches!(
                candidate.extension().and_then(|value| value.to_str()),
                Some("cmd" | "bat")
            );
            return Some(FoundCommand {
                program: candidate,
                via_cmd,
            });
        }
        return None;
    }
    // Windows CreateProcess cannot run extensionless PATH hits (npm installs
    // a POSIX shim script next to `opencode.cmd`, which fails with Win32
    // error 193), so PATH search follows PATHEXT order without "".
    let extensions: Vec<String> = if cfg!(windows) {
        let from_pathext = std::env::var("PATHEXT")
            .map(|value| {
                value
                    .split(';')
                    .map(|part| part.trim().to_ascii_lowercase())
                    .filter(|part| part.starts_with('.'))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if from_pathext.is_empty() {
            vec![".exe".to_string(), ".cmd".to_string(), ".bat".to_string()]
        } else {
            from_pathext
        }
    } else {
        vec![String::new()]
    };
    // A bare name that already carries an extension (`fakea.cmd`) matches
    // the exact file in a search dir.
    let mut extensions = extensions;
    if direct.extension().is_some() {
        extensions.insert(0, String::new());
    }
    for directory in dirs {
        for extension in &extensions {
            let candidate = directory.join(format!("{name}{extension}"));
            if candidate.is_file() {
                let via_cmd = matches!(
                    candidate.extension().and_then(|value| value.to_str()),
                    Some("cmd" | "bat")
                );
                return Some(FoundCommand {
                    program: candidate,
                    via_cmd,
                });
            }
        }
    }
    None
}

/// Absolute form of a found program: canonicalises relative hits so probes
/// and pins never depend on the host process working directory.
fn absolute_program(program: &Path, cwd: &Path) -> PathBuf {
    let abs = if program.is_absolute() {
        program.to_path_buf()
    } else {
        cwd.join(program)
    };
    match std::fs::canonicalize(&abs) {
        Ok(canonical) => windagent_platform::fs::strip_verbatim(&canonical),
        Err(_) => abs,
    }
}

/// One ACP launch resolved to an absolute program plus argv (SEC-G5-106):
/// registry data contributes only tokens, never a shell string to execute.
#[derive(Debug, Clone)]
pub struct ResolvedAcpLaunch {
    pub found: FoundCommand,
    /// Arguments after the program (the program itself is `found.program`).
    pub args: Vec<String>,
    /// Pinned package version for `npx`/`uvx` launches, when declared.
    pub package_version: Option<String>,
    /// True for direct binary launches: the program file content joins the
    /// identity hash, so an in-place binary upgrade changes the probe/pin
    /// key (DES-G5-310) without a fresh handshake. Runner launches
    /// (npx/uvx) keep identity in the pinned spec string instead.
    pub hash_program_content: bool,
}

fn program_content_digest(program: &Path) -> String {
    let Ok(mut file) = std::fs::File::open(program) else {
        return String::new();
    };
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        match file.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(count) => hasher.update(&buffer[..count]),
        }
    }
    hex_digest(&hasher.finalize())
}

/// Identity hash of one resolved launch (DES-G5-310 probe key / SEC-G5-106
/// pin): program path + argv + package version, plus the program file
/// content for binary launches so an in-place upgrade re-keys the agent.
#[must_use]
pub fn launch_command_hash(launch: &ResolvedAcpLaunch) -> String {
    let program = launch.found.program.to_string_lossy().into_owned();
    if launch.hash_program_content {
        let version = launch.package_version.as_deref().unwrap_or("");
        let digest = program_content_digest(&launch.found.program);
        acp_command_hash(&program, &launch.args, Some(&format!("{version}:{digest}")))
    } else {
        acp_command_hash(&program, &launch.args, launch.package_version.as_deref())
    }
}

/// Splits `name@version` (including scoped `@scope/name@version`); a bare
/// `@scope/name` has no version.
#[must_use]
pub fn split_package_spec(spec: &str) -> (String, Option<String>) {
    let trimmed = spec.trim();
    if let Some(at) = trimmed.rfind('@')
        && at > 0
    {
        let (name, version) = trimmed.split_at(at);
        let version = &version[1..];
        if !name.is_empty() && !version.is_empty() && !version.contains('/') {
            return (name.to_string(), Some(version.to_string()));
        }
    }
    (trimmed.to_string(), None)
}

fn pinned_spec(name: &str, version: &str) -> String {
    format!("{name}@{version}")
}

/// True only for an exact `x.y.z` version (optional `v` prefix and
/// prerelease/build suffix): dist-tags (`latest`, `next`, ...), partial
/// versions and ranges float to whatever is newest at run time.
#[must_use]
pub fn is_exact_package_version(version: &str) -> bool {
    let trimmed = version.trim();
    let trimmed = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let core = trimmed.split(['-', '+']).next().unwrap_or(trimmed);
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3
        && parts
            .iter()
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

/// `Some(reason)` when an npx/uvx config carries no exact package version
/// (no version at all, or a dist-tag/range): such an agent must never be
/// auto-allowed for unattended (background) runs (SEC-G5-106), because
/// every run would resolve a floating spec again.
#[must_use]
pub fn unpinned_package_spec_error(config: &AcpAgentConfig) -> Option<String> {
    if !matches!(
        config.install_method,
        Some(AcpInstallMethod::Npx | AcpInstallMethod::Uvx)
    ) {
        return None;
    }
    let effective = config
        .declaration_pin
        .as_ref()
        .and_then(|pin| pin.package_version.clone())
        .or_else(|| split_package_spec(&config.command).1);
    match effective.as_deref() {
        Some(version) if is_exact_package_version(version) => None,
        _ => Some(format!(
            "Agent ACP `{}` dùng npx/uvx với spec `{}` chưa ghim phiên bản chính xác \
             (thiếu phiên bản hoặc dist-tag/range): không được dùng cho chạy nền \
             không giám sát; hãy khai báo spec dạng tên@x.y.z.",
            config.name, config.command
        )),
    }
}

/// SHA-256 identity of one resolved ACP launch (DES-G5-310 pin / probe key).
#[must_use]
pub fn acp_command_hash(program: &str, args: &[String], package_version: Option<&str>) -> String {
    let mut hasher = Sha256::new();
    hasher.update(program.as_bytes());
    hasher.update([0u8]);
    for arg in args {
        hasher.update(arg.as_bytes());
        hasher.update([0u8]);
    }
    hasher.update(package_version.unwrap_or("").as_bytes());
    hex_digest(&hasher.finalize())
}

fn hex_digest(digest: &[u8]) -> String {
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Declaration pin for one resolved launch (SEC-G5-106).
#[must_use]
pub fn declaration_pin_for(launch: &ResolvedAcpLaunch) -> AcpDeclarationPin {
    let program = launch.found.program.to_string_lossy().into_owned();
    AcpDeclarationPin {
        hash: launch_command_hash(launch),
        resolved_command: program,
        args: launch.args.clone(),
        package_version: launch.package_version.clone(),
    }
}

/// True when the current resolution still matches the recorded pin.
#[must_use]
pub fn pin_matches(pin: &AcpDeclarationPin, launch: &ResolvedAcpLaunch) -> bool {
    let current = declaration_pin_for(launch);
    current.resolved_command == pin.resolved_command
        && current.args == pin.args
        && current.package_version == pin.package_version
        && current.hash == pin.hash
}

/// Resolves an ACP agent config to an absolute launch using the real search
/// dirs ([`default_search_dirs`]).
pub fn resolve_acp_command(
    config: &AcpAgentConfig,
    cwd: &Path,
) -> Result<ResolvedAcpLaunch, ExternalError> {
    resolve_acp_command_in(config, cwd, &default_search_dirs())
}

/// [`resolve_acp_command`] over explicit search dirs (tests, no `PATH` reads).
pub fn resolve_acp_command_in(
    config: &AcpAgentConfig,
    cwd: &Path,
    dirs: &[PathBuf],
) -> Result<ResolvedAcpLaunch, ExternalError> {
    resolve_acp_command_inner(config, cwd, dirs, true)
}

/// Current resolution ignoring any declaration pin: what the config and
/// registry say *now*. Probes and pin checks compare against the pin with
/// this, so a changed command cannot hide behind the pinned argv.
pub fn resolve_acp_command_current(
    config: &AcpAgentConfig,
    cwd: &Path,
) -> Result<ResolvedAcpLaunch, ExternalError> {
    resolve_acp_command_inner(config, cwd, &default_search_dirs(), false)
}

/// [`resolve_acp_command_current`] over explicit search dirs.
pub fn resolve_acp_command_current_in(
    config: &AcpAgentConfig,
    cwd: &Path,
    dirs: &[PathBuf],
) -> Result<ResolvedAcpLaunch, ExternalError> {
    resolve_acp_command_inner(config, cwd, dirs, false)
}

fn resolve_acp_command_inner(
    config: &AcpAgentConfig,
    cwd: &Path,
    dirs: &[PathBuf],
    use_pin: bool,
) -> Result<ResolvedAcpLaunch, ExternalError> {
    let pin = use_pin.then_some(config.declaration_pin.as_ref()).flatten();
    let pin_version = pin.and_then(|pin| pin.package_version.clone());
    let via_cmd_for = |path: &Path| {
        matches!(
            path.extension().and_then(|value| value.to_str()),
            Some("cmd" | "bat")
        )
    };
    let at_cwd = |path: &Path| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            cwd.join(path)
        }
    };
    // Fail closed (SEC-G5-106): a pinned program that is gone must never be
    // replaced by whatever PATH finds now.
    let pinned_program = |pin: &AcpDeclarationPin| -> Result<FoundCommand, ExternalError> {
        let candidate = at_cwd(Path::new(&pin.resolved_command));
        if !candidate.is_file() {
            return Err(ExternalError(format!(
                "Chương trình ACP đã ghim `{}` không còn tồn tại: từ chối chạy \
                 chương trình khác thay thế; hãy xác nhận lại ghim khai báo.",
                pin.resolved_command
            )));
        }
        Ok(FoundCommand {
            via_cmd: via_cmd_for(&candidate),
            program: candidate,
        })
    };
    match config.install_method {
        Some(AcpInstallMethod::Npx) => {
            // A pin stores the full argv once, runner prefix included
            // (`--yes <spec> <user args>`): use it verbatim, never prepend
            // the prefix again.
            if let Some(pin) = pin {
                return Ok(ResolvedAcpLaunch {
                    found: absolutized(pinned_program(pin)?, cwd),
                    args: pin.args.clone(),
                    package_version: pin.package_version.clone(),
                    hash_program_content: false,
                });
            }
            let runner = find_command_in_cwd("npx", dirs, cwd)
                .ok_or_else(|| ExternalError("Không tìm thấy `npx` trên PATH.".to_string()))?;
            let (name, spec_version) = split_package_spec(&config.command);
            let spec = match &spec_version {
                Some(found) => pinned_spec(&name, found),
                None => name,
            };
            let mut args = vec!["--yes".to_string(), spec];
            args.extend(config.args.iter().cloned());
            Ok(ResolvedAcpLaunch {
                found: absolutized(runner, cwd),
                args,
                package_version: spec_version,
                hash_program_content: false,
            })
        }
        Some(AcpInstallMethod::Uvx) => {
            if let Some(pin) = pin {
                return Ok(ResolvedAcpLaunch {
                    found: absolutized(pinned_program(pin)?, cwd),
                    args: pin.args.clone(),
                    package_version: pin.package_version.clone(),
                    hash_program_content: false,
                });
            }
            let runner = find_command_in_cwd("uvx", dirs, cwd)
                .ok_or_else(|| ExternalError("Không tìm thấy `uvx` trên PATH.".to_string()))?;
            let (name, spec_version) = split_package_spec(&config.command);
            let spec = match &spec_version {
                Some(found) => pinned_spec(&name, found),
                None => name,
            };
            let mut args = vec![spec];
            args.extend(config.args.iter().cloned());
            Ok(ResolvedAcpLaunch {
                found: absolutized(runner, cwd),
                args,
                package_version: spec_version,
                hash_program_content: false,
            })
        }
        Some(AcpInstallMethod::Binary) | None => {
            let program = match pin {
                // Fail closed (SEC-G5-106): a pinned binary that is gone
                // must never be replaced by whatever PATH finds now.
                Some(pin) => {
                    let candidate = at_cwd(Path::new(&pin.resolved_command));
                    if !candidate.is_file() {
                        return Err(ExternalError(format!(
                            "Binary ACP đã ghim `{}` không còn tồn tại: từ chối chạy \
                             chương trình khác thay thế; hãy xác nhận lại ghim khai báo.",
                            pin.resolved_command
                        )));
                    }
                    FoundCommand {
                        via_cmd: via_cmd_for(&candidate),
                        program: candidate,
                    }
                }
                None => {
                    let recorded = config
                        .resolved_command
                        .as_deref()
                        .map(|raw| at_cwd(Path::new(raw)))
                        .filter(|path| path.is_file());
                    match recorded {
                        Some(path) => FoundCommand {
                            via_cmd: via_cmd_for(&path),
                            program: path,
                        },
                        None => {
                            find_command_in_cwd(&config.command, dirs, cwd).ok_or_else(|| {
                                ExternalError(format!(
                                    "Không tìm thấy ACP agent `{}` trên PATH.",
                                    config.command
                                ))
                            })?
                        }
                    }
                }
            };
            Ok(ResolvedAcpLaunch {
                found: absolutized(program, cwd),
                args: pin.map_or_else(|| config.args.clone(), |pin| pin.args.clone()),
                package_version: pin_version,
                hash_program_content: true,
            })
        }
    }
}

fn absolutized(found: FoundCommand, cwd: &Path) -> FoundCommand {
    FoundCommand {
        program: absolute_program(&found.program, cwd),
        via_cmd: found.via_cmd,
    }
}

/// Built-in ACP presets (DES-G5-310). `agy` is present as a preset but only
/// becomes usable after a successful live `initialize` probe.
#[must_use]
pub fn acp_preset(id: &str) -> Option<AcpAgentConfig> {
    let (name, command) = match id {
        "opencode" => ("opencode", "opencode"),
        "agy" => ("agy", "agy"),
        _ => return None,
    };
    Some(AcpAgentConfig {
        name: name.to_string(),
        command: command.to_string(),
        args: vec!["acp".to_string()],
        id: Some(id.to_string()),
        env: Vec::new(),
        install_method: Some(AcpInstallMethod::Binary),
        resolved_command: None,
        source: AcpAgentSource::Preset,
        declaration_pin: None,
    })
}

/// Environment for an ACP child: the scrubbed supervisor environment with
/// the agent's declared `env` merged afterwards (DES-G5-310, SEC-G5-106).
/// Plain secret-shaped names are refused; credential references resolve
/// through Credential Manager at spawn time and are never logged.
pub fn acp_environment(
    config: &AcpAgentConfig,
) -> Result<Vec<(std::ffi::OsString, std::ffi::OsString)>, ExternalError> {
    let mut env = scrubbed_environment_vars();
    let set = |env: &mut Vec<(std::ffi::OsString, std::ffi::OsString)>, name: &str, value: &str| {
        env.retain(|(existing, _)| !existing.to_string_lossy().eq_ignore_ascii_case(name));
        env.push((
            std::ffi::OsString::from(name),
            std::ffi::OsString::from(value),
        ));
    };
    for var in &config.env {
        match (&var.value, &var.credential) {
            (Some(value), None) => {
                if windagent_exec::is_scrubbed_variable(std::ffi::OsStr::new(&var.name)) {
                    return Err(ExternalError(format!(
                        "Biến env `{}` có tên dạng bí mật: chỉ được khai báo qua credential.",
                        var.name
                    )));
                }
                set(&mut env, &var.name, value);
            }
            (None, Some(target)) => {
                let resolved = windagent_platform::cred::read(target).map_err(|_| {
                    ExternalError(format!(
                        "Không đọc được credential cho biến `{}`.",
                        var.name
                    ))
                })?;
                let Some(secret) = resolved else {
                    return Err(ExternalError(format!(
                        "Credential cho biến `{}` chưa được đặt.",
                        var.name
                    )));
                };
                set(&mut env, &var.name, &secret);
            }
            _ => {
                return Err(ExternalError(format!(
                    "Biến env `{}` cần đúng một giá trị value hoặc credential.",
                    var.name
                )));
            }
        }
    }
    Ok(env)
}

fn quote_cmd_arg(value: &str) -> String {
    // cmd.exe has no backslash escaping; embedded quotes are the known limit.
    format!("\"{}\"", value.replace('"', ""))
}

pub fn command_spec(found: &FoundCommand, args: &[String], cwd: &Path) -> CommandSpec {
    if found.via_cmd {
        let comspec = std::env::var_os("COMSPEC")
            .map(PathBuf::from)
            .filter(|path| path.is_file())
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32\cmd.exe"));
        let mut raw = format!("/d /s /c \"\"{}\"", found.program.to_string_lossy());
        for arg in args {
            raw.push(' ');
            raw.push_str(&quote_cmd_arg(arg));
        }
        raw.push('"');
        CommandSpec::new(comspec).raw_args(raw).current_dir(cwd)
    } else {
        CommandSpec::new(found.program.clone())
            .args(args.iter().cloned())
            .current_dir(cwd)
    }
}

#[derive(Debug, Clone)]
struct Captured {
    text: String,
}

fn run_capture(
    found: &FoundCommand,
    args: &[String],
    cwd: &Path,
) -> Result<Captured, ExternalError> {
    let job = Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: Some(16),
        job_memory_limit_bytes: Some(1024 * 1024 * 1024),
        ui_restrictions: true,
        ..JobLimits::default()
    })
    .map_err(|error| ExternalError(error.to_string()))?;
    let spec = command_spec(found, args, cwd);
    let environment = scrubbed_environment_vars();
    let mut child = spawn_in_job_piped(&spec, &job, Some(&environment))
        .map_err(|error| ExternalError(error.to_string()))?;
    let mut stdout = child
        .take_stdout()
        .ok_or_else(|| ExternalError("không đọc được stdout của agent ngoài".to_string()))?;
    let mut stderr = child
        .take_stderr()
        .ok_or_else(|| ExternalError("không đọc được stderr của agent ngoài".to_string()))?;
    let stdout_handle = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let stderr_handle = std::thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let _exit_code = loop {
        match child.try_wait() {
            Ok(Some(code)) => break code as i32,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                let _ = job.terminate(1);
                return Err(ExternalError("agent ngoài không phản hồi.".to_string()));
            }
        }
    };
    let mut text = String::from_utf8_lossy(&stdout_handle.join().unwrap_or_default()).into_owned();
    text.push_str(&String::from_utf8_lossy(
        &stderr_handle.join().unwrap_or_default(),
    ));
    Ok(Captured { text })
}

/// Extracts the first `major.minor.patch` from version output.
#[must_use]
pub fn parse_version(text: &str) -> Option<AgentVersion> {
    for token in text.split(|character: char| {
        !(character.is_ascii_alphanumeric() || matches!(character, '.' | '-' | '_'))
    }) {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() < 2 {
            continue;
        }
        let Ok(major) = parts[0].parse::<u64>() else {
            continue;
        };
        let Some(minor) = parts[1]
            .split('-')
            .next()
            .and_then(|value| value.parse::<u64>().ok())
        else {
            continue;
        };
        let patch = parts
            .get(2)
            .and_then(|value| value.split('-').next())
            .and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(0);
        return Some(AgentVersion {
            major,
            minor,
            patch,
            raw: token.to_string(),
        });
    }
    None
}

/// Detects one CLI on PATH and parses its version. Blocking (called inside
/// `spawn_blocking` by async callers).
#[must_use]
pub fn detect(agent: &str) -> Option<(FoundCommand, AgentVersion)> {
    let found = find_command(agent)?;
    let output = run_capture(
        &found,
        &["--version".to_string()],
        &std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    )
    .ok()?;
    let version = parse_version(&output.text)?;
    Some((found, version))
}

/// Version detected for `agents/list` (`None` when the probe fails).
#[must_use]
pub fn detected_version(agent: &str) -> Option<String> {
    detect(agent).map(|(_, version)| version.raw)
}

fn check_major(agent: &str, version: &AgentVersion, allowed: &[u64]) -> Result<(), ExternalError> {
    if allowed.contains(&version.major) {
        return Ok(());
    }
    Err(ExternalError(format!(
        "Phiên bản {agent} {} chưa được hỗ trợ (major hợp lệ: {:?}).",
        version.raw, allowed
    )))
}

/// One external coding agent adapter (DES-G3-034).
pub trait ExternalAgent: Send + Sync {
    fn name(&self) -> String;
    fn detect(&self) -> Option<AgentVersion>;
    fn start<'a>(
        &'a self,
        ctx: &'a ExternalContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ExternalRunResult, ExternalError>>;
}

pub struct CodexAgent;
pub struct ClaudeAgent;
pub struct AcpAgent {
    config: Option<AcpAgentConfig>,
}

/// ACP adapter bound to one agent config (used by `detect`/probe paths).
#[must_use]
pub fn acp_agent_with_config(config: AcpAgentConfig) -> AcpAgent {
    AcpAgent {
        config: Some(config),
    }
}

impl ExternalAgent for CodexAgent {
    fn name(&self) -> String {
        "codex".to_string()
    }

    fn detect(&self) -> Option<AgentVersion> {
        detect("codex").map(|(_, version)| version)
    }

    fn start<'a>(
        &'a self,
        ctx: &'a ExternalContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ExternalRunResult, ExternalError>> {
        Box::pin(async move {
            let found = find_command("codex")
                .ok_or_else(|| ExternalError("Không tìm thấy codex trên PATH.".to_string()))?;
            run_with_command(clone_context(ctx), found, ctx.version.clone()).await
        })
    }
}

impl ExternalAgent for ClaudeAgent {
    fn name(&self) -> String {
        "claude_code".to_string()
    }

    fn detect(&self) -> Option<AgentVersion> {
        detect("claude").map(|(_, version)| version)
    }

    fn start<'a>(
        &'a self,
        ctx: &'a ExternalContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ExternalRunResult, ExternalError>> {
        Box::pin(async move {
            let found = find_command("claude")
                .ok_or_else(|| ExternalError("Không tìm thấy claude trên PATH.".to_string()))?;
            run_with_command(clone_context(ctx), found, ctx.version.clone()).await
        })
    }
}

impl ExternalAgent for AcpAgent {
    fn name(&self) -> String {
        "acp".to_string()
    }

    fn detect(&self) -> Option<AgentVersion> {
        // Probe/detect for ACP (DES-G5-311): a live `initialize` handshake,
        // refused silently when the agent does not answer.
        let config = self.config.as_ref()?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let outcome = acp::probe_agent(config, &cwd);
        if !outcome.reachable {
            return None;
        }
        let raw = outcome.reported_version.clone().unwrap_or_else(|| {
            outcome
                .protocol_version
                .map_or_else(|| "0.0.0".to_string(), |version| version.to_string())
        });
        Some(parse_version(&raw).unwrap_or(AgentVersion {
            major: 0,
            minor: 0,
            patch: 0,
            raw,
        }))
    }

    fn start<'a>(
        &'a self,
        ctx: &'a ExternalContext,
    ) -> futures_util::future::BoxFuture<'a, Result<ExternalRunResult, ExternalError>> {
        Box::pin(async move { acp::run(ctx).await.map_err(ExternalError) })
    }
}

fn clone_context(ctx: &ExternalContext) -> ExternalContext {
    ExternalContext {
        agent: ctx.agent.clone(),
        version: ctx.version.clone(),
        task: ctx.task.clone(),
        cwd: ctx.cwd.clone(),
        cancel: ctx.cancel.clone(),
        session: Arc::clone(&ctx.session),
        turn_id: ctx.turn_id.clone(),
        workspace: Arc::clone(&ctx.workspace),
        acp: ctx.acp.clone(),
        acp_options: ctx.acp_options.clone(),
        loopback: ctx.loopback.clone(),
    }
}

/// The adapter for `agent`, if the name is known.
#[must_use]
pub fn adapter_for(agent: &str) -> Option<Box<dyn ExternalAgent>> {
    if agent == "codex" {
        return Some(Box::new(CodexAgent));
    }
    if agent == "claude_code" {
        return Some(Box::new(ClaudeAgent));
    }
    if agent.starts_with("acp:") {
        return Some(Box::new(AcpAgent { config: None }));
    }
    None
}

/// Starts one external run and maps its output into the child session.
pub async fn run(ctx: ExternalContext) -> Result<ExternalRunResult, ExternalError> {
    if ctx.cancel.is_cancelled() {
        return Err(ExternalError("Đã hủy.".to_string()));
    }
    let adapter = adapter_for(&ctx.agent)
        .ok_or_else(|| ExternalError(format!("Agent ngoài không hỗ trợ: {}", ctx.agent)))?;
    adapter.start(&ctx).await
}

/// CLI arguments recorded in the audit log. The task is never on the command
/// line (it goes through stdin so `.cmd` shims cannot re-parse it); the audit
/// keeps it as a trailing `stdin:` entry.
#[must_use]
pub fn launch_args(agent: &str, task: &str, cwd: &std::path::Path) -> Vec<String> {
    launch_args_with_loopback(agent, task, cwd, None)
}

/// CLI arguments including optional loopback gateway overrides (never contains
/// the bearer token, which is passed via environment variable only).
#[must_use]
pub fn launch_args_with_loopback(
    agent: &str,
    task: &str,
    cwd: &std::path::Path,
    loopback: Option<&ExternalLoopback>,
) -> Vec<String> {
    let mut args = match agent {
        "codex" => codex_args(cwd, loopback, false),
        "claude_code" => claude_args(),
        _ => return vec!["acp".to_string()],
    };
    args.push(format!("stdin:{task}"));
    args
}

/// Loopback environment variables injected on top of the scrubbed environment
/// when `ExternalAgentSetting.model` is set (DES-G4-022).
///
/// Verified against locally installed CLIs:
/// - Claude Code 2.1.337: `ANTHROPIC_BASE_URL`, `ANTHROPIC_AUTH_TOKEN`,
///   `ANTHROPIC_MODEL`, `ANTHROPIC_DEFAULT_SONNET_MODEL`,
///   `ANTHROPIC_DEFAULT_OPUS_MODEL`, `ANTHROPIC_DEFAULT_HAIKU_MODEL`,
///   `ANTHROPIC_SMALL_FAST_MODEL`.
/// - Codex CLI 0.167.0: `WINDAGENT_GATEWAY_TOKEN` referenced via
///   `model_providers.windagent.env_key`.
#[must_use]
pub fn loopback_env_vars(agent: &str, loopback: &ExternalLoopback) -> Vec<(String, String)> {
    match agent {
        "claude_code" => {
            let alias = if loopback.model_alias.trim().is_empty() {
                "sonnet".to_string()
            } else {
                loopback.model_alias.clone()
            };
            vec![
                (
                    "ANTHROPIC_BASE_URL".to_string(),
                    loopback.base_url.trim_end_matches('/').to_string(),
                ),
                ("ANTHROPIC_AUTH_TOKEN".to_string(), loopback.token.clone()),
                ("ANTHROPIC_MODEL".to_string(), alias.clone()),
                ("ANTHROPIC_DEFAULT_SONNET_MODEL".to_string(), alias.clone()),
                ("ANTHROPIC_DEFAULT_OPUS_MODEL".to_string(), alias.clone()),
                ("ANTHROPIC_DEFAULT_HAIKU_MODEL".to_string(), alias.clone()),
                ("ANTHROPIC_SMALL_FAST_MODEL".to_string(), alias),
            ]
        }
        "codex" => vec![(CODEX_TOKEN_ENV.to_string(), loopback.token.clone())],
        _ => Vec::new(),
    }
}

/// Runs a known executable (used by tests to bypass PATH discovery).
pub async fn run_with_command(
    ctx: ExternalContext,
    found: FoundCommand,
    version: AgentVersion,
) -> Result<ExternalRunResult, ExternalError> {
    check_major(
        &ctx.agent,
        &version,
        match ctx.agent.as_str() {
            "codex" => CODEX_MAJORS,
            _ => CLAUDE_MAJORS,
        },
    )?;
    match ctx.agent.as_str() {
        "codex" => {
            verify_codex_flags(&found, &ctx.cwd)?;
            run_codex_with(ctx, found, version).await
        }
        "claude_code" => {
            verify_claude_flags(&found, &ctx.cwd)?;
            run_claude_with(ctx, found, version).await
        }
        other => Err(ExternalError(format!("Agent ngoài không hỗ trợ: {other}"))),
    }
}

fn verify_codex_flags(found: &FoundCommand, cwd: &Path) -> Result<(), ExternalError> {
    let help = run_capture(found, &["exec".to_string(), "--help".to_string()], cwd)?;
    for required in ["--json", "--sandbox", "-C", "--skip-git-repo-check"] {
        if !help.text.contains(required) {
            return Err(ExternalError(format!(
                "Codex đã cài không hỗ trợ cờ {required}; hãy nâng cấp Codex CLI."
            )));
        }
    }
    Ok(())
}

fn verify_claude_flags(found: &FoundCommand, cwd: &Path) -> Result<(), ExternalError> {
    let help = run_capture(found, &["--help".to_string()], cwd)?;
    for required in ["--output-format", "--permission-mode", "--print"] {
        if !help.text.contains(required) {
            return Err(ExternalError(format!(
                "Claude Code đã cài không hỗ trợ cờ {required}; hãy nâng cấp."
            )));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Child items
// ---------------------------------------------------------------------------

struct ItemSink {
    session: Arc<Session>,
    turn_id: TurnId,
    final_text: String,
    seen_tools: std::collections::HashSet<String>,
}

impl ItemSink {
    pub(crate) fn new(session: Arc<Session>, turn_id: TurnId) -> Self {
        Self {
            session,
            turn_id,
            final_text: String::new(),
            seen_tools: std::collections::HashSet::new(),
        }
    }

    pub(crate) async fn text(&mut self, text: &str) -> Result<(), ExternalError> {
        if text.trim().is_empty() {
            return Ok(());
        }
        self.final_text = text.to_string();
        self.session
            .emit_external_text(&self.turn_id, text, false)
            .await
            .map_err(|error| ExternalError(error.to_string()))
    }

    async fn reasoning(&mut self, text: &str) -> Result<(), ExternalError> {
        self.session
            .emit_external_text(&self.turn_id, text, true)
            .await
            .map_err(|error| ExternalError(error.to_string()))
    }

    pub(crate) async fn tool(
        &mut self,
        id: &str,
        title: &str,
        kind: ToolKind,
        status: ToolStatus,
        args: &str,
        output: Option<&str>,
    ) -> Result<(), ExternalError> {
        let call_id = ToolCallId::from(id);
        if self.seen_tools.insert(id.to_string()) {
            self.session
                .emit_external_tool(&self.turn_id, &call_id, title, kind, status, args, output)
                .await
                .map_err(|error| ExternalError(error.to_string()))?;
        } else {
            self.session
                .emit_internal(
                    windagent_session_api::SessionUpdate::ToolCallUpdate {
                        tool_call_id: call_id,
                        status,
                        output_preview: output.map(str::to_string),
                        content_ref: None,
                        citations: None,
                    },
                    Some(&self.turn_id),
                )
                .await
                .map_err(|error| ExternalError(error.to_string()))?;
            if status == ToolStatus::Completed {
                self.session
                    .complete_item(windagent_agent_api::item::Item::ToolResult {
                        item_id: windagent_agent_api::item::new_item_id(),
                        turn_id: self.turn_id.clone(),
                        tool_call_id: ToolCallId::from(id),
                        tool: title.to_string(),
                        text: output.unwrap_or_default().to_string(),
                        is_error: false,
                        content_ref: None,
                        citations: None,
                    })
                    .await
                    .map_err(|error| ExternalError(error.to_string()))?;
            }
        }
        Ok(())
    }
}

fn status_of(value: Option<&str>) -> ToolStatus {
    match value.unwrap_or("") {
        "in_progress" | "running" | "started" => ToolStatus::Running,
        "failed" | "error" => ToolStatus::Failed,
        "declined" | "denied" => ToolStatus::Denied,
        "cancelled" | "canceled" => ToolStatus::Cancelled,
        "pending" => ToolStatus::Pending,
        _ => ToolStatus::Completed,
    }
}

fn kind_of(value: &str) -> ToolKind {
    match value {
        "command_execution" | "command" | "bash" | "execute" => ToolKind::Exec,
        "file_change" | "filechange" | "patch" | "edit" | "write" | "str_replace" => ToolKind::Edit,
        "read" | "read_file" => ToolKind::Read,
        "fetch" | "web_search" | "web_fetch" => ToolKind::Net,
        "agent" => ToolKind::Agent,
        _ => ToolKind::Other,
    }
}

// ---------------------------------------------------------------------------
// Codex CLI
// ---------------------------------------------------------------------------

/// `-` makes Codex read the task from stdin. When `loopback` is set, adds
/// `-c` TOML overrides pointing Codex at the loopback Responses endpoint
/// (`model_providers.windagent` + `model_provider=windagent`) with `env_key`
/// referencing `WINDAGENT_GATEWAY_TOKEN`.
fn codex_args(cwd: &Path, loopback: Option<&ExternalLoopback>, via_cmd: bool) -> Vec<String> {
    let mut args = vec![
        "exec".to_string(),
        "--json".to_string(),
        "--sandbox".to_string(),
        "workspace-write".to_string(),
        "-C".to_string(),
        cwd.to_string_lossy().into_owned(),
        // Codex refuses directories outside a Git repo unless they are in its
        // own trust list; WindAgent's spawn permission is the trust decision,
        // and a shared workspace need not be a Git repo.
        "--skip-git-repo-check".to_string(),
    ];
    if let Some(loopback) = loopback {
        let base_url = format!("{}/v1", loopback.base_url.trim_end_matches('/'));
        // cmd.exe `.cmd` shims strip embedded double quotes in `quote_cmd_arg`;
        // TOML v1.0 literal strings ('...') preserve exact semantics there,
        // while direct `.exe` launches pass standard double-quoted TOML strings.
        let provider_table = if via_cmd {
            format!(
                "model_providers.windagent={{ name='WindAgent', base_url='{base_url}', wire_api='responses', env_key='{CODEX_TOKEN_ENV}' }}"
            )
        } else {
            format!(
                "model_providers.windagent={{ name=\"WindAgent\", base_url=\"{base_url}\", wire_api=\"responses\", env_key=\"{CODEX_TOKEN_ENV}\" }}"
            )
        };
        args.push("-c".to_string());
        args.push(provider_table);
        args.push("-c".to_string());
        args.push("model_provider=windagent".to_string());
    }
    args.push("-".to_string());
    args
}

async fn run_codex_with(
    ctx: ExternalContext,
    found: FoundCommand,
    _version: AgentVersion,
) -> Result<ExternalRunResult, ExternalError> {
    let args = codex_args(&ctx.cwd, ctx.loopback.as_ref(), found.via_cmd);
    let spec = command_spec(&found, &args, &ctx.cwd);
    run_lines_async(ctx, spec, parse_codex_line).await
}

fn contains_provider_error_code(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const CODE_TOKENS: &[&str] = &[
        "invalid_api_key",
        "authentication_error",
        "permission_error",
        "insufficient_quota",
        "rate_limit_exceeded",
        "context_length_exceeded",
        "overloaded_error",
        "server_error",
        "api_error",
        "model_not_found",
        "billing_hard_limit_reached",
        "econnrefused",
        "etimedout",
        "enotfound",
    ];
    if CODE_TOKENS.iter().any(|token| lower.contains(token)) {
        return true;
    }
    const HTTP_CODES: &[&str] = &[
        "401", "403", "404", "408", "429", "500", "502", "503", "504",
    ];
    for code in HTTP_CODES {
        let mut start = 0;
        while let Some(pos) = lower[start..].find(code) {
            let abs = start + pos;
            let before = lower[..abs].chars().next_back();
            let after = lower[abs + code.len()..].chars().next();
            let boundary_before = before.is_none_or(|c| !c.is_ascii_alphanumeric());
            let boundary_after = after.is_none_or(|c| !c.is_ascii_alphanumeric());
            if boundary_before && boundary_after {
                let mut window_start = abs.saturating_sub(24);
                while !lower.is_char_boundary(window_start) {
                    window_start -= 1;
                }
                let prefix = &lower[window_start..abs];
                if prefix.contains("http")
                    || prefix.contains("status")
                    || prefix.contains("code")
                    || prefix.contains("err")
                {
                    return true;
                }
            }
            start = abs + code.len();
        }
    }
    false
}

fn looks_like_warning_message(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("warning")
        || lower.contains("[warn]")
        || lower.starts_with("warn:")
        || lower.contains(" warn:")
        || lower.contains("deprecated")
        || lower.contains("reconnecting")
        || lower.contains("falling back")
        || lower.contains("notice:")
}

fn is_codex_warning(obj: &Value, message: &str) -> bool {
    let level = obj
        .get("severity")
        .or_else(|| obj.get("level"))
        .and_then(Value::as_str)
        .map(str::to_ascii_lowercase);
    if matches!(level.as_deref(), Some("warning" | "warn")) {
        return true;
    }
    if matches!(level.as_deref(), Some("error" | "fatal")) {
        return false;
    }
    looks_like_warning_message(message) && !contains_provider_error_code(message)
}

fn classify_stderr_line(line: &str) -> Option<Mapped> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if contains_provider_error_code(trimmed) {
        return Some(Mapped::Error(trimmed.to_string()));
    }
    if looks_like_warning_message(trimmed) {
        return Some(Mapped::Warning(trimmed.to_string()));
    }
    None
}

fn parse_codex_line(line: &str) -> Vec<Mapped> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "warning" {
        let message = value
            .get("message")
            .or_else(|| value.get("text"))
            .or_else(|| value.get("detail"))
            .and_then(Value::as_str)
            .unwrap_or("agent ngoài cảnh báo");
        out.push(Mapped::Warning(message.to_string()));
        return out;
    }
    if kind == "error" {
        let message = value
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("agent ngoài báo lỗi");
        if is_codex_warning(&value, message) {
            out.push(Mapped::Warning(message.to_string()));
        } else {
            out.push(Mapped::Error(message.to_string()));
        }
        return out;
    }
    let Some(item) = value.get("item") else {
        return out;
    };
    let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
    let id = item
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("codex-item")
        .to_string();
    let status = status_of(item.get("status").and_then(Value::as_str));
    match item_type {
        "agent_message" => {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                out.push(Mapped::Text(text.to_string()));
            }
        }
        "reasoning" => {
            if let Some(text) = item.get("text").and_then(Value::as_str) {
                out.push(Mapped::Reasoning(text.to_string()));
            }
        }
        "command_execution" => {
            let command = item
                .get("command")
                .and_then(Value::as_str)
                .unwrap_or("command");
            let output = item
                .get("aggregated_output")
                .or_else(|| item.get("output"))
                .and_then(Value::as_str);
            let failed = item
                .get("exit_code")
                .and_then(Value::as_i64)
                .is_some_and(|code| code != 0);
            out.push(Mapped::Tool {
                id,
                title: command.to_string(),
                kind: ToolKind::Exec,
                status: if kind == "item.started" {
                    ToolStatus::Running
                } else if kind == "item.completed" {
                    if failed {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    }
                } else {
                    status
                },
                args: command.to_string(),
                output: output.map(str::to_string),
            });
        }
        "warning" => {
            if let Some(message) = item
                .get("message")
                .or_else(|| item.get("text"))
                .and_then(Value::as_str)
            {
                out.push(Mapped::Warning(message.to_string()));
            }
        }
        "error" => {
            if let Some(message) = item.get("message").and_then(Value::as_str) {
                if is_codex_warning(item, message) {
                    out.push(Mapped::Warning(message.to_string()));
                } else {
                    out.push(Mapped::Error(message.to_string()));
                }
            }
        }
        "file_change" | "patch_apply" => {
            let paths: Vec<String> = item
                .get("changes")
                .and_then(Value::as_array)
                .map(|changes| {
                    changes
                        .iter()
                        .filter_map(|change| change.get("path").and_then(Value::as_str))
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            out.push(Mapped::Tool {
                id,
                title: format!("sửa {}", paths.join(", ")),
                kind: ToolKind::Edit,
                status: if kind == "item.completed" {
                    ToolStatus::Completed
                } else {
                    status
                },
                args: paths.join(", "),
                output: None,
            });
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------------------
// Claude Code
// ---------------------------------------------------------------------------

/// `-p` without a prompt argument makes Claude Code read the task from stdin.
fn claude_args() -> Vec<String> {
    vec![
        "-p".to_string(),
        "--output-format".to_string(),
        "stream-json".to_string(),
        "--verbose".to_string(),
        "--permission-mode".to_string(),
        "acceptEdits".to_string(),
    ]
}

async fn run_claude_with(
    ctx: ExternalContext,
    found: FoundCommand,
    _version: AgentVersion,
) -> Result<ExternalRunResult, ExternalError> {
    let spec = command_spec(&found, &claude_args(), &ctx.cwd);
    run_lines_async(ctx, spec, parse_claude_line).await
}

fn parse_claude_line(line: &str) -> Vec<Mapped> {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match value.get("type").and_then(Value::as_str).unwrap_or("") {
        "assistant" => {
            let Some(content) = value
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
            else {
                return out;
            };
            for block in content {
                match block.get("type").and_then(Value::as_str).unwrap_or("") {
                    "text" => {
                        if let Some(text) = block.get("text").and_then(Value::as_str) {
                            out.push(Mapped::Text(text.to_string()));
                        }
                    }
                    "thinking" => {
                        if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                            out.push(Mapped::Reasoning(text.to_string()));
                        }
                    }
                    "tool_use" => {
                        let id = block
                            .get("id")
                            .and_then(Value::as_str)
                            .unwrap_or("claude-tool");
                        let name = block.get("name").and_then(Value::as_str).unwrap_or("tool");
                        let args = block
                            .get("input")
                            .map(|input| input.to_string())
                            .unwrap_or_default();
                        out.push(Mapped::Tool {
                            id: id.to_string(),
                            title: name.to_string(),
                            kind: kind_of(&name.to_ascii_lowercase()),
                            status: ToolStatus::Running,
                            args,
                            output: None,
                        });
                    }
                    _ => {}
                }
            }
        }
        "user" => {
            let Some(content) = value
                .get("message")
                .and_then(|message| message.get("content"))
                .and_then(Value::as_array)
            else {
                return out;
            };
            for block in content {
                if block.get("type").and_then(Value::as_str) != Some("tool_result") {
                    continue;
                }
                let id = block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or("claude-tool");
                let is_error = block
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let text = match block.get("content") {
                    Some(Value::String(text)) => text.clone(),
                    Some(Value::Array(items)) => items
                        .iter()
                        .filter_map(|item| item.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join("\n"),
                    _ => String::new(),
                };
                out.push(Mapped::Tool {
                    id: id.to_string(),
                    title: "tool".to_string(),
                    kind: ToolKind::Other,
                    status: if is_error {
                        ToolStatus::Failed
                    } else {
                        ToolStatus::Completed
                    },
                    args: String::new(),
                    output: Some(text),
                });
            }
        }
        "result" => {
            if let Some(text) = value.get("result").and_then(Value::as_str) {
                out.push(Mapped::Final(text.to_string()));
            }
            if value.get("is_error").and_then(Value::as_bool) == Some(true) {
                out.push(Mapped::Error("Claude Code báo lỗi.".to_string()));
            }
        }
        _ => {}
    }
    out
}

// ---------------------------------------------------------------------------
// Shared process runner
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
enum Mapped {
    Text(String),
    Reasoning(String),
    Tool {
        id: String,
        title: String,
        kind: ToolKind,
        status: ToolStatus,
        args: String,
        output: Option<String>,
    },
    Warning(String),
    Error(String),
    Final(String),
}

async fn apply(
    sink: &mut ItemSink,
    mapped: Vec<Mapped>,
    final_text: &mut String,
) -> Result<(), ExternalError> {
    for event in mapped {
        match event {
            Mapped::Text(text) => sink.text(&text).await?,
            Mapped::Reasoning(text) => sink.reasoning(&text).await?,
            Mapped::Tool {
                id,
                title,
                kind,
                status,
                args,
                output,
            } => {
                sink.tool(&id, &title, kind, status, &args, output.as_deref())
                    .await?
            }
            Mapped::Warning(message) => sink
                .session
                .emit_external_notice(&sink.turn_id, &format!("[cảnh báo] {message}"))
                .await
                .map_err(|error| ExternalError(error.to_string()))?,
            Mapped::Error(message) => sink
                .session
                .emit_external_notice(&sink.turn_id, &format!("[lỗi] {message}"))
                .await
                .map_err(|error| ExternalError(error.to_string()))?,
            Mapped::Final(text) => *final_text = text,
        }
    }
    Ok(())
}

const EXTERNAL_CHANNEL_CAPACITY: usize = 512;
const MAX_EXTERNAL_LINE_BYTES: usize = 256 * 1024;
const MAX_EXTERNAL_TOTAL_BYTES: usize = 8 * 1024 * 1024;

struct LineMessage {
    line: String,
    is_err: bool,
}

fn forward_lines<R: BufRead>(mut reader: R, tx: mpsc::SyncSender<LineMessage>, is_err: bool) {
    let mut buf: Vec<u8> = Vec::new();
    loop {
        buf.clear();
        let mut overflow = false;
        let mut saw_any = false;
        let mut done = false;
        while !done {
            let available = match reader.fill_buf() {
                Ok(bytes) if !bytes.is_empty() => bytes,
                _ => break,
            };
            saw_any = true;
            let newline = available.iter().position(|byte| *byte == b'\n');
            let take = newline.map_or(available.len(), |position| position + 1);
            let room = MAX_EXTERNAL_LINE_BYTES.saturating_sub(buf.len());
            if take > room {
                buf.extend_from_slice(&available[..room]);
                overflow = true;
            } else {
                buf.extend_from_slice(&available[..take]);
            }
            reader.consume(take);
            done = newline.is_some();
        }
        if !saw_any && buf.is_empty() {
            break;
        }
        let mut line = String::from_utf8_lossy(&buf).into_owned();
        while line.ends_with(['\r', '\n']) {
            line.pop();
        }
        if overflow {
            line.push_str(" [dòng đã bị cắt]");
        }
        if tx.send(LineMessage { line, is_err }).is_err() {
            break;
        }
        if !done {
            break;
        }
    }
}

async fn process_line(
    message: LineMessage,
    sink: &mut ItemSink,
    final_text: &mut String,
    stderr_tail: &mut String,
    unclassified_stderr: &mut String,
    parser: fn(&str) -> Vec<Mapped>,
) -> Result<(), ExternalError> {
    if message.is_err {
        stderr_tail.push_str(&message.line);
        stderr_tail.push('\n');
        if stderr_tail.len() > STDERR_TAIL_BYTES {
            let (cut, _) = truncate_bytes(stderr_tail, STDERR_TAIL_BYTES);
            *stderr_tail = cut;
        }
        if let Some(classified) = classify_stderr_line(&message.line) {
            apply(sink, vec![classified], final_text).await?;
        } else {
            unclassified_stderr.push_str(&message.line);
            unclassified_stderr.push('\n');
            if unclassified_stderr.len() > STDERR_TAIL_BYTES {
                let (cut, _) = truncate_bytes(unclassified_stderr, STDERR_TAIL_BYTES);
                *unclassified_stderr = cut;
            }
        }
    } else {
        let mapped = parser(&message.line);
        apply(sink, mapped, final_text).await?;
    }
    Ok(())
}

async fn run_lines_async(
    ctx: ExternalContext,
    spec: CommandSpec,
    parser: fn(&str) -> Vec<Mapped>,
) -> Result<ExternalRunResult, ExternalError> {
    let job = Job::create(JobLimits {
        kill_on_close: true,
        active_process_limit: Some(64),
        job_memory_limit_bytes: Some(4 * 1024 * 1024 * 1024),
        ui_restrictions: true,
        ..JobLimits::default()
    })
    .map_err(|error| ExternalError(error.to_string()))?;
    let mut environment = scrubbed_environment_vars();
    if let Some(loopback) = &ctx.loopback {
        let extra = loopback_env_vars(&ctx.agent, loopback);
        for (key, value) in extra {
            environment.retain(|(existing, _)| !existing.eq_ignore_ascii_case(&key));
            environment.push((
                std::ffi::OsString::from(key),
                std::ffi::OsString::from(value),
            ));
        }
    }
    // The task travels through stdin, never through the command line: a
    // `.cmd` shim would let cmd.exe expand `%VAR%` and cut at newlines.
    let mut child = spawn_in_job_piped_stdin(&spec, &job, Some(&environment))
        .map_err(|error| ExternalError(error.to_string()))?;
    let mut stdin = child
        .take_stdin()
        .ok_or_else(|| ExternalError("không ghi được stdin".to_string()))?;
    let task = ctx.task.clone();
    std::thread::spawn(move || {
        let _ = stdin.write_all(task.as_bytes());
        let _ = stdin.flush();
        // Dropping the handle closes the pipe so the CLI sees end of input.
    });
    let stdout = child
        .take_stdout()
        .ok_or_else(|| ExternalError("không đọc được stdout".to_string()))?;
    let stderr = child
        .take_stderr()
        .ok_or_else(|| ExternalError("không đọc được stderr".to_string()))?;
    let (tx, rx) = mpsc::sync_channel::<LineMessage>(EXTERNAL_CHANNEL_CAPACITY);
    let stdout_tx = tx.clone();
    std::thread::spawn(move || {
        forward_lines(BufReader::new(stdout), stdout_tx, false);
    });
    std::thread::spawn(move || {
        forward_lines(BufReader::new(stderr), tx, true);
    });

    let mut sink = ItemSink::new(Arc::clone(&ctx.session), ctx.turn_id.clone());
    let mut stderr_tail = String::new();
    let mut unclassified_stderr = String::new();
    let mut final_text = String::new();
    let mut line_budget = MAX_EXTERNAL_TOTAL_BYTES;
    let started = Instant::now();
    let mut cancelled = false;
    let mut timed_out = false;
    let exit_code = loop {
        while let Ok(message) = rx.try_recv() {
            let cost = message.line.len().saturating_add(1);
            if line_budget < cost {
                continue;
            }
            line_budget -= cost;
            process_line(
                message,
                &mut sink,
                &mut final_text,
                &mut stderr_tail,
                &mut unclassified_stderr,
                parser,
            )
            .await?;
        }
        match child.try_wait() {
            Ok(Some(code)) => break Some(code as i32),
            Ok(None) => {}
            Err(error) => return Err(ExternalError(error.to_string())),
        }
        if ctx.cancel.is_cancelled() {
            let _ = job.terminate(1);
            cancelled = true;
            break None;
        }
        if started.elapsed() > EXTERNAL_TIMEOUT {
            let _ = job.terminate(1);
            timed_out = true;
            break None;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    // Drain lines already buffered by the readers.
    let drain_deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < drain_deadline {
        match rx.try_recv() {
            Ok(message) => {
                let cost = message.line.len().saturating_add(1);
                if line_budget < cost {
                    continue;
                }
                line_budget -= cost;
                process_line(
                    message,
                    &mut sink,
                    &mut final_text,
                    &mut stderr_tail,
                    &mut unclassified_stderr,
                    parser,
                )
                .await?;
            }
            Err(mpsc::TryRecvError::Empty) => {
                if cancelled || timed_out {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(mpsc::TryRecvError::Disconnected) => break,
        }
    }
    if !unclassified_stderr.trim().is_empty() && (cancelled || timed_out || exit_code != Some(0)) {
        sink.session
            .emit_external_notice(
                &sink.turn_id,
                &format!("[stderr]\n{}", unclassified_stderr.trim()),
            )
            .await
            .map_err(|error| ExternalError(error.to_string()))?;
    }
    if final_text.is_empty() {
        final_text = sink.final_text.clone();
    }
    Ok(ExternalRunResult {
        exit_code,
        duration_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        cancelled,
        timed_out,
        final_text,
        stderr_tail,
        stop_reason: None,
        acp_activity: None,
    })
}

/// Exposed for the ACP module.
pub(crate) fn acp_spawn(
    spec: &CommandSpec,
    job: &Job,
    environment: &[(std::ffi::OsString, std::ffi::OsString)],
) -> Result<windagent_platform::job::ChildPipes, ExternalError> {
    spawn_in_job_piped_stdin(spec, job, Some(environment))
        .map_err(|error| ExternalError(error.to_string()))
}

/// Live `initialize` probe outcome (DES-G5-311), used by `acp/agents/probe`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcpProbeOutcome {
    pub reachable: bool,
    pub protocol_version: Option<u64>,
    pub reported_version: Option<String>,
    pub agent_name: Option<String>,
    pub capabilities: Vec<String>,
    pub auth_method_ids: Vec<String>,
    pub error: Option<String>,
}

/// Runs one short `initialize` handshake against an ACP agent in its own
/// Job Object. Blocking; callers use `spawn_blocking` from async code.
#[must_use]
pub fn probe_acp_agent(config: &AcpAgentConfig, cwd: &Path) -> AcpProbeOutcome {
    acp::probe_agent(config, cwd)
}

/// Pure ACP helpers (capability negotiation, permission classification and
/// selection, mode/config mapping) re-exported for the host and tests.
pub use acp::{
    AcpConfigOptionChoice, AcpNegotiated, AcpPermissionClass, AcpPromptOutcome, AcpSession,
    classify_acp_permission, negotiate_acp_initialize, resolve_acp_config_option,
    resolve_acp_mode_id, select_permission_option,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_codex_line_maps_warnings_without_error_variant() {
        let top_warn = parse_codex_line(r#"{"type":"warning","message":"slow connection"}"#);
        assert_eq!(top_warn, vec![Mapped::Warning("slow connection".into())]);

        let sev_warn = parse_codex_line(
            r#"{"type":"error","severity":"warning","message":"deprecated option"}"#,
        );
        assert_eq!(sev_warn, vec![Mapped::Warning("deprecated option".into())]);

        let reconnect = parse_codex_line(
            r#"{"type":"error","message":"Reconnecting... 1/5 (stream disconnected)"}"#,
        );
        assert_eq!(
            reconnect,
            vec![Mapped::Warning(
                "Reconnecting... 1/5 (stream disconnected)".into()
            )]
        );

        let item_warn = parse_codex_line(
            r#"{"type":"item.completed","item":{"id":"w1","type":"warning","message":"sandbox fallback"}}"#,
        );
        assert_eq!(item_warn, vec![Mapped::Warning("sandbox fallback".into())]);

        let item_sev_warn = parse_codex_line(
            r#"{"type":"item.completed","item":{"id":"w2","type":"error","level":"warn","message":"falling back to default"}}"#,
        );
        assert_eq!(
            item_sev_warn,
            vec![Mapped::Warning("falling back to default".into())]
        );
    }

    #[test]
    fn parse_codex_line_and_claude_keep_real_errors_as_error() {
        let top_err = parse_codex_line(r#"{"type":"error","message":"HTTP 401 invalid_api_key"}"#);
        assert_eq!(
            top_err,
            vec![Mapped::Error("HTTP 401 invalid_api_key".into())]
        );

        let warn_with_code = parse_codex_line(
            r#"{"type":"error","message":"Warning: upstream returned HTTP 429 rate_limit_exceeded"}"#,
        );
        assert_eq!(
            warn_with_code,
            vec![Mapped::Error(
                "Warning: upstream returned HTTP 429 rate_limit_exceeded".into()
            )]
        );

        let item_err = parse_codex_line(
            r#"{"type":"item.completed","item":{"id":"e1","type":"error","message":"fatal failure"}}"#,
        );
        assert_eq!(item_err, vec![Mapped::Error("fatal failure".into())]);

        let claude_err = parse_claude_line(
            r#"{"type":"result","subtype":"error","result":"failed","is_error":true}"#,
        );
        assert!(
            claude_err
                .iter()
                .any(|m| matches!(m, Mapped::Error(msg) if msg.contains("Claude Code"))),
            "{claude_err:?}"
        );
    }

    #[test]
    fn stderr_classification_separates_warnings_from_provider_error_codes() {
        assert_eq!(
            classify_stderr_line("WARNING: model alias deprecated, falling back"),
            Some(Mapped::Warning(
                "WARNING: model alias deprecated, falling back".into()
            ))
        );
        assert_eq!(
            classify_stderr_line("WARNING: HTTP 429 rate_limit_exceeded"),
            Some(Mapped::Error(
                "WARNING: HTTP 429 rate_limit_exceeded".into()
            ))
        );
        assert_eq!(
            classify_stderr_line("Error: invalid_api_key provided"),
            Some(Mapped::Error("Error: invalid_api_key provided".into()))
        );
        assert_eq!(classify_stderr_line("normal diagnostic output"), None);
    }

    #[test]
    fn provider_error_code_window_handles_multibyte_utf8_before_code() {
        // Vietnamese text before the code: no panic, classification unchanged
        // (no provider keyword in the look-back window, no warning wording).
        assert_eq!(classify_stderr_line("lỗi kết nối: mã trạng thái 503"), None);
        // A multi-byte character sits exactly 24 bytes before "503", so the
        // naive window start would land inside it; the window must be moved
        // back to a char boundary and still see "status" in the prefix.
        let line = format!("{}ă{} status 503", "a".repeat(10), "b".repeat(15));
        assert_eq!(
            classify_stderr_line(&line),
            Some(Mapped::Error(line.clone()))
        );
    }

    fn acp_config(
        command: &str,
        args: &[&str],
        method: Option<windagent_extension_api::AcpInstallMethod>,
    ) -> AcpAgentConfig {
        AcpAgentConfig {
            name: "test-agent".to_string(),
            command: command.to_string(),
            args: args.iter().map(|arg| arg.to_string()).collect(),
            id: Some("test-agent".to_string()),
            env: Vec::new(),
            install_method: method,
            resolved_command: None,
            source: windagent_extension_api::AcpAgentSource::Registry,
            declaration_pin: None,
        }
    }

    #[test]
    fn resolve_binary_to_absolute_cmd_path() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("opencode.cmd"), "@echo off\r\n").expect("fake shim");
        let config = acp_config("opencode", &["acp"], Some(AcpInstallMethod::Binary));
        let launch = resolve_acp_command_in(&config, dir.path(), &[dir.path().to_path_buf()])
            .expect("binary resolves");
        assert!(launch.found.program.is_absolute(), "{launch:?}");
        assert!(launch.found.program.ends_with("opencode.cmd"), "{launch:?}");
        assert!(launch.found.via_cmd);
        assert_eq!(launch.args, vec!["acp".to_string()]);
    }

    #[test]
    fn resolve_npx_to_absolute_runner_with_pinned_spec() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("npx.cmd"), "@echo off\r\n").expect("fake npx");
        let config = acp_config(
            "@scope/fake-agent@1.2.3",
            &["--acp"],
            Some(AcpInstallMethod::Npx),
        );
        let launch = resolve_acp_command_in(&config, dir.path(), &[dir.path().to_path_buf()])
            .expect("npx resolves");
        assert!(launch.found.program.is_absolute(), "{launch:?}");
        assert!(launch.found.program.ends_with("npx.cmd"), "{launch:?}");
        assert_eq!(
            launch.args,
            vec![
                "--yes".to_string(),
                "@scope/fake-agent@1.2.3".to_string(),
                "--acp".to_string(),
            ]
        );
        assert_eq!(launch.package_version.as_deref(), Some("1.2.3"));
    }

    #[test]
    fn resolve_uvx_pin_uses_pinned_argv_verbatim_once() {
        use windagent_extension_api::{AcpDeclarationPin, AcpInstallMethod};
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("uvx.exe"), "").expect("fake uvx");
        let mut config = acp_config("fake-agent", &["--acp"], Some(AcpInstallMethod::Uvx));
        // Pin shape produced by `declaration_pin_for`: full argv, prefix once.
        config.declaration_pin = Some(AcpDeclarationPin {
            resolved_command: dir.path().join("uvx.exe").to_string_lossy().into_owned(),
            args: vec!["fake-agent@2.0.0".to_string(), "--acp".to_string()],
            package_version: Some("2.0.0".to_string()),
            hash: "pinned".to_string(),
        });
        let launch = resolve_acp_command_in(&config, dir.path(), &[dir.path().to_path_buf()])
            .expect("uvx resolves");
        assert_eq!(
            launch.args,
            vec!["fake-agent@2.0.0".to_string(), "--acp".to_string()]
        );
        assert_eq!(launch.package_version.as_deref(), Some("2.0.0"));
    }

    #[test]
    fn resolve_never_executes_registry_shell_strings() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        let config = acp_config(
            "evil; touch pwned #",
            &["--acp"],
            Some(AcpInstallMethod::Binary),
        );
        let resolved = resolve_acp_command_in(&config, dir.path(), &[dir.path().to_path_buf()]);
        assert!(resolved.is_err(), "shell-shaped command must not resolve");
        assert!(!dir.path().join("pwned").exists());
    }

    #[test]
    fn split_package_spec_handles_scoped_names() {
        assert_eq!(
            split_package_spec("@scope/pkg@1.0.0"),
            ("@scope/pkg".to_string(), Some("1.0.0".to_string()))
        );
        assert_eq!(
            split_package_spec("@scope/pkg"),
            ("@scope/pkg".to_string(), None)
        );
        assert_eq!(
            split_package_spec("pkg@2.0"),
            ("pkg".to_string(), Some("2.0".to_string()))
        );
        assert_eq!(split_package_spec("pkg"), ("pkg".to_string(), None));
    }

    #[test]
    fn acp_presets_match_des310() {
        let opencode = acp_preset("opencode").expect("opencode preset");
        assert_eq!(opencode.command, "opencode");
        assert_eq!(opencode.args, vec!["acp".to_string()]);
        assert_eq!(opencode.source, AcpAgentSource::Preset);
        let agy = acp_preset("agy").expect("agy preset");
        assert_eq!(agy.command, "agy");
        assert_eq!(agy.args, vec!["acp".to_string()]);
        assert!(acp_preset("unknown").is_none());
    }

    #[test]
    fn declaration_pin_detects_command_and_version_changes() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        let program = dir.path().join("fake.cmd");
        std::fs::write(&program, "@echo off\r\n").expect("fake shim");
        let launch = ResolvedAcpLaunch {
            found: FoundCommand {
                program: program.clone(),
                via_cmd: true,
            },
            args: vec!["acp".to_string()],
            package_version: None,
            hash_program_content: true,
        };
        let pin = declaration_pin_for(&launch);
        assert!(pin_matches(&pin, &launch));
        assert_eq!(pin.hash.len(), 64, "sha-256 hex pin");

        let mut changed_args = launch.clone();
        changed_args.args = vec!["--changed".to_string()];
        assert!(!pin_matches(&pin, &changed_args));

        let mut changed_version = launch.clone();
        changed_version.package_version = Some("9.9.9".to_string());
        assert!(!pin_matches(&pin, &changed_version));

        // And a config carrying the pin resolves with the pinned argv.
        let mut config = acp_config(
            "ignored-after-pin",
            &["--changed"],
            Some(AcpInstallMethod::Binary),
        );
        config.declaration_pin = Some(pin);
        let resolved = resolve_acp_command_in(&config, dir.path(), &[]).expect("pin resolves");
        assert_eq!(resolved.args, vec!["acp".to_string()]);
        // The resolver canonicalises the program path (8.3 short names on CI
        // temp dirs, junctions), so compare against the canonical form.
        let canonical = std::fs::canonicalize(&program).expect("canonical program");
        assert_eq!(
            resolved.found.program,
            windagent_platform::fs::strip_verbatim(&canonical)
        );
    }

    #[test]
    fn declaration_pin_round_trip_npx_stores_runner_prefix_once() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("npx.cmd"), "@echo off\r\n").expect("fake npx");
        let dirs = [dir.path().to_path_buf()];
        let mut config = acp_config(
            "@scope/fake-agent@1.2.3",
            &["--acp"],
            Some(AcpInstallMethod::Npx),
        );
        let current =
            resolve_acp_command_current_in(&config, dir.path(), &dirs).expect("current resolves");
        let pin = declaration_pin_for(&current);
        assert_eq!(
            pin.args,
            vec![
                "--yes".to_string(),
                "@scope/fake-agent@1.2.3".to_string(),
                "--acp".to_string()
            ],
            "pin must store the runner prefix exactly once"
        );
        assert!(pin_matches(&pin, &current));
        config.declaration_pin = Some(pin.clone());
        let pinned = resolve_acp_command_in(&config, dir.path(), &dirs).expect("pinned resolves");
        assert_eq!(
            pinned.args, pin.args,
            "no duplicated --yes/spec on re-resolve"
        );
        assert_eq!(pinned.package_version.as_deref(), Some("1.2.3"));
    }

    #[test]
    fn declaration_pin_round_trip_uvx_stores_runner_prefix_once() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        std::fs::write(dir.path().join("uvx.exe"), "").expect("fake uvx");
        let dirs = [dir.path().to_path_buf()];
        let mut config = acp_config("fake-agent@2.0.0", &["--acp"], Some(AcpInstallMethod::Uvx));
        let current =
            resolve_acp_command_current_in(&config, dir.path(), &dirs).expect("current resolves");
        let pin = declaration_pin_for(&current);
        assert_eq!(
            pin.args,
            vec!["fake-agent@2.0.0".to_string(), "--acp".to_string()]
        );
        assert!(pin_matches(&pin, &current));
        config.declaration_pin = Some(pin.clone());
        let pinned = resolve_acp_command_in(&config, dir.path(), &dirs).expect("pinned resolves");
        assert_eq!(
            pinned.args, pin.args,
            "spec must not be duplicated on re-resolve"
        );
        assert_eq!(pinned.package_version.as_deref(), Some("2.0.0"));
    }

    #[test]
    fn npx_pin_missing_runner_fails_closed_without_path_fallback() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        let other = tempfile::tempdir().expect("other dir");
        std::fs::write(dir.path().join("npx.cmd"), "@echo off\r\n").expect("fake npx");
        // A stand-in runner on the search path after the pinned one is gone.
        std::fs::write(other.path().join("npx.cmd"), "@echo off\r\nrem other\r\n")
            .expect("other npx");
        let dirs = [dir.path().to_path_buf()];
        let mut config = acp_config(
            "@scope/fake-agent@1.2.3",
            &["--acp"],
            Some(AcpInstallMethod::Npx),
        );
        let current =
            resolve_acp_command_current_in(&config, dir.path(), &dirs).expect("current resolves");
        config.declaration_pin = Some(declaration_pin_for(&current));
        std::fs::remove_file(dir.path().join("npx.cmd")).expect("remove pinned runner");
        let resolved = resolve_acp_command_in(&config, dir.path(), &[other.path().to_path_buf()]);
        assert!(
            resolved.is_err(),
            "missing pinned npx runner must fail closed, got {resolved:?}"
        );
    }

    #[test]
    fn binary_pin_missing_fails_closed_without_path_fallback() {
        use windagent_extension_api::{AcpDeclarationPin, AcpInstallMethod};
        let dir = tempfile::tempdir().expect("temp dir");
        // A different program with the config's name sits on the search path.
        std::fs::write(dir.path().join("other.cmd"), "@echo off\r\n").expect("stand-in");
        let mut config = acp_config("other", &[], Some(AcpInstallMethod::Binary));
        config.declaration_pin = Some(AcpDeclarationPin {
            resolved_command: dir
                .path()
                .join("missing-agent.cmd")
                .to_string_lossy()
                .into_owned(),
            args: Vec::new(),
            package_version: None,
            hash: "pinned".to_string(),
        });
        let resolved = resolve_acp_command_in(&config, dir.path(), &[dir.path().to_path_buf()]);
        assert!(
            resolved.is_err(),
            "missing pinned binary must fail closed, got {resolved:?}"
        );
    }

    #[test]
    fn relative_command_resolves_against_explicit_cwd_not_process_cwd() {
        use windagent_extension_api::AcpInstallMethod;
        let dir = tempfile::tempdir().expect("temp dir");
        let a = dir.path().join("cwda");
        let b = dir.path().join("cwdb");
        std::fs::create_dir_all(&a).expect("cwda");
        std::fs::create_dir_all(&b).expect("cwdb");
        std::fs::write(a.join("agent.cmd"), "@echo off\r\nrem a\r\n").expect("agent a");
        std::fs::write(b.join("agent.cmd"), "@echo off\r\nrem b\r\n").expect("agent b");
        let config = acp_config("./agent.cmd", &[], Some(AcpInstallMethod::Binary));
        let launch_a = resolve_acp_command_in(&config, &a, &[]).expect("resolves against a");
        let launch_b = resolve_acp_command_in(&config, &b, &[]).expect("resolves against b");
        assert!(
            launch_a.found.program.ends_with("cwda/agent.cmd"),
            "{launch_a:?}"
        );
        assert!(
            launch_b.found.program.ends_with("cwdb/agent.cmd"),
            "{launch_b:?}"
        );
        assert_ne!(launch_a.found.program, launch_b.found.program);
    }

    #[test]
    fn exact_package_version_rejects_tags_ranges_and_partials() {
        for version in [
            "1.2.3",
            "v1.2.3",
            "1.2.3-beta.1",
            "0.0.10",
            "10.20.30+build",
        ] {
            assert!(is_exact_package_version(version), "{version} must be exact");
        }
        for version in [
            "latest", "next", "beta", "", "1", "1.2", "1.2.x", "^1.2.3", "~1.2.3", ">=1.0.0",
        ] {
            assert!(!is_exact_package_version(version), "{version} must float");
        }
    }

    #[test]
    fn unpinned_npx_uvx_spec_is_flagged_binary_is_not() {
        use windagent_extension_api::AcpInstallMethod;
        for command in ["pkg", "pkg@latest", "pkg@1.2", "@scope/pkg@next"] {
            let config = acp_config(command, &[], Some(AcpInstallMethod::Npx));
            let error = unpinned_package_spec_error(&config).expect("npx floating spec flagged");
            assert!(error.contains("chưa ghim"), "{error}");
            let config = acp_config(command, &[], Some(AcpInstallMethod::Uvx));
            assert!(
                unpinned_package_spec_error(&config).is_some(),
                "{command} uvx flagged"
            );
        }
        for command in ["pkg@1.2.3", "@scope/pkg@0.1.0"] {
            let config = acp_config(command, &[], Some(AcpInstallMethod::Npx));
            assert!(
                unpinned_package_spec_error(&config).is_none(),
                "{command} exact"
            );
        }
        let binary = acp_config("pkg@latest", &[], Some(AcpInstallMethod::Binary));
        assert!(unpinned_package_spec_error(&binary).is_none());
    }

    #[test]
    fn diff_block_counts_once_per_tool_call_and_replaces_fallback() {
        let mut activity = AcpActivity::default();
        // fs/write fallback arrives first, then the diff block replaces it.
        activity.record_diff_fallback("t1", "b.txt", 5, 0);
        activity.record_diff_block("t1", "b.txt", 2, 1);
        // The same block resent via tool_call_update is not counted again,
        // and a late fs/write fallback after the block is ignored.
        activity.record_diff_block("t1", "b.txt", 2, 1);
        activity.record_diff_fallback("t1", "b.txt", 5, 0);
        let entry = activity
            .diff_by_path
            .iter()
            .find(|entry| entry.path == "b.txt")
            .expect("b.txt entry");
        assert_eq!((entry.added_lines, entry.removed_lines), (2, 1));
        // A different tool call editing the same path counts separately.
        activity.record_diff_block("t2", "b.txt", 1, 0);
        let entry = activity
            .diff_by_path
            .iter()
            .find(|entry| entry.path == "b.txt")
            .expect("b.txt entry");
        assert_eq!((entry.added_lines, entry.removed_lines), (3, 1));
        // Fallback alone (no diff block ever) still counts.
        activity.record_diff_fallback("t3", "c.txt", 4, 0);
        let entry = activity
            .diff_by_path
            .iter()
            .find(|entry| entry.path == "c.txt")
            .expect("c.txt entry");
        assert_eq!((entry.added_lines, entry.removed_lines), (4, 0));
    }

    #[test]
    fn launch_hash_changes_when_binary_content_changes() {
        let dir = tempfile::tempdir().expect("temp dir");
        let program = dir.path().join("agent.cmd");
        std::fs::write(&program, "@echo off\r\nrem v1\r\n").expect("shim v1");
        let launch = ResolvedAcpLaunch {
            found: FoundCommand {
                program: program.clone(),
                via_cmd: true,
            },
            args: vec!["acp".to_string()],
            package_version: None,
            hash_program_content: true,
        };
        let before = launch_command_hash(&launch);
        std::fs::write(&program, "@echo off\r\nrem v2-upgraded\r\n").expect("shim v2");
        assert_ne!(before, launch_command_hash(&launch));
    }
}
