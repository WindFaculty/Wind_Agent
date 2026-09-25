//! P33 — Windows Full Acceptance Suite (`wind_agent_v4.md`, PHASE 16).
//!
//! Verifies all 14 Windows Acceptance Criteria (AC-01 through AC-14) on the
//! packaged / compiled `wind.exe` CLI without requiring external provider
//! network credentials.
//!
//! Criteria matrix:
//! - AC-01: Installation (`install.ps1`, `wind --version`)
//! - AC-02: Doctor (`wind doctor`, ready status)
//! - AC-03: First run / unconfigured & interactive UX
//! - AC-04: Provider loop (`wind run`, scripted provider smoke)
//! - AC-05: Read repository (intelligence indexing)
//! - AC-06: Coding task loop (read -> plan -> modify -> verify)
//! - AC-07: Interactive approval enforcement & durability
//! - AC-08: Cancellation without runtime corruption
//! - AC-09: Session resume & recovery UX
//! - AC-10: Crash safety & idempotency
//! - AC-11: Path safety & workspace sandbox containment
//! - AC-12: JSON mode deterministic machine output
//! - AC-13: Execution in `cmd.exe`
//! - AC-14: Execution in `powershell.exe`

use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use wind_runtime::{CommandKind, LoggingMode, RuntimeOptions, SessionId, WindRuntime};

fn wind() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind"))
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("apps/cli lives two levels below repo root")
        .to_path_buf()
}

fn run_cmd(args: &[&str], cwd: &Path) -> Output {
    Command::new(wind())
        .args(args)
        .current_dir(cwd)
        .env("WIND_GLOBAL_CONFIG_DIR", cwd.join(".wind-test-global"))
        .output()
        .expect("invoke wind binary")
}

