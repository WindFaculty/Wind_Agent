//! API v4 overview over a real host: real running sessions and today's tokens,
//! the `overview` topic with coalesced whole snapshots, and a restart.

use crate::common;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture};
use serde_json::{Value, json};

fn profile_with_mock(port: u16) -> ProfileFixture {
    let profile = ProfileFixture::new();
    let catalog = json!({
        "providers": [{
            "id": "mock",
            "name": "Mock",
            "protocol": "openai_chat",
            "base_url": format!("http://127.0.0.1:{port}/v1"),
            "auth": "none",
            "include_usage": false,
        }],
        "models": [{
            "provider_id": "mock",
            "model_id": "mock",
            "display_name": "Mock",
            "context_window": 128_000,
            "max_output_tokens": 4096,
            "supports_tools": true,
            "supports_reasoning": false,
        }],
    });
    fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec_pretty(&catalog).expect("catalog"),
    )
    .expect("write catalog");
    profile
}

fn wait_overview(client: &mut Client, check: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "no matching overview.updated");
        let data = client.event("overview", "overview.updated");
        if check(&data) {
            return data;
        }
    }
}

#[test]
fn overview_follows_running_sessions_and_today_tokens_across_restart() {
    let release = Arc::new(AtomicBool::new(false));
    let mock = MockProvider::start(vec![MockStep::WaitFor(
        Arc::clone(&release),
        "xong".to_string(),
    )]);
    let profile = profile_with_mock(mock.port);
    let workspace = tempfile::tempdir().expect("workspace temp");
    fs::write(workspace.path().join("README.md"), "demo\n").expect("write README");

    let (mut client, hello) = Client::open(&profile);
    assert_eq!(hello["api_version"], 4);
    assert!(
        hello["methods"]
            .as_array()
            .expect("methods")
            .contains(&json!("overview.get")),
        "{hello}"
    );

    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    let workspace_id = opened["workspace_id"]
        .as_str()
        .expect("workspace id")
        .to_string();
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session")
        .to_string();

    let first = client.call("overview.get", json!({}));
    let before = &first["overview"];
    assert!(before["running_sessions"].is_array(), "{first}");
    assert_eq!(before["running_sessions"], json!([]), "{first}");
    assert!(before["machines"].is_array(), "{first}");
    assert_eq!(before["machines"][0]["name"], "Máy của bạn", "{first}");
    assert!(before["machines"][0]["vm_id"].is_null(), "{first}");
    assert!(
        before["providers_enabled"]
            .as_u64()
            .is_some_and(|count| count >= 1),
        "{first}"
    );
    assert!(before["pending_approvals"].is_number(), "{first}");
    assert!(before["unread_notifications"].is_number(), "{first}");
    assert!(before["cost_today_usd"].is_string(), "{first}");
    let tokens_before = before["tokens_today"].as_u64().expect("tokens before");

    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "overview", "since": first["watermark"] }] }),
    );
    client.call(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": "chạy thử" }] }),
    );
    let running = wait_overview(&mut client, |overview| {
        overview["running_sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().any(|id| id == session_id.as_str()))
    });
    assert!(running["tokens_today"].as_u64().is_some(), "{running}");
    let snapshot = client.call("overview.get", json!({}));
    assert!(
        snapshot["overview"]["running_sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().any(|id| id == session_id.as_str())),
        "{snapshot}"
    );

    release.store(true, Ordering::SeqCst);
    let finished = wait_overview(&mut client, |overview| {
        !overview["running_sessions"]
            .as_array()
            .is_some_and(|sessions| sessions.iter().any(|id| id == session_id.as_str()))
            && overview["tokens_today"]
                .as_u64()
                .is_some_and(|tokens| tokens > tokens_before)
    });
    assert!(finished["tokens_today"].as_u64().unwrap_or(0) > tokens_before);
    let final_get = client.call("overview.get", json!({}));
    let tokens_after = final_get["overview"]["tokens_today"]
        .as_u64()
        .expect("tokens after");
    assert!(tokens_after > tokens_before, "{final_get}");
    assert_eq!(final_get["overview"], finished, "{final_get}");
    client.close();

    // The day's tokens live in the index, so they survive a restart.
    let (mut client, _) = Client::open(&profile);
    let reopened = client.call("overview.get", json!({}));
    assert_eq!(
        reopened["overview"]["tokens_today"].as_u64(),
        Some(tokens_after),
        "{reopened}"
    );
    assert_eq!(
        reopened["overview"]["running_sessions"],
        json!([]),
        "{reopened}"
    );
    client.close();
}
