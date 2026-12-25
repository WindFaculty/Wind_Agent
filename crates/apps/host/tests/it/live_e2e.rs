//! Real-model smoke test (TC-M1-002). Ignored by default; the orchestrator
//! runs it on a machine that holds the Dev keys `WindAgentV2.Dev/nvidia` and
//! `WindAgentV2.Dev/openrouter`.

use crate::common;

use std::time::Duration;

use common::v4::{Client, session_records};
use common::{ProfileFixture, WorkspaceFixture};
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
    let (mut host, _) = Client::open_live(&profile);

    let status = host.call("credential.status", json!({}));
    let mut keys = std::collections::HashMap::new();
    for entry in status["items"].as_array().into_iter().flatten() {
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
    host.call(
        "session.config.set",
        json!({ "session_id": session_id, "model_ref": model_ref(NVIDIA) }),
    );

    let topic = format!("session:{session_id}");
    host.subscribe(&[&topic]);
    let first_turn = host.prompt(&session_id, PROMPT);
    let completed = host.wait_for_turn_end(&session_id, &first_turn, Duration::from_secs(180));
    let first_updates = host.topic_events(&topic);
    assert!(
        first_updates.iter().any(|params| {
            params["type"] == "item.added"
                && params["data"]["body"]["type"] == "tool_call"
                && params["data"]["body"]["tool"] == "read_file"
        }),
        "the model must call read_file"
    );
    assert!(
        first_updates.iter().any(|params| {
            params["type"] == "item.text"
                && first_updates.iter().any(|event| {
                    event["type"] == "item.added"
                        && event["data"]["body"]["type"] == "assistant_message"
                        && event["data"]["item_id"] == params["data"]["item_id"]
                })
                && params["data"]["text"]
                    .as_str()
                    .is_some_and(|text| !text.trim().is_empty())
        }),
        "the model must stream text"
    );
    let state = completed["state"].as_str().unwrap_or_default();
    let error = &completed["error"];
    assert_eq!(state, "completed", "first turn failed: {error:?}");

    host.call(
        "session.config.set",
        json!({ "session_id": session_id, "model_ref": model_ref(OPENROUTER) }),
    );
    let second_turn = host.prompt(&session_id, PROMPT);
    let completed = host.wait_for_turn_end(&session_id, &second_turn, Duration::from_secs(180));
    let started = host.event_where_within(
        &topic,
        "model_call.updated",
        Duration::from_secs(10),
        |call| {
            call["state"] == "running"
                && call["provider_id"] == OPENROUTER.0
                && call["model_id"] == OPENROUTER.1
        },
    );
    assert_eq!(started["model_id"], OPENROUTER.1);
    assert_eq!(
        completed["state"], "completed",
        "second turn failed: {:?}",
        completed["error"]
    );

    host.close();
    let records = session_records(&profile, &session_id);
    let first_completed = records
        .iter()
        .find(|record| {
            record["type"] == "turn_completed" && record["payload"]["turn_id"] == first_turn
        })
        .expect("first turn completion in session log");
    assert_eq!(first_completed["payload"]["stop_reason"], "end_turn");
}