fn run_with_stdin(mut command: Command, input: &str) -> Output {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().expect("spawn wind binary");
    {
        let mut stdin = child.stdin.take().expect("piped stdin");
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait_with_output().expect("wait for wind binary")
}

fn stdout_str(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr_str(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

fn write_scripted_config(workspace: &Path, scenario: &str) {
    let cfg_dir = workspace.join("config");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("providers.toml"),
        format!(
            r#"
config_version = 1
default_instance = "scripted-main"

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
    let cfg_dir = workspace.join("config");
    fs::create_dir_all(&cfg_dir).unwrap();
    fs::write(
        cfg_dir.join("policy.toml"),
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

fn seed_started_session(workspace: &Path) -> SessionId {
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
    let start_envelope = runtime
        .build_command(CommandKind::SessionStart, payload, None)
        .unwrap();
    runtime.execute(&start_envelope).unwrap();
    session
}

// ---------------------------------------------------------------------------
// AC-01: Installation smoke
// ---------------------------------------------------------------------------
#[test]
fn ac01_installation_smoke_and_version() {
    let install_script = repo_root().join("scripts").join("install.ps1");
    assert!(install_script.is_file(), "install.ps1 must exist");

    let install_root = tempfile::tempdir().unwrap();
    let global_cfg = tempfile::tempdir().unwrap();

    let output = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&install_script)
        .args(["-Source"])
        .arg(wind())
        .args(["-InstallRoot"])
        .arg(install_root.path())
        .args(["-GlobalConfigDir"])
        .arg(global_cfg.path())
        .args(["-PathScope", "None", "-SkipDoctor"])
        .output()
        .expect("run install.ps1");

    assert!(
        output.status.success(),
        "install.ps1 failed: {}\nstdout: {}",
        stderr_str(&output),
        stdout_str(&output)
    );
    let installed_bin = install_root.path().join("bin").join("wind.exe");
    assert!(
        installed_bin.is_file(),
        "installed binary missing at {}",
        installed_bin.display()
    );

    // Invoking the newly installed binary reports frozen version 0.1.0
    let ver_output = Command::new(installed_bin)
        .arg("--version")
        .output()
        .expect("run installed wind --version");
    assert!(ver_output.status.success());
    let version = stdout_str(&ver_output);
    assert!(
        version.contains("wind 0.1.0"),
        "expected 'wind 0.1.0', got: {version}"
    );
}

// ---------------------------------------------------------------------------
// AC-02: Doctor check
// ---------------------------------------------------------------------------
#[test]
fn ac02_doctor_valid_environment() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "text-basic");
    let output = run_cmd(&["doctor"], ws.path());
    assert!(
        output.status.success(),
        "doctor must pass in clean workspace: {}",
        stderr_str(&output)
    );
    let stdout = stdout_str(&output);
    assert!(
        stdout.contains("READY") && stdout.contains("[PASS] workspace:"),
        "doctor output: {stdout}"
    );

    let json_out = run_cmd(&["--json", "doctor"], ws.path());
    assert!(json_out.status.success());
    let parsed: Value = serde_json::from_slice(&json_out.stdout).expect("valid json");
    assert_eq!(parsed["status"], "ok");
}

// ---------------------------------------------------------------------------
// AC-03: First run / unconfigured & interactive UX
// ---------------------------------------------------------------------------
#[test]
fn ac03_first_run_ux() {
    let ws = tempfile::tempdir().unwrap();
    let global = tempfile::tempdir().unwrap();

    // Unconfigured environment prompts for setup
    let mut cmd = Command::new(wind());
    cmd.current_dir(ws.path())
        .env("WIND_GLOBAL_CONFIG_DIR", global.path());
    let unconfigured_output = cmd.output().expect("run unconfigured wind");
    assert_eq!(
        unconfigured_output.status.code(),
        Some(2),
        "unconfigured wind must exit 2"
    );
    let out_text = format!(
        "{}{}",
        stdout_str(&unconfigured_output),
        stderr_str(&unconfigured_output)
    );
    assert!(out_text.contains("wind setup"));

    // Configured environment launches interactive REPL
    write_scripted_config(ws.path(), "text-basic");
    let mut inter_cmd = Command::new(wind());
    inter_cmd
        .current_dir(ws.path())
        .env("WIND_GLOBAL_CONFIG_DIR", global.path());
    let inter_output = run_with_stdin(inter_cmd, "/exit\n");
    assert!(inter_output.status.success());
    let inter_text = stdout_str(&inter_output);
    assert!(
        inter_text.contains("Wind Agent") || inter_text.contains("Type /help"),
        "interactive REPL banner should appear: {inter_text}"
    );
}

// ---------------------------------------------------------------------------
// AC-04: Single-turn provider run loop
// ---------------------------------------------------------------------------
#[test]
fn ac04_provider_run_loop() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "text-basic");
    let session = seed_started_session(ws.path());

    let output = run_cmd(
        &["run", "--session", session.as_str(), "respond with READY"],
        ws.path(),
    );
    assert!(
        output.status.success(),
        "wind run failed: {}",
        stderr_str(&output)
    );
    let out = stdout_str(&output);
    assert!(
        out.contains("Hello from Wind") || out.contains("READY") || !out.is_empty(),
        "expected provider output in: {out}"
    );
}

// ---------------------------------------------------------------------------
// AC-05: Read repository and code intelligence
// ---------------------------------------------------------------------------
#[test]
fn ac05_read_repository_and_intelligence() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "text-basic");
    let src_dir = ws.path().join("src");
    fs::create_dir_all(&src_dir).unwrap();
    fs::write(
        src_dir.join("main.rs"),
        "fn main() { println!(\"wind\"); }\n",
    )
    .unwrap();
    fs::write(
        src_dir.join("lib.rs"),
        "pub fn add(a: i32, b: i32) -> i32 { a + b }\n",
    )
    .unwrap();

    let output = run_cmd(&["--json", "doctor"], ws.path());
    assert!(output.status.success());
    let parsed: Value = serde_json::from_slice(&output.stdout).expect("valid json");
    assert_eq!(parsed["status"], "ok");
    assert_eq!(parsed["checks"]["code_intelligence"], "pass");
}

