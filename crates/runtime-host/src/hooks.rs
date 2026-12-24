//! M3a Hooks engine (TASK-G5-007, DES-G5-109, DES-G5-110, SEC-G5-003,
//! DES-G5-010, DES-G5-003, ADR-G5-004).
//!
//! Reads command hooks from two sources:
//! 1. Profile hooks in `HostSettings.hooks.profile_hooks` (no approval needed).
//! 2. Workspace hooks in `<workspace>/.claude/settings.json` (must be approved
//!    per workspace with an approval hash covering both `hook_id` and every
//!    in-workspace script file referenced by the command).
//!
//! Every hook runs exclusively through [`ProcessSupervisor::run_short_lived`]
//! inside its own Windows Job Object (`KILL_ON_JOB_CLOSE`, `CREATE_NO_WINDOW`,
//! core whitelisted environment, event-scoped timeout).

use crate::base::Base;
use crate::supervisor::ProcessSupervisor;
use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

use futures_util::future::BoxFuture;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;
use windagent_agent::{
    AfterToolEffect, AfterToolHookInput, BeforeToolDecision, BeforeToolHookInput,
    HookLifecycleOutcome, InterruptHookInput, Session, SessionEndHookInput, SessionStartHookInput,
    StopHookInput, ToolHookRunner, UserPromptHookInput,
};
use windagent_extension_api::{
    HookDecl, HookKind, HookOnFailure, HookOutcome, HookScriptContent, HookSource, HookView,
    HooksSettings,
};
use windagent_redaction::redact_secrets;
use windagent_setting_api::HostSettings;
use windagent_store::{AuditKind, AuditRecord};
use windagent_types::{SafeU64, SessionId, TurnId, WorkspaceId};

use crate::supervisor::{ManagedEnv, ShortLivedSpec, ShortLivedStatus};

/// Maximum characters kept in `HookRan.summary` (DES-G5-003).
pub const HOOK_SUMMARY_MAX_CHARS: usize = 200;

/// Maximum bytes kept for combined `additionalContext` across hooks of one event
/// (matches the loop inline ceiling `INLINE_TOOL_LIMIT` = 16 KiB, DES-G5-110).
pub const HOOK_ADDITIONAL_CONTEXT_MAX_BYTES: usize = 16 * 1024;

/// Hard size limit for a referenced script to be shown in the approval
/// dialog and covered by the approval hash. Larger scripts are never read;
/// their hook cannot be approved (SEC-G5-003).
pub const HOOK_SCRIPT_MAX_BYTES: usize = 1024 * 1024;

/// Maximum bytes of `tool_response.text` forwarded on stdin for `PostToolUse`.
const POST_TOOL_RESPONSE_MAX_BYTES: usize = 32 * 1024;

/// Relative path to Claude-compatible workspace hooks config (DES-G5-109).
pub const WORKSPACE_SETTINGS_REL: &str = ".claude/settings.json";

/// The seven M3a hook events (DES-G5-109 / DES-G5-110).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HookEvent {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    Stop,
    Interrupt,
    SessionEnd,
}

impl HookEvent {
    pub const ALL: [Self; 7] = [
        Self::SessionStart,
        Self::UserPromptSubmit,
        Self::PreToolUse,
        Self::PostToolUse,
        Self::Stop,
        Self::Interrupt,
        Self::SessionEnd,
    ];

    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "SessionStart" => Some(Self::SessionStart),
            "UserPromptSubmit" => Some(Self::UserPromptSubmit),
            "PreToolUse" => Some(Self::PreToolUse),
            "PostToolUse" => Some(Self::PostToolUse),
            "Stop" => Some(Self::Stop),
            "Interrupt" => Some(Self::Interrupt),
            "SessionEnd" => Some(Self::SessionEnd),
            _ => None,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SessionStart => "SessionStart",
            Self::UserPromptSubmit => "UserPromptSubmit",
            Self::PreToolUse => "PreToolUse",
            Self::PostToolUse => "PostToolUse",
            Self::Stop => "Stop",
            Self::Interrupt => "Interrupt",
            Self::SessionEnd => "SessionEnd",
        }
    }

    #[must_use]
    pub const fn is_tool_event(self) -> bool {
        matches!(self, Self::PreToolUse | Self::PostToolUse)
    }

    #[must_use]
    pub const fn is_blockable(self) -> bool {
        matches!(self, Self::PreToolUse | Self::UserPromptSubmit)
    }

    /// Default and bounded timeout per event (DES-G5-110).
    #[must_use]
    pub fn timeout(self, configured_secs: Option<u64>) -> Duration {
        let (default_s, min_s, max_s) = match self {
            Self::SessionStart | Self::Stop => (30u64, 1u64, 600u64),
            Self::UserPromptSubmit | Self::PreToolUse | Self::PostToolUse => (60u64, 1u64, 600u64),
            Self::SessionEnd | Self::Interrupt => (1u64, 1u64, 3u64),
        };
        let seconds = configured_secs.unwrap_or(default_s).clamp(min_s, max_s);
        Duration::from_secs(seconds)
    }
}

/// Canonical normalized hook declaration used for hashing, listing, and execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NormalizedHook {
    pub source: HookSource,
    pub event: HookEvent,
    pub matcher: Option<String>,
    pub kind: HookKind,
    pub command: String,
    pub command_windows: Option<String>,
    pub timeout_secs: Option<u64>,
    pub on_failure: Option<HookOnFailure>,
}

impl NormalizedHook {
    /// Effective command executed on the current platform (DES-G5-110).
    #[must_use]
    pub fn effective_command(&self) -> &str {
        if cfg!(windows)
            && let Some(cmd_win) = self
                .command_windows
                .as_deref()
                .filter(|value| !value.trim().is_empty())
        {
            return cmd_win;
        }
        &self.command
    }

    /// Canonical JSON over the exact eight fields
    /// `{source, event, matcher, type, command, commandWindows, timeout, onFailure}`
    /// with absent fields omitted and keys sorted lexicographically
    /// (SEC-G5-003, DES-G5-109, DES-G5-010).
    #[must_use]
    pub fn canonical_json(&self) -> String {
        let mut fields: BTreeMap<&'static str, Value> = BTreeMap::new();
        fields.insert(
            "source",
            Value::String(match self.source {
                HookSource::Workspace => "workspace".to_string(),
                HookSource::Profile => "profile".to_string(),
            }),
        );
        fields.insert("event", Value::String(self.event.as_str().to_string()));
        if let Some(matcher) = &self.matcher {
            fields.insert("matcher", Value::String(matcher.clone()));
        }
        fields.insert(
            "type",
            Value::String(match self.kind {
                HookKind::Command => "command".to_string(),
            }),
        );
        fields.insert("command", Value::String(self.command.clone()));
        if let Some(command_windows) = &self.command_windows {
            fields.insert("commandWindows", Value::String(command_windows.clone()));
        }
        if let Some(timeout) = self.timeout_secs {
            fields.insert("timeout", Value::Number(timeout.into()));
        }
        if let Some(on_failure) = self.on_failure {
            fields.insert(
                "onFailure",
                Value::String(match on_failure {
                    HookOnFailure::Ignore => "ignore".to_string(),
                    HookOnFailure::Block => "block".to_string(),
                }),
            );
        }
        serde_json::to_string(&fields).unwrap_or_else(|_| "{}".to_string())
    }

    /// Lowercase hex SHA-256 of [`Self::canonical_json`].
    #[must_use]
    pub fn hook_id(&self) -> String {
        sha256_hex(self.canonical_json().as_bytes())
    }

    /// Checks whether this hook's matcher matches `tool_name` for tool events.
    /// Non-tool events ignore the matcher (DES-G5-109).
    pub fn matches_tool(&self, tool_name: Option<&str>) -> Result<bool, String> {
        if !self.event.is_tool_event() {
            return Ok(true);
        }
        let Some(pattern) = self.matcher.as_deref().map(str::trim) else {
            return Ok(true);
        };
        if pattern.is_empty() || pattern == "*" {
            return Ok(true);
        }
        let regex = Regex::new(pattern).map_err(|error| error.to_string())?;
        Ok(regex.is_match(tool_name.unwrap_or("")))
    }

    #[must_use]
    pub const fn on_failure_block(&self) -> bool {
        matches!(self.on_failure, Some(HookOnFailure::Block))
    }
}

/// Result of loading hooks from one or more sources.
#[derive(Debug, Clone, Default)]
pub struct LoadedHooks {
    pub hooks: Vec<NormalizedHook>,
    pub warnings: Vec<String>,
}

/// Result of resolving in-workspace scripts referenced by a hook command.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScriptAnalysis {
    pub scripts: Vec<HookScriptContent>,
    pub warnings: Vec<String>,
    /// True when a referenced in-workspace script exceeds
    /// [`HOOK_SCRIPT_MAX_BYTES`] and therefore cannot be approved.
    pub oversized: bool,
}

