//! External coding agents (DES-G3-034, SEC-G3-008): Codex CLI, Claude Code and
//! generic ACP agents over stdio.
//!
//! Every run gets its own Job Object and a scrubbed environment; the agent uses
//! its own login. Output is untrusted data and is streamed into a child session
//! as ordinary items.

mod acp;

use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio_util::sync::CancellationToken;
use windagent_platform::job::{
    CommandSpec, Job, JobLimits, spawn_in_job_piped, spawn_in_job_piped_stdin,
};
use windagent_protocol::v3::{AcpAgentConfig, ToolCallId, ToolKind, ToolStatus, TurnId};

use crate::exec::scrubbed_environment_vars;
use crate::session::Session;
use crate::tools::truncate_bytes;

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
    pub workspace: Arc<windagent_workspace::registry::Workspace>,
    pub acp: Option<AcpAgentConfig>,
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

pub fn find_command(name: &str) -> Option<FoundCommand> {
    let direct = PathBuf::from(name);
    if direct.is_file() {
        let via_cmd = matches!(
            direct.extension().and_then(|value| value.to_str()),
            Some("cmd" | "bat")
        );
        return Some(FoundCommand {
            program: direct,
            via_cmd,
        });
    }
    let extensions: &[&str] = if cfg!(windows) {
        &["", ".exe", ".cmd", ".bat"]
    } else {
        &[""]
    };
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        for extension in extensions {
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
pub struct AcpAgent;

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
        None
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
        return Some(Box::new(AcpAgent));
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
                    windagent_protocol::v3::SessionUpdate::ToolCallUpdate {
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
                    .complete_item(crate::session::Item::ToolResult {
                        item_id: crate::session::new_item_id(),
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

struct LineMessage {
    line: String,
    is_err: bool,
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
    let (tx, rx) = mpsc::channel::<LineMessage>();
    let stdout_tx = tx.clone();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if stdout_tx
                .send(LineMessage {
                    line,
                    is_err: false,
                })
                .is_err()
            {
                break;
            }
        }
    });
    std::thread::spawn(move || {
        let reader = BufReader::new(stderr);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(LineMessage { line, is_err: true }).is_err() {
                break;
            }
        }
    });

    let mut sink = ItemSink::new(Arc::clone(&ctx.session), ctx.turn_id.clone());
    let mut stderr_tail = String::new();
    let mut unclassified_stderr = String::new();
    let mut final_text = String::new();
    let started = Instant::now();
    let mut cancelled = false;
    let mut timed_out = false;
    let exit_code = loop {
        while let Ok(message) = rx.try_recv() {
            if message.is_err {
                stderr_tail.push_str(&message.line);
                stderr_tail.push('\n');
                if stderr_tail.len() > STDERR_TAIL_BYTES {
                    let (cut, _) = truncate_bytes(&stderr_tail, STDERR_TAIL_BYTES);
                    stderr_tail = cut;
                }
                if let Some(classified) = classify_stderr_line(&message.line) {
                    apply(&mut sink, vec![classified], &mut final_text).await?;
                } else {
                    unclassified_stderr.push_str(&message.line);
                    unclassified_stderr.push('\n');
                    if unclassified_stderr.len() > STDERR_TAIL_BYTES {
                        let (cut, _) = truncate_bytes(&unclassified_stderr, STDERR_TAIL_BYTES);
                        unclassified_stderr = cut;
                    }
                }
            } else {
                let mapped = parser(&message.line);
                apply(&mut sink, mapped, &mut final_text).await?;
            }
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
                if message.is_err {
                    stderr_tail.push_str(&message.line);
                    stderr_tail.push('\n');
                    if let Some(classified) = classify_stderr_line(&message.line) {
                        apply(&mut sink, vec![classified], &mut final_text).await?;
                    } else {
                        unclassified_stderr.push_str(&message.line);
                        unclassified_stderr.push('\n');
                    }
                } else {
                    let mapped = parser(&message.line);
                    apply(&mut sink, mapped, &mut final_text).await?;
                }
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
    })
}

/// Exposed for the ACP module.
pub(crate) fn acp_spawn(
    spec: &CommandSpec,
    job: &Job,
) -> Result<windagent_platform::job::ChildPipes, ExternalError> {
    let environment = scrubbed_environment_vars();
    spawn_in_job_piped_stdin(spec, job, Some(&environment))
        .map_err(|error| ExternalError(error.to_string()))
}

/// Exposed for the ACP module.
pub(crate) fn acp_command(
    config: &AcpAgentConfig,
    cwd: &Path,
) -> Result<CommandSpec, ExternalError> {
    let found = find_command(&config.command).ok_or_else(|| {
        ExternalError(format!(
            "Không tìm thấy ACP agent `{}` trên PATH.",
            config.command
        ))
    })?;
    Ok(command_spec(&found, &config.args, cwd))
}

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
}
