//! G6 V6-B runtime-host RPC tests: `session/steer` accepted, idempotent by
//! `client_request_id`, and `false` after the turn ended.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, wait_until};
use serde_json::{Value, json};

const STEER_TEXT: &str = "chỉ dẫn giữa lượt";

fn set_mock_credential(host: &mut HostProcess) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{res}");
}

/// Model "mock" không có bảng giá nên phải bật rõ như model trả phí.
fn enable_mock_model(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["enabled_paid_models"] = json!([{ "provider_id": "mock", "model_id": "mock" }]);
    let updated = host.request("settings/update", json!({ "settings": settings }));
    assert!(updated.get("error").is_none(), "{updated}");
}

fn steer_params(
    session_id: &str,
    turn_id: &str,
    client_request_id: &str,
    text: Option<&str>,
) -> Value {
    let content = match text {
        Some(text) => json!([{ "type": "text", "text": text }]),
        None => json!([]),
    };
    json!({
        "session_id": session_id,
        "turn_id": turn_id,
        "client_request_id": client_request_id,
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
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    enable_mock_model(&mut host);
    set_mock_credential(&mut host);
    let session_id = host.new_session(&workspace_id, "mock");
    let turn_id = host.prompt(&session_id, "bắt đầu đi");

    if !wait_until(Duration::from_secs(10), || !mock.requests().is_empty()) {
        panic!(
            "model call never reached the mock provider; updates: {:?}",
            host.session_updates(&session_id)
        );
    }

    // A steer for another turn is not accepted while this turn is active.
    let wrong_turn = host.request(
        "session/steer",
        steer_params(
            &session_id,
            "turn-not-active",
            &uuid::Uuid::new_v4().to_string(),
            Some(STEER_TEXT),
        ),
    );
    assert_eq!(wrong_turn["result"]["accepted"], false, "{wrong_turn}");

    let request_id = uuid::Uuid::new_v4().to_string();
    let first = host.request(
        "session/steer",
        steer_params(&session_id, &turn_id, &request_id, Some(STEER_TEXT)),
    );
    assert_eq!(first["result"]["accepted"], true, "{first}");

    // The same client_request_id returns the first result and does not enqueue twice.
    let repeated = host.request(
        "session/steer",
        steer_params(&session_id, &turn_id, &request_id, Some(STEER_TEXT)),
    );
    assert_eq!(repeated["result"]["accepted"], true, "{repeated}");

    released.store(true, Ordering::SeqCst);
    let completed = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(completed["params"]["update"]["state"], "completed");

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

    let steer_user_messages = host
        .session_updates(&session_id)
        .into_iter()
        .filter(|update| {
            update["update"]["type"] == "user_message"
                && update["update"]["content"].to_string().contains(STEER_TEXT)
        })
        .count();
    assert_eq!(
        steer_user_messages, 1,
        "a repeated request id must not persist the steer twice"
    );

    // After the turn ended the same turn id no longer accepts steers.
    let after_end = host.request(
        "session/steer",
        steer_params(
            &session_id,
            &turn_id,
            &uuid::Uuid::new_v4().to_string(),
            Some("quá muộn"),
        ),
    );
    assert_eq!(after_end["result"]["accepted"], false, "{after_end}");

    // Empty content is rejected with invalid_params.
    let empty = host.request(
        "session/steer",
        steer_params(
            &session_id,
            &turn_id,
            &uuid::Uuid::new_v4().to_string(),
            None,
        ),
    );
    assert_eq!(
        empty
            .pointer("/error/data/code")
            .and_then(Value::as_str)
            .unwrap_or(""),
        "invalid_params",
        "{empty}"
    );

    assert_eq!(host.shutdown().code(), Some(0));
}
