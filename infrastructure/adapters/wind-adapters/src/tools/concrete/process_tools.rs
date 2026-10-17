//! Process tools: `exec`, `stdin`, `process_status` (G04-07).

use crate::tools::concrete::object_schema;
use crate::tools::concrete::truncate_inline;
use crate::tools::concrete::DIRECTORY_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::relativize;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use wind_platform::process::{sanitized_environment, ProcessSpec};
use wind_tooling::domain::{
    EffectStatus, PolicyClass, SideEffectClass, ToolDefinition, ToolOutputPolicy, ToolTimeoutPolicy,
};
use wind_workspace::ResolvedWorkspaceContext;

const INLINE_CAP: u64 = 64 * 1024;
const TOTAL_CAP: u64 = 10 * 1024 * 1024;

pub struct Exec;

impl Tool for Exec {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "exec".to_string(),
            version: 1,
            description: "Run a managed process: argv is explicit, cwd is inside the workspace, \
                          output is capped and the whole process tree is owned."
                .to_string(),
            input_schema: object_schema(
                json!({
                    "executable": {"type": "string", "minLength": 1},
                    "args": {"type": "array", "items": {"type": "string"}, "maxItems": 128},
                    "cwd": {"type": "string", "description": DIRECTORY_HINT},
                    "timeout_ms": {"type": "integer", "minimum": 1, "maximum": 900000},
                    "stdin": {"type": "string", "maxLength": 1048576},
                    "env": {
                        "type": "object",
                        "additionalProperties": {"type": "string"}
                    }
                }),
                &["executable"],
            ),
            output_schema: object_schema(
                json!({
                    "ok": {"type": "boolean"},
                    "process_id": {"type": "string"},
                    "pid": {"type": "integer"},
                    "state": {"type": "string"},
                    "exit_code": {"type": "integer"},
                    "stdout": {"type": "string"},
                    "stderr": {"type": "string"},
                    "stdout_artifact": {"type": "string"},
                    "stderr_artifact": {"type": "string"},
                    "truncated": {"type": "boolean"},
                    "duration_ms": {"type": "integer"}
                }),
                &[
                    "ok",
                    "process_id",
                    "pid",
                    "state",
                    "truncated",
                    "duration_ms",
                ],
            ),
            side_effect_class: SideEffectClass::Process,
            spawns_process: true,
            required_capabilities: vec!["process.exec".to_string()],
            default_policy_class: PolicyClass::Ask,
            timeout: ToolTimeoutPolicy::new(120_000, 900_000),
            output_limit: ToolOutputPolicy::new(INLINE_CAP, TOTAL_CAP),
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        match arguments.get("cwd").and_then(Value::as_str) {
            // `.` and empty mean the workspace root itself (see `execute`);
            // the resolver rejects them as empty input, so they add no path.
            None | Some("") | Some(".") => Vec::new(),
            Some(path) => vec![path.to_string()],
        }
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "cwd", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let executable = ctx
            .arguments()
            .get("executable")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("executable is required".to_string()))?
            .to_string();
        let args: Vec<String> = ctx
            .arguments()
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let cwd_input = ctx
            .arguments()
            .get("cwd")
            .and_then(Value::as_str)
            .unwrap_or(".");
        let cwd = if cwd_input == "." || cwd_input.is_empty() {
            ctx.workspace.canonical_root.clone()
        } else {
            let resolved = ctx.path_resolver().resolve_read(cwd_input)?;
            if !resolved.canonical.is_dir() {
                return Err(ToolError::InvalidArguments(format!(
                    "cwd {cwd_input} is not a directory"
                )));
            }
            resolved.canonical
        };
        let env: BTreeMap<String, String> = ctx
            .arguments()
            .get("env")
            .and_then(Value::as_object)
            .map(|map| {
                map.iter()
                    .filter_map(|(key, value)| {
                        value.as_str().map(|value| (key.clone(), value.to_string()))
                    })
                    .collect()
            })
            .unwrap_or_default();
        if !env.is_empty() {
            return Err(ToolError::PolicyDenied(
                "process environment is policy-owned".to_string(),
            ));
        }
        let stdin = ctx
            .arguments()
            .get("stdin")
            .and_then(Value::as_str)
            .map(|value| value.as_bytes().to_vec());
        let timeout_ms = ctx
            .arguments()
            .get("timeout_ms")
            .and_then(Value::as_u64)
            .unwrap_or(120_000);

        let spec = ProcessSpec {
            executable,
            args,
            cwd,
            env: sanitized_environment(&env),
            stdin,
            timeout_ms: Some(timeout_ms),
            output_cap_bytes: Some(TOTAL_CAP),
            sandbox: ctx.process_sandbox(),
        };
        let outcome = ctx.run_managed_process(&spec)?;
        if outcome.state == wind_platform::process::ProcessState::Cancelled {
            return Err(ToolError::Cancelled);
        }

        let mut output = Map::new();
        output.insert(
            "ok".to_string(),
            json!(
                outcome.state == wind_platform::process::ProcessState::Exited
                    && outcome.exit_code == Some(0)
            ),
        );
        output.insert("process_id".to_string(), json!(outcome.process_id));
        output.insert("pid".to_string(), json!(outcome.pid));
        output.insert(
            "state".to_string(),
            json!(format!("{:?}", outcome.state).to_uppercase()),
        );
        output.insert("exit_code".to_string(), json!(outcome.exit_code));
        output.insert("duration_ms".to_string(), json!(outcome.duration_ms));
        output.insert(
            "truncated".to_string(),
            json!(outcome.stdout.truncated || outcome.stderr.truncated),
        );
        output.insert(
            "tree_terminated".to_string(),
            json!(outcome.tree_terminated),
        );

        let mut stdout_inline = outcome.stdout.text.clone();
        let mut stderr_inline = outcome.stderr.text.clone();
        if outcome.stdout.total_bytes > INLINE_CAP {
            if let Some(artifact_id) =
                ctx.spill_output("process-stdout", outcome.stdout.text.clone().into_bytes())?
            {
                output.insert("stdout_artifact".to_string(), json!(artifact_id.as_str()));
                truncate_inline(&mut stdout_inline, INLINE_CAP as usize);
            }
        }
        if outcome.stderr.total_bytes > INLINE_CAP {
            if let Some(artifact_id) =
                ctx.spill_output("process-stderr", outcome.stderr.text.clone().into_bytes())?
            {
                output.insert("stderr_artifact".to_string(), json!(artifact_id.as_str()));
                truncate_inline(&mut stderr_inline, INLINE_CAP as usize);
            }
        }
        output.insert("stdout".to_string(), json!(stdout_inline));
        output.insert("stderr".to_string(), json!(stderr_inline));

        let summary = format!(
            "exec {} -> {:?} exit={:?} ({} ms)",
            spec.executable, outcome.state, outcome.exit_code, outcome.duration_ms
        );
        let effect = if matches!(
            outcome.state,
            wind_platform::process::ProcessState::Exited
                | wind_platform::process::ProcessState::TimedOut
                | wind_platform::process::ProcessState::Cancelled
        ) {
            // A command may have written files even when it failed; the
            // operation is not declared side-effect-free without evidence.
            EffectStatus::Unknown
        } else {
            EffectStatus::NotApplied
        };
        Ok(
            ToolOutcome::new(Value::Object(output), summary, effect).with_evidence(
                "process",
                json!({
                    "pid": outcome.pid,
                    "exit_code": outcome.exit_code,
                    "tree_terminated": outcome.tree_terminated,
                }),
            ),
        )
    }
}

