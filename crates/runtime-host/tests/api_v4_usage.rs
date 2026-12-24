//! API v4: usage summary, call list, budgets and host calls in the ledger.

mod common;

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use common::v4::Client;
use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(0)
}

fn catalog_entry(mock: &MockProvider, auth: &str) -> Value {
    json!({
        "providers": [{
            "id": "mock",
            "name": "Mock mock",
            "protocol": "openai_chat",
            "base_url": format!("http://127.0.0.1:{}/v1", mock.port),
            "auth": auth,
            "include_usage": false,
        }],
        "models": [{
            "provider_id": "mock",
            "model_id": "mock",
            "display_name": "Mock mock",
            "context_window": 128000,
            "max_output_tokens": 4096,
            "supports_tools": true,
            "supports_reasoning": false,
        }],
    })
}

fn profile_with_provider(mock: &MockProvider, auth: &str) -> ProfileFixture {
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec(&catalog_entry(mock, auth)).expect("encode catalog"),
    )
    .expect("write catalog");
    profile
}

/// Opens a workspace through v3 so the v4 run has one to start sessions in.
fn open_workspace_v3(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> String {
    let mut opener = HostProcess::spawn(profile);
    opener.initialize();
    let workspace_id = opener.open_workspace(workspace.path());
    assert!(opener.shutdown().success());
    workspace_id
}

#[test]
fn a_turn_is_in_the_summary_and_the_call_list() {
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_owned())]);
    let profile = profile_with_provider(&mock, "none");
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let workspace_id = open_workspace_v3(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);

    let listed = client.call("model.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": listed["watermark"] }] }),
    );
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "execution": "host",
            "permission": "auto",
        }),
    );
    let session_id = created["session"]["session_id"].clone();
    let _ = client.reply(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": "xin chào" }] }),
    );
    let recorded = client.event("model", "usage.recorded");
    assert_eq!(recorded["caller"], json!({ "kind": "main" }), "{recorded}");
    assert_eq!(recorded["ok"], true, "{recorded}");
    let call_id = recorded["call_id"].clone();

    let deadline = Instant::now() + Duration::from_secs(15);
    let page = loop {
        let page = client.call(
            "usage.call.list",
            json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "session_id": session_id }),
        );
        if page["total"].as_u64().unwrap_or(0) >= 1 {
            break page;
        }
        assert!(
            Instant::now() < deadline,
            "no call in the ledger yet: {page}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(page["errors"], 0, "{page}");
    assert!(page["watermark"].is_object(), "{page}");
    let item = &page["items"][0];
    assert_eq!(item["call_id"], call_id, "{page}");
    assert_eq!(item["provider_id"], "mock", "{page}");
    assert_eq!(item["model_id"], "mock", "{page}");
    assert_eq!(item["protocol"], "openai_chat", "{page}");
    assert_eq!(item["session_id"], session_id, "{page}");
    assert_eq!(item["caller"], json!({ "kind": "main" }), "{page}");
    assert_eq!(item["ok"], true, "{page}");
    assert!(
        item["started_ms"].as_u64().is_some_and(|value| value > 0),
        "{page}"
    );
    assert!(item.get("error").is_none_or(Value::is_null), "{page}");

    let failed = client.call(
        "usage.call.list",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "ok": false }),
    );
    assert_eq!(failed["total"], 0, "{failed}");
    assert_eq!(failed["items"], json!([]), "{failed}");
    let unknown = client.call(
        "usage.call.list",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "provider_id": "khong-co" }),
    );
    assert_eq!(unknown["total"], 0, "{unknown}");
    let bad_cursor = client.error(
        "usage.call.list",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "cursor": "khong-phai" }),
    );
    assert_eq!(bad_cursor["code"], "invalid_params", "{bad_cursor}");
    let bad_range = client.error("usage.call.list", json!({ "from_ms": 1000, "to_ms": 500 }));
    assert_eq!(bad_range["code"], "invalid_params", "{bad_range}");

    let summary = client.call(
        "usage.summary",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "utc_offset_minutes": 420 }),
    );
    assert!(
        summary["totals"]["calls"]
            .as_u64()
            .is_some_and(|calls| calls >= 1),
        "{summary}"
    );
    assert_eq!(summary["totals"]["errors"], 0, "{summary}");
    assert!(
        summary["totals"]["error_rate"].as_f64() == Some(0.0),
        "{summary}"
    );
    assert!(summary["totals"]["tokens"].is_object(), "{summary}");
    assert!(summary["totals"]["cost_usd"].is_string(), "{summary}");
    let providers = summary["providers"].as_array().expect("providers");
    assert!(
        providers.iter().any(|entry| entry["provider_id"] == "mock"
            && entry["totals"]["calls"]
                .as_u64()
                .is_some_and(|calls| calls >= 1)),
        "{summary}"
    );
    let models = summary["models"].as_array().expect("models");
    assert!(
        models
            .iter()
            .any(|entry| entry["provider_id"] == "mock" && entry["model_id"] == "mock"),
        "{summary}"
    );
    let days = summary["days"].as_array().expect("days");
    assert!(!days.is_empty() && days[0]["day"].is_string(), "{summary}");
    assert_eq!(summary["totals"]["calls"], page["total"], "{summary}");
    let west = client.call(
        "usage.summary",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "utc_offset_minutes": -840 }),
    );
    assert_eq!(
        west["totals"]["calls"], summary["totals"]["calls"],
        "{west}"
    );
    let bad_offset = client.error(
        "usage.summary",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "utc_offset_minutes": 900 }),
    );
    assert_eq!(bad_offset["code"], "invalid_params", "{bad_offset}");
    let bad_window = client.error("usage.summary", json!({ "from_ms": 1000, "to_ms": 500 }));
    assert_eq!(bad_window["code"], "invalid_params", "{bad_window}");

    let budgets = client.call("usage.budget.get", json!({}));
    assert_eq!(budgets["items"], json!([]), "{budgets}");
    client.close();
}

