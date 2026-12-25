//! Capability-retention benchmark runner (REQ-M3A-013, DES-G5-214): runs one SWE-bench Lite
//! task through the real WindAgent host and agent loop. Driven by `tools/bench/run.py`; ignored
//! in normal test runs because it uses the real provider keys and network.
//! Env: SWE_WS (workspace), SWE_PROMPT_FILE, SWE_MODEL (provider/model), SWE_TIMEOUT_SECS,
//! SWE_OUT (output dir), SWE_REGISTER_MODEL (register the model in the user catalog).

#[path = "it/common/mod.rs"]
mod common;

use std::path::Path;
use std::time::{Duration, Instant};

use common::ProfileFixture;
use common::v4::{Client, turn_is_terminal};
use serde_json::{Value, json};

#[test]
#[ignore = "uses the real Credential Manager keys and network"]
fn swebench_one_instance() {
    let workspace = std::env::var("SWE_WS").expect("SWE_WS");
    let prompt =
        std::fs::read_to_string(std::env::var("SWE_PROMPT_FILE").expect("SWE_PROMPT_FILE"))
            .expect("prompt file");
    let model = std::env::var("SWE_MODEL").expect("SWE_MODEL");
    let (provider, model_id) = model.split_once('/').expect("provider/model");
    let timeout: u64 = std::env::var("SWE_TIMEOUT_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1800);
    let out = std::env::var("SWE_OUT").expect("SWE_OUT");

    let profile = ProfileFixture::new();
    // Free OpenRouter models are not in the bundled catalogue: register the one under test
    // as a user model, the same way the Models screen would.
    let catalog = profile.root().join("catalog");
    std::fs::create_dir_all(&catalog).expect("catalog dir");
    let register = std::env::var_os("SWE_REGISTER_MODEL").is_some();
    let mut user_catalog = json!({ "models": [{
        "provider_id": provider, "model_id": model_id, "display_name": model_id,
        "context_window": 1_048_576, "max_output_tokens": 32_768,
        "supports_tools": true, "supports_reasoning": true,
    }]});
    // A custom provider (e.g. Meta's API or the OpenCode Go loopback proxy) is registered the
    // same way the Providers screen would: OpenAI chat protocol; with `bearer` auth the key is
    // read from Credential Manager `WindAgentV2.Dev/<provider>` like any other provider.
    if let Ok(base_url) = std::env::var("SWE_PROVIDER_BASE") {
        let auth = std::env::var("SWE_PROVIDER_AUTH").unwrap_or_else(|_| "none".to_string());
        user_catalog["providers"] = json!([{
            "id": provider, "name": provider, "protocol": "openai_chat",
            "base_url": base_url, "auth": auth,
        }]);
    }
    if register {
        std::fs::write(catalog.join("models.user.json"), user_catalog.to_string())
            .expect("user catalog");
    }
    let (mut host, _) = Client::open_live(&profile);
    let workspace_id = host.open_workspace(Path::new(&workspace));
    let session_id = host.new_session_with(
        &workspace_id,
        json!({ "provider_id": provider, "model_id": model_id }),
    );
    let topic = format!("session:{session_id}");
    host.subscribe(&[&topic, "approval"]);
    let started = Instant::now();
    let turn_id = host.prompt(&session_id, &prompt);
    let deadline = started + Duration::from_secs(timeout);
    let mut state = Value::String("timeout".into());
    let mut permissions = 0u32;
    while Instant::now() < deadline {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = host.next_event(&[&topic, "approval"], left, |event| {
            let data = &event["data"];
            (event["type"] == "approval.requested" && data["source"]["session_id"] == session_id)
                || (event["type"] == "turn.updated"
                    && data["turn_id"] == turn_id
                    && turn_is_terminal(data))
        }) else {
            break;
        };
        let update = &message["data"];
        if message["type"] == "approval.requested" {
            permissions += 1;
            host.reply(
                "approval.decide",
                json!({
                    "approval_id": update["approval_id"],
                    "decision": "allow",
                }),
            );
            continue;
        }
        if update["turn_id"].as_str() == Some(turn_id.as_str()) {
            state = update.clone();
            break;
        }
    }
    let elapsed = started.elapsed().as_secs_f64();
    if state == Value::String("timeout".into()) {
        let _ = host.reply(
            "turn.cancel",
            json!({ "session_id": session_id, "turn_id": turn_id }),
        );
    }
    host.close();

    let out = Path::new(&out);
    std::fs::create_dir_all(out).expect("out dir");
    for entry in walk(&profile.root().join("data-v4").join("sessions")) {
        if entry.extension().is_some_and(|e| e == "jsonl") {
            std::fs::copy(&entry, out.join("session.jsonl")).expect("copy session");
        }
    }
    for log in walk(&profile.root().join("logs")) {
        let _ = std::fs::copy(&log, out.join("host.log"));
    }
    let result = json!({
        "session_id": session_id,
        "turn": state,
        "elapsed_secs": elapsed,
        "permissions_allowed": permissions,
    });
    std::fs::write(
        out.join("windagent.json"),
        serde_json::to_vec_pretty(&result).unwrap(),
    )
    .unwrap();
    eprintln!("swebench: {result}");
}

fn walk(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                found.extend(walk(&path));
            } else {
                found.push(path);
            }
        }
    }
    found
}