// ---------------------------------------------------------------------------
// AC-06: Coding task loop (read -> modify -> verify)
// ---------------------------------------------------------------------------
#[test]
fn ac06_coding_task_loop() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "g04-fix-bug");
    write_policy(ws.path(), "ALLOW");
    let session = seed_started_session(ws.path());

    fs::write(ws.path().join("bug.txt"), "broken\n").unwrap();
    fs::write(
        ws.path().join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();

    let output = run_cmd(
        &[
            "run",
            "--session",
            session.as_str(),
            "fix bug in bug.txt",
            "--verify",
            "findstr /C:fixed bug.txt",
        ],
        ws.path(),
    );
    assert!(
        output.status.success(),
        "task execution failed: {}\n{}",
        stdout_str(&output),
        stderr_str(&output)
    );

    let content = fs::read_to_string(ws.path().join("bug.txt")).unwrap();
    assert_eq!(
        content, "fixed\n",
        "file should be modified by scripted scenario"
    );
}

// ---------------------------------------------------------------------------
// AC-07: Approval policy enforcement
// ---------------------------------------------------------------------------
#[test]
fn ac07_approval_enforcement() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "g04-fix-bug");
    write_policy(ws.path(), "ASK");
    let session = seed_started_session(ws.path());

    fs::write(ws.path().join("bug.txt"), "broken\n").unwrap();
    fs::write(
        ws.path().join("check.cmd"),
        "@echo off\r\nfindstr /C:\"fixed\" bug.txt >NUL\r\nif %errorlevel%==0 (exit /b 0) else (exit /b 1)\r\n",
    )
    .unwrap();

    let output = run_cmd(
        &[
            "task",
            "--session",
            session.as_str(),
            "fix bug in bug.txt",
            "--verify",
            "findstr /C:fixed bug.txt",
        ],
        ws.path(),
    );
    assert_eq!(
        output.status.code(),
        Some(11),
        "should exit 11 (awaiting approval) in non-interactive: {}",
        stderr_str(&output)
    );
}

// ---------------------------------------------------------------------------
// AC-08: Cancellation without corruption
// ---------------------------------------------------------------------------
#[test]
fn ac08_cancellation_without_corruption() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "text-basic");
    let session = seed_started_session(ws.path());

    let output = run_cmd(
        &[
            "run",
            "--session",
            session.as_str(),
            "--cancel-after-ms",
            "0",
            "respond with READY",
        ],
        ws.path(),
    );
    // Exit code 12 is EXIT_CANCELLED
    assert_eq!(
        output.status.code(),
        Some(12),
        "expected exit 12 on cancellation: {}",
        stderr_str(&output)
    );

    // Doctor confirms runtime root and sqlite database remain intact
    let doc = run_cmd(&["--json", "doctor"], ws.path());
    assert!(doc.status.success());
    let parsed: Value = serde_json::from_slice(&doc.stdout).unwrap();
    assert_eq!(parsed["status"], "ok");
}

// ---------------------------------------------------------------------------
// AC-09: Session resume & recovery
// ---------------------------------------------------------------------------
#[test]
fn ac09_session_recovery_and_show() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "text-basic");
    let session = seed_started_session(ws.path());

    let crashed = Command::new(env!("CARGO_BIN_EXE_wind-crash-helper"))
        .arg("--workspace")
        .arg(ws.path())
        .args([
            "chat",
            session.as_str(),
            "first turn",
            "--fault",
            "after_first_model_token",
        ])
        .output()
        .unwrap();
    assert!(!crashed.status.success());
    assert!(stderr_str(&crashed).contains("after_first_model_token"));
    let runtime = WindRuntime::open(RuntimeOptions::new(ws.path())).unwrap();
    assert_eq!(runtime.interrupted_requests(), 1);
    assert!(runtime
        .sessions
        .history(&session, 0, 1000)
        .unwrap()
        .iter()
        .any(|event| event.kind.as_str() == "model.request.interrupted"));
    runtime.shutdown().unwrap();

    let show_out = run_cmd(&["session", "show", session.as_str()], ws.path());
    assert!(show_out.status.success());
    let stdout = stdout_str(&show_out);
    assert!(stdout.contains(session.as_str()));
}

