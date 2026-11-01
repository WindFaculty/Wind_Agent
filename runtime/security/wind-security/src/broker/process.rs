//! Process Broker: only registered typed executables run, never a generic
//! shell (Plan_v1 §PHASE 03.4).
//!
//! Every typed executable pins its binary, allowed argument vectors, working
//! directory root, environment, timeout and network classification. Execution
//! goes through `wind-platform`'s managed process runner, which assigns the
//! child to a kill-on-close Windows Job Object before it can spawn descendants.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use wind_kernel::CancellationToken;
use wind_platform::process::{
    sanitized_environment, ProcessManager, ProcessOutcome, ProcessSandbox, ProcessSpec,
};

use crate::broker::capability::{Capability, RiskLevel};
use crate::broker::decision::CapabilityDecision;
use crate::broker::error::BrokerError;
use crate::broker::file::{canonical_or_absolute, path_under};

/// How a typed executable is allowed to use the network. Application-level
/// policy cannot prove a native process never opens a socket; this is the
/// declared classification the broker records and the audit chain carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum NetworkClass {
    Denied,
    ProviderOnly,
}

impl NetworkClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            NetworkClass::Denied => "DENIED",
            NetworkClass::ProviderOnly => "PROVIDER_ONLY",
        }
    }
}

/// One registered typed executable and its pinned constraints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypedExecutable {
    pub tool_id: String,
    pub binary: String,
    /// Exact argument vectors that are allowed. Any other vector is denied.
    #[serde(default)]
    pub allowed_args: Vec<Vec<String>>,
    /// When true the final argument may be an arbitrary path (e.g. an input
    /// file for `ffmpeg.probe`).
    #[serde(default)]
    pub allow_trailing_path: bool,
    pub cwd_root: PathBuf,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    pub timeout_ms: u64,
    pub network: NetworkClass,
}

impl TypedExecutable {
    fn args_allowed(&self, args: &[String]) -> bool {
        if self.typed_args_allowed(args) {
            return true;
        }
        if self.allowed_args.is_empty() && self.allow_trailing_path {
            return true;
        }
        if self
            .allowed_args
            .iter()
            .any(|allowed| allowed.as_slice() == args)
        {
            return true;
        }
        if self.allow_trailing_path && !args.is_empty() {
            let head = &args[..args.len() - 1];
            return self
                .allowed_args
                .iter()
                .any(|allowed| allowed.as_slice() == head);
        }
        false
    }

    fn typed_args_allowed(&self, args: &[String]) -> bool {
        match self.tool_id.as_str() {
            "cargo.build" => cargo_command_allowed(args, &["build"], false),
            "cargo.test" => cargo_command_allowed(args, &["test"], true),
            "cargo.check" => cargo_command_allowed(args, &["check"], false),
            "cargo.clippy" => cargo_command_allowed(args, &["clippy"], false),
            "cargo.fmt" => cargo_command_allowed(args, &["fmt"], true),
            "python.py_compile" => {
                args.starts_with(&["-m".to_string(), "py_compile".to_string()]) && args.len() >= 2
            }
            "python.pytest" => {
                args.starts_with(&["-m".to_string(), "pytest".to_string()]) && args.len() >= 2
            }
            _ => false,
        }
    }
}

/// Shells that must never run, under any typed name or as a binary.
const GENERIC_SHELLS: &[&str] = &[
    "cmd",
    "cmd.exe",
    "powershell",
    "powershell.exe",
    "pwsh",
    "pwsh.exe",
    "bash",
    "bash.exe",
    "sh",
    "sh.exe",
    "wscript",
    "wscript.exe",
    "cscript",
    "cscript.exe",
];

/// `true` when a tool id or binary names an unconstrained shell.
pub fn is_generic_shell(name: &str) -> bool {
    let base = name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(name)
        .trim()
        .to_ascii_lowercase();
    GENERIC_SHELLS.contains(&base.as_str())
}

/// Process authority for one runtime generation.
pub struct ProcessBroker {
    registry: BTreeMap<String, TypedExecutable>,
    processes: Arc<ProcessManager>,
}

