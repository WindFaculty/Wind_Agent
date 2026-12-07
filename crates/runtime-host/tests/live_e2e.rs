//! Real-model smoke test (TC-M1-002). Ignored by default; the orchestrator
//! runs it on a machine that holds the Dev keys `WindAgentV2.Dev/nvidia` and
//! `WindAgentV2.Dev/openrouter`.

mod common;

use std::time::Duration;

use common::{HostProcess, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

const NVIDIA: (&str, &str) = ("nvidia", "minimaxai/minimax-m3.1-flash");
const OPENROUTER: (&str, &str) = ("openrouter", "recursive/flint-v1.1:free");
const PROMPT: &str = "Đọc README.md rồi tóm tắt trong một câu.";

fn model_ref(model: (&str, &str)) -> Value {
    json!({ "provider_id": model.0, "model_id": model.1 })
}

#[test]
#[ignore = "uses the real Credential Manager keys and network"]
fn live_models_stream_tool_calls_and_switch_model() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        (
            "README.md",
            "# WindAgent\n\nDự án agent lập trình chạy trên Windows với Rust và React.\n",
        ),
        ("AGENTS.md", "Trả lời bằng tiếng Việt.\n"),
    ]);
    let mut host = HostProcess::spawn_live(&profile);
    host.initialize();

    let status = host.request("credentials/status", json!({}));
    assert!(status.get("error").is_none(), "{status}");
    let mut keys = std::collections::HashMap::new();
    for entry in status["result"].as_array().into_iter().flatten() {
        keys.insert(
            entry["provider_id"]
                .as_str()
                .unwrap_or_default()
                .to_string(),
            entry["has_key"].as_bool().unwrap_or(false),
        );
    }
    for provider in [NVIDIA.0, OPENROUTER.0] {
        assert!(
            keys.get(provider).copied().unwrap_or(false),
            "missing Dev credential WindAgentV2.Dev/{provider}"
        );
    }

    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session_with(&workspace_id, model_ref(NVIDIA));
    host.request(
        "session/set_model",
        json!({ "session_id": session_id, "model_ref": model_ref(NVIDIA) }),
    );

    let first_turn = host.prompt(&session_id, PROMPT);
    let completed = host
        .wait_for_session_update(&session_id, Duration::from_secs(180), |update| {
            update["type"] == "turn_completed"
                && update["turn_id"].as_str() == Some(first_turn.as_str())
        })
        .expect("first turn completed");
    let first_updates = host.session_updates(&session_id);
    assert!(
        first_updates.iter().any(|params| {
            params["update"]["type"] == "tool_call" && params["update"]["tool"] == "read_file"
        }),
        "the model must call read_file"
    );
    assert!(
        first_updates.iter().any(|params| {
            params["update"]["type"] == "agent_message_chunk"
                && params["update"]["text"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
        }),
        "the model must stream text"
    );
    let state = completed["params"]["update"]["state"]
        .as_str()
        .unwrap_or_default();
    let error = completed["params"]["update"]["error"].as_str();
    assert_eq!(state, "completed", "first turn failed: {error:?}");
    assert_eq!(completed["params"]["update"]["stop_reason"], "end_turn");

    host.request(
        "session/set_model",
        json!({ "session_id": session_id, "model_ref": model_ref(OPENROUTER) }),
    );
    let second_turn = host.prompt(&session_id, PROMPT);
    let completed = host
        .wait_for_session_update(&session_id, Duration::from_secs(180), |update| {
            update["type"] == "turn_completed"
                && update["turn_id"].as_str() == Some(second_turn.as_str())
        })
        .expect("second turn completed");
    let started = host
        .wait_for_session_update(&session_id, Duration::from_secs(10), |update| {
            update["type"] == "model_call_started"
                && update["provider_id"] == OPENROUTER.0
                && update["model_id"] == OPENROUTER.1
        })
        .expect("the next model call must use the new model (TC-M1-002)");
    assert_eq!(started["params"]["update"]["model_id"], OPENROUTER.1);
    assert_eq!(
        completed["params"]["update"]["state"], "completed",
        "second turn failed: {:?}",
        completed["params"]["update"]["error"]
    );

    assert_eq!(host.shutdown().code(), Some(0));
}
