//! G03-12 live provider smoke test (opt-in; never runs in CI).
//!
//! ```powershell
//! $env:OPENROUTER_API_KEY = "<key>"
//! cargo test -p wind-cli --test g03_live_smoke -- --ignored --nocapture
//! ```
//!
//! Uses the smallest OpenRouter model with a hard output cap. The credential
//! stays in the environment (resolved by the gateway as `env://`); it is never
//! written to configuration, events or logs.
//!
//! Without `OPENROUTER_API_KEY` the test fails with `BLOCKED: ...` so a missing
//! credential can never be mistaken for a passing live smoke.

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

fn write_live_config(workspace: &Path, max_output_tokens: u32) {
    std::fs::create_dir_all(workspace.join("config")).unwrap();
    std::fs::write(
        workspace.join("config/providers.toml"),
        format!(
            r#"
config_version = 1

[gateway]
max_concurrent_requests = 1
max_request_duration_ms = 60000
max_input_tokens = 8000
max_output_tokens = {max_output_tokens}
retry_max_attempts = 1
fallback_enabled = false
buffer_events = 64

[agent]
model = "openai/gpt-4o-mini"
reserved_output_tokens = {max_output_tokens}
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
endpoint = "https://openrouter.ai/api/v1"
credential_ref = "env://OPENROUTER_API_KEY"
model = "openai/gpt-4o-mini"
connect_timeout_ms = 15000
first_token_timeout_ms = 30000
idle_timeout_ms = 60000
overall_timeout_ms = 60000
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

/// The CLI `--json` output is a stream of pretty-printed JSON values (stream
/// events, receipts and the run report), not one object per line.
fn json_values(text: &str) -> Vec<serde_json::Value> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<serde_json::Value>()
        .filter_map(Result::ok)
        .collect()
}

#[test]
#[ignore = "live provider smoke: requires OPENROUTER_API_KEY and spends a tiny amount of quota"]
fn g03_live_openrouter_smoke() {
    let key = match std::env::var("OPENROUTER_API_KEY") {
        Ok(key) if !key.trim().is_empty() => key,
        _ => panic!("BLOCKED: OPENROUTER_API_KEY is not set; live smoke cannot run"),
    };

    let dir = tempfile::tempdir().unwrap();
    write_live_config(dir.path(), 32);

    // Seed an ACTIVE session so usage and history are scoped to it and can be
    // inspected after the CLI process exits.
    let session = {
        let runtime = open(dir.path());
        let session = create_active_session(&runtime, dir.path());
        runtime.shutdown().unwrap();
        session
    };

    let output = Command::new(wind())
        .args([
            "--workspace",
            dir.path().to_str().unwrap(),
            "run",
            "Reply with exactly: wind agent smoke ok",
            "--session",
            session.as_str(),
            "--json",
        ])
        .current_dir(dir.path())
        .env("OPENROUTER_API_KEY", &key)
        .output()
        .expect("wind runs");
    let out = stdout(&output);
    let combined = format!("{out}{}", stderr(&output));
    assert_eq!(output.status.code(), Some(0), "{combined}");

    // The credential must not appear in CLI output.
    assert!(
        !combined.contains(&key),
        "credential leaked into CLI output"
    );

    // The final run report carries the outcome and the reconciled usage.
    let values = json_values(&out);
    let report = values
        .iter()
        .find(|value| value.get("turn_id").is_some() && value.get("usage").is_some())
        .unwrap_or_else(|| panic!("run report JSON missing from output: {combined}"));
    assert_eq!(report["outcome"]["status"], "COMPLETED", "{report}");
    let usage = &report["usage"];
    assert!(
        usage["input_tokens"].as_u64().unwrap_or(0) > 0,
        "prompt tokens must be non-zero for a real provider call: {usage}"
    );
    assert!(
        usage["output_tokens"].as_u64().unwrap_or(0) > 0,
        "completion tokens must be reported: {usage}"
    );
    assert!(
        usage["cost_usd"].as_f64().is_some(),
        "cost must be reported, not assumed zero: {usage}"
    );

    // Usage and history are durable and scoped to the session after restart.
    let runtime = open(dir.path());
    let messages = runtime.agents.session_messages(&session, 100).unwrap();
    assert_eq!(
        messages.len(),
        2,
        "user + assistant messages must be persisted: {messages:?}"
    );
    assert!(messages.iter().any(|message| message.role == "user"));
    assert!(messages.iter().any(|message| message.role == "assistant"));
    let totals = runtime.models.usage_totals(Some(&session)).unwrap();
    assert_eq!(totals.requests, 1);
    assert!(
        totals.input_tokens.unwrap_or(0) > 0,
        "durable input tokens: {totals:?}"
    );
    assert!(
        totals.output_tokens.unwrap_or(0) > 0,
        "durable output tokens: {totals:?}"
    );
    assert!(
        totals.cost_usd.is_some(),
        "durable usage must retain cost: {totals:?}"
    );
    runtime.shutdown().unwrap();

    eprintln!(
        "live smoke OK: session={session} messages={} usage={usage} cost={:?}",
        messages.len(),
        totals.cost_usd,
    );
}
