//! P20.4 verification tools: fixed, deterministic checker commands. They are
//! not a generic shell: every executable and argument list is constructed from
//! the tool's own schema, so no arbitrary command can be smuggled in.
//!
//! `diagnostics`, `format_changed`, `compile_target` and `lint_changed` live
//! here; the targeted test runner and diff verifier live in
//! `verify_targeted.rs` (shared command mechanics are `pub(crate)`).

use crate::tools::concrete::object_schema;
use crate::tools::concrete::truncate_inline;
use crate::tools::concrete::PATH_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::relativize_all;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use wind_platform::process::{ProcessOutcome, ProcessSpec, ProcessState};
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::ResolvedWorkspaceContext;

pub(crate) const INLINE_CAP: u64 = 64 * 1024;
pub(crate) const TOTAL_CAP: u64 = 10 * 1024 * 1024;

/// Shared descriptor shape for process-spawning verification tools. They are
/// deterministic checker commands, so the timeout is generous but bounded.
pub(crate) fn verification_definition(
    tool_id: &str,
    description: &str,
    input: Value,
    output: Value,
) -> ToolDefinition {
    ToolDefinition {
        tool_id: tool_id.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema: input,
        output_schema: output,
        side_effect_class: SideEffectClass::Process,
        spawns_process: true,
        required_capabilities: vec!["process.exec".to_string()],
        default_policy_class: PolicyClass::Ask,
        timeout: ToolTimeoutPolicy::new(300_000, 900_000),
        output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
    }
}

/// One completed checker command with its bounded streams.
pub(crate) struct CommandRun {
    pub output: ProcessOutcome,
    pub stdout: String,
    pub stderr: String,
    pub stdout_artifact: Option<String>,
    pub stderr_artifact: Option<String>,
}

impl CommandRun {
    /// The `proc_*`-shaped output shared by every verification tool.
    pub(crate) fn json(&self, command: &str) -> Value {
        let mut value = json!({
            "ok": self.output.state == ProcessState::Exited && self.output.exit_code == Some(0),
            "command": command,
            "state": format!("{:?}", self.output.state).to_uppercase(),
            "exit_code": self.output.exit_code,
            "duration_ms": self.output.duration_ms,
            "truncated": self.output.stdout.truncated || self.output.stderr.truncated,
            "pid": self.output.pid,
            "process_id": self.output.process_id,
            "stdout": self.stdout,
            "stderr": self.stderr,
        });
        if let Some(artifact) = &self.stdout_artifact {
            value["stdout_artifact"] = json!(artifact);
        }
        if let Some(artifact) = &self.stderr_artifact {
            value["stderr_artifact"] = json!(artifact);
        }
        value
    }

    pub(crate) fn effect(&self) -> EffectStatus {
        if matches!(
            self.output.state,
            ProcessState::Exited | ProcessState::TimedOut | ProcessState::Cancelled
        ) {
            EffectStatus::Unknown
        } else {
            EffectStatus::NotApplied
        }
    }
}

/// Run one fixed checker command in the workspace root.
pub(crate) fn run_process(
    ctx: &mut ToolRunContext<'_>,
    executable: &str,
    args: &[String],
    timeout_ms: u64,
) -> Result<CommandRun, ToolError> {
    let spec = ProcessSpec {
        executable: executable.to_string(),
        args: args.to_vec(),
        cwd: ctx.workspace.canonical_root.clone(),
        env: wind_platform::process::sanitized_environment(&Default::default()),
        stdin: None,
        timeout_ms: Some(timeout_ms),
        output_cap_bytes: Some(TOTAL_CAP),
        sandbox: ctx.process_sandbox(),
    };
    let output = ctx.run_managed_process(&spec)?;
    let mut stdout = output.stdout.text.clone();
    let mut stderr = output.stderr.text.clone();
    let mut stdout_artifact = None;
    let mut stderr_artifact = None;
    if output.stdout.total_bytes > INLINE_CAP {
        if let Some(artifact) =
            ctx.spill_output("process-stdout", output.stdout.text.clone().into_bytes())?
        {
            stdout_artifact = Some(artifact.as_str().to_string());
            truncate_inline(&mut stdout, INLINE_CAP as usize);
        }
    }
    if output.stderr.total_bytes > INLINE_CAP {
        if let Some(artifact) =
            ctx.spill_output("process-stderr", output.stderr.text.clone().into_bytes())?
        {
            stderr_artifact = Some(artifact.as_str().to_string());
            truncate_inline(&mut stderr, INLINE_CAP as usize);
        }
    }
    Ok(CommandRun {
        output,
        stdout,
        stderr,
        stdout_artifact,
        stderr_artifact,
    })
}