/// Lowercase hex SHA-256 of arbitrary bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Computes the approval hash over `hook_id` plus every referenced in-workspace
/// script's path and SHA-256 (SEC-G5-003, DES-G5-010).
#[must_use]
pub fn compute_approval_hash(hook_id: &str, scripts: &[HookScriptContent]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(hook_id.as_bytes());
    for script in scripts {
        hasher.update(b"\n");
        hasher.update(script.path.as_bytes());
        hasher.update(b":");
        hasher.update(script.sha256.as_bytes());
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Loads profile hooks from `HostSettings.hooks.profile_hooks`.
#[must_use]
pub fn load_profile_hooks(settings: &HostSettings) -> LoadedHooks {
    let mut result = LoadedHooks::default();
    let Some(hooks_settings) = settings.hooks.as_ref() else {
        return result;
    };
    for decl in &hooks_settings.profile_hooks {
        parse_profile_decl(decl, &mut result);
    }
    result
}

fn parse_profile_decl(decl: &HookDecl, out: &mut LoadedHooks) {
    let Some(event) = HookEvent::parse(&decl.event) else {
        out.warnings.push(format!(
            "Sự kiện hook profile '{}' không được hỗ trợ trong M3a; đã bỏ qua.",
            decl.event
        ));
        return;
    };
    if decl.command.trim().is_empty() {
        out.warnings.push(format!(
            "Hook profile cho {} có lệnh rỗng; đã bỏ qua.",
            event.as_str()
        ));
        return;
    }
    if event.is_tool_event()
        && let Some(pattern) = decl.matcher.as_deref().map(str::trim)
        && !pattern.is_empty()
        && pattern != "*"
        && let Err(error) = Regex::new(pattern)
    {
        out.warnings.push(format!(
            "Matcher '{pattern}' của hook profile {} không biên dịch được ({error}); đã bỏ qua.",
            event.as_str()
        ));
        return;
    }
    out.hooks.push(NormalizedHook {
        source: HookSource::Profile,
        event,
        matcher: decl.matcher.clone(),
        kind: decl.kind,
        command: decl.command.clone(),
        command_windows: decl.command_windows.clone(),
        timeout_secs: decl.timeout_secs.map(SafeU64::get),
        on_failure: decl.on_failure,
    });
}

/// Loads workspace hooks from `<workspace_root>/.claude/settings.json`
/// (DES-G5-109). A missing file returns an empty list with no warnings; a
/// malformed file returns an empty workspace list plus a warning.
#[must_use]
pub fn load_workspace_hooks(workspace_root: &Path) -> LoadedHooks {
    let mut out = LoadedHooks::default();
    let path = workspace_root.join(".claude").join("settings.json");
    // SEC-G5-003: a symlinked/junctioned settings file must not pull hook
    // declarations from outside the workspace into the trusted list.
    if let (Ok(canonical_root), Ok(canonical_path)) =
        (fs::canonicalize(workspace_root), fs::canonicalize(&path))
        && !canonical_path.starts_with(&canonical_root)
    {
        out.warnings
            .push(".claude/settings.json trỏ ra ngoài workspace, bỏ qua".to_string());
        return out;
    }
    let raw = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return out,
        Err(error) => {
            out.warnings
                .push(format!("Không đọc được {WORKSPACE_SETTINGS_REL}: {error}"));
            return out;
        }
    };
    let root: Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(error) => {
            out.warnings.push(format!(
                "Tệp {WORKSPACE_SETTINGS_REL} không phải JSON hợp lệ: {error}"
            ));
            return out;
        }
    };
    let Some(root_obj) = root.as_object() else {
        out.warnings.push(format!(
            "Tệp {WORKSPACE_SETTINGS_REL} phải có gốc là JSON object."
        ));
        return out;
    };
    let Some(hooks_value) = root_obj.get("hooks") else {
        return out;
    };
    if hooks_value.is_null() {
        return out;
    }
    let Some(hooks_map) = hooks_value.as_object() else {
        out.warnings.push(format!(
            "Mục 'hooks' trong {WORKSPACE_SETTINGS_REL} phải là JSON object."
        ));
        return out;
    };

    for (event_name, groups_value) in hooks_map {
        let Some(event) = HookEvent::parse(event_name) else {
            out.warnings.push(format!(
                "Sự kiện hook '{event_name}' trong {WORKSPACE_SETTINGS_REL} không được hỗ trợ trong M3a; đã bỏ qua."
            ));
            continue;
        };
        let Some(groups) = groups_value.as_array() else {
            out.warnings.push(format!(
                "Danh sách nhóm hook cho sự kiện {event_name} trong {WORKSPACE_SETTINGS_REL} phải là mảng."
            ));
            continue;
        };
        for group in groups {
            let Some(group_obj) = group.as_object() else {
                out.warnings.push(format!(
                    "Một nhóm hook của {event_name} trong {WORKSPACE_SETTINGS_REL} không phải JSON object; đã bỏ qua."
                ));
                continue;
            };
            let matcher = match group_obj.get("matcher") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(text.clone()),
                Some(_) => {
                    out.warnings.push(format!(
                        "Trường matcher của {event_name} phải là chuỗi; đã bỏ qua cả nhóm."
                    ));
                    continue;
                }
            };
            if event.is_tool_event()
                && let Some(pattern) = matcher.as_deref().map(str::trim)
                && !pattern.is_empty()
                && pattern != "*"
                && let Err(error) = Regex::new(pattern)
            {
                out.warnings.push(format!(
                    "Matcher '{pattern}' của sự kiện {event_name} không biên dịch được ({error}); đã bỏ qua cả nhóm."
                ));
                continue;
            }
            let Some(entries) = group_obj.get("hooks").and_then(Value::as_array) else {
                out.warnings.push(format!(
                    "Nhóm hook của {event_name} thiếu mảng 'hooks'; đã bỏ qua."
                ));
                continue;
            };
            for entry in entries {
                let Some(entry_obj) = entry.as_object() else {
                    out.warnings.push(format!(
                        "Khai báo hook của {event_name} không phải JSON object; đã bỏ qua."
                    ));
                    continue;
                };
                match entry_obj.get("type").and_then(Value::as_str) {
                    Some("command") => {}
                    Some(other) => {
                        out.warnings.push(format!(
                            "Loại hook '{other}' của {event_name} không được hỗ trợ trong M3a; đã bỏ qua."
                        ));
                        continue;
                    }
                    None => {
                        out.warnings.push(format!(
                            "Khai báo hook của {event_name} thiếu trường type='command'; đã bỏ qua."
                        ));
                        continue;
                    }
                }
                let Some(command) = entry_obj
                    .get("command")
                    .and_then(Value::as_str)
                    .filter(|cmd| !cmd.trim().is_empty())
                else {
                    out.warnings.push(format!(
                        "Khai báo hook của {event_name} thiếu trường 'command' hợp lệ; đã bỏ qua."
                    ));
                    continue;
                };
                let command_windows = match entry_obj.get("commandWindows") {
                    None | Some(Value::Null) => None,
                    Some(Value::String(text)) => Some(text.clone()),
                    Some(_) => {
                        out.warnings.push(format!(
                            "Trường commandWindows của {event_name} không phải chuỗi; đã bỏ qua hook."
                        ));
                        continue;
                    }
                };
                let timeout_raw = entry_obj
                    .get("timeout")
                    .or_else(|| entry_obj.get("timeout_secs"));
                let timeout_secs = match timeout_raw {
                    None | Some(Value::Null) => None,
                    Some(Value::Number(num)) => match num.as_u64() {
                        Some(secs) => Some(secs),
                        None => {
                            out.warnings.push(format!(
                                "Trường timeout của {event_name} phải là số nguyên không âm; đã bỏ qua hook."
                            ));
                            continue;
                        }
                    },
                    Some(_) => {
                        out.warnings.push(format!(
                            "Trường timeout của {event_name} không phải số; đã bỏ qua hook."
                        ));
                        continue;
                    }
                };
                let on_failure_raw = entry_obj
                    .get("onFailure")
                    .or_else(|| entry_obj.get("on_failure"));
                let on_failure = match on_failure_raw {
                    None | Some(Value::Null) => None,
                    Some(Value::String(value)) if value == "ignore" => Some(HookOnFailure::Ignore),
                    Some(Value::String(value)) if value == "block" => Some(HookOnFailure::Block),
                    Some(_) => {
                        out.warnings.push(format!(
                            "Trường onFailure của {event_name} phải là 'ignore' hoặc 'block'; đã bỏ qua hook."
                        ));
                        continue;
                    }
                };
                out.hooks.push(NormalizedHook {
                    source: HookSource::Workspace,
                    event,
                    matcher: matcher.clone(),
                    kind: HookKind::Command,
                    command: command.to_string(),
                    command_windows,
                    timeout_secs,
                    on_failure,
                });
            }
        }
    }
    out
}

/// Loads and merges profile hooks first, then workspace hooks (DES-G5-109).
#[must_use]
pub fn load_merged_hooks(settings: &HostSettings, workspace_root: Option<&Path>) -> LoadedHooks {
    let mut merged = load_profile_hooks(settings);
    if let Some(root) = workspace_root {
        let ws = load_workspace_hooks(root);
        merged.hooks.extend(ws.hooks);
        merged.warnings.extend(ws.warnings);
    }
    merged
}

