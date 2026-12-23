//! API v4: model, provider, credential and the topic `model`, on a real host.

mod common;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture};
use serde_json::{Value, json};

fn profile_with_mock(mock: &MockProvider) -> ProfileFixture {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    profile
}

fn model_ref(provider_id: &str, model_id: &str) -> Value {
    json!({ "provider_id": provider_id, "model_id": model_id })
}

#[test]
fn the_handshake_lists_the_model_namespace_and_reads_are_consistent() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, hello) = Client::open(&profile);
    let methods: Vec<String> = hello["methods"]
        .as_array()
        .expect("methods")
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    for method in [
        "provider.list",
        "model.list",
        "model.auto.get",
        "model.enabled.set",
        "model.auto.set",
        "provider.upsert",
        "provider.remove",
        "provider.enabled.set",
        "provider.test",
        "credential.status",
        "credential.prompt",
        "credential.delete",
        "model.local.status",
        "model.local.pull",
        "model.refresh",
    ] {
        assert!(
            methods.iter().any(|name| name == method),
            "missing {method}: {hello}"
        );
    }

    let providers = client.call("provider.list", json!({}));
    let items = providers["items"].as_array().expect("providers");
    let mock_provider = items
        .iter()
        .find(|item| item["provider_id"] == "mock")
        .unwrap_or_else(|| panic!("no mock provider in {providers}"));
    assert_eq!(mock_provider["name"], "Mock mock");
    assert_eq!(mock_provider["protocol"], "openai_chat");
    assert_eq!(mock_provider["auth"], "bearer");
    assert_eq!(mock_provider["enabled"], true);
    assert_eq!(mock_provider["credential_saved"], false);
    assert!(
        mock_provider["revision"]
            .as_u64()
            .is_some_and(|value| value > 0),
        "{mock_provider}"
    );
    assert_eq!(
        mock_provider["health"]["state"], "unknown",
        "{mock_provider}"
    );

    let watermark = providers["watermark"].clone();
    let listed = client.call("model.list", json!({}));
    assert_eq!(listed["watermark"], watermark, "{listed}");
    let models = listed["items"].as_array().expect("models");
    let mock_model = models
        .iter()
        .find(|item| item["provider_id"] == "mock" && item["model_id"] == "mock")
        .unwrap_or_else(|| panic!("no mock model in {listed}"));
    assert_eq!(mock_model["display_name"], "Mock mock");
    assert_eq!(mock_model["protocol"], "openai_chat");
    assert_eq!(mock_model["context_window"], 128000);
    assert_eq!(mock_model["max_output_tokens"], 4096);
    assert_eq!(mock_model["supports_tools"], true);
    assert_eq!(mock_model["enabled"], true, "{mock_model}");
    assert!(
        mock_model.get("tier").is_none_or(Value::is_null),
        "{mock_model}"
    );

    let filtered = client.call("model.list", json!({ "provider_id": "mock" }));
    assert!(
        filtered["items"]
            .as_array()
            .expect("filtered")
            .iter()
            .all(|item| item["provider_id"] == "mock"),
        "{filtered}"
    );
    let none = client.call("model.list", json!({ "provider_id": "khong_co" }));
    assert_eq!(none["items"], json!([]), "{none}");

    let auto = client.call("model.auto.get", json!({}));
    assert_eq!(auto["enabled"], true, "{auto}");
    assert_eq!(auto["mode"], "tiers", "{auto}");
    assert_eq!(auto["otherwise"], json!({ "kind": "tiers" }), "{auto}");
    assert!(auto["tiers"]["light"].is_array(), "{auto}");
    assert!(auto["rules"].is_array(), "{auto}");
    assert!(auto["deadline_ms"].as_u64().is_some(), "{auto}");
    assert!(auto["revision"].as_u64().is_some(), "{auto}");
    client.close();
}

