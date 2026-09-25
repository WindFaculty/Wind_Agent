//! Verification plans: what to check (criterion -> tool call mapping) and how
//! the tool result is evaluated. The runner owns persistence and execution.

use crate::domain::verification::{VerificationCriterion, VerificationRequest};
use serde_json::{json, Value};
use wind_tooling::domain::{ExecutionOutcome, ToolResult};

/// A criterion prepared for dispatch.
pub(crate) struct PreparedCheck {
    pub(crate) tool_name: &'static str,
    pub(crate) arguments: Value,
    pub(crate) expectation: Expectation,
}

/// How a tool result decides pass/fail for one criterion.
pub(crate) enum Expectation {
    ExitZero,
    FileExists,
    HashEquals(String),
    HashChanged(Option<String>),
}

/// Map a criterion to the synthetic tool call that produces its evidence.
pub(crate) fn prepare(criterion: &VerificationCriterion) -> Result<PreparedCheck, String> {
    let (tool_name, arguments, expectation) = match criterion.kind.as_str() {
        "command_exit_zero" => {
            let Some(executable) = criterion.params.get("executable").and_then(Value::as_str)
            else {
                return Err("command_exit_zero requires params.executable".to_string());
            };
            let mut arguments = json!({"executable": executable});
            if let Some(args) = criterion.params.get("args") {
                arguments["args"] = args.clone();
            }
            if let Some(cwd) = criterion.params.get("cwd") {
                arguments["cwd"] = cwd.clone();
            }
            if let Some(timeout) = criterion.params.get("timeout_ms") {
                arguments["timeout_ms"] = timeout.clone();
            }
            ("exec", arguments, Expectation::ExitZero)
        }
        "file_exists" => {
            let Some(path) = criterion.params.get("path").and_then(Value::as_str) else {
                return Err("file_exists requires params.path".to_string());
            };
            ("read_file", json!({"path": path}), Expectation::FileExists)
        }
        "file_hash_equals" => {
            let (Some(path), Some(expected)) = (
                criterion.params.get("path").and_then(Value::as_str),
                criterion.params.get("sha256").and_then(Value::as_str),
            ) else {
                return Err("file_hash_equals requires params.path and params.sha256".to_string());
            };
            (
                "read_file",
                json!({"path": path}),
                Expectation::HashEquals(expected.to_string()),
            )
        }
        "file_changed" => {
            let Some(path) = criterion.params.get("path").and_then(Value::as_str) else {
                return Err("file_changed requires params.path".to_string());
            };
            let baseline = criterion
                .params
                .get("baseline_sha256")
                .and_then(Value::as_str)
                .map(str::to_string);
            (
                "read_file",
                json!({"path": path}),
                Expectation::HashChanged(baseline),
            )
        }
        other => {
            return Err(format!("unknown criterion kind {other:?}"));
        }
    };
    Ok(PreparedCheck {
        tool_name,
        arguments,
        expectation,
    })
}

/// Evaluate a completed tool result against the criterion expectation.
pub(crate) fn evaluate(
    expectation: &Expectation,
    criterion: &VerificationCriterion,
    result: &ToolResult,
) -> (bool, String) {
    let data = result.output.data.clone().unwrap_or(Value::Null);
    match expectation {
        Expectation::ExitZero => {
            let exit = data.get("exit_code").and_then(Value::as_i64);
            let state = data.get("state").and_then(Value::as_str).unwrap_or("");
            let passed = exit == Some(0) && state == "EXITED";
            let command = command_display(criterion);
            let mut detail = if passed {
                format!("command {command} exited 0")
            } else if let Some(error) = &result.error {
                // P02: never hide the typed cause behind empty exit evidence.
                format!(
                    "command {command} did not execute: {}: {}",
                    error.code.as_str(),
                    error.message_safe
                )
            } else if exit.is_none() && state.is_empty() {
                format!(
                    "command {command} produced no exit evidence (execution outcome {:?}, effect {:?})",
                    result.execution_outcome, result.effect_status
                )
            } else {
                format!("command {command} exited {exit:?} state={state:?}")
            };
            if !passed {
                // The repair prompt must carry actionable evidence: the failing
                // command plus the relevant output.
                append_output(&mut detail, "stdout", &data, 4_000);
                append_output(&mut detail, "stderr", &data, 2_000);
            }
            (passed, detail)
        }
        Expectation::FileExists => (
            result.execution_outcome == ExecutionOutcome::Succeeded,
            format!("read outcome {:?}", result.execution_outcome),
        ),
        Expectation::HashEquals(expected) => {
            let actual = data
                .get("content_hash")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (
                actual == *expected,
                format!("expected {expected}, found {actual}"),
            )
        }
        Expectation::HashChanged(baseline) => {
            let actual = data
                .get("content_hash")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let changed = match baseline {
                Some(baseline) => !actual.is_empty() && &actual != baseline,
                None => !actual.is_empty(),
            };
            (changed, format!("baseline {baseline:?}, found {actual}"))
        }
    }
}

/// Convenience: build a verification plan for "fix the failing test" tasks.
pub fn command_plan(
    verification_id: impl Into<String>,
    session_id: wind_kernel::SessionId,
    turn_id: wind_kernel::TurnId,
    command: (&str, Vec<&str>),
) -> VerificationRequest {
    VerificationRequest {
        verification_id: verification_id.into(),
        session_id,
        turn_id,
        task_id: None,
        plan_version: 1,
        criteria: vec![VerificationCriterion {
            criterion_id: "required_command".to_string(),
            kind: "command_exit_zero".to_string(),
            required: true,
            params: json!({
                "executable": command.0,
                "args": command.1,
            }),
        }],
    }
}

/// Human-readable command for the repair prompt (executable + args).
fn command_display(criterion: &VerificationCriterion) -> String {
    let executable = criterion
        .params
        .get("executable")
        .and_then(Value::as_str)
        .unwrap_or("<missing executable>");
    let args = criterion
        .params
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(" ")
        })
        .unwrap_or_default();
    if args.is_empty() {
        executable.to_string()
    } else {
        format!("{executable} {args}")
    }
}

/// Append a bounded tail of a command output field. The tail is preferred
/// because failing assertions and summaries are usually emitted last; the
/// note says how much was cut so the model knows evidence is incomplete.
fn append_output(detail: &mut String, field: &str, data: &Value, limit: usize) {
    let Some(raw) = data.get(field).and_then(Value::as_str) else {
        return;
    };
    if raw.trim().is_empty() {
        return;
    }
    let tail: String = if raw.chars().count() > limit {
        let skip = raw.chars().count() - limit;
        raw.chars().skip(skip).collect()
    } else {
        raw.to_string()
    };
    detail.push('\n');
    detail.push_str(field);
    detail.push_str(" (tail");
    if tail.len() < raw.len() {
        detail.push_str(", truncated");
    }
    detail.push_str("):\n");
    detail.push_str(tail.trim_end());
}
