//! G03 CLI acceptance: `wind run`, `wind chat`, `wind models`, `wind
//! providers`, `wind usage`, `wind cancel` and crash-recovery injection with
//! the real `wind`/`wind-crash-helper` binaries.

#![allow(clippy::result_large_err)]

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use wind_runtime::TurnState;
use wind_runtime::{CommandKind, LoggingMode, RuntimeOptions, SessionId, TurnId, WindRuntime};

fn wind() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind"))
}

fn crash_helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wind-crash-helper"))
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

/// Workspace config pointing at a deterministic scripted scenario.
fn write_provider_config(workspace: &Path, scenario: &str) {
    std::fs::create_dir_all(workspace.join("config")).unwrap();
    std::fs::write(
        workspace.join("config/providers.toml"),
        format!(
            r#"
config_version = 1

[gateway]
max_concurrent_requests = 2
max_request_duration_ms = 1000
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

fn open(workspace: &Path) -> WindRuntime {
    let mut options = RuntimeOptions::new(workspace);
    options.logging_mode = LoggingMode::External;
    options.artifact_grace = Some(std::time::Duration::from_millis(0));
    options.env = Some(BTreeMap::new());
    WindRuntime::open(options).expect("runtime opens")
}

fn create_active_session(runtime: &WindRuntime, workspace: &Path) -> SessionId {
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
    session
}

fn seed_session(workspace: &Path, scenario: &str) -> SessionId {
    write_provider_config(workspace, scenario);
    let runtime = open(workspace);
    let session = create_active_session(&runtime, workspace);
    runtime.shutdown().unwrap();
    session
}

#[test]
fn g03_cli_run_models_providers_and_usage() {
    let dir = tempfile::tempdir().unwrap();
    let session = seed_session(dir.path(), "text-basic");

    let output = run(
        &[
            "--workspace",
            dir.path().to_str().unwrap(),
            "run",
            "hello there",
            "--session",
            session.as_str(),
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("Hello"), "{combined}");
    assert!(combined.contains("WindAgent"), "{combined}");
    assert!(combined.contains("[usage]"), "{combined}");

    // models: catalog with capability/pricing metadata and the selected mark.
    let output = run(
        &["--workspace", dir.path().to_str().unwrap(), "models"],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("scripted/main"), "{combined}");
    assert!(
        combined.contains("openrouter/openai/gpt-4o-mini"),
        "{combined}"
    );
    assert!(combined.contains("pricing=UNKNOWN"), "{combined}");

    // providers: configured instance and credential status.
    let output = run(
        &["--workspace", dir.path().to_str().unwrap(), "providers"],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("scripted-main"), "{combined}");
    assert!(combined.contains("not-required"), "{combined}");

    // usage: one persisted request, token fields may be null/UNKNOWN.
    let output = run(
        &[
            "--workspace",
            dir.path().to_str().unwrap(),
            "usage",
            "--json",
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0));
    let usage: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("usage JSON");
    assert_eq!(usage["requests"], 1);
    assert_eq!(usage["scope"], "all");
}

/// PHASE 5: `wind providers check` reports READY when every instance can
/// resolve its credential (the scripted provider requires none).
#[test]
fn g03_cli_providers_check_ready() {
    let dir = tempfile::tempdir().unwrap();
    write_provider_config(dir.path(), "text-basic");

    let output = run(
        &[
            "--workspace",
            dir.path().to_str().unwrap(),
            "providers",
            "check",
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("[PASS] scripted-main"), "{combined}");
    assert!(combined.contains("READY"), "{combined}");

    let output = run(
        &[
            "--json",
            "--workspace",
            dir.path().to_str().unwrap(),
            "providers",
            "check",
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("check JSON");
    assert_eq!(value["status"], "ok");
    assert_eq!(value["instances"][0]["credential"], "not-required");
}

/// PHASE 5: an unresolvable credential fails the check with exit 2, a human
/// FAILED line and a machine-readable failure list.
#[test]
fn g03_cli_providers_check_reports_missing_credential() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("config")).unwrap();
    std::fs::write(
        dir.path().join("config/providers.toml"),
        r#"
config_version = 1

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
endpoint = "https://openrouter.ai/api/v1"
credential_ref = "env://WIND_TEST_MISSING_KEY"
model = "openai/gpt-4o-mini"
"#,
    )
    .unwrap();

    let output = run(
        &[
            "--workspace",
            dir.path().to_str().unwrap(),
            "providers",
            "check",
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(2));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("MISSING"), "{combined}");
    assert!(combined.contains("FAILED"), "{combined}");

    let output = run(
        &[
            "--json",
            "--workspace",
            dir.path().to_str().unwrap(),
            "providers",
            "check",
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(2));
    let value: serde_json::Value = serde_json::from_str(&stdout(&output)).expect("check JSON");
    assert_eq!(value["status"], "error");
    assert!(value["failures"][0]
        .as_str()
        .unwrap()
        .contains("WIND_TEST_MISSING_KEY"));
}

#[test]
fn g03_cli_run_cancel_after_ms_returns_cancelled_exit_code() {
    let dir = tempfile::tempdir().unwrap();
    let session = seed_session(dir.path(), "slow");
    let output = run(
        &[
            "--workspace",
            dir.path().to_str().unwrap(),
            "run",
            "slow stream",
            "--session",
            session.as_str(),
            "--cancel-after-ms",
            "60",
        ],
        dir.path(),
    );
    assert_eq!(
        output.status.code(),
        Some(12),
        "stderr: {}",
        stderr(&output)
    );
}

#[test]
fn g03_cli_chat_interactive_streams_and_resumes() {
    let dir = tempfile::tempdir().unwrap();
    let session = seed_session(dir.path(), "text-basic");

    let mut child = Command::new(wind())
        .args([
            "--workspace",
            dir.path().to_str().unwrap(),
            "chat",
            "--session",
            session.as_str(),
        ])
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("chat starts");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"hello chat\n/exit\n")
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));
    let combined = format!("{}{}", stdout(&output), stderr(&output));
    assert!(combined.contains("Hello from WindAgent"), "{combined}");
    assert!(combined.contains("[done]"), "{combined}");

    // Resume shows the persisted conversation.
    let output = run(
        &[
            "--workspace",
            dir.path().to_str().unwrap(),
            "usage",
            "--session",
            session.as_str(),
        ],
        dir.path(),
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(
        stdout(&output).contains("requests=1"),
        "{}",
        stdout(&output)
    );
}

#[test]
fn g03_cli_cancel_records_a_request_without_finishing_the_turn() {
    let dir = tempfile::tempdir().unwrap();
    let session = seed_session(dir.path(), "text-basic");

    // Create a turn without running it, then cancel through the CLI.
    let runtime = open(dir.path());
    let workspace = dir.path().to_path_buf();
    let payload = serde_json::Map::from_iter([
        (
            "session_id".to_string(),
            serde_json::json!(session.as_str()),
        ),
        (
            "input".to_string(),
            serde_json::json!({"kind": "text", "text": "never runs"}),
        ),
    ]);
    let envelope = runtime
        .build_command(CommandKind::TurnSubmit, payload, None)
        .unwrap();
    let receipt = runtime.execute(&envelope).unwrap();
    let turn = TurnId::new(
        receipt.result.as_ref().unwrap()["turn_id"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    runtime.shutdown().unwrap();

    let output = run(
        &[
            "--workspace",
            workspace.to_str().unwrap(),
            "cancel",
            turn.as_str(),
        ],
        &workspace,
    );
    assert_eq!(output.status.code(), Some(0), "stderr: {}", stderr(&output));

    // P2.1a: `wind cancel` is a separate process from the one that runs a chat
    // turn, so it can only record a request. Finishing the turn from here
    // declared a turn cancelled while its runner was still streaming.
    let runtime = open(&workspace);
    let view = runtime.sessions.show(&session).unwrap();
    let row = view
        .turns
        .iter()
        .find(|row| row.turn_id == turn)
        .expect("the turn is in the session view");
    assert_ne!(row.state, TurnState::Cancelled);
    assert!(
        row.cancel_requested_at.is_some(),
        "the CLI cancel is recorded as a request on the turn"
    );
    runtime.shutdown().unwrap();
}

fn crash_scenario(workspace: &Path, scenario: &str, fault: &str) -> (SessionId, Output) {
    let session = seed_session(workspace, scenario);
    let output = Command::new(crash_helper())
        .arg("--workspace")
        .arg(workspace)
        .arg("chat")
        .arg(session.as_str())
        .arg("crash me")
        .arg("--fault")
        .arg(fault)
        .output()
        .expect("crash helper runs");
    (session, output)
}

fn assert_crashed_and_interrupted(workspace: &Path, session: &SessionId, expect_state: &str) {
    let runtime = open(workspace);
    assert!(
        runtime.interrupted_requests() >= 1,
        "recovery must interrupt the in-flight request"
    );
    let events = runtime.sessions.history(session, 0, 1_000).unwrap();
    assert!(events
        .iter()
        .any(|event| event.kind.as_str() == "model.request.interrupted"));
    let messages = runtime.agents.session_messages(session, 100).unwrap();
    assert_eq!(
        messages.len(),
        1,
        "a crashed turn must not fabricate an assistant answer"
    );
    let views = runtime.sessions.show(session).unwrap();
    assert!(views.turns.iter().any(|turn| turn.state.is_nonterminal()));
    let _ = expect_state;
    runtime.shutdown().unwrap();
}

#[test]
fn g03_crash_a_after_request_persisted_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let (session, output) = crash_scenario(dir.path(), "text-basic", "after_model_request");
    assert_ne!(output.status.code(), Some(0));
    let stderr_text = stderr(&output);
    assert!(
        stderr_text.contains("after_model_request"),
        "fault must fire: {stderr_text}"
    );
    assert_crashed_and_interrupted(dir.path(), &session, "REQUESTED");
}

#[test]
fn g03_crash_b_after_first_model_token() {
    let dir = tempfile::tempdir().unwrap();
    let (session, output) = crash_scenario(dir.path(), "text-basic", "after_first_model_token");
    assert_ne!(output.status.code(), Some(0));
    assert!(stderr(&output).contains("after_first_model_token"));
    assert_crashed_and_interrupted(dir.path(), &session, "STREAMING");
}

#[test]
fn g03_crash_c_after_provider_completed_before_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (session, output) = crash_scenario(dir.path(), "text-basic", "after_provider_completed");
    assert_ne!(output.status.code(), Some(0));
    assert!(stderr(&output).contains("after_provider_completed"));
    assert_crashed_and_interrupted(dir.path(), &session, "DISPATCHED");
}
