//! P27 — coding task UX and interactive approval (`wind_agent_v4.md`, PHASE 7
//! and PHASE 8).
//!
//! Spawns the real `wind` binary against a scripted provider workspace:
//! human-mode rendering is reduced to clean step categories, machine mode stays
//! strictly JSON, and a non-interactive ASK policy never blocks on stdin.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn wind() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind"))
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn run(args: &[&str], cwd: &Path) -> Output {
    // `Stdio::null` guarantees a non-TTY stdin, exactly like a CI runner.
    Command::new(wind())
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .output()
        .expect("wind binary runs")
}

fn write_provider_config(workspace: &Path, scenario: &str) {
    std::fs::create_dir_all(workspace.join("config")).unwrap();
    std::fs::write(
        workspace.join("config/providers.toml"),
        format!(
            r#"
config_version = 1

[gateway]
max_concurrent_requests = 2
max_request_duration_ms = 30000
max_input_tokens = 100000
max_output_tokens = 16384
retry_max_attempts = 1
fallback_enabled = false
buffer_events = 16

[agent]
model = "scripted/main"
reserved_output_tokens = 256
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "scripted-main"
provider = "scripted"
protocol = "scripted"
model = "scripted/main"
scenario = "{scenario}"
"#
        ),
    )
    .unwrap();
}

fn write_policy(workspace: &Path, mutation: &str) {
    std::fs::write(
        workspace.join("config/policy.toml"),
        format!(
            r#"
version = 1
default_read_only = "ALLOW"
default_mutation = "{mutation}"
default_external = "DENY"
hard_deny_outside_workspace = true
hard_deny_sandbox_unavailable = true
"#
        ),
    )
    .unwrap();
}

fn write_fixture(workspace: &Path) {
    std::fs::write(workspace.join("bug.txt"), "broken\n").unwrap();
    std::fs::write(
        workspace.join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();
}

/// PHASE 8: no TTY means an ASK operation must report and exit, never hang.
#[test]
fn p27_non_interactive_approval_exits_without_hanging() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "g04-approval-write");
    write_policy(dir.path(), "ASK");
    let output = run(
        &["task", "Write a file", "--verify", "cmd /C exit 0"],
        dir.path(),
    );
    assert_eq!(
        output.status.code(),
        Some(11),
        "ASK without a TTY must exit APPROVAL_PENDING; stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        combined.contains("Approval required"),
        "must report the pending approval: {combined}"
    );
    // The gated mutation must not have run.
    assert!(!dir.path().join("approved.txt").exists());
}

/// PHASE 7: human mode collapses events into clean step categories.
#[test]
fn p27_human_mode_renders_clean_steps() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "g04-fix-bug");
    write_policy(dir.path(), "ALLOW");
    write_fixture(dir.path());
    let output = run(
        &[
            "task",
            "Fix the failing check",
            "--verify",
            "findstr /C:fixed bug.txt",
        ],
        dir.path(),
    );
    assert!(
        output.status.success(),
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    for indicator in [
        "● Inspecting workspace",
        "● Editing",
        "● Verifying",
        "PASS",
        "✓ Completed",
    ] {
        assert!(
            text.contains(indicator),
            "human output missing {indicator:?}:\n{text}"
        );
    }
    // No raw event blobs leak into the human experience.
    assert!(
        !text.contains("[tool-call]"),
        "raw tool-call blobs must not be rendered:\n{text}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
}

/// PHASE 7/8: machine mode stays strictly JSON — no human indicators, exactly
/// one parseable document.
#[test]
fn p27_json_mode_is_clean_and_parseable() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "g04-fix-bug");
    write_policy(dir.path(), "ALLOW");
    write_fixture(dir.path());
    let output = run(
        &[
            "--json",
            "task",
            "Fix the failing check",
            "--verify",
            "findstr /C:fixed bug.txt",
        ],
        dir.path(),
    );
    assert!(
        output.status.success(),
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    for indicator in ["●", "✓"] {
        assert!(
            !text.contains(indicator),
            "--json must not emit human text {indicator:?}:\n{text}"
        );
    }
    let value: serde_json::Value =
        serde_json::from_str(&text).expect("--json task output must parse as one document");
    assert!(
        value["tool_calls"].as_u64().unwrap_or(0) >= 2,
        "value: {value}"
    );
    assert!(
        value["outcome"]["Completed"].is_object(),
        "outcome must be Completed: {value}"
    );
}

/// PHASE 8: an ASK gate in machine mode is still a single parseable document
/// carrying the approval identifiers.
#[test]
fn p27_json_mode_waiting_approval_is_parseable() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "g04-approval-write");
    write_policy(dir.path(), "ASK");
    let output = run(
        &[
            "--json",
            "task",
            "Write a file",
            "--verify",
            "cmd /C exit 0",
        ],
        dir.path(),
    );
    assert_eq!(
        output.status.code(),
        Some(11),
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    let text = stdout(&output);
    assert!(
        !text.contains('●') && !text.contains('✓'),
        "--json must not emit human indicators:\n{text}"
    );
    let value: serde_json::Value =
        serde_json::from_str(&text).expect("waiting-approval output must be one JSON document");
    assert_eq!(value["status"], "WAITING_APPROVAL");
    assert!(value["approval_id"].as_str().is_some());
    assert!(value["operation_id"].as_str().is_some());
}