#[test]
fn model_changes_publish_full_objects_on_topic_model() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, _) = Client::open(&profile);

    let listed = client.call("model.list", json!({}));
    let since = listed["watermark"].clone();
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": since }] }),
    );

    let auto = client.call("model.auto.get", json!({}));
    let next = json!({
        "expected_revision": auto["revision"],
        "enabled": true,
        "mode": "rules",
        "tiers": {
            "light": [model_ref("mock", "mock")],
            "standard": [],
            "strong": [],
            "fallback": [model_ref("mock", "mock")],
        },
        "rules": [{
            "enabled": true,
            "when": { "kind": "task_kind", "task_kind": "code" },
            "model_ref": model_ref("mock", "mock"),
        }],
        "otherwise": { "kind": "tiers" },
        "deadline_ms": 900,
    });
    let saved = client.call("model.auto.set", next.clone());
    assert_ne!(saved["revision"], auto["revision"], "{saved}");
    assert_eq!(saved["mode"], "rules", "{saved}");
    assert_eq!(saved["deadline_ms"], 900, "{saved}");
    assert_eq!(saved["rules"], next["rules"], "{saved}");
    assert_eq!(saved["tiers"], next["tiers"], "{saved}");
    let event = client.event("model", "auto_model.updated");
    assert_eq!(event, saved, "auto event carries the full object");
    assert_eq!(client.call("model.auto.get", json!({})), saved);
    let retiered = client.event("model", "model.updated");
    assert_eq!(retiered["tier"], "light", "{retiered}");

    let stale = client.error("model.auto.set", next);
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], saved["revision"],
        "{stale}"
    );

    let disabled = client.call(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "mock", "enabled": false }] }),
    );
    let updated = client.event("model", "model.updated");
    assert_eq!(updated["provider_id"], "mock");
    assert_eq!(updated["model_id"], "mock");
    assert_eq!(updated["enabled"], false, "{updated}");
    assert_eq!(disabled["items"][0], updated, "{disabled}");
    assert_ne!(disabled["watermark"], since, "{disabled}");
    let after = client.call("model.list", json!({ "provider_id": "mock" }));
    assert_eq!(after["items"][0]["enabled"], false, "{after}");
    assert_eq!(after["watermark"], disabled["watermark"], "{after}");

    let enabled_again = client.call(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "mock", "enabled": true }] }),
    );
    assert_eq!(
        enabled_again["items"][0]["enabled"], true,
        "{enabled_again}"
    );
    assert_eq!(client.event("model", "model.updated")["enabled"], true);

    let revision = saved_provider_revision(&mut client);
    let switched = client.call(
        "provider.enabled.set",
        json!({
            "provider_id": "mock",
            "enabled": false,
            "expected_revision": revision,
        }),
    );
    assert_eq!(switched["enabled"], false, "{switched}");
    let provider_event = client.event("model", "provider.updated");
    assert_eq!(
        provider_event, switched,
        "provider event carries the full object"
    );
    let stale_provider = client.error(
        "provider.enabled.set",
        json!({ "provider_id": "mock", "enabled": true, "expected_revision": 1 }),
    );
    assert_eq!(stale_provider["code"], "conflict", "{stale_provider}");
    let back = client.call(
        "provider.enabled.set",
        json!({ "provider_id": "mock", "enabled": true, "expected_revision": switched["revision"] }),
    );
    assert_eq!(back["enabled"], true, "{back}");
    assert_eq!(client.event("model", "provider.updated"), back);
    client.close();
}

fn saved_provider_revision(client: &mut Client) -> Value {
    let listed = client.call("provider.list", json!({}));
    listed["items"]
        .as_array()
        .expect("providers")
        .iter()
        .find(|item| item["provider_id"] == "mock")
        .expect("mock provider")["revision"]
        .clone()
}