pub struct Stdin;

impl Tool for Stdin {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "stdin".to_string(),
            version: 1,
            description: "Write bytes to stdin of an owned process.".to_string(),
            input_schema: object_schema(
                json!({
                    "process_id": {"type": "string", "minLength": 1},
                    "data": {"type": "string", "maxLength": 1048576}
                }),
                &["process_id", "data"],
            ),
            output_schema: object_schema(json!({"ok": {"type": "boolean"}}), &["ok"]),
            side_effect_class: SideEffectClass::Process,
            spawns_process: true,
            required_capabilities: vec!["process.exec".to_string()],
            default_policy_class: PolicyClass::Ask,
            timeout: ToolTimeoutPolicy::new(10_000, 60_000),
            output_limit: ToolOutputPolicy::new(4 * 1024, 64 * 1024),
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let process_id = ctx
            .arguments()
            .get("process_id")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("process_id is required".to_string()))?;
        let data = ctx
            .arguments()
            .get("data")
            .and_then(Value::as_str)
            .ok_or_else(|| ToolError::InvalidArguments("data is required".to_string()))?;
        ctx.broker.send_process_stdin(process_id, data.as_bytes())?;
        Ok(ToolOutcome::new(
            json!({"ok": true, "process_id": process_id, "bytes": data.len()}),
            format!("stdin -> {process_id} ({} bytes)", data.len()),
            EffectStatus::NotApplied,
        ))
    }
}

pub struct ProcessStatus;

impl Tool for ProcessStatus {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| ToolDefinition {
            tool_id: "process_status".to_string(),
            version: 1,
            description: "Inspect processes owned by this runtime generation.".to_string(),
            input_schema: object_schema(
                json!({"process_id": {"type": "string", "minLength": 1}}),
                &[],
            ),
            output_schema: object_schema(
                json!({
                    "processes": {"type": "array"},
                    "found": {"type": "boolean"}
                }),
                &["processes"],
            ),
            side_effect_class: SideEffectClass::ReadOnly,
            spawns_process: false,
            required_capabilities: vec!["process.exec".to_string()],
            default_policy_class: PolicyClass::Allow,
            timeout: ToolTimeoutPolicy::new(5_000, 30_000),
            output_limit: ToolOutputPolicy::new(16 * 1024, 256 * 1024),
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        if let Some(process_id) = ctx.arguments().get("process_id").and_then(Value::as_str) {
            match ctx.broker.process_status(process_id) {
                Some(status) => Ok(ToolOutcome::new(
                    json!({"found": true, "processes": [status]}),
                    format!("process {process_id} found"),
                    EffectStatus::NotApplied,
                )),
                None => Ok(ToolOutcome::new(
                    json!({"found": false, "processes": []}),
                    format!("process {process_id} is not owned by this runtime"),
                    EffectStatus::NotApplied,
                )),
            }
        } else {
            let owned = ctx.broker.list_processes();
            let count = owned.len();
            Ok(ToolOutcome::new(
                json!({"found": count > 0, "processes": owned}),
                format!("{count} owned process(es)"),
                EffectStatus::NotApplied,
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_cwd_dot_is_the_workspace_root_not_a_path() {
        let exec = Exec;
        assert!(exec.resource_paths(&json!({})).is_empty());
        assert!(exec.resource_paths(&json!({"cwd": "."})).is_empty());
        assert!(exec.resource_paths(&json!({"cwd": ""})).is_empty());
        assert_eq!(
            exec.resource_paths(&json!({"cwd": "sub/dir"})),
            vec!["sub/dir".to_string()]
        );
    }
}