/// Splits a hook command string into shell-like tokens while respecting single
/// and double quotes and shell separators (`;`, `|`, `&`, `(`, `)`).
#[must_use]
pub fn tokenize_command(command: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) => {
                if ch == '\\' && q == '"' && chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    current.push('"');
                } else if ch == q {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                ';' | '|' | '&' | '(' | ')' => {
                    if !current.is_empty() {
                        tokens.push(std::mem::take(&mut current));
                    }
                }
                other => current.push(other),
            },
        }
    }
    if !current.is_empty() {
        tokens.push(current);
    }
    tokens
}

const SCRIPT_EXTENSIONS: &[&str] = &[
    "ps1", "psm1", "psd1", "bat", "cmd", "sh", "bash", "zsh", "py", "pyw", "js", "mjs", "cjs",
    "ts", "mts", "cts", "rb", "pl", "php",
];

fn has_script_extension(token: &str) -> bool {
    let Some(ext) = Path::new(token).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    SCRIPT_EXTENSIONS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
}

/// Returns true for Windows `cmd.exe`-style slash switches like `/c`, `/d`, `/s`, `/k`, `/q`.
fn is_windows_slash_flag(token: &str) -> bool {
    if !token.starts_with('/') {
        return false;
    }
    let rest = &token[1..];
    !rest.is_empty()
        && !rest.contains('/')
        && !rest.contains('\\')
        && !rest.contains('.')
        && rest.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'?')
}

fn is_url(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// Identifies tokens that look like script file references (for warning when
/// they do not resolve or resolve outside the workspace root, SEC-G5-003).
fn is_script_looking_token(token: &str, after_file_flag: bool) -> bool {
    if token.is_empty() || is_windows_slash_flag(token) || is_url(token) {
        return false;
    }
    if after_file_flag {
        return true;
    }
    if has_script_extension(token) {
        return true;
    }
    if token.starts_with("./")
        || token.starts_with(".\\")
        || token.starts_with("../")
        || token.starts_with("..\\")
        || token.starts_with("~/")
        || token.starts_with("~\\")
        || token.contains("../")
        || token.contains("..\\")
    {
        return true;
    }
    // Relative path with a directory separator (e.g. `scripts/check` or `tools\run`),
    // or Unix-style absolute path with multiple segments (`/tmp/check`).
    if token.contains('/') || token.contains('\\') {
        if is_windows_system_exe(token) {
            return false;
        }
        return true;
    }
    false
}

fn is_windows_system_exe(token: &str) -> bool {
    let path = Path::new(token);
    path.is_absolute()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

/// Analyzes `command` tokens against `workspace_root` to find every referenced
/// in-workspace regular file (hashed into the approval hash and shown in the
/// approval dialog) and collect warnings for script-looking tokens that do not
/// resolve or resolve outside the workspace (SEC-G5-003, DES-G5-010).
#[must_use]
pub fn analyze_command_scripts(command: &str, workspace_root: &Path) -> ScriptAnalysis {
    let mut analysis = ScriptAnalysis::default();
    let Ok(canonical_root) = fs::canonicalize(workspace_root) else {
        return analysis;
    };

    let raw_tokens = tokenize_command(command);
    let mut seen_paths: HashSet<PathBuf> = HashSet::new();
    let mut seen_warnings: HashSet<String> = HashSet::new();
    let mut after_file_flag = false;

    for token in raw_tokens {
        if token.is_empty() {
            continue;
        }
        if token.starts_with('-') && !token.starts_with("./") && !token.starts_with("../") {
            let lower = token.to_ascii_lowercase();
            after_file_flag = lower == "-file" || lower == "--file" || lower == "-f";
            if let Some((_, rhs)) = token.split_once('=')
                && !rhs.is_empty()
            {
                inspect_candidate_token(
                    rhs,
                    true,
                    workspace_root,
                    &canonical_root,
                    &mut seen_paths,
                    &mut seen_warnings,
                    &mut analysis,
                );
                after_file_flag = false;
            }
            continue;
        }

        inspect_candidate_token(
            &token,
            after_file_flag,
            workspace_root,
            &canonical_root,
            &mut seen_paths,
            &mut seen_warnings,
            &mut analysis,
        );
        after_file_flag = false;
    }

    analysis.scripts.sort_by(|a, b| a.path.cmp(&b.path));
    analysis
}

/// Extensions probed for extensionless relative tokens, mirroring how
/// `cmd.exe` resolves a bare command name through `PATHEXT`.
fn pathext_extensions() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
    raw.split(';')
        .filter_map(|ext| {
            let ext = ext.trim();
            if ext.is_empty() {
                None
            } else if ext.starts_with('.') {
                Some(ext.to_string())
            } else {
                Some(format!(".{ext}"))
            }
        })
        .collect()
}

/// Hashes one resolved in-workspace script into `analysis`, honoring the
/// [`HOOK_SCRIPT_MAX_BYTES`] hard limit from metadata before reading.
fn record_script_file(
    canonical: PathBuf,
    relative: PathBuf,
    seen_paths: &mut HashSet<PathBuf>,
    seen_warnings: &mut HashSet<String>,
    analysis: &mut ScriptAnalysis,
) {
    if !seen_paths.insert(canonical.clone()) {
        return;
    }
    let rel_normalized = relative.to_string_lossy().replace('\\', "/");
    let mut warn_oversized = |analysis: &mut ScriptAnalysis| {
        analysis.oversized = true;
        let warning =
            format!("Tệp script {rel_normalized} lớn hơn 1 MiB, hook này không thể được duyệt");
        if seen_warnings.insert(warning.clone()) {
            analysis.warnings.push(warning);
        }
    };
    match fs::metadata(&canonical) {
        Ok(meta) if meta.len() > HOOK_SCRIPT_MAX_BYTES as u64 => {
            warn_oversized(analysis);
            return;
        }
        Ok(_) => {}
        Err(error) => {
            let warning = format!(
                "Không đọc được tệp script '{rel_normalized}' để tính approval hash: {error}"
            );
            if seen_warnings.insert(warning.clone()) {
                analysis.warnings.push(warning);
            }
            return;
        }
    }
    match fs::read(&canonical) {
        Ok(bytes) if bytes.len() > HOOK_SCRIPT_MAX_BYTES => warn_oversized(analysis),
        Ok(bytes) => {
            let sha256 = sha256_hex(&bytes);
            analysis.scripts.push(HookScriptContent {
                path: rel_normalized,
                sha256,
                content: String::from_utf8_lossy(&bytes).into_owned(),
            });
        }
        Err(error) => {
            let warning = format!(
                "Không đọc được tệp script '{rel_normalized}' để tính approval hash: {error}"
            );
            if seen_warnings.insert(warning.clone()) {
                analysis.warnings.push(warning);
            }
        }
    }
}

fn inspect_candidate_token(
    token: &str,
    after_file_flag: bool,
    workspace_root: &Path,
    canonical_root: &Path,
    seen_paths: &mut HashSet<PathBuf>,
    seen_warnings: &mut HashSet<String>,
    analysis: &mut ScriptAnalysis,
) {
    if is_windows_slash_flag(token) || is_url(token) {
        return;
    }

    let token_path = Path::new(token);
    let candidate = if token_path.is_absolute() {
        token_path.to_path_buf()
    } else {
        workspace_root.join(token_path)
    };

    let mut candidates = vec![candidate.clone()];
    // PATHEXT mirroring: `check` must cover `check.cmd` when the bare token
    // does not resolve to a file itself.
    let direct_is_file = fs::canonicalize(&candidate).is_ok_and(|path| path.is_file());
    if !direct_is_file && !token_path.is_absolute() && token_path.extension().is_none() {
        for ext in pathext_extensions() {
            candidates.push(workspace_root.join(format!("{token}{ext}")));
        }
    }

    let mut resolved_inside = false;
    let mut outside_direct = false;
    for (index, candidate) in candidates.iter().enumerate() {
        let Ok(canonical) = fs::canonicalize(candidate) else {
            continue;
        };
        if !canonical.is_file() {
            continue;
        }
        match canonical.strip_prefix(canonical_root) {
            Ok(relative) => {
                let relative = relative.to_path_buf();
                record_script_file(canonical, relative, seen_paths, seen_warnings, analysis);
                resolved_inside = true;
            }
            Err(_) if index == 0 => outside_direct = true,
            Err(_) => {}
        }
    }

    if outside_direct {
        // Resolved to an existing regular file OUTSIDE the workspace root.
        if is_script_looking_token(token, after_file_flag) {
            let warning = format!(
                "Token '{token}' trỏ tới tệp ngoài workspace và không được bao phủ bởi approval hash."
            );
            if seen_warnings.insert(warning.clone()) {
                analysis.warnings.push(warning);
            }
        }
        return;
    }
    if resolved_inside {
        return;
    }

    // Did not resolve to an existing regular file.
    if is_script_looking_token(token, after_file_flag) {
        let warning = format!(
            "Token '{token}' trông như đường dẫn script nhưng không phân giải được thành tệp trong workspace và không được bao phủ bởi approval hash."
        );
        if seen_warnings.insert(warning.clone()) {
            analysis.warnings.push(warning);
        }
    }
}

/// Opens every referenced script read-only (on Windows sharing reads only:
/// no write, no delete), re-hashes it from the open handle, and returns the
/// handles to keep alive until the hook child has been spawned, closing the
/// TOCTOU window between the approval hash check and execution.
fn lock_and_rehash_scripts(
    scripts: &[HookScriptContent],
    workspace_root: &Path,
) -> Result<Vec<fs::File>, ()> {
    use std::io::Read as _;
    let mut handles = Vec::with_capacity(scripts.len());
    for script in scripts {
        let path = workspace_root.join(&script.path);
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt as _;
            // FILE_SHARE_READ (0x1) only.
            let _ = options.share_mode(0x0000_0001);
        }
        let mut file = options.open(&path).map_err(|_| ())?;
        let mut bytes = Vec::new();
        std::io::Read::take(&mut file, HOOK_SCRIPT_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| ())?;
        if bytes.len() > HOOK_SCRIPT_MAX_BYTES || sha256_hex(&bytes) != script.sha256 {
            return Err(());
        }
        handles.push(file);
    }
    Ok(handles)
}

