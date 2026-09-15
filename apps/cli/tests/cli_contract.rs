//! CLI contract tests (CLI-001..006, CONTRACT-004). These spawn the real
//! `wind` binary against temp workspaces; no credentials are required.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;
mod support;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn wind() -> Command {
    Command::new(env!("CARGO_BIN_EXE_wind"))
}

fn run(command: &mut Command) -> Output {
    command.output().expect("run wind binary")
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).to_string()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).to_string()
}

const VALID_CONFIG: &str = r#"
config_version = 1

[runtime]
runtime_root = ".wind"
shutdown_deadline_ms = 5000

[queue]
writer_queue_size = 1024
enqueue_timeout_ms = 250
"#;

fn workspace_with(config: &str) -> TempDir {
    let ws = tempfile::tempdir().unwrap();
    fs::create_dir_all(ws.path().join("config")).unwrap();
    fs::write(ws.path().join("config/wind.toml"), config).unwrap();
    support::configured_workspace(ws.path());
    ws
}

#[test]
fn cli_001_version_exits_zero() {
    let output = run(wind().arg("--version"));
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("wind"), "version output: {text}");
    assert!(text.contains("protocol 1"), "version output: {text}");
    assert!(text.contains("schema 1"), "version output: {text}");
}

#[test]
fn cli_002_doctor_valid_environment_exits_zero() {
    let ws = workspace_with(VALID_CONFIG);
    let output = run(wind().args(["--workspace", ws.path().to_str().unwrap(), "doctor"]));
    assert!(
        output.status.success(),
        "stdout: {} stderr: {}",
        stdout(&output),
        stderr(&output)
    );
    assert!(stdout(&output).contains("config"));
}

#[test]
fn cli_003_doctor_invalid_config_reports_field() {
    let ws = workspace_with("[queue]\nwriter_queue_size = 0\n");
    let output = run(wind().args(["--workspace", ws.path().to_str().unwrap(), "doctor"]));
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        combined.contains("queue.writer_queue_size"),
        "doctor must show the failing field: {combined}"
    );
}

#[test]
fn cli_004_read_only_runtime_root_reports_clearly() {
    let ws = workspace_with(VALID_CONFIG);
    fs::write(ws.path().join(".wind"), b"occupied").unwrap();
    let output = run(wind().args(["--workspace", ws.path().to_str().unwrap(), "doctor"]));
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        combined.contains("not a directory"),
        "doctor must explain runtime root failure: {combined}"
    );
}

#[test]
fn cli_005_doctor_json_is_parseable() {
    let ws = workspace_with(VALID_CONFIG);
    let output = run(wind().args([
        "--json",
        "--workspace",
        ws.path().to_str().unwrap(),
        "doctor",
    ]));
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("doctor JSON");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["checks"]["config"], "pass");
    assert!(value["checks"]["runtime_root"].as_str().is_some());
}

#[test]
fn cli_006_doctor_never_prints_secrets() {
    let secret = "sk-test-secret-value";
    let ws = workspace_with(&format!("api_key = \"{secret}\"\n"));
    let output = run(wind().args(["--workspace", ws.path().to_str().unwrap(), "doctor"]));
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        !combined.contains(secret),
        "doctor leaked a secret: {combined}"
    );
    assert!(
        combined.to_lowercase().contains("sensitive") || combined.to_lowercase().contains("secret"),
        "doctor must explain the secret rejection: {combined}"
    );
}

#[test]
fn cli_config_check_valid_and_invalid_file() {
    let ws = workspace_with(VALID_CONFIG);
    let output = run(wind().args([
        "config",
        "check",
        "--workspace",
        ws.path().to_str().unwrap(),
    ]));
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    let bad = ws.path().join("bad-wind.toml");
    fs::write(&bad, "[runtime]\nshutdown_deadline_ms = 0\n").unwrap();
    let output = run(wind().args(["config", "check", "--file", bad.to_str().unwrap()]));
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("shutdown_deadline_ms"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn cli_config_show_effective_is_redacted_json() {
    let ws = workspace_with(VALID_CONFIG);
    let output = run(wind().args([
        "--json",
        "config",
        "show",
        "--effective",
        "--workspace",
        ws.path().to_str().unwrap(),
    ]));
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(value["config_version"], 1);
    assert!(value["runtime"]["runtime_root"].as_str().is_some());
    assert!(value["loaded_files"].as_array().is_some());
}

#[test]
fn cli_schema_check_detects_drift_and_generate_is_reproducible() {
    let generated_dir = tempfile::tempdir().unwrap();
    let output = run(wind().args([
        "schema",
        "generate",
        "--out",
        generated_dir.path().to_str().unwrap(),
    ]));
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    let output = run(wind().args([
        "schema",
        "check",
        "--dir",
        generated_dir.path().to_str().unwrap(),
    ]));
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    // Force drift.
    let target = generated_dir.path().join("event-envelope.schema.json");
    let mut content = fs::read_to_string(&target).unwrap();
    content.push('\n');
    fs::write(&target, content).unwrap();
    let output = run(wind().args([
        "schema",
        "check",
        "--dir",
        generated_dir.path().to_str().unwrap(),
    ]));
    assert_eq!(output.status.code(), Some(2));
    assert!(
        stderr(&output).contains("drift"),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn cli_deps_check_fixtures() {
    let architecture = repo_root().join("tests").join("architecture");
    let valid = architecture.join("metadata.valid.json");
    let violation = architecture.join("metadata.violation.json");

    let output = run(wind().args(["deps", "check", "--metadata", valid.to_str().unwrap()]));
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    let output = run(wind().args(["deps", "check", "--metadata", violation.to_str().unwrap()]));
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("wind-kernel -> rusqlite"), "{combined}");
    assert!(combined.contains("wind-cli -> wind-adapters"), "{combined}");
}

#[test]
fn cli_unknown_command_fails_with_clap_error() {
    let output = run(wind().arg("teleport"));
    assert_ne!(output.status.code(), Some(0));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(
        combined.contains("unrecognized subcommand") || combined.contains("teleport"),
        "{combined}"
    );
}

#[test]
fn workspace_path_helper_roundtrip() {
    // Guards the repo_root helper used by other tests.
    assert!(repo_root().join("Cargo.toml").exists());
}
