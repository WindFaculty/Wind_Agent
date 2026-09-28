//! P20.4 targeted verification tools: run the tests that the graph maps to the
//! changed code, and verify a diff end to end. Both build their commands from
//! fixed shapes; nothing here executes a model-supplied command line.

use crate::tools::concrete::object_schema;
use crate::tools::concrete::verify::{cargo_args, run_process, verification_definition};
use crate::tools::concrete::PATH_HINT;
use crate::tools::error::ToolError;
use crate::tools::paths::relativize;
use crate::tools::registry::{Tool, ToolOutcome, ToolRunContext};
use serde_json::{json, Value};
use wind_code_intelligence::NodeRef;
use wind_tooling::domain::{EffectStatus, ToolDefinition};
use wind_workspace::ResolvedWorkspaceContext;

// ---------------------------------------------------------------------------
// run_targeted_tests
// ---------------------------------------------------------------------------

pub struct RunTargetedTests;

impl Tool for RunTargetedTests {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            verification_definition(
                "run_targeted_tests",
                "Run the tests mapped to a file or filter: `cargo test [-p pkg] [filter]` \
                 for Rust, `python -m pytest path [-k filter]` for Python.",
                object_schema(
                    json!({
                        "package": {"type": "string"},
                        "test": {"type": "string"},
                        "path": {"type": "string", "description": PATH_HINT}
                    }),
                    &[],
                ),
                object_schema(
                    json!({
                        "ok": {"type": "boolean"},
                        "command": {"type": "string"},
                        "state": {"type": "string"},
                        "exit_code": {"type": "integer"},
                        "package": {"type": "string"},
                        "test_filter": {"type": "string"}
                    }),
                    &["ok", "command", "state"],
                ),
            )
        })
    }

    fn resource_paths(&self, arguments: &Value) -> Vec<String> {
        arguments
            .get("path")
            .and_then(Value::as_str)
            .map(str::to_string)
            .into_iter()
            .collect()
    }

    fn relativize_paths(&self, arguments: &mut Value, workspace: &ResolvedWorkspaceContext) {
        relativize(arguments, "path", workspace);
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let package = ctx
            .arguments()
            .get("package")
            .and_then(Value::as_str)
            .filter(|package| !package.trim().is_empty())
            .map(str::to_string);
        let test = ctx
            .arguments()
            .get("test")
            .and_then(Value::as_str)
            .filter(|test| !test.trim().is_empty())
            .map(str::to_string);
        let path = ctx
            .arguments()
            .get("path")
            .and_then(Value::as_str)
            .filter(|path| !path.trim().is_empty())
            .map(str::to_string);

        let python = path
            .as_deref()
            .is_some_and(|path| path.to_ascii_lowercase().ends_with(".py"));
        let (executable, args) = if python {
            let mut args = vec!["-m".to_string(), "pytest".to_string()];
            if let Some(path) = &path {
                args.push(path.clone());
            }
            if let Some(test) = &test {
                args.push("-k".to_string());
                args.push(test.clone());
            }
            ("python", args)
        } else {
            let mut cargo = vec!["test".to_string()];
            if let Some(package) = &package {
                cargo.push("-p".to_string());
                cargo.push(package.clone());
            }
            if let Some(test) = &test {
                cargo.push(test.clone());
            }
            ("cargo", cargo)
        };
        let command = command_display(executable, &args);
        let run = run_process(ctx, executable, &args, 600_000)?;
        let mut output = run.json(&command);
        output["package"] = json!(package);
        output["test_filter"] = json!(test);
        output["path"] = json!(path);
        let ok = output["ok"].as_bool().unwrap_or(false);
        Ok(ToolOutcome::new(
            output,
            format!(
                "run_targeted_tests {command} -> {}",
                if ok { "pass" } else { "fail" }
            ),
            run.effect(),
        )
        .with_evidence(
            "verification_command",
            json!({"tool": "run_targeted_tests", "command": command, "exit_code": run.output.exit_code}),
        ))
    }
}

// ---------------------------------------------------------------------------
// verify_diff
// ---------------------------------------------------------------------------

pub struct VerifyDiff;