/// Host-owned per-workspace approval store (`<profile>/config/hook-approvals.json`,
/// SEC-G5-003). Never read from or written to workspace configuration.
pub struct HookApprovalStore {
    path: PathBuf,
    data: Mutex<HookApprovalsFile>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct HookApprovalsFile {
    #[serde(default)]
    workspaces: BTreeMap<String, BTreeMap<String, String>>,
}

impl HookApprovalStore {
    pub fn open(path: PathBuf) -> Self {
        let data = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<HookApprovalsFile>(&raw).unwrap_or_default(),
            Err(_) => HookApprovalsFile::default(),
        };
        Self {
            path,
            data: Mutex::new(data),
        }
    }

    #[must_use]
    pub fn get(&self, workspace_id: &WorkspaceId, hook_id: &str) -> Option<String> {
        let guard = self.data.lock().ok()?;
        guard
            .workspaces
            .get(workspace_id.as_str())
            .and_then(|hooks| hooks.get(hook_id))
            .cloned()
    }

    pub fn set(
        &self,
        workspace_id: &WorkspaceId,
        hook_id: &str,
        approved_hash: &str,
    ) -> io::Result<()> {
        let mut guard = self
            .data
            .lock()
            .map_err(|_| io::Error::other("hook approvals lock poisoned"))?;
        // Apply to a clone and publish only after the rename succeeds, so a
        // failed persist leaves the previous approved values intact.
        let mut next = guard.clone();
        next.workspaces
            .entry(workspace_id.as_str().to_string())
            .or_default()
            .insert(hook_id.to_string(), approved_hash.to_string());
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = serde_json::to_string_pretty(&next).map_err(io::Error::other)?;
        static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
        let temp = self.path.with_extension(format!(
            "json.tmp-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
        ));
        fs::write(&temp, encoded)?;
        if let Err(error) = fs::rename(&temp, &self.path) {
            let _ = fs::remove_file(&temp);
            return Err(error);
        }
        *guard = next;
        Ok(())
    }
}

/// Stable disabled key stored in `HostSettings.hooks.disabled`.
/// Workspace hooks are scoped per workspace so disabling a declaration in one
/// workspace does not affect another workspace.
#[must_use]
pub fn disabled_key(
    source: HookSource,
    workspace_id: Option<&WorkspaceId>,
    hook_id: &str,
) -> String {
    match (source, workspace_id) {
        (HookSource::Workspace, Some(ws_id)) => format!("{}:{hook_id}", ws_id.as_str()),
        _ => hook_id.to_string(),
    }
}

/// Checks whether a hook is disabled in `HooksSettings`.
#[must_use]
pub fn is_hook_disabled(
    hooks_settings: Option<&HooksSettings>,
    source: HookSource,
    workspace_id: Option<&WorkspaceId>,
    hook_id: &str,
) -> bool {
    let Some(settings) = hooks_settings else {
        return false;
    };
    let scoped = disabled_key(source, workspace_id, hook_id);
    settings
        .disabled
        .iter()
        .any(|entry| entry == &scoped || entry == hook_id)
}

/// Builds a [`HookView`] for `hooks/list` from a normalized hook declaration.
#[must_use]
pub fn build_hook_view(
    hook: &NormalizedHook,
    workspace_id: Option<&WorkspaceId>,
    workspace_root: Option<&Path>,
    approvals: &HookApprovalStore,
    hooks_settings: Option<&HooksSettings>,
) -> HookView {
    let hook_id = hook.hook_id();
    let effective_cmd = hook.effective_command().to_string();
    let analysis = match workspace_root {
        Some(root) => analyze_command_scripts(&effective_cmd, root),
        None => ScriptAnalysis::default(),
    };
    let hash = compute_approval_hash(&hook_id, &analysis.scripts);
    let (approved, approved_hash) = match hook.source {
        HookSource::Profile => (true, None),
        HookSource::Workspace => {
            let stored = workspace_id.and_then(|ws_id| approvals.get(ws_id, &hook_id));
            let is_approved = stored.as_deref() == Some(hash.as_str());
            (is_approved, stored)
        }
    };
    let enabled = !is_hook_disabled(hooks_settings, hook.source, workspace_id, &hook_id);
    HookView {
        hook_id,
        event: hook.event.as_str().to_string(),
        matcher: hook.matcher.clone(),
        command: effective_cmd,
        source: hook.source,
        approved,
        approved_hash,
        hash,
        enabled,
        on_failure_block: hook.on_failure_block(),
        scripts: analysis.scripts,
        warnings: analysis.warnings,
    }
}

/// Result of running all matching hooks for one event.
#[derive(Debug, Clone, Default)]
struct EventRunOutcome {
    blocked: Option<String>,
    additional_context: Option<String>,
    stop_reason: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct HookStdoutPayload {
    #[serde(default)]
    decision: Option<String>,
    #[serde(default)]
    reason: Option<String>,
    #[serde(rename = "additionalContext", alias = "additional_context", default)]
    additional_context: Option<String>,
    #[serde(rename = "continue", default)]
    continue_run: Option<bool>,
    #[serde(rename = "stopReason", alias = "stop_reason", default)]
    stop_reason: Option<String>,
    #[serde(rename = "hookSpecificOutput", default)]
    hook_specific_output: Option<HookSpecificOutput>,
}

#[derive(Debug, Default, Deserialize)]
struct HookSpecificOutput {
    #[serde(rename = "additionalContext", alias = "additional_context", default)]
    additional_context: Option<String>,
}

/// Prepares `(program, args, raw_args)` for Windows execution via
/// [`ProcessSupervisor::run_short_lived`] (ADR-G5-004 #5, DES-G5-110).
fn prepare_windows_hook_command(
    command: &str,
    workspace_root: &Path,
) -> (String, Vec<String>, Option<String>) {
    let trimmed = command.trim();
    let tokens = tokenize_command(trimmed);
    let first = tokens.first().map(String::as_str).unwrap_or("");

    // Bare `.ps1` file without interpreter prefix: run with pwsh/powershell directly
    // so Windows ShellExecute / cmd never opens an editor window.
    let has_shell_ops = contains_unquoted_shell_ops(trimmed);
    if !has_shell_ops && first.to_ascii_lowercase().ends_with(".ps1") {
        let ps = find_powershell();
        let script_path = normalize_windows_rel_token(first, workspace_root);
        let mut args = vec![
            "-NoProfile".to_string(),
            "-NonInteractive".to_string(),
            "-ExecutionPolicy".to_string(),
            "Bypass".to_string(),
            "-File".to_string(),
            script_path,
        ];
        args.extend(tokens.into_iter().skip(1));
        return (ps, args, None);
    }

    // Normalize leading `./...` or `dir/script.cmd` token slashes for `cmd.exe`,
    // and ensure PowerShell `-Command` propagates `$LASTEXITCODE` (ADR-G5-004).
    let mut prepared = normalize_leading_command_token(trimmed, workspace_root);
    prepared = maybe_append_powershell_lastexitcode(&prepared);

    let comspec = std::env::var("COMSPEC")
        .ok()
        .filter(|path| Path::new(path).is_file())
        .unwrap_or_else(|| r"C:\Windows\System32\cmd.exe".to_string());
    let raw_args = format!("/d /s /c \"{prepared}\"");
    (comspec, Vec::new(), Some(raw_args))
}

fn find_powershell() -> String {
    if let Some(path_os) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_os) {
            let pwsh = dir.join("pwsh.exe");
            if pwsh.is_file() {
                return pwsh.to_string_lossy().into_owned();
            }
        }
    }
    r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe".to_string()
}

fn normalize_windows_rel_token(token: &str, workspace_root: &Path) -> String {
    let candidate = workspace_root.join(token);
    if candidate.is_file() {
        token.replace('/', "\\")
    } else {
        token.to_string()
    }
}

fn contains_unquoted_shell_ops(command: &str) -> bool {
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '|' | '&' | ';' | '>' | '<' => return true,
                _ => {}
            },
        }
    }
    false
}

