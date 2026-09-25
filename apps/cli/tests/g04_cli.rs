//! G04 CLI acceptance: `wind tools`, `wind task` (coding loop with and
//! without deterministic verification), `wind approvals`, `wind approve` and
//! the recovery presentation in `wind session show`.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use wind_runtime::{CommandKind, LoggingMode, RuntimeOptions, SessionId, WindRuntime};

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
    Command::new(wind())
        .args(args)
        .current_dir(cwd)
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

fn seed_session(workspace: &Path) -> SessionId {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.env = Some(BTreeMap::new());
    let runtime = WindRuntime::open(options).expect("runtime opens");
    let resolved = runtime.sessions.ensure_workspace(workspace).unwrap();
    let payload = serde_json::Map::from_iter([
        (
            "workspace_id".to_string(),
            serde_json::json!(resolved.workspace_id.as_str()),
        ),
        ("mode".to_string(), serde_json::json!("new")),
    ]);
    let envelope = runtime
        .build_command(CommandKind::SessionCreate, payload, None)
        .unwrap();
    let receipt = runtime.execute(&envelope).unwrap();
    let session = SessionId::new(
        receipt.result.as_ref().unwrap()["session_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    let payload = serde_json::Map::from_iter([(
        "session_id".to_string(),
        serde_json::json!(session.as_str()),
    )]);
    let envelope = runtime
        .build_command(CommandKind::SessionStart, payload, None)
        .unwrap();
    runtime.execute(&envelope).unwrap();
    runtime.shutdown().unwrap();
    session
}

#[test]
fn g04_tools_lists_the_coding_toolset() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "text-basic");
    write_policy(dir.path(), "ALLOW");
    let output = run(&["tools", "--json"], dir.path());
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    for tool in [
        "read_file",
        "read_files",
        "search_files",
        "write_file",
        "edit_file",
        "apply_patch",
        "preview_patch",
        "exec",
        "repository_tree",
        "grep_text",
        "find_symbol",
        "read_symbol",
        "find_definition",
        "find_references",
        "callers",
        "callees",
        "dependency_path",
        "find_tests",
        "diagnostics",
        "format_changed",
        "compile_target",
        "run_targeted_tests",
        "lint_changed",
        "verify_diff",
    ] {
        assert!(text.contains(tool), "missing tool {tool} in {text}");
    }
}

#[test]
fn g04_task_with_verification_completes_and_reports_evidence() {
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
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(
        text.contains("Verification") || text.contains("COMPLETED"),
        "verification must be presented: {text}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("bug.txt")).unwrap(),
        "fixed\n"
    );
}

#[test]
fn g04_task_without_verification_fails_after_mutation() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "g04-no-verify");
    write_policy(dir.path(), "ALLOW");
    write_fixture(dir.path());
    let output = run(&["task", "Create a file"], dir.path());
    assert!(
        !output.status.success(),
        "an effectful task without verification must not succeed"
    );
    assert!(
        stderr(&output).contains("verification"),
        "stderr: {}",
        stderr(&output)
    );
    assert!(dir.path().join("created.txt").exists());
}

#[test]
fn g04_approval_denial_is_durable_and_visible() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "g04-approval-write");
    write_policy(dir.path(), "ASK");
    write_fixture(dir.path());
    let session = seed_session(dir.path());

    let output = run(
        &[
            "task",
            "Write a file",
            "--session",
            session.as_str(),
            "--verify",
            "cmd /C exit 0",
        ],
        dir.path(),
    );
    assert!(
        !output.status.success(),
        "approval pending is not success; stderr: {}",
        stderr(&output)
    );
    assert!(
        stdout(&output).contains("Approval required")
            || stderr(&output).contains("Approval required"),
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert!(!dir.path().join("approved.txt").exists());

    // The pending approval is listed and can be denied.
    let listed = run(&["approvals", "--json"], dir.path());
    assert!(listed.status.success());
    let approvals: serde_json::Value = serde_json::from_str(&stdout(&listed)).unwrap();
    let approval_id = approvals[0]["approval_id"].as_str().unwrap().to_string();
    let denied = run(&["approve", &approval_id, "--deny"], dir.path());
    assert!(denied.status.success(), "stderr: {}", stderr(&denied));

    // Recovery presentation: the denial is durable and the operation is denied.
    let shown = run(&["session", "show", session.as_str(), "--json"], dir.path());
    assert!(shown.status.success(), "stderr: {}", stderr(&shown));
    let view: serde_json::Value = serde_json::from_str(&stdout(&shown)).unwrap();
    let ledger = &view["tool_ledger"];
    assert!(
        ledger["denied_operations"].as_u64().unwrap_or(0) >= 1,
        "ledger: {ledger}"
    );
    assert_eq!(ledger["pending_approvals"].as_u64().unwrap_or(1), 0);
    assert_eq!(ledger["unknown_operations"].as_u64().unwrap_or(1), 0);
    assert!(!dir.path().join("approved.txt").exists());
}