impl ProcessBroker {
    pub fn new(
        mut registry: BTreeMap<String, TypedExecutable>,
        processes: Arc<ProcessManager>,
    ) -> Self {
        // The file broker passes canonical working directories to evaluation.
        // Normalize custom registry roots too, including Windows path aliases.
        for entry in registry.values_mut() {
            entry.cwd_root = canonical_or_absolute(&entry.cwd_root);
        }
        Self {
            registry,
            processes,
        }
    }

    pub fn registry(&self) -> &BTreeMap<String, TypedExecutable> {
        &self.registry
    }

    pub fn with_process_manager(&self, processes: Arc<ProcessManager>) -> Self {
        Self {
            registry: self.registry.clone(),
            processes,
        }
    }

    pub fn status(&self, process_id: &str) -> Option<wind_platform::process::ProcessStatus> {
        self.processes.status(process_id)
    }

    pub fn list_owned(&self) -> Vec<wind_platform::process::ProcessStatus> {
        self.processes.list_owned()
    }

    pub fn send_stdin(
        &self,
        process_id: &str,
        bytes: &[u8],
    ) -> Result<(), wind_platform::PlatformError> {
        self.processes.send_stdin(process_id, bytes)
    }

    pub fn process_manager(&self) -> Arc<ProcessManager> {
        Arc::clone(&self.processes)
    }

    pub fn scoped_to(&self, root: &Path) -> Self {
        let root = canonical_or_absolute(root);
        let mut registry = self.registry.clone();
        for entry in registry.values_mut() {
            entry.cwd_root = root.clone();
        }
        Self {
            registry,
            processes: Arc::clone(&self.processes),
        }
    }