/// Converts forward slashes to backslashes in the leading command token when it
/// points to a local file (e.g. `./x.cmd` -> `.\x.cmd`, `scripts/x.bat` -> `scripts\x.bat`)
/// so `cmd.exe /d /s /c` executes it cleanly instead of treating `/` as a switch.
fn normalize_leading_command_token(command: &str, workspace_root: &Path) -> String {
    let bytes = command.as_bytes();
    if bytes.is_empty() {
        return String::new();
    }
    let (token_start, token_end, quoted) = if bytes[0] == b'"' {
        match command[1..].find('"') {
            Some(rel) => (1, 1 + rel, true),
            None => return command.to_string(),
        }
    } else {
        let end = command
            .find(|ch: char| ch.is_whitespace())
            .unwrap_or(command.len());
        (0, end, false)
    };
    let leading = &command[token_start..token_end];
    if !leading.contains('/') {
        return command.to_string();
    }
    let candidate = workspace_root.join(leading);
    if candidate.is_file() || leading.starts_with("./") || leading.starts_with("../") {
        let fixed = leading.replace('/', "\\");
        if quoted {
            format!("\"{fixed}\"{}", &command[token_end + 1..])
        } else {
            format!("{fixed}{}", &command[token_end..])
        }
    } else {
        command.to_string()
    }
}

/// Appends `$LASTEXITCODE` propagation to inline PowerShell `-Command "..."`
/// invocations when not already present (ADR-G5-004 #5, DES-G5-110).
fn maybe_append_powershell_lastexitcode(command: &str) -> String {
    let lower = command.to_ascii_lowercase();
    let is_ps = lower.starts_with("pwsh ")
        || lower.starts_with("pwsh.exe ")
        || lower.starts_with("powershell ")
        || lower.starts_with("powershell.exe ");
    if !is_ps || lower.contains("$lastexitcode") {
        return command.to_string();
    }
    let has_cmd_flag = lower.contains(" -command ") || lower.contains(" -c ");
    if !has_cmd_flag {
        return command.to_string();
    }
    let trimmed = command.trim_end();
    if let Some(prefix) = trimmed.strip_suffix('"') {
        format!("{prefix}; if ($LASTEXITCODE -ne $null) {{ exit $LASTEXITCODE }}\"")
    } else if let Some(prefix) = trimmed.strip_suffix('\'') {
        format!("{prefix}; if ($LASTEXITCODE -ne $null) {{ exit $LASTEXITCODE }}'")
    } else {
        command.to_string()
    }
}

fn redact_and_truncate_summary(raw: &str) -> Option<String> {
    let (redacted, _) = redact_secrets(raw);
    let trimmed = redacted.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_chars(trimmed, HOOK_SUMMARY_MAX_CHARS))
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(1);
    let mut out: String = text.chars().take(keep).collect();
    out.push('…');
    out
}

fn append_additional_context(target: &mut String, extra: &str) {
    let (clean, _) = redact_secrets(extra);
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return;
    }
    if target.len() >= HOOK_ADDITIONAL_CONTEXT_MAX_BYTES {
        return;
    }
    if !target.is_empty() {
        target.push_str("\n\n");
    }
    let remaining = HOOK_ADDITIONAL_CONTEXT_MAX_BYTES.saturating_sub(target.len());
    if trimmed.len() <= remaining {
        target.push_str(trimmed);
    } else {
        let mut cut = remaining;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        target.push_str(&trimmed[..cut]);
    }
}

/// Host-backed implementation of [`ToolHookRunner`] attached to every
/// [`Session`] created or loaded by `SessionActor`.
pub struct HostHookRunner {
    base: Arc<Base>,
    approvals: Arc<HookApprovalStore>,
    supervisor: Arc<ProcessSupervisor>,
    workspace_id: WorkspaceId,
    workspace_root: PathBuf,
    session: Weak<Session>,
}

