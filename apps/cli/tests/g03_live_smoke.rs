//! G03-12 live provider smoke test (opt-in; never runs in CI).
//!
//! ```powershell
//! $env:OPENROUTER_API_KEY = "<key>"
//! cargo test -p wind-cli --test g03_live_smoke -- --ignored --nocapture
//! ```
//!
//! Uses the smallest OpenRouter model with a hard output cap by default; set
//! `WIND_LIVE_MODEL` (e.g. `poolside/laguna-s-2.1:free`) to smoke another
//! catalog model. The credential stays in the environment (resolved by the
//! gateway as `env://`); it is never written to configuration, events or logs.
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

fn live_model() -> String {
    std::env::var("WIND_LIVE_MODEL").unwrap_or_else(|_| "openai/gpt-4o-mini".to_string())
}

fn write_live_config(workspace: &Path, model: &str, max_output_tokens: u32) {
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
model = "{model}"
reserved_output_tokens = {max_output_tokens}
safety_reserve_tokens = 64
context_strategy = "reject"

[[instance]]
id = "openrouter-main"
provider = "openrouter"
protocol = "openrouter"
endpoint = "https://openrouter.ai/api/v1"
credential_ref = "env://OPENROUTER_API_KEY"
model = "{model}"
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
    let model = live_model();
    let max_output_tokens = std::env::var("WIND_LIVE_MAX_OUTPUT_TOKENS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(256);

    let dir = tempfile::tempdir().unwrap();
    write_live_config(dir.path(), &model, max_output_tokens);

    // Seed an ACTIVE session so usage and history are scoped to it and can be
    // inspected after the CLI process exits.
    let session = {
        let runtime = open(dir.path());
        let session = create_active_session(&runtime, dir.path());
        runtime.shutdown().unwrap();
        session
    };

    // Free OpenRouter variants share an upstream pool that is periodically
    // rate-limited (HTTP 429, `limit_source: upstream_provider_shared_pool`)
    // with no advance notice, so a transient provider refusal is retried with
    // a long backoff; every other failure is surfaced immediately.
    const ATTEMPTS: usize = 5;
    let mut report = None;
    let mut combined = String::new();
    for attempt in 1..=ATTEMPTS {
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
        combined = format!("{out}{}", stderr(&output));

        // The credential must not appear in CLI output.
        assert!(
            !combined.contains(&key),
            "credential leaked into CLI output"
        );

        let values = json_values(&out);
        report = values
            .into_iter()
            .find(|value| value.get("turn_id").is_some() && value.get("outcome").is_some());
        if output.status.code() == Some(0) {
            break;
        }
        if attempt < ATTEMPTS {
            eprintln!(
                "live smoke: attempt {attempt}/{ATTEMPTS} failed (exit {:?}); retrying in 60s\n{combined}",
                output.status.code()
            );
            std::thread::sleep(std::time::Duration::from_secs(60));
        } else {
            panic!(
                "live smoke failed after {ATTEMPTS} attempts (exit {:?}): {combined}",
                output.status.code()
            );
        }
    }
    let report = report.unwrap_or_else(|| panic!("coding report JSON missing: {combined}"));

    // PHASE 7: `wind run` drives the coding loop; `--json` emits the coding
    // report. An informational prompt with no effects completes without a
    // verification plan.
    assert!(
        report["outcome"]["Completed"].is_object(),
        "the live turn must complete: {report}"
    );

    // Usage and history are durable and scoped to the session after restart.
    let runtime = open(dir.path());
    let messages = runtime.agents.session_messages(&session, 100).unwrap();
    assert!(
        messages.len() >= 2,
        "user + assistant messages must be persisted: {messages:?}"
    );
    assert!(messages.iter().any(|message| message.role == "user"));
    assert!(messages.iter().any(|message| message.role == "assistant"));
    let totals = runtime.models.usage_totals(Some(&session)).unwrap();
    assert!(
        totals.requests >= 1,
        "at least one real model request must be durable: {totals:?}"
    );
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
        "durable usage must retain cost (0.0 for free models): {totals:?}"
    );
    runtime.shutdown().unwrap();

    eprintln!(
        "live smoke OK: model={model} session={session} messages={} requests={} cost={:?}",
        messages.len(),
        totals.requests,
        totals.cost_usd,
    );
}