    /// Decide a typed process invocation with optional requested timeout.
    pub fn evaluate_full(
        &self,
        tool_id: &str,
        args: &[String],
        cwd: &Path,
        timeout_ms: Option<u64>,
    ) -> CapabilityDecision {
        let resource = tool_id.to_string();
        if is_generic_shell(tool_id) {
            return CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource,
                "deny.process.generic_shell",
                "generic shells (cmd.exe / powershell / ...) are never allowed",
                RiskLevel::Critical,
            );
        }
        let entry = self.registry.get(tool_id).or_else(|| {
            self.registry
                .values()
                .find(|entry| binary_matches(&entry.binary, tool_id) && entry.args_allowed(args))
        });
        let Some(entry) = entry else {
            return CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource,
                "deny.process.unregistered",
                "only registered typed executables may run",
                RiskLevel::High,
            );
        };
        if is_generic_shell(&entry.binary) {
            return CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource,
                "deny.process.generic_shell",
                "the registered binary is a generic shell",
                RiskLevel::Critical,
            );
        }
        if !entry.args_allowed(args) {
            return CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource,
                "deny.process.arguments",
                "arguments are not in the registered allowlist",
                RiskLevel::High,
            );
        }
        if entry.allow_trailing_path && !trailing_paths_allowed(entry, args, cwd) {
            return CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource,
                "deny.process.path",
                "trailing process path is outside the registered working directory",
                RiskLevel::High,
            );
        }
        if !path_under(&entry.cwd_root, cwd) {
            return CapabilityDecision::deny(
                Capability::ProcessRunTyped,
                resource,
                "deny.process.cwd",
                "working directory is outside the tool's registered root",
                RiskLevel::High,
            );
        }
        if let Some(requested_timeout) = timeout_ms {
            if requested_timeout > entry.timeout_ms {
                return CapabilityDecision::deny(
                    Capability::ProcessRunTyped,
                    resource,
                    "deny.process.timeout",
                    format!(
                        "requested timeout {} ms exceeds registered maximum {} ms",
                        requested_timeout, entry.timeout_ms
                    ),
                    RiskLevel::High,
                );
            }
        }
        CapabilityDecision::allow(
            Capability::ProcessRunTyped,
            resource,
            "allow.process.typed",
            format!(
                "registered typed executable (network: {})",
                entry.network.as_str()
            ),
            RiskLevel::Medium,
        )
    }

    /// Decide a typed process invocation. `cwd` must already be canonical.
    pub fn evaluate(&self, tool_id: &str, args: &[String], cwd: &Path) -> CapabilityDecision {
        self.evaluate_full(tool_id, args, cwd, None)
    }

    /// The declared network classification of a registered typed executable.
    /// `None` when the tool is not registered.
    pub fn network_class(&self, tool_id: &str) -> Option<NetworkClass> {
        self.registry.get(tool_id).map(|entry| entry.network)
    }

    /// Decide a typed process invocation using the entry's own cwd root when no
    /// working directory is supplied (used by the abstract `evaluate` path).
    pub fn evaluate_without_cwd(&self, tool_id: &str, args: &[String]) -> CapabilityDecision {
        let entry = self.registry.get(tool_id).or_else(|| {
            self.registry
                .values()
                .find(|entry| binary_matches(&entry.binary, tool_id) && entry.args_allowed(args))
        });
        let cwd = entry
            .map(|entry| entry.cwd_root.clone())
            .unwrap_or_else(|| PathBuf::from("."));
        self.evaluate(tool_id, args, &cwd)
    }

    pub fn run(
        &self,
        tool_id: &str,
        args: &[String],
        cwd: &Path,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, BrokerError> {
        self.run_authorized(
            tool_id,
            args,
            cwd,
            None,
            None,
            ProcessSandbox::None,
            None,
            cancel,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run_authorized(
        &self,
        tool_id: &str,
        args: &[String],
        cwd: &Path,
        timeout_ms: Option<u64>,
        stdin: Option<Vec<u8>>,
        sandbox: ProcessSandbox,
        output_cap_bytes: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<ProcessOutcome, BrokerError> {
        let decision = self.evaluate_full(tool_id, args, cwd, timeout_ms);
        if !decision.is_allow() {
            return Err(BrokerError::from_decision(&decision).unwrap_or_else(|| {
                BrokerError::Denied {
                    rule_id: decision.rule_id.clone(),
                    reason: decision.reason.clone(),
                }
            }));
        }
        let entry = self
            .find_entry(tool_id, args)
            .ok_or_else(|| BrokerError::Denied {
                rule_id: "deny.process.unregistered".to_string(),
                reason: format!("{tool_id} is not a registered typed executable"),
            })?;
        let executable = resolve_binary(&entry.binary).ok_or_else(|| {
            BrokerError::Effect(format!(
                "registered executable is unavailable: {}",
                entry.binary
            ))
        })?;
        if !Path::new(&entry.binary).is_absolute() && path_under(&entry.cwd_root, &executable) {
            return Err(BrokerError::Effect(
                "registered executable resolved inside the workspace".to_string(),
            ));
        }
        let spec = ProcessSpec {
            executable: executable.to_string_lossy().to_string(),
            args: args.to_vec(),
            cwd: cwd.to_path_buf(),
            env: sanitized_environment(&entry.env),
            stdin,
            timeout_ms: Some(timeout_ms.unwrap_or(entry.timeout_ms).min(entry.timeout_ms)),
            output_cap_bytes,
            sandbox,
        };
        self.processes
            .run(&spec, cancel)
            .map_err(|error| BrokerError::Effect(error.to_string()))
    }

    fn find_entry(&self, tool_id: &str, args: &[String]) -> Option<&TypedExecutable> {
        self.registry.get(tool_id).or_else(|| {
            self.registry
                .values()
                .find(|entry| binary_matches(&entry.binary, tool_id) && entry.args_allowed(args))
        })
    }
}

fn cargo_command_allowed(args: &[String], commands: &[&str], allow_filter: bool) -> bool {
    let Some(command) = args.first() else {
        return false;
    };
    if !commands.iter().any(|allowed| allowed == command) {
        return false;
    }
    let mut index = 1;
    while index < args.len() {
        match args[index].as_str() {
            "--all-targets" | "--workspace" => index += 1,
            "-p" | "--package" => {
                let Some(package) = args.get(index + 1) else {
                    return false;
                };
                if !safe_process_token(package) {
                    return false;
                }
                index += 2;
            }
            "--" if commands.contains(&"clippy") => {
                return args[index..]
                    == ["--".to_string(), "-D".to_string(), "warnings".to_string()];
            }
            value if allow_filter && index == args.len() - 1 && safe_process_token(value) => {
                index += 1;
            }
            _ => return false,
        }
    }
    true
}

fn safe_process_token(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "_-.".contains(character))
}

fn trailing_paths_allowed(entry: &TypedExecutable, args: &[String], cwd: &Path) -> bool {
    let trailing =
        if entry.allowed_args.is_empty() {
            args.iter().collect::<Vec<_>>()
        } else {
            let Some(allowed) = entry.allowed_args.iter().find(|allowed| {
                args.len() >= allowed.len() && args[..allowed.len()] == allowed[..]
            }) else {
                return false;
            };
            args[allowed.len()..].iter().collect()
        };
    trailing.into_iter().all(|value| {
        if !(value.contains('/') || value.contains('\\') || value.contains(':')) {
            return true;
        }
        let candidate = Path::new(value);
        let candidate = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            cwd.join(candidate)
        };
        std::fs::canonicalize(candidate)
            .map(|path| path_under(&entry.cwd_root, &path))
            .unwrap_or(false)
    })
}

fn binary_matches(registered: &str, requested: &str) -> bool {
    let normalize = |value: &str| {
        Path::new(value)
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(value)
            .to_ascii_lowercase()
    };
    normalize(registered) == normalize(requested)
}

fn resolve_binary(binary: &str) -> Option<PathBuf> {
    let path = Path::new(binary);
    if path.is_absolute() || binary.contains('\\') || binary.contains('/') {
        return std::fs::canonicalize(path).ok();
    }
    let path_value = std::env::var_os("PATH")?;
    let extensions = if cfg!(windows) {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string())
            .split(';')
            .map(str::to_string)
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    for directory in std::env::split_paths(&path_value) {
        if directory.as_os_str().is_empty() || directory == Path::new(".") {
            continue;
        }
        let mut candidates = vec![directory.join(binary)];
        if cfg!(windows) {
            for extension in &extensions {
                candidates.push(
                    directory.join(format!("{binary}.{}", extension.trim_start_matches('.'))),
                );
            }
        }
        if let Some(found) = candidates.into_iter().find_map(|candidate| {
            std::fs::canonicalize(candidate)
                .ok()
                .filter(|path| path.is_file())
        }) {
            return Some(found);
        }
    }
    None
}

/// The built-in typed executable registry for a workspace.
pub fn default_registry(cwd_root: impl AsRef<Path>) -> BTreeMap<String, TypedExecutable> {
    let root = canonical_or_absolute(cwd_root.as_ref());
    let mut registry = BTreeMap::new();
    let mut add = |tool_id: &str,
                   binary: &str,
                   allowed: &[&[&str]],
                   trailing: bool,
                   timeout_ms: u64,
                   network: NetworkClass| {
        let entry = TypedExecutable {
            tool_id: tool_id.to_string(),
            binary: binary.to_string(),
            allowed_args: allowed
                .iter()
                .map(|args| args.iter().map(|arg| arg.to_string()).collect())
                .collect(),
            allow_trailing_path: trailing,
            cwd_root: root.clone(),
            env: BTreeMap::new(),
            timeout_ms,
            network,
        };
        registry.insert(tool_id.to_string(), entry);
    };
    add(
        "cargo.build",
        "cargo",
        &[&["build"]],
        false,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "cargo.test",
        "cargo",
        &[&["test"], &["test", "--workspace"]],
        false,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "cargo.check",
        "cargo",
        &[&["check"]],
        false,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "cargo.clippy",
        "cargo",
        &[&["clippy"]],
        false,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "cargo.fmt",
        "cargo",
        &[&["fmt"], &["fmt", "--check"]],
        false,
        300_000,
        NetworkClass::Denied,
    );
    add(
        "python.py_compile",
        "python",
        &[&["-m", "py_compile"]],
        true,
        300_000,
        NetworkClass::Denied,
    );
    add(
        "python.pytest",
        "python",
        &[&["-m", "pytest"]],
        true,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "git.status",
        "git",
        &[
            &["status"],
            &["status", "--short"],
            &["status", "--porcelain=v1"],
        ],
        false,
        300_000,
        NetworkClass::Denied,
    );
    add(
        "git.diff",
        "git",
        &[
            &["diff"],
            &["diff", "--stat"],
            &["diff", "--no-color", "--no-ext-diff"],
            &["diff", "--no-color", "--no-ext-diff", "--staged"],
        ],
        false,
        300_000,
        NetworkClass::Denied,
    );
    add(
        "node.test",
        "node",
        &[&["--test"]],
        true,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "windows.findstr",
        "findstr",
        &[
            &["/C:fixed", "bug.txt"],
            &["/C:missing", "bug.txt"],
            &["/C:ready", "verify.txt"],
            &["/C:pub fn helper() -> i32 { 1 }", "shared\\src\\lib.rs"],
        ],
        false,
        300_000,
        NetworkClass::Denied,
    );
    add(
        "windows.notepad",
        "notepad",
        &[&["verify.txt"]],
        false,
        30_000,
        NetworkClass::Denied,
    );
    add(
        "npm.build",
        "npm",
        &[&["run", "build"]],
        false,
        900_000,
        NetworkClass::ProviderOnly,
    );
    add(
        "ffmpeg.probe",
        "ffmpeg",
        &[&["-v", "error", "-show_format", "-show_streams"]],
        true,
        60_000,
        NetworkClass::Denied,
    );
    add(
        "blender.normalize_asset",
        "blender",
        &[],
        true,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "blender.inspect_scene",
        "blender",
        &[],
        true,
        900_000,
        NetworkClass::Denied,
    );
    add(
        "blender.export_interchange",
        "blender",
        &[],
        true,
        900_000,
        NetworkClass::Denied,
    );
    registry
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_and_unregistered_tools_are_denied() {
        let dir = tempfile::tempdir().unwrap();
        let broker = ProcessBroker::new(
            default_registry(dir.path()),
            Arc::new(ProcessManager::new("test")),
        );
        let cwd = canonical_or_absolute(dir.path());
        let shell = broker.evaluate("cmd.exe", &["/c".to_string(), "dir".to_string()], &cwd);
        assert_eq!(shell.rule_id, "deny.process.generic_shell");
        let unregistered = broker.evaluate("rm_rf", &[], &cwd);
        assert_eq!(unregistered.rule_id, "deny.process.unregistered");
        let bad_args = broker.evaluate("cargo.build", &["publish".to_string()], &cwd);
        assert_eq!(bad_args.rule_id, "deny.process.arguments");
        let allowed = broker.evaluate("cargo.build", &["build".to_string()], &cwd);
        assert!(allowed.is_allow());
        assert_eq!(allowed.rule_id, "allow.process.typed");
    }

    #[test]
    fn custom_registry_roots_are_canonicalized_before_containment() {
        let workspace = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::create_dir(workspace.path().join("nested")).unwrap();
        let mut registry = default_registry(workspace.path());
        registry.get_mut("cargo.build").unwrap().cwd_root =
            workspace.path().join("nested").join("..");
        let broker = ProcessBroker::new(registry, Arc::new(ProcessManager::new("test")));
        let args = ["build".to_string()];
        let cwd = canonical_or_absolute(workspace.path());
        assert!(broker.evaluate("cargo.build", &args, &cwd).is_allow());

        let escaped = canonical_or_absolute(outside.path());
        let denied = broker.evaluate("cargo.build", &args, &escaped);
        assert_eq!(denied.rule_id, "deny.process.cwd");
    }
}