impl HostHookRunner {
    #[must_use]
    pub fn new(
        base: Arc<Base>,
        approvals: Arc<HookApprovalStore>,
        supervisor: Arc<ProcessSupervisor>,
        workspace_id: WorkspaceId,
        workspace_root: PathBuf,
        session: &Arc<Session>,
    ) -> Self {
        Self {
            base,
            approvals,
            supervisor,
            workspace_id,
            workspace_root,
            session: Arc::downgrade(session),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn emit_hook_ran(
        &self,
        event: HookEvent,
        hook_id: String,
        tool: Option<String>,
        outcome: HookOutcome,
        exit_code: Option<u64>,
        duration_ms: u64,
        summary: Option<String>,
        turn_id: Option<&TurnId>,
    ) {
        if let Some(session) = self.session.upgrade() {
            let _ = session
                .emit_hook_ran(
                    event.as_str().to_string(),
                    hook_id,
                    tool,
                    outcome,
                    exit_code.map(SafeU64::saturating),
                    SafeU64::saturating(duration_ms),
                    summary,
                    turn_id,
                )
                .await;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn audit_hook(
        &self,
        event: HookEvent,
        hook_id: &str,
        source: HookSource,
        tool: Option<&str>,
        outcome: HookOutcome,
        exit_code: Option<u64>,
        duration_ms: u64,
        summary: Option<&str>,
    ) {
        let _ = self.base.audit.append(AuditRecord::new(
            AuditKind::Hook,
            json!({
                "action": "run",
                "workspace_id": self.workspace_id.as_str(),
                "event": event.as_str(),
                "hook_id": hook_id,
                "source": match source {
                    HookSource::Workspace => "workspace",
                    HookSource::Profile => "profile",
                },
                "tool": tool,
                "outcome": outcome,
                "exit_code": exit_code,
                "duration_ms": duration_ms,
                "summary": summary,
            }),
        ));
    }

    async fn run_event(
        &self,
        event: HookEvent,
        session_id: &SessionId,
        turn_id: Option<&TurnId>,
        tool_name: Option<&str>,
        stdin_payload: Value,
        cancel: &CancellationToken,
    ) -> EventRunOutcome {
        let settings = self.base.settings_snapshot();
        let hooks_settings = settings.hooks.as_ref();
        let merged = load_merged_hooks(&settings, Some(&self.workspace_root));

        let stdin_bytes = serde_json::to_vec(&stdin_payload).unwrap_or_else(|_| b"{}".to_vec());
        let mut combined_context = String::new();
        let mut result = EventRunOutcome::default();

        for hook in merged.hooks {
            if hook.event != event {
                continue;
            }
            match hook.matches_tool(tool_name) {
                Ok(true) => {}
                Ok(false) | Err(_) => continue,
            }
            let hook_id = hook.hook_id();
            if is_hook_disabled(
                hooks_settings,
                hook.source,
                Some(&self.workspace_id),
                &hook_id,
            ) {
                continue;
            }

            // Recompute approval hash right before execution, then lock the
            // referenced scripts (read-only sharing) and re-hash from those
            // open handles so a script cannot change between check and spawn.
            let mut script_handles: Vec<fs::File> = Vec::new();
            if hook.source == HookSource::Workspace {
                let effective = hook.effective_command();
                let analysis = analyze_command_scripts(effective, &self.workspace_root);
                let current_hash = compute_approval_hash(&hook_id, &analysis.scripts);
                let approved_hash = self.approvals.get(&self.workspace_id, &hook_id);
                let mut approved_ok =
                    !analysis.oversized && approved_hash.as_deref() == Some(current_hash.as_str());
                if approved_ok {
                    match lock_and_rehash_scripts(&analysis.scripts, &self.workspace_root) {
                        Ok(handles) => script_handles = handles,
                        Err(()) => approved_ok = false,
                    }
                }
                if !approved_ok {
                    let summary = Some(
                        "Hook workspace chưa được duyệt hoặc nội dung đã thay đổi.".to_string(),
                    );
                    self.emit_hook_ran(
                        event,
                        hook_id.clone(),
                        tool_name.map(str::to_string),
                        HookOutcome::SkippedUnapproved,
                        None,
                        0,
                        summary.clone(),
                        turn_id,
                    )
                    .await;
                    self.audit_hook(
                        event,
                        &hook_id,
                        hook.source,
                        tool_name,
                        HookOutcome::SkippedUnapproved,
                        None,
                        0,
                        summary.as_deref(),
                    );
                    continue;
                }
            }

            let timeout = event.timeout(hook.timeout_secs);
            let effective = hook.effective_command();
            let (program, args, raw_args) =
                prepare_windows_hook_command(effective, &self.workspace_root);
            let run_id = format!("{}-{}", event.as_str(), uuid::Uuid::new_v4());
            let mut spec =
                ShortLivedSpec::hook(session_id.as_str(), run_id, program, args, timeout)
                    .with_cwd(self.workspace_root.clone())
                    .with_env(ManagedEnv::new())
                    .with_stdin(stdin_bytes.clone())
                    .with_cancel(cancel.child_token());
            if let Some(raw) = raw_args {
                spec = spec.with_raw_args(raw);
            }

            let run_res = self.supervisor.run_short_lived(spec).await;
            // The supervisor has spawned the child by now; the supervisor API
            // offers no spawn point, so handles were held across the run.
            drop(script_handles);
            let stop_remaining = self
                .handle_run_result(
                    event,
                    &hook,
                    &hook_id,
                    tool_name,
                    turn_id,
                    timeout,
                    run_res,
                    &mut combined_context,
                    &mut result,
                )
                .await;
            if stop_remaining {
                break;
            }
        }

        if !combined_context.is_empty() {
            result.additional_context = Some(combined_context);
        }
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_run_result(
        &self,
        event: HookEvent,
        hook: &NormalizedHook,
        hook_id: &str,
        tool_name: Option<&str>,
        turn_id: Option<&TurnId>,
        timeout: Duration,
        run_res: Result<crate::supervisor::ShortLivedOutput, crate::supervisor::SupervisorError>,
        combined_context: &mut String,
        result: &mut EventRunOutcome,
    ) -> bool {
        match run_res {
            Err(error) => {
                let raw_msg = format!("Không chạy được hook: {error}");
                let (redacted_msg, _) = redact_secrets(&raw_msg);
                let summary = redact_and_truncate_summary(&redacted_msg);
                self.emit_hook_ran(
                    event,
                    hook_id.to_string(),
                    tool_name.map(str::to_string),
                    HookOutcome::Error,
                    None,
                    0,
                    summary.clone(),
                    turn_id,
                )
                .await;
                self.audit_hook(
                    event,
                    hook_id,
                    hook.source,
                    tool_name,
                    HookOutcome::Error,
                    None,
                    0,
                    summary.as_deref(),
                );
                if hook.on_failure_block() && event.is_blockable() {
                    result.blocked = Some(redacted_msg);
                    return true;
                }
                false
            }
            Ok(output) => {
                let duration_ms = u64::try_from(output.duration.as_millis()).unwrap_or(u64::MAX);
                match output.status {
                    ShortLivedStatus::TimedOut => {
                        let raw_msg = if output.stderr_tail.trim().is_empty() {
                            format!("Hook quá thời gian chờ ({}s).", timeout.as_secs())
                        } else {
                            format!(
                                "Hook quá thời gian chờ ({}s): {}",
                                timeout.as_secs(),
                                output.stderr_tail.trim()
                            )
                        };
                        let (redacted_msg, _) = redact_secrets(&raw_msg);
                        let summary = redact_and_truncate_summary(&redacted_msg);
                        self.emit_hook_ran(
                            event,
                            hook_id.to_string(),
                            tool_name.map(str::to_string),
                            HookOutcome::Timeout,
                            None,
                            duration_ms,
                            summary.clone(),
                            turn_id,
                        )
                        .await;
                        self.audit_hook(
                            event,
                            hook_id,
                            hook.source,
                            tool_name,
                            HookOutcome::Timeout,
                            None,
                            duration_ms,
                            summary.as_deref(),
                        );
                        if hook.on_failure_block() && event.is_blockable() {
                            result.blocked = Some(redacted_msg);
                            return true;
                        }
                        false
                    }
                    ShortLivedStatus::Cancelled => {
                        let summary = Some("Hook bị hủy.".to_string());
                        self.emit_hook_ran(
                            event,
                            hook_id.to_string(),
                            tool_name.map(str::to_string),
                            HookOutcome::Error,
                            None,
                            duration_ms,
                            summary.clone(),
                            turn_id,
                        )
                        .await;
                        self.audit_hook(
                            event,
                            hook_id,
                            hook.source,
                            tool_name,
                            HookOutcome::Error,
                            None,
                            duration_ms,
                            summary.as_deref(),
                        );
                        true
                    }
                    ShortLivedStatus::Exited { code: 2 } => {
                        let (redacted_stderr, _) = redact_secrets(output.stderr_tail.trim());
                        let reason = if redacted_stderr.trim().is_empty() {
                            "Hook đã chặn thao tác (exit 2).".to_string()
                        } else {
                            redacted_stderr.trim().to_string()
                        };
                        let summary = redact_and_truncate_summary(&reason);
                        self.emit_hook_ran(
                            event,
                            hook_id.to_string(),
                            tool_name.map(str::to_string),
                            HookOutcome::Blocked,
                            Some(2),
                            duration_ms,
                            summary.clone(),
                            turn_id,
                        )
                        .await;
                        self.audit_hook(
                            event,
                            hook_id,
                            hook.source,
                            tool_name,
                            HookOutcome::Blocked,
                            Some(2),
                            duration_ms,
                            summary.as_deref(),
                        );
                        if event.is_blockable() {
                            result.blocked = Some(reason);
                        } else if event == HookEvent::PostToolUse {
                            append_additional_context(
                                combined_context,
                                &format!("[hook PostToolUse] {reason}"),
                            );
                        }
                        true
                    }
                    ShortLivedStatus::Exited { code: 0 } => {
                        let trimmed_stdout = output.stdout.trim();
                        if trimmed_stdout.is_empty() {
                            self.emit_hook_ran(
                                event,
                                hook_id.to_string(),
                                tool_name.map(str::to_string),
                                HookOutcome::Ran,
                                Some(0),
                                duration_ms,
                                None,
                                turn_id,
                            )
                            .await;
                            self.audit_hook(
                                event,
                                hook_id,
                                hook.source,
                                tool_name,
                                HookOutcome::Ran,
                                Some(0),
                                duration_ms,
                                None,
                            );
                            return false;
                        }
                        match serde_json::from_str::<HookStdoutPayload>(trimmed_stdout) {
                            Err(parse_err) => {
                                let raw_msg = format!(
                                    "Hook thoát 0 nhưng stdout không phải JSON hợp lệ ({parse_err}): {trimmed_stdout}"
                                );
                                let (redacted_msg, _) = redact_secrets(&raw_msg);
                                let summary = redact_and_truncate_summary(&redacted_msg);
                                self.emit_hook_ran(
                                    event,
                                    hook_id.to_string(),
                                    tool_name.map(str::to_string),
                                    HookOutcome::Error,
                                    Some(0),
                                    duration_ms,
                                    summary.clone(),
                                    turn_id,
                                )
                                .await;
                                self.audit_hook(
                                    event,
                                    hook_id,
                                    hook.source,
                                    tool_name,
                                    HookOutcome::Error,
                                    Some(0),
                                    duration_ms,
                                    summary.as_deref(),
                                );
                                if hook.on_failure_block() && event.is_blockable() {
                                    result.blocked = Some(redacted_msg);
                                    return true;
                                }
                                false
                            }
                            Ok(payload) => {
                                // Collect additionalContext (top-level or nested hookSpecificOutput).
                                if let Some(ctx) = payload.additional_context.as_deref() {
                                    append_additional_context(combined_context, ctx);
                                }
                                if let Some(ctx) = payload
                                    .hook_specific_output
                                    .as_ref()
                                    .and_then(|s| s.additional_context.as_deref())
                                {
                                    append_additional_context(combined_context, ctx);
                                }

                                let is_block = payload
                                    .decision
                                    .as_deref()
                                    .is_some_and(|d| d.eq_ignore_ascii_case("block"));
                                let is_stop = payload.continue_run == Some(false);

                                if is_block {
                                    let raw_reason = payload
                                        .reason
                                        .as_deref()
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or("Hook đã chặn thao tác.");
                                    let (redacted_reason, _) = redact_secrets(raw_reason);
                                    let summary = redact_and_truncate_summary(&redacted_reason);
                                    self.emit_hook_ran(
                                        event,
                                        hook_id.to_string(),
                                        tool_name.map(str::to_string),
                                        HookOutcome::Blocked,
                                        Some(0),
                                        duration_ms,
                                        summary.clone(),
                                        turn_id,
                                    )
                                    .await;
                                    self.audit_hook(
                                        event,
                                        hook_id,
                                        hook.source,
                                        tool_name,
                                        HookOutcome::Blocked,
                                        Some(0),
                                        duration_ms,
                                        summary.as_deref(),
                                    );
                                    if event.is_blockable() {
                                        result.blocked = Some(redacted_reason.clone());
                                    } else if event == HookEvent::PostToolUse {
                                        append_additional_context(
                                            combined_context,
                                            &format!("[hook PostToolUse] {redacted_reason}"),
                                        );
                                    }
                                    if is_stop {
                                        let stop_raw = payload
                                            .stop_reason
                                            .as_deref()
                                            .unwrap_or(&redacted_reason);
                                        result.stop_reason = Some(redact_secrets(stop_raw).0);
                                    }
                                    return true;
                                }

                                if is_stop {
                                    let raw_stop = payload
                                        .stop_reason
                                        .as_deref()
                                        .or(payload.reason.as_deref())
                                        .unwrap_or("Hook yêu cầu dừng lượt.");
                                    let (redacted_stop, _) = redact_secrets(raw_stop);
                                    let summary = redact_and_truncate_summary(&redacted_stop);
                                    self.emit_hook_ran(
                                        event,
                                        hook_id.to_string(),
                                        tool_name.map(str::to_string),
                                        HookOutcome::Ran,
                                        Some(0),
                                        duration_ms,
                                        summary.clone(),
                                        turn_id,
                                    )
                                    .await;
                                    self.audit_hook(
                                        event,
                                        hook_id,
                                        hook.source,
                                        tool_name,
                                        HookOutcome::Ran,
                                        Some(0),
                                        duration_ms,
                                        summary.as_deref(),
                                    );
                                    result.stop_reason = Some(redacted_stop);
                                    return true;
                                }

                                let summary = payload
                                    .reason
                                    .as_deref()
                                    .and_then(redact_and_truncate_summary);
                                self.emit_hook_ran(
                                    event,
                                    hook_id.to_string(),
                                    tool_name.map(str::to_string),
                                    HookOutcome::Ran,
                                    Some(0),
                                    duration_ms,
                                    summary.clone(),
                                    turn_id,
                                )
                                .await;
                                self.audit_hook(
                                    event,
                                    hook_id,
                                    hook.source,
                                    tool_name,
                                    HookOutcome::Ran,
                                    Some(0),
                                    duration_ms,
                                    summary.as_deref(),
                                );
                                false
                            }
                        }
                    }
                    ShortLivedStatus::Exited { code } => {
                        let exit_u64 = u64::from(code as u32);
                        let (redacted_stderr, _) = redact_secrets(output.stderr_tail.trim());
                        let reason = if redacted_stderr.trim().is_empty() {
                            format!("Hook thoát với mã lỗi {code}.")
                        } else {
                            redacted_stderr.trim().to_string()
                        };
                        let summary = redact_and_truncate_summary(&reason);
                        self.emit_hook_ran(
                            event,
                            hook_id.to_string(),
                            tool_name.map(str::to_string),
                            HookOutcome::Error,
                            Some(exit_u64),
                            duration_ms,
                            summary.clone(),
                            turn_id,
                        )
                        .await;
                        self.audit_hook(
                            event,
                            hook_id,
                            hook.source,
                            tool_name,
                            HookOutcome::Error,
                            Some(exit_u64),
                            duration_ms,
                            summary.as_deref(),
                        );
                        if hook.on_failure_block() && event.is_blockable() {
                            result.blocked = Some(reason);
                            return true;
                        }
                        false
                    }
                }
            }
        }
    }
}

impl ToolHookRunner for HostHookRunner {
    fn before_tool<'a>(
        &'a self,
        input: BeforeToolHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, BeforeToolDecision> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::PreToolUse.as_str(),
                "tool_name": input.tool_name,
                "tool_input": input.args,
                "tool_use_id": input.tool_call_id.as_str(),
            });
            let outcome = self
                .run_event(
                    HookEvent::PreToolUse,
                    input.session_id,
                    Some(input.turn_id),
                    Some(input.tool_name),
                    payload,
                    cancel,
                )
                .await;
            if let Some(ctx) = outcome.additional_context
                && let Some(session) = self.session.upgrade()
            {
                let _ = session.record_hook_context(input.turn_id, ctx).await;
            }
            if let Some(stop_reason) = outcome.stop_reason {
                if let Some(session) = self.session.upgrade() {
                    session.request_hook_stop(input.turn_id, stop_reason.clone());
                }
                let reason = outcome.blocked.unwrap_or(stop_reason);
                return BeforeToolDecision::Block { reason };
            }
            match outcome.blocked {
                Some(reason) => BeforeToolDecision::Block { reason },
                None => BeforeToolDecision::Continue,
            }
        })
    }