/// The requested path list, bounded and language-classified.
pub(crate) fn path_arguments(arguments: &Value) -> Vec<String> {
    arguments
        .get("paths")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .take(50)
                .collect()
        })
        .unwrap_or_default()
}

fn package_argument(arguments: &Value) -> Option<String> {
    arguments
        .get("package")
        .and_then(Value::as_str)
        .filter(|package| !package.trim().is_empty())
        .map(str::to_string)
}

/// `cargo` subcommand arguments with an optional `-p <package>`.
pub(crate) fn cargo_args(subcommand: &[&str], package: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = subcommand.iter().map(|part| part.to_string()).collect();
    if let Some(package) = package {
        args.push("-p".to_string());
        args.push(package.to_string());
    }
    args
}

fn command_display(executable: &str, args: &[String]) -> String {
    std::iter::once(executable)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// diagnostics
// ---------------------------------------------------------------------------

pub struct Diagnostics;

impl Tool for Diagnostics {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            verification_definition(
                "diagnostics",
                "Run the deterministic diagnostics checker for the changed files: \
                 `cargo check` for Rust, `python -m py_compile` for Python.",
                object_schema(
                    json!({
                        "paths": {
                            "type": "array",
                            "items": {"type": "string", "description": PATH_HINT},
                            "maxItems": 50
                        },
                        "package": {"type": "string"}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "ok": {"type": "boolean"},
                        "command": {"type": "string"},
                        "state": {"type": "string"},
                        "exit_code": {"type": "integer"},
                        "stdout": {"type": "string"},
                        "stderr": {"type": "string"}
                    }),
                    &["ok", "command", "state"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        path_arguments(arguments)
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize_all(arguments, "paths", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let paths = path_arguments(ctx.arguments());
        let package = package_argument(ctx.arguments());
        let python: Vec<String> = paths
            .iter()
            .filter(|path| path.to_ascii_lowercase().ends_with(".py"))
            .cloned()
            .collect();
        let (executable, args) = if !python.is_empty() && python.len() == paths.len() {
            let mut args = vec!["-m".to_string(), "py_compile".to_string()];
            args.extend(python);
            ("python", args)
        } else {
            ("cargo", cargo_args(&["check"], package.as_deref()))
        };
        let command = command_display(executable, &args);
        let run = run_process(ctx, executable, &args, 300_000)?;
        let mut output = run.json(&command);
        output["paths"] = json!(paths);
        let ok = output["ok"].as_bool().unwrap_or(false);
        Ok(ToolOutcome::new(
            output,
            format!(
                "diagnostics {command} -> {}",
                if ok { "pass" } else { "fail" }
            ),
            run.effect(),
        )
        .with_evidence(
            "verification_command",
            json!({"tool": "diagnostics", "command": command, "exit_code": run.output.exit_code}),
        ))
    }
}

// ---------------------------------------------------------------------------
// compile_target
// ---------------------------------------------------------------------------

pub struct CompileTarget;

impl Tool for CompileTarget {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            verification_definition(
                "compile_target",
                "Compile-check one package (or the whole workspace) with `cargo check -p`.",
                object_schema(
                    json!({
                        "package": {"type": "string"},
                        "all_targets": {"type": "boolean"}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "ok": {"type": "boolean"},
                        "command": {"type": "string"},
                        "state": {"type": "string"},
                        "exit_code": {"type": "integer"}
                    }),
                    &["ok", "command", "state"],
                ),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let package = package_argument(ctx.arguments());
        let all_targets = ctx
            .arguments()
            .get("all_targets")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut cargo = vec!["check"];
        if all_targets {
            cargo.push("--all-targets");
        }
        let args = cargo_args(&cargo, package.as_deref());
        let command = command_display("cargo", &args);
        let run = run_process(ctx, "cargo", &args, 600_000)?;
        let mut output = run.json(&command);
        output["package"] = json!(package);
        let ok = output["ok"].as_bool().unwrap_or(false);
        Ok(ToolOutcome::new(
            output,
            format!(
                "compile_target {command} -> {}",
                if ok { "pass" } else { "fail" }
            ),
            run.effect(),
        )
        .with_evidence(
            "verification_command",
            json!({"tool": "compile_target", "command": command, "exit_code": run.output.exit_code}),
        ))
    }
}

// ---------------------------------------------------------------------------
// lint_changed
// ---------------------------------------------------------------------------

pub struct LintChanged;

impl Tool for LintChanged {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            verification_definition(
                "lint_changed",
                "Lint one package (or the workspace) with `cargo clippy -- -D warnings`.",
                object_schema(
                    json!({
                        "package": {"type": "string"},
                        "all_targets": {"type": "boolean"}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "ok": {"type": "boolean"},
                        "command": {"type": "string"},
                        "state": {"type": "string"},
                        "exit_code": {"type": "integer"}
                    }),
                    &["ok", "command", "state"],
                ),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let package = package_argument(ctx.arguments());
        let all_targets = ctx
            .arguments()
            .get("all_targets")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut cargo = vec!["clippy"];
        if all_targets {
            cargo.push("--all-targets");
        }
        let mut args = cargo_args(&cargo, package.as_deref());
        args.push("--".to_string());
        args.push("-D".to_string());
        args.push("warnings".to_string());
        let command = command_display("cargo", &args);
        let run = run_process(ctx, "cargo", &args, 600_000)?;
        let mut output = run.json(&command);
        output["package"] = json!(package);
        let ok = output["ok"].as_bool().unwrap_or(false);
        Ok(ToolOutcome::new(
            output,
            format!(
                "lint_changed {command} -> {}",
                if ok { "pass" } else { "fail" }
            ),
            run.effect(),
        )
        .with_evidence(
            "verification_command",
            json!({"tool": "lint_changed", "command": command, "exit_code": run.output.exit_code}),
        ))
    }
}

// ---------------------------------------------------------------------------
// format_changed
// ---------------------------------------------------------------------------

pub struct FormatChanged;

impl Tool for FormatChanged {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            let mut definition = verification_definition(
                "format_changed",
                "Format the named Rust files (or the workspace when none are given) with \
                 `cargo fmt`. Formatting is the only mutation this tool performs.",
                object_schema(
                    json!({
                        "paths": {
                            "type": "array",
                            "items": {"type": "string", "description": PATH_HINT},
                            "maxItems": 50
                        },
                        "check": {"type": "boolean"}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "ok": {"type": "boolean"},
                        "command": {"type": "string"},
                        "state": {"type": "string"},
                        "exit_code": {"type": "integer"},
                        "formatted": {"type": "array"}
                    }),
                    &["ok", "command", "state"],
                ),
            );
            definition.side_effect_class = SideEffectClass::WorkspaceMutation;
            definition
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        path_arguments(arguments)
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize_all(arguments, "paths", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let paths: Vec<String> = path_arguments(ctx.arguments())
            .into_iter()
            .filter(|path| path.to_ascii_lowercase().ends_with(".rs"))
            .collect();
        let check_only = ctx
            .arguments()
            .get("check")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let mut args = vec!["fmt".to_string()];
        if check_only {
            args.push("--check".to_string());
        }
        if !paths.is_empty() {
            args.push("--".to_string());
            args.extend(paths.iter().cloned());
        }
        let command = command_display("cargo", &args);
        let run = run_process(ctx, "cargo", &args, 300_000)?;
        let mut output = run.json(&command);
        output["formatted"] = json!(if check_only { Vec::new() } else { paths });
        let ok = output["ok"].as_bool().unwrap_or(false);
        Ok(ToolOutcome::new(
            output,
            format!(
                "format_changed {command} -> {}",
                if ok { "pass" } else { "fail" }
            ),
            run.effect(),
        )
        .with_evidence(
            "verification_command",
            json!({"tool": "format_changed", "command": command, "exit_code": run.output.exit_code}),
        ))
    }
}