#[test]
fn a_provider_test_is_recorded_as_a_system_call_and_warns() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_provider(&mock, "bearer");
    let (mut client, _) = Client::open(&profile);
    let listed = client.call("model.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": listed["watermark"] }] }),
    );
    let notes = client.call("notification.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "notification", "since": notes["watermark"] }] }),
    );

    let tested = client.call("provider.test", json!({ "provider_id": "mock" }));
    assert_eq!(tested["ok"], false, "{tested}");
    assert_eq!(tested["error_code"], "auth", "{tested}");
    assert!(
        tested["error"]
            .as_str()
            .is_some_and(|text| !text.trim().is_empty()),
        "{tested}"
    );

    let recorded = client.event("model", "usage.recorded");
    assert_eq!(
        recorded["caller"],
        json!({ "kind": "system" }),
        "{recorded}"
    );
    assert_eq!(recorded["provider_id"], "mock", "{recorded}");
    assert_eq!(recorded["ok"], false, "{recorded}");
    assert_eq!(recorded["error_code"], "provider_auth", "{recorded}");
    let call_id = recorded["call_id"].clone();

    let added = client.event("notification", "notification.added");
    assert_eq!(added["level"], "warning", "{added}");
    assert_eq!(
        added["target"],
        json!({ "type": "provider", "provider_id": "mock" }),
        "{added}"
    );
    assert_eq!(added["resolved"], false, "{added}");
    assert!(added["body"].is_string(), "{added}");

    let deadline = Instant::now() + Duration::from_secs(15);
    let page = loop {
        let page = client.call(
            "usage.call.list",
            json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "provider_id": "mock" }),
        );
        if page["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["call_id"] == call_id))
        {
            break page;
        }
        assert!(
            Instant::now() < deadline,
            "probe call not in ledger: {page}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let item = page["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["call_id"] == call_id))
        .expect("probe call");
    assert_eq!(item["caller"], json!({ "kind": "system" }), "{page}");
    assert_eq!(item["ok"], false, "{page}");
    assert_eq!(item["error_code"], "provider_auth", "{page}");
    assert_eq!(item["model_id"], "", "{page}");
    client.close();

    // The call is kept after a restart.
    let (mut client, _) = Client::open(&profile);
    let kept = client.call(
        "usage.call.list",
        json!({ "from_ms": 0, "to_ms": now_ms() + 60_000, "provider_id": "mock" }),
    );
    let kept_item = kept["items"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["call_id"] == call_id))
        .unwrap_or_else(|| panic!("probe call missing after restart: {kept}"));
    assert_eq!(kept_item["error_code"], "provider_auth", "{kept}");
    client.close();
}

#[test]
fn a_failed_provider_call_keeps_its_error_code_in_the_ledger() {
    let mock = MockProvider::start(vec![MockStep::Error("provider down".to_owned())]);
    let profile = profile_with_provider(&mock, "none");
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let workspace_id = open_workspace_v3(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "execution": "host",
            "permission": "auto",
        }),
    );
    let session_id = created["session"]["session_id"].clone();
    let _ = client.reply(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": "hỏng" }] }),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let item = loop {
        let page = client.call(
            "usage.call.list",
            json!({
                "from_ms": 0,
                "to_ms": now_ms() + 60_000,
                "session_id": session_id,
                "ok": false,
            }),
        );
        if let Some(item) = page["items"].as_array().and_then(|items| {
            items
                .iter()
                .find(|item| !item["ok"].as_bool().unwrap_or(true))
        }) {
            break item.clone();
        }
        assert!(
            Instant::now() < deadline,
            "failed call not in ledger: {page}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(item["error_code"], "provider_error", "{item}");
    assert!(
        item["error"].as_str().is_some_and(|text| !text.is_empty()),
        "{item}"
    );
    client.close();

    // The code is stored in the ledger, not only in the live ring.
    let (mut client, _) = Client::open(&profile);
    let kept = client.call(
        "usage.call.list",
        json!({
            "from_ms": 0,
            "to_ms": now_ms() + 60_000,
            "session_id": session_id,
            "ok": false,
        }),
    );
    assert_eq!(kept["items"][0]["error_code"], "provider_error", "{kept}");
    client.close();
}
