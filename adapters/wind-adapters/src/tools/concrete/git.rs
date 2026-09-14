//! Git read-only adapters: `git_status`, `git_diff` (G04 §3).
//!
//! These run fixed argv through the managed process executor; they never open
//! a shell and never mutate the repository.

use crate::tools::concrete::object_schema;
use crate::tools::error::ToolError;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use wind_platform::process::{sanitized_environment, ProcessSpec, ProcessState};
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};

const INLINE_CAP: u64 = 64 * 1024;

fn git_definition(tool_id: &str, description: &str, extra: Value) -> ToolDefinition {
    let mut properties = match extra {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    properties.insert("path".to_string(), json!({"type": "string"}));
    ToolDefinition {
        tool_id: tool_id.to_string(),
        version: 1,
        description: description.to_string(),
        input_schema: object_schema(Value::Object(properties), &[]),
        output_schema: object_schema(
            json!({
                "ok": {"type": "boolean"},
                "output": {"type": "string"},
                "artifact_id": {"type": "string"},
                "truncated": {"type": "boolean"},
                "exit_code": {"type": "integer"}
            }),
            &["ok", "output", "truncated"],
        ),
        side_effect_class: SideEffectClass::ReadOnly,
        // Git tools spawn a managed process; the classification stays
        // ReadOnly because they never mutate, while `spawns_process` routes
        // them through the same OS isolation as `exec`.
        spawns_process: true,
        required_capabilities: vec!["git.read".to_string()],
        default_policy_class: PolicyClass::Allow,
        timeout: ToolTimeoutPolicy::new(30_000, 120_000),
        output_limit: ToolOutputPolicy::new(INLINE_CAP, 10 * 1024 * 1024),
    }
}

fn run_git(ctx: &mut ToolRunContext<'_>, args: Vec<String>) -> Result<ToolOutcome, ToolError> {
    let path_input = ctx
        .arguments()
        .get("path")
        .and_then(Value::as_str)
        .unwrap_or(".");
    let cwd = if path_input == "." || path_input.is_empty() {
        ctx.workspace.canonical_root.clone()
    } else {
        let resolved = ctx.path_resolver().resolve_read(path_input)?;
        resolved.canonical
    };
    if !cwd.is_dir() {
        return Err(ToolError::InvalidArguments(format!(
            "git path {path_input} is not a directory"
        )));
    }
    let spec = ProcessSpec {
        executable: "git".to_string(),
        args,
        cwd,
        env: sanitized_environment(&BTreeMap::new()),
        stdin: None,
        timeout_ms: Some(30_000),
        output_cap_bytes: Some(10 * 1024 * 1024),
        sandbox: ctx.process_sandbox(),
    };
    let outcome = ctx.process.run(&spec, ctx.cancel.as_kernel())?;
    let ok = outcome.state == ProcessState::Exited;
    let output_text = if outcome.stdout.text.is_empty() {
        outcome.stderr.text.clone()
    } else {
        outcome.stdout.text.clone()
    };
    let mut output = json!({
        "ok": ok,
        "output": output_text,
        "truncated": outcome.stdout.truncated,
        "exit_code": outcome.exit_code,
    });
    if outcome.stdout.total_bytes > INLINE_CAP {
        if let Some(artifact_id) =
            ctx.spill_output("git-output", outcome.stdout.text.clone().into_bytes())?
        {
            output["artifact_id"] = json!(artifact_id.as_str());
            output["output"] = json!(format!(
                "{}... ({} bytes, see artifact {})",
                outcome.stdout.text.chars().take(4096).collect::<String>(),
                outcome.stdout.total_bytes,
                artifact_id.as_str()
            ));
            output["truncated"] = json!(true);
        }
    }
    Ok(ToolOutcome::new(
        output,
        format!("git {} -> {:?}", spec.args.join(" "), outcome.state),
        EffectStatus::NotApplied,
    ))
}

pub struct GitStatus;

impl Tool for GitStatus {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            git_definition(
                "git_status",
                "Read-only `git status --porcelain=v1` in the workspace.",
                json!({}),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        run_git(
            ctx,
            vec!["status".to_string(), "--porcelain=v1".to_string()],
        )
    }
}

pub struct GitDiff;

impl Tool for GitDiff {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            git_definition(
                "git_diff",
                "Read-only `git diff` in the workspace (no external diff, no color).",
                json!({"staged": {"type": "boolean"}}),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let mut args = vec![
            "diff".to_string(),
            "--no-color".to_string(),
            "--no-ext-diff".to_string(),
        ];
        if ctx
            .arguments()
            .get("staged")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            args.push("--staged".to_string());
        }
        run_git(ctx, args)
    }
}