#[test]
fn unknown_targets_and_bad_values_are_refused_without_writing() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, _) = Client::open(&profile);
    let settings_before = std::fs::read(profile.root().join("config").join("settings.json")).ok();
    let providers_before = client.call("provider.list", json!({}));

    let unknown = client.error(
        "provider.enabled.set",
        json!({ "provider_id": "khong_co", "enabled": false }),
    );
    assert_eq!(unknown["code"], "not_found", "{unknown}");
    let unknown_model = client.error(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [{ "model_id": "khong_co", "enabled": false }] }),
    );
    assert_eq!(unknown_model["code"], "not_found", "{unknown_model}");
    let zero_deadline = client.error(
        "model.auto.set",
        json!({
            "enabled": true,
            "mode": "tiers",
            "tiers": { "light": [], "standard": [], "strong": [], "fallback": [] },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 0,
        }),
    );
    assert_eq!(zero_deadline["code"], "invalid_params", "{zero_deadline}");
    let empty_models = client.error(
        "model.enabled.set",
        json!({ "provider_id": "mock", "models": [] }),
    );
    assert_eq!(empty_models["code"], "invalid_params", "{empty_models}");

    let settings_after = std::fs::read(profile.root().join("config").join("settings.json")).ok();
    assert_eq!(
        settings_before, settings_after,
        "refused commands do not write settings"
    );
    assert_eq!(client.call("provider.list", json!({})), providers_before);
    client.close();
}

#[test]
fn the_saved_auto_model_survives_a_restart() {
    let mock = MockProvider::start(vec![]);
    let profile = profile_with_mock(&mock);
    let (mut client, _) = Client::open(&profile);
    let auto = client.call("model.auto.get", json!({}));
    let saved = client.call(
        "model.auto.set",
        json!({
            "expected_revision": auto["revision"],
            "enabled": false,
            "mode": "tiers",
            "tiers": { "light": [], "standard": [], "strong": [], "fallback": [] },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 400,
        }),
    );
    assert_eq!(saved["enabled"], false, "{saved}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let reloaded = client.call("model.auto.get", json!({}));
    assert_eq!(reloaded, saved, "saved auto model is kept");
    let resumed = client.call(
        "model.auto.set",
        json!({
            "expected_revision": reloaded["revision"],
            "enabled": true,
            "mode": "tiers",
            "tiers": { "light": [], "standard": [], "strong": [], "fallback": [] },
            "rules": [],
            "otherwise": { "kind": "tiers" },
            "deadline_ms": 400,
        }),
    );
    assert_eq!(resumed["enabled"], true, "{resumed}");
    assert_ne!(resumed["revision"], reloaded["revision"]);
    client.close();
}

#[test]
fn a_model_turn_is_recorded_as_a_usage_event() {
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_owned())]);
    // A provider that needs no key, so the v4-only run can call it without the
    // in-memory test credential of the v3 process.
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec(&json!({
            "providers": [{
                "id": "mock",
                "name": "Mock mock",
                "protocol": "openai_chat",
                "base_url": format!("http://127.0.0.1:{}/v1", mock.port),
                "auth": "none",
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
        }))
        .expect("encode catalog"),
    )
    .expect("write catalog");
    let workspace = common::WorkspaceFixture::new(&[("README.md", "demo\n")]);
    // Opening a workspace is still a v3 call; the session and turn are v4.
    let mut opener = common::HostProcess::spawn(&profile);
    opener.initialize();
    let workspace_id = opener.open_workspace(workspace.path());
    assert!(opener.shutdown().success());
    let (mut client, _) = Client::open(&profile);
    let listed = client.call("model.list", json!({}));
    let since = listed["watermark"].clone();
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": since }] }),
    );
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": model_ref("mock", "mock"),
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
    assert_eq!(recorded["provider_id"], "mock", "{recorded}");
    assert_eq!(recorded["model_id"], "mock", "{recorded}");
    assert_eq!(recorded["session_id"], session_id, "{recorded}");
    assert_eq!(recorded["ok"], true, "{recorded}");
    assert_eq!(recorded["caller"], json!({ "kind": "main" }), "{recorded}");
    assert!(
        recorded["usage"]["input_tokens"].as_u64().is_some(),
        "{recorded}"
    );
    client.close();
}
