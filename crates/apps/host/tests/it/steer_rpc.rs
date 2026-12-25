//! G6 V6-B runtime-host RPC tests: `turn.steer` accepted, idempotent by
//! top-level `request_id`, and `false` after the turn ended.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, wait_until};
use serde_json::{Value, json};

const STEER_TEXT: &str = "chỉ dẫn giữa lượt";

fn steer_params(session_id: &str, turn_id: &str, text: Option<&str>) -> Value {
    let content = match text {
        Some(text) => json!([{ "type": "text", "text": text }]),
        None => json!([]),
    };
    json!({
        "session_id": session_id,
        "turn_id": turn_id,
        "content": content,
    })
}

fn request_contains_text(request: &Value, needle: &str) -> bool {
    request.to_string().contains(needle)
}

#[test]
fn session_steer_is_accepted_idempotent_and_false_after_the_turn_ends() {
    let released = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![
        MockStep::WaitFor(Arc::clone(&released), "Lượt đầu xong.".to_string()),
        MockStep::Text("Đã đọc chỉ dẫn.".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&workspace_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic]);
    let turn_id = client.prompt(&session_id, "bắt đầu đi");

    if !wait_until(Duration::from_secs(10), || !mock.requests().is_empty()) {
        panic!(
            "model call never reached the mock provider; events: {:?}",
            client.topic_events(&session_topic)
        );
    }

    // A steer for another turn is not accepted while this turn is active.
    let wrong_turn = client.call(
        "turn.steer",
        steer_params(&session_id, "turn-not-active", Some(STEER_TEXT)),
    );
    assert_eq!(wrong_turn["accepted"], false, "{wrong_turn}");

    let request_id = uuid::Uuid::new_v4().to_string();
    let first = client.reply_with_request_id(
        "turn.steer",
        steer_params(&session_id, &turn_id, Some(STEER_TEXT)),
        &request_id,
    );
    assert!(first.get("error").is_none(), "{first}");
    assert_eq!(first["result"]["accepted"], true, "{first}");

    // The same request_id returns the first result and does not enqueue twice.
    let repeated = client.reply_with_request_id(
        "turn.steer",
        steer_params(&session_id, &turn_id, Some(STEER_TEXT)),
        &request_id,
    );
    assert!(repeated.get("error").is_none(), "{repeated}");
    assert_eq!(repeated["result"]["accepted"], true, "{repeated}");

    released.store(true, Ordering::SeqCst);
    let completed = client.wait_for_turn_end(&session_id, &turn_id, Duration::from_secs(30));
    assert_eq!(completed["state"], "completed", "{completed}");

    let requests = mock.requests();
    assert_eq!(
        requests.len(),
        2,
        "the steer must add exactly one extra model call: {requests:?}"
    );
    assert!(
        request_contains_text(&requests[1], STEER_TEXT),
        "the extra model call must include the steer: {}",
        requests[1]
    );

    let steer_user_messages = client
        .topic_events(&session_topic)
        .into_iter()
        .filter(|event| {
            event["type"] == "item.added"
                && event["data"]["body"]["type"] == "user_message"
                && event["data"]["body"]["content"]
                    .to_string()
                    .contains(STEER_TEXT)
        })
        .count();
    assert_eq!(
        steer_user_messages, 1,
        "a repeated request id must not persist the steer twice"
    );

    // After the turn ended the same turn id no longer accepts steers.
    let after_end = client.call(
        "turn.steer",
        steer_params(&session_id, &turn_id, Some("quá muộn")),
    );
    assert_eq!(after_end["accepted"], false, "{after_end}");

    // Empty content is rejected with invalid_params.
    let empty = client.error("turn.steer", steer_params(&session_id, &turn_id, None));
    assert_eq!(empty["code"], "invalid_params", "{empty}");

    client.close();
}