impl Tool for VerifyDiff {
    fn definition(&self) -> &ToolDefinition {
        static DEFINITION: std::sync::OnceLock<ToolDefinition> = std::sync::OnceLock::new();
        DEFINITION.get_or_init(|| {
            verification_definition(
                "verify_diff",
                "Verify the working tree diff: collect changed files, run the language \
                 checker for each group, and suggest the graph-mapped tests.",
                object_schema(json!({}), &[]),
                object_schema(
                    json!({
                        "ok": {"type": "boolean"},
                        "changed_files": {"type": "array"},
                        "checks": {"type": "array"},
                        "suggested_tests": {"type": "array"}
                    }),
                    &["ok", "changed_files", "checks", "suggested_tests"],
                ),
            )
        })
    }

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError> {
        let git = run_process(
            ctx,
            "git",
            &["status".to_string(), "--porcelain".to_string()],
            60_000,
        )?;
        if git.output.exit_code != Some(0) {
            let mut output = git.json("git status --porcelain");
            output["changed_files"] = json!([]);
            output["checks"] = json!([]);
            output["suggested_tests"] = json!([]);
            return Ok(ToolOutcome::new(
                output,
                "verify_diff: git status failed".to_string(),
                git.effect(),
            ));
        }
        let changed = parse_porcelain(&git.stdout);
        let rust: Vec<String> = changed
            .iter()
            .filter(|path| path.to_ascii_lowercase().ends_with(".rs"))
            .cloned()
            .collect();
        let python: Vec<String> = changed
            .iter()
            .filter(|path| path.to_ascii_lowercase().ends_with(".py"))
            .cloned()
            .collect();

        let mut checks: Vec<Value> = Vec::new();
        if !rust.is_empty() || python.is_empty() {
            let args = cargo_args(&["check"], None);
            let command = command_display("cargo", &args);
            let run = run_process(ctx, "cargo", &args, 600_000)?;
            checks.push(run.json(&command));
        }
        if !python.is_empty() {
            let mut args = vec!["-m".to_string(), "py_compile".to_string()];
            args.extend(python.iter().cloned());
            let command = command_display("python", &args);
            let run = run_process(ctx, "python", &args, 300_000)?;
            checks.push(run.json(&command));
        }
        let ok = checks
            .iter()
            .all(|check| check["ok"].as_bool().unwrap_or(false));
        let suggested = suggested_tests(ctx, &rust, &python);
        Ok(ToolOutcome::new(
            json!({
                "ok": ok,
                "changed_files": changed,
                "checks": checks,
                "suggested_tests": suggested,
            }),
            format!(
                "verify_diff: {} changed file(s), {} check(s) -> {}",
                changed.len(),
                checks.len(),
                if ok { "pass" } else { "fail" }
            ),
            EffectStatus::Unknown,
        )
        .with_evidence(
            "verification_command",
            json!({"tool": "verify_diff", "ok": ok}),
        ))
    }
}

/// Files reported by `git status --porcelain`, rename-aware.
fn parse_porcelain(stdout: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in stdout.lines() {
        if line.len() < 4 {
            continue;
        }
        let mut path = line[3..].trim().to_string();
        if let Some((_, renamed)) = path.rsplit_once(" -> ") {
            path = renamed.to_string();
        }
        if !path.is_empty() {
            paths.push(path);
        }
    }
    paths
}

/// Graph-mapped tests for the changed files: symbols in the file, then the
/// tests the resolver marked `tested_by` them.
fn suggested_tests(ctx: &ToolRunContext<'_>, rust: &[String], python: &[String]) -> Value {
    let Ok(index) = ctx.intelligence_index() else {
        return json!([]);
    };
    let mut tests = Vec::new();
    for path in rust.iter().chain(python.iter()) {
        for symbol in index.snapshot().symbols_in_file(path) {
            let node = NodeRef::symbol(symbol.symbol_id.clone());
            for test in index.tests_for(&node) {
                let value = json!({
                    "path": test.path,
                    "qualified_name": test.qualified_name,
                    "changed": path,
                });
                if !tests.contains(&value) {
                    tests.push(value);
                }
            }
        }
    }
    tests.sort_by_key(|value| value["path"].as_str().unwrap_or("").to_string());
    json!(tests)
}

fn command_display(executable: &str, args: &[String]) -> String {
    std::iter::once(executable)
        .chain(args.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn porcelain_lines_parse_renames_and_untracked_files() {
        let stdout = " M src/lib.rs\n?? src/new.py\nR  src/a.rs -> src/b.rs\n";
        assert_eq!(
            parse_porcelain(stdout),
            vec!["src/lib.rs", "src/new.py", "src/b.rs"]
        );
    }
}