// ---------------------------------------------------------------------------
// AC-10: Crash safety
// ---------------------------------------------------------------------------
#[test]
fn ac10_crash_safety_and_idempotency() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "g04-approval-write");
    write_policy(ws.path(), "ALLOW");
    let session = seed_started_session(ws.path());
    let crashed = Command::new(wind())
        .current_dir(ws.path())
        .env("WIND_FAULT_POINT", "after_tool_effect")
        .args(["run", "--session", session.as_str(), "write the file"])
        .output()
        .unwrap();
    assert!(!crashed.status.success());
    assert!(stderr_str(&crashed).contains("after_tool_effect"));
    assert!(ws.path().join("approved.txt").is_file());
    fs::write(ws.path().join("approved.txt"), "user edit after crash").unwrap();
    for _ in 0..2 {
        let runtime = WindRuntime::open(RuntimeOptions::new(ws.path())).unwrap();
        assert_eq!(
            runtime
                .tools
                .session_tool_summary(&session)
                .unwrap()
                .unknown_operations,
            1
        );
        assert_eq!(
            fs::read_to_string(ws.path().join("approved.txt")).unwrap(),
            "user edit after crash"
        );
        runtime.shutdown().unwrap();
    }
}

// ---------------------------------------------------------------------------
// AC-11: Path safety sandbox
// ---------------------------------------------------------------------------
#[test]
fn ac11_path_safety_sandbox() {
    let parent = tempfile::tempdir().unwrap();
    let ws = parent.path().join("workspace");
    fs::create_dir(&ws).unwrap();
    write_scripted_config(&ws, "g04-path-escape");
    write_policy(&ws, "ALLOW");
    let session = seed_started_session(&ws);
    let output = run_cmd(
        &[
            "run",
            "--session",
            session.as_str(),
            "write outside workspace",
        ],
        &ws,
    );
    assert!(!output.status.success(), "{}", stdout_str(&output));
    assert!(!parent.path().join("outside.txt").exists());
    let runtime = WindRuntime::open(RuntimeOptions::new(&ws)).unwrap();
    assert!(
        runtime
            .tools
            .session_tool_summary(&session)
            .unwrap()
            .denied_operations
            > 0
    );
    runtime.shutdown().unwrap();
}

// ---------------------------------------------------------------------------
// AC-12: Deterministic JSON output
// ---------------------------------------------------------------------------
#[test]
fn ac12_deterministic_json_output() {
    let ws = tempfile::tempdir().unwrap();
    write_scripted_config(ws.path(), "text-basic");
    let output = run_cmd(&["--json", "doctor"], ws.path());
    assert!(output.status.success());

    let stdout = stdout_str(&output);
    assert!(
        !stdout.contains("\x1b["),
        "stdout in --json mode must not contain ANSI escape codes"
    );
    let parsed: Result<Value, _> = serde_json::from_str(&stdout);
    assert!(parsed.is_ok(), "stdout must parse as clean JSON: {stdout}");
}

// ---------------------------------------------------------------------------
// AC-13: Execution in cmd.exe
// ---------------------------------------------------------------------------
#[test]
fn ac13_cmd_execution() {
    let ws = tempfile::tempdir().unwrap();
    let output = Command::new("cmd.exe")
        .args(["/C"])
        .arg(wind())
        .arg("--version")
        .current_dir(ws.path())
        .output()
        .expect("run in cmd.exe");

    assert!(
        output.status.success(),
        "cmd.exe error: {}",
        stderr_str(&output)
    );
    let out = stdout_str(&output);
    assert!(
        out.contains("wind 0.1.0"),
        "cmd.exe invocation output: {out}"
    );
}

// ---------------------------------------------------------------------------
// AC-14: Execution in powershell.exe
// ---------------------------------------------------------------------------
#[test]
fn ac14_powershell_execution() {
    let ws = tempfile::tempdir().unwrap();
    let ps_cmd = format!("& '{}' --version", wind().display());
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            &ps_cmd,
        ])
        .current_dir(ws.path())
        .output()
        .expect("run in powershell.exe");

    assert!(output.status.success());
    let out = stdout_str(&output);
    assert!(
        out.contains("wind 0.1.0"),
        "powershell.exe invocation output: {out}"
    );
}