    fn after_tool<'a>(
        &'a self,
        input: AfterToolHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, AfterToolEffect> {
        Box::pin(async move {
            let (redacted_text, _) = redact_secrets(&input.outcome.text);
            let truncated_text = if redacted_text.len() > POST_TOOL_RESPONSE_MAX_BYTES {
                let mut cut = POST_TOOL_RESPONSE_MAX_BYTES;
                while cut > 0 && !redacted_text.is_char_boundary(cut) {
                    cut -= 1;
                }
                &redacted_text[..cut]
            } else {
                &redacted_text
            };
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::PostToolUse.as_str(),
                "tool_name": input.tool_name,
                "tool_input": input.args,
                "tool_use_id": input.tool_call_id.as_str(),
                "tool_response": {
                    "text": truncated_text,
                    "is_error": input.outcome.is_error,
                },
            });
            let outcome = self
                .run_event(
                    HookEvent::PostToolUse,
                    input.session_id,
                    Some(input.turn_id),
                    Some(input.tool_name),
                    payload,
                    cancel,
                )
                .await;
            if let Some(stop_reason) = outcome.stop_reason
                && let Some(session) = self.session.upgrade()
            {
                session.request_hook_stop(input.turn_id, stop_reason);
            }
            AfterToolEffect {
                additional_context: outcome.additional_context,
            }
        })
    }

    fn on_session_start<'a>(
        &'a self,
        input: SessionStartHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::SessionStart.as_str(),
            });
            let outcome = self
                .run_event(
                    HookEvent::SessionStart,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome {
                blocked: None, // SessionStart does not block the started turn (DES-G5-109).
                additional_context: outcome.additional_context,
                stop_reason: None,
            }
        })
    }

    fn on_user_prompt_submit<'a>(
        &'a self,
        input: UserPromptHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::UserPromptSubmit.as_str(),
                "prompt": input.prompt,
            });
            let outcome = self
                .run_event(
                    HookEvent::UserPromptSubmit,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome {
                blocked: outcome.blocked,
                additional_context: outcome.additional_context,
                stop_reason: outcome.stop_reason,
            }
        })
    }

    fn on_stop<'a>(
        &'a self,
        input: StopHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::Stop.as_str(),
                "turn_state": input.turn_state,
                "stop_reason": input.stop_reason,
            });
            let _ = self
                .run_event(
                    HookEvent::Stop,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome::default()
        })
    }

    fn on_interrupt<'a>(
        &'a self,
        input: InterruptHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "turn_id": input.turn_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::Interrupt.as_str(),
            });
            let _ = self
                .run_event(
                    HookEvent::Interrupt,
                    input.session_id,
                    Some(input.turn_id),
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome::default()
        })
    }

    fn on_session_end<'a>(
        &'a self,
        input: SessionEndHookInput<'a>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, HookLifecycleOutcome> {
        Box::pin(async move {
            let payload = json!({
                "session_id": input.session_id.as_str(),
                "cwd": self.workspace_root.to_string_lossy(),
                "hook_event_name": HookEvent::SessionEnd.as_str(),
            });
            let _ = self
                .run_event(
                    HookEvent::SessionEnd,
                    input.session_id,
                    None,
                    None,
                    payload,
                    cancel,
                )
                .await;
            HookLifecycleOutcome::default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn sample_hook() -> NormalizedHook {
        NormalizedHook {
            source: HookSource::Workspace,
            event: HookEvent::PreToolUse,
            matcher: Some("Edit|Write".to_string()),
            kind: HookKind::Command,
            command: "scripts/check.sh".to_string(),
            command_windows: Some("pwsh -File scripts/check.ps1".to_string()),
            timeout_secs: Some(60),
            on_failure: Some(HookOnFailure::Block),
        }
    }

    #[test]
    fn hook_id_canonicalisation_ignores_field_order_and_each_listed_field_changes_id() {
        // Different JSON key orders and whitespace in .claude/settings.json yield identical hook_id.
        let ws1 = tempdir().unwrap();
        let ws2 = tempdir().unwrap();
        fs::create_dir_all(ws1.path().join(".claude")).unwrap();
        fs::create_dir_all(ws2.path().join(".claude")).unwrap();
        fs::write(
            ws1.path().join(".claude/settings.json"),
            r#"{
              "hooks": {
                "PreToolUse": [{
                  "matcher": "Edit|Write",
                  "hooks": [{
                    "onFailure": "block",
                    "timeout": 60,
                    "commandWindows": "pwsh -File scripts/check.ps1",
                    "command": "scripts/check.sh",
                    "type": "command"
                  }]
                }]
              }
            }"#,
        )
        .unwrap();
        fs::write(
            ws2.path().join(".claude/settings.json"),
            r#"{"hooks":{"PreToolUse":[{"hooks":[{"type":"command","command":"scripts/check.sh","commandWindows":"pwsh -File scripts/check.ps1","timeout":60,"onFailure":"block"}],"matcher":"Edit|Write"}]}}"#,
        )
        .unwrap();

        let h1 = &load_workspace_hooks(ws1.path()).hooks[0];
        let h2 = &load_workspace_hooks(ws2.path()).hooks[0];
        assert_eq!(h1.hook_id(), h2.hook_id());
        assert_eq!(h1.hook_id().len(), 64);
        assert!(
            h1.hook_id()
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        );

        // Canonical JSON has keys sorted and absent fields omitted.
        let minimal = NormalizedHook {
            source: HookSource::Workspace,
            event: HookEvent::Stop,
            matcher: None,
            kind: HookKind::Command,
            command: "echo done".to_string(),
            command_windows: None,
            timeout_secs: None,
            on_failure: None,
        };
        assert_eq!(
            minimal.canonical_json(),
            r#"{"command":"echo done","event":"Stop","source":"workspace","type":"command"}"#
        );

        // Changing every listed field changes hook_id.
        let base = sample_hook();
        let base_id = base.hook_id();

        let mut diff_source = base.clone();
        diff_source.source = HookSource::Profile;
        assert_ne!(diff_source.hook_id(), base_id, "source must change hook_id");

        let mut diff_event = base.clone();
        diff_event.event = HookEvent::PostToolUse;
        assert_ne!(diff_event.hook_id(), base_id, "event must change hook_id");

        let mut diff_matcher = base.clone();
        diff_matcher.matcher = Some("Edit".to_string());
        assert_ne!(
            diff_matcher.hook_id(),
            base_id,
            "matcher must change hook_id"
        );

        let mut absent_matcher = base.clone();
        absent_matcher.matcher = None;
        assert_ne!(
            absent_matcher.hook_id(),
            base_id,
            "omitting matcher must change hook_id"
        );

        let mut diff_cmd = base.clone();
        diff_cmd.command = "scripts/other.sh".to_string();
        assert_ne!(diff_cmd.hook_id(), base_id, "command must change hook_id");

        let mut diff_cmd_win = base.clone();
        diff_cmd_win.command_windows = Some("pwsh -File scripts/other.ps1".to_string());
        assert_ne!(
            diff_cmd_win.hook_id(),
            base_id,
            "commandWindows must change hook_id"
        );

        let mut absent_cmd_win = base.clone();
        absent_cmd_win.command_windows = None;
        assert_ne!(
            absent_cmd_win.hook_id(),
            base_id,
            "omitting commandWindows must change hook_id"
        );

        let mut diff_timeout = base.clone();
        diff_timeout.timeout_secs = Some(30);
        assert_ne!(
            diff_timeout.hook_id(),
            base_id,
            "timeout must change hook_id"
        );

        let mut diff_on_failure = base.clone();
        diff_on_failure.on_failure = Some(HookOnFailure::Ignore);
        assert_ne!(
            diff_on_failure.hook_id(),
            base_id,
            "onFailure must change hook_id"
        );

        // Verify `type` is in canonical JSON and changing it changes the SHA-256.
        assert!(base.canonical_json().contains(r#""type":"command""#));
        let mutated_type_json = base
            .canonical_json()
            .replace(r#""type":"command""#, r#""type":"other""#);
        assert_ne!(sha256_hex(mutated_type_json.as_bytes()), base_id);
    }

    #[test]
    fn script_analysis_hashes_in_workspace_scripts_and_warns_on_unresolved_or_outside() {
        let outer = tempdir().unwrap();
        let ws = outer.path().join("repo");
        fs::create_dir_all(ws.join("scripts")).unwrap();
        fs::create_dir_all(ws.join("tools")).unwrap();
        fs::write(ws.join("scripts/check.ps1"), "exit 0\n").unwrap();
        fs::write(ws.join("tools/x.py"), "print('{}')\n").unwrap();
        fs::write(ws.join("a.js"), "console.log('{}')\n").unwrap();
        fs::write(ws.join("a.sh"), "echo '{}'\n").unwrap();
        fs::write(ws.join("x.cmd"), "@echo off\n").unwrap();
        fs::write(outer.path().join("outside.ps1"), "exit 0\n").unwrap();

        for (cmd, expected_path) in [
            ("pwsh -File scripts/check.ps1", "scripts/check.ps1"),
            ("python tools/x.py", "tools/x.py"),
            ("node a.js", "a.js"),
            ("bash a.sh", "a.sh"),
            ("./x.cmd", "x.cmd"),
        ] {
            let analysis = analyze_command_scripts(cmd, &ws);
            assert_eq!(analysis.scripts.len(), 1, "cmd={cmd} -> {analysis:?}");
            assert_eq!(analysis.scripts[0].path, expected_path);
            assert!(analysis.warnings.is_empty(), "cmd={cmd} -> {analysis:?}");
        }

        // One-byte edit changes approval hash.
        let hook_id = sample_hook().hook_id();
        let before = analyze_command_scripts("pwsh -File scripts/check.ps1", &ws);
        let hash_before = compute_approval_hash(&hook_id, &before.scripts);
        fs::write(ws.join("scripts/check.ps1"), "exit 1\n").unwrap();
        let after = analyze_command_scripts("pwsh -File scripts/check.ps1", &ws);
        let hash_after = compute_approval_hash(&hook_id, &after.scripts);
        assert_ne!(hash_before, hash_after);

        // Unresolved and outside-workspace scripts emit warnings and are not hashed.
        let missing = analyze_command_scripts("pwsh -File scripts/missing.ps1", &ws);
        assert!(missing.scripts.is_empty());
        assert_eq!(missing.warnings.len(), 1);

        let outside = analyze_command_scripts("pwsh -File ../outside.ps1", &ws);
        assert!(outside.scripts.is_empty());
        assert_eq!(outside.warnings.len(), 1);

        // Plain cmd /c without script paths produces no spurious warnings.
        let plain = analyze_command_scripts("cmd /c echo ok", &ws);
        assert!(plain.scripts.is_empty());
        assert!(plain.warnings.is_empty());
    }

    #[test]
    fn event_timeouts_match_des_g5_110_defaults_and_caps() {
        assert_eq!(
            HookEvent::SessionStart.timeout(None),
            Duration::from_secs(30)
        );
        assert_eq!(HookEvent::Stop.timeout(None), Duration::from_secs(30));
        assert_eq!(HookEvent::Stop.timeout(Some(999)), Duration::from_secs(600));
        assert_eq!(HookEvent::Stop.timeout(Some(0)), Duration::from_secs(1));

        assert_eq!(
            HookEvent::UserPromptSubmit.timeout(None),
            Duration::from_secs(60)
        );
        assert_eq!(HookEvent::PreToolUse.timeout(None), Duration::from_secs(60));
        assert_eq!(
            HookEvent::PostToolUse.timeout(None),
            Duration::from_secs(60)
        );
        assert_eq!(
            HookEvent::PreToolUse.timeout(Some(1200)),
            Duration::from_secs(600)
        );

        assert_eq!(HookEvent::SessionEnd.timeout(None), Duration::from_secs(1));
        assert_eq!(HookEvent::Interrupt.timeout(None), Duration::from_secs(1));
        assert_eq!(
            HookEvent::SessionEnd.timeout(Some(30)),
            Duration::from_secs(3)
        );
        assert_eq!(
            HookEvent::Interrupt.timeout(Some(10)),
            Duration::from_secs(3)
        );
    }

    #[test]
    fn invalid_settings_and_unsupported_events_produce_warnings_without_breaking_valid_hooks() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".claude")).unwrap();

        fs::write(dir.path().join(".claude/settings.json"), "{ not json").unwrap();
        let broken = load_workspace_hooks(dir.path());
        assert!(broken.hooks.is_empty());
        assert_eq!(broken.warnings.len(), 1);

        fs::write(
            dir.path().join(".claude/settings.json"),
            r#"{
              "hooks": {
                "PreCompact": [{"hooks": [{"type": "command", "command": "echo no"}]}],
                "PreToolUse": [
                  {"matcher": "[invalid", "hooks": [{"type": "command", "command": "echo bad"}]},
                  {"matcher": "read_file", "hooks": [{"type": "command", "command": "echo ok"}]}
                ]
              }
            }"#,
        )
        .unwrap();
        let partial = load_workspace_hooks(dir.path());
        assert_eq!(partial.hooks.len(), 1);
        assert_eq!(partial.hooks[0].command, "echo ok");
        assert_eq!(partial.warnings.len(), 2);
    }

    #[test]
    fn oversized_script_marks_analysis_without_reading() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join("scripts")).unwrap();
        fs::write(
            dir.path().join("scripts/big.cmd"),
            vec![b'a'; HOOK_SCRIPT_MAX_BYTES + 1],
        )
        .unwrap();

        let analysis = analyze_command_scripts("./scripts/big.cmd", dir.path());
        assert!(analysis.oversized);
        assert!(analysis.scripts.is_empty());
        assert!(
            analysis
                .warnings
                .iter()
                .any(|w| w.contains("lớn hơn 1 MiB")),
            "{analysis:?}"
        );

        // Exactly at the limit is still approved-hashable.
        fs::write(
            dir.path().join("scripts/big.cmd"),
            vec![b'a'; HOOK_SCRIPT_MAX_BYTES],
        )
        .unwrap();
        let at_limit = analyze_command_scripts("./scripts/big.cmd", dir.path());
        assert!(!at_limit.oversized);
        assert_eq!(at_limit.scripts.len(), 1);
        assert_eq!(at_limit.scripts[0].content.len(), HOOK_SCRIPT_MAX_BYTES);
    }

    #[test]
    fn pathext_probe_hashes_extensionless_command_match() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("check.cmd"), "@echo off\r\n").unwrap();

        let analysis = analyze_command_scripts("check", dir.path());
        assert_eq!(analysis.scripts.len(), 1, "{analysis:?}");
        assert_eq!(analysis.scripts[0].path, "check.cmd");
        assert!(analysis.warnings.is_empty(), "{analysis:?}");

        let hook_id = sample_hook().hook_id();
        let before = compute_approval_hash(&hook_id, &analysis.scripts);
        fs::write(dir.path().join("check.cmd"), "@echo off\r\necho x\r\n").unwrap();
        let after_analysis = analyze_command_scripts("check", dir.path());
        let after = compute_approval_hash(&hook_id, &after_analysis.scripts);
        assert_ne!(before, after);
    }

    #[test]
    fn approval_set_failure_leaves_previous_value() {
        let dir = tempdir().unwrap();
        let store = HookApprovalStore::open(dir.path().join("config/hook-approvals.json"));
        let ws = WorkspaceId::from("ws-1");
        store.set(&ws, "h1", "hash-old").unwrap();
        assert_eq!(store.get(&ws, "h1").as_deref(), Some("hash-old"));

        // Point the store at a path whose parent is a regular file, so the
        // persist step cannot create its directory.
        let blocker = dir.path().join("blocker");
        fs::write(&blocker, "x").unwrap();
        let mut store = store;
        store.path = blocker.join("hook-approvals.json");
        assert!(store.set(&ws, "h1", "hash-new").is_err());
        assert_eq!(store.get(&ws, "h1").as_deref(), Some("hash-old"));
    }
}
