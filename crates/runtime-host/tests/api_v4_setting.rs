//! API v4: settings sections, the topic `setting`, and notifications driven by
//! settings and provider health.

mod common;

use std::time::{Duration, Instant};

use common::v4::Client;
use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn provider_profile(mock: &MockProvider, auth: &str) -> ProfileFixture {
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("catalog").join("models.user.json"),
        serde_json::to_vec(&json!({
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
        }))
        .expect("encode catalog"),
    )
    .expect("write catalog");
    profile
}

fn open_workspace_v3(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> String {
    let mut opener = HostProcess::spawn(profile);
    opener.initialize();
    let workspace_id = opener.open_workspace(workspace.path());
    assert!(opener.shutdown().success());
    workspace_id
}

fn wait_idle(client: &mut Client, session_id: &Value) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        let whole = client.call("session.get", json!({ "session_id": session_id }));
        let active = &whole["session"]["active_turn_id"];
        if active.is_null() {
            return;
        }
        assert!(Instant::now() < deadline, "session still busy: {whole}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn chat(client: &mut Client, session_id: &Value, text: &str) {
    let _ = client.reply(
        "turn.start",
        json!({ "session_id": session_id, "content": [{ "type": "text", "text": text }] }),
    );
}

#[test]
fn setting_get_returns_every_section_and_a_watermark() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let (mut client, hello) = Client::open(&profile);
    let methods: Vec<&str> = hello["methods"]
        .as_array()
        .expect("methods")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(methods.contains(&"setting.get") && methods.contains(&"setting.update"));

    let result = client.call("setting.get", json!({}));
    let setting = &result["setting"];
    for section in [
        "agent",
        "safety",
        "web_search",
        "browser",
        "sandbox",
        "budget",
        "routing",
        "git_ai",
        "memory",
        "lsp",
        "checkpoint",
        "code_graph",
        "context",
        "background",
        "notification",
        "voice",
        "tray",
        "orchestration",
        "trigger",
        "insight",
        "vm",
        "shared_vm",
        "external_agents",
        "acp_agents",
    ] {
        assert!(
            setting.get(section).is_some(),
            "missing {section}: {result}"
        );
    }
    assert!(setting["revision"].as_u64().is_some(), "{result}");
    assert!(result["watermark"].is_object(), "{result}");
    assert_eq!(setting["agent"]["default_execution"], "host", "{result}");
    assert_eq!(setting["agent"]["permission"], "ask_risky", "{result}");
    assert_eq!(setting["agent"]["command_timeout_ms"], 120000, "{result}");
    assert_eq!(setting["safety"]["enabled"], true, "{result}");
    assert_eq!(setting["context"]["profile"], "auto", "{result}");
    assert_eq!(setting["lsp"]["enabled"], true, "{result}");
    assert_eq!(setting["checkpoint"]["keep_turns"], 50, "{result}");
    assert_eq!(setting["voice"]["read_aloud"], false, "{result}");
    assert!(
        setting["voice"]["voice"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    );
    assert_eq!(setting["vm"]["processors"], 2, "{result}");
    assert_eq!(setting["shared_vm"]["disk_gib"], 32, "{result}");
    assert_eq!(setting["routing"]["breaker"]["failures"], 5, "{result}");
    assert_eq!(setting["insight"]["max_items"], 10, "{result}");
    assert_eq!(setting["budget"]["items"], json!([]), "{result}");
    assert_eq!(setting["external_agents"]["items"], json!([]), "{result}");
    assert_eq!(setting["acp_agents"]["items"], json!([]), "{result}");
    client.close();
}

#[test]
fn setting_update_patches_sections_keeps_unknown_keys_and_checks_revision() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let mut initial =
        serde_json::to_value(windagent_runtime_host::base::settings::default_settings())
            .expect("default settings");
    initial["future_key"] = json!({ "keep": true });
    let settings_path = profile.root().join("config").join("settings.json");
    std::fs::write(
        &settings_path,
        serde_json::to_vec_pretty(&initial).expect("encode"),
    )
    .expect("write settings");

    let (mut client, _) = Client::open(&profile);
    let before = client.call("setting.get", json!({}));
    let original = before["setting"].clone();
    let revision = original["revision"].clone();
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "setting", "since": before["watermark"] }] }),
    );

    let mut agent = original["agent"].clone();
    agent["max_steps"] = json!(150);
    agent["command_timeout_ms"] = json!(90000);
    agent["permission"] = json!("read_only");
    let updated = client.call(
        "setting.update",
        json!({
            "expected_revision": revision,
            "agent": agent,
            "voice": { "voice": "Kore", "read_aloud": true },
        }),
    );
    assert_ne!(updated["revision"], revision, "{updated}");
    assert_eq!(updated["agent"]["max_steps"], 150, "{updated}");
    assert_eq!(updated["agent"]["command_timeout_ms"], 90000, "{updated}");
    assert_eq!(updated["agent"]["permission"], "read_only", "{updated}");
    assert_eq!(
        updated["voice"],
        json!({ "voice": "Kore", "read_aloud": true })
    );
    for key in [
        "safety",
        "web_search",
        "browser",
        "sandbox",
        "budget",
        "routing",
        "git_ai",
        "memory",
        "lsp",
        "checkpoint",
        "code_graph",
        "context",
        "background",
        "notification",
        "tray",
        "orchestration",
        "trigger",
        "insight",
        "vm",
        "shared_vm",
        "external_agents",
        "acp_agents",
    ] {
        assert_eq!(updated[key], original[key], "section {key} changed");
    }
    let event = client.event("setting", "setting.updated");
    assert_eq!(event, updated, "event carries the whole object");
    assert_eq!(client.call("setting.get", json!({}))["setting"], updated);

    let raw: Value = serde_json::from_slice(&std::fs::read(&settings_path).expect("read"))
        .expect("raw settings");
    assert_eq!(raw["future_key"], json!({ "keep": true }), "{raw}");
    assert_eq!(raw["host_permission_mode"], "read_only", "{raw}");
    assert_eq!(raw["max_steps"], 150, "{raw}");
    assert_eq!(raw["command_timeout_s"], 90, "{raw}");
    assert_eq!(
        raw["voice"],
        json!({ "voice": "Kore", "read_aloud": true }),
        "{raw}"
    );

    let stale = client.error(
        "setting.update",
        json!({ "expected_revision": revision, "notification": { "needs_decision": false, "failed": true, "done": true } }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], updated["revision"],
        "{stale}"
    );
    let empty_voice = client.error(
        "setting.update",
        json!({
            "expected_revision": updated["revision"],
            "voice": { "voice": "   ", "read_aloud": false },
        }),
    );
    assert_eq!(empty_voice["code"], "invalid_params", "{empty_voice}");
    let bad_port = client.error(
        "setting.update",
        json!({
            "expected_revision": updated["revision"],
            "trigger": {
                "enabled": false,
                "webhook_bind": "127.0.0.1",
                "webhook_port": 70000,
                "webhook_rate_limit_per_min": 60,
                "default_poll_interval_secs": 60,
            },
        }),
    );
    assert_eq!(bad_port["code"], "invalid_params", "{bad_port}");
    let raw_after: Value = serde_json::from_slice(&std::fs::read(&settings_path).expect("read"))
        .expect("raw settings");
    assert_eq!(raw_after, raw, "refused updates do not write the file");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let reloaded = client.call("setting.get", json!({}));
    assert_eq!(reloaded["setting"], updated, "settings survive a restart");
    client.close();
}

#[test]
fn a_failing_provider_warns_once_and_clears_when_it_recovers() {
    let mock = MockProvider::start(vec![MockStep::Error("hỏng".to_owned())]);
    let profile = provider_profile(&mock, "none");
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let workspace_id = open_workspace_v3(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);
    let models = client.call("model.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "model", "since": models["watermark"] }] }),
    );
    let notes = client.call("notification.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "notification", "since": notes["watermark"] }] }),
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

    chat(&mut client, &session_id, "lần một");
    let failed_call = client.event("model", "usage.recorded");
    assert_eq!(failed_call["ok"], false, "{failed_call}");
    // The failed turn leaves its own notification, before or after this one.
    let added = loop {
        let added = client.event("notification", "notification.added");
        if added["target"]["type"] == "provider" {
            break added;
        }
    };
    assert_eq!(added["level"], "warning", "{added}");
    assert_eq!(
        added["target"],
        json!({ "type": "provider", "provider_id": "mock" }),
        "{added}"
    );
    assert_eq!(added["resolved"], false, "{added}");
    wait_idle(&mut client, &session_id);

    mock.set_steps(vec![MockStep::Text("Ổn rồi.".to_owned())]);
    chat(&mut client, &session_id, "lần hai");
    let healthy_call = client.event("model", "usage.recorded");
    assert_eq!(healthy_call["ok"], true, "{healthy_call}");
    let resolved = client.event("notification", "notification.updated");
    assert_eq!(
        resolved["notification_id"], added["notification_id"],
        "{resolved}"
    );
    assert_eq!(resolved["resolved"], true, "{resolved}");
    let listed = client.call("notification.list", json!({}));
    let provider_notes: Vec<&Value> = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|item| item["target"]["type"] == "provider")
        .collect();
    assert_eq!(provider_notes.len(), 1, "{listed}");
    assert_eq!(provider_notes[0]["resolved"], true, "{listed}");
    client.close();
}

#[test]
fn failed_notifications_follow_the_notification_setting() {
    let mock = MockProvider::start(vec![
        MockStep::Error("hỏng".to_owned()),
        MockStep::Error("hỏng nữa".to_owned()),
    ]);
    let profile = provider_profile(&mock, "none");
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let workspace_id = open_workspace_v3(&profile, &workspace);
    let (mut client, _) = Client::open(&profile);
    let current = client.call("setting.get", json!({}));
    let updated = client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "notification": { "needs_decision": true, "failed": false, "done": true },
        }),
    );
    assert_eq!(updated["notification"]["failed"], false, "{updated}");
    let notes = client.call("notification.list", json!({}));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "notification", "since": notes["watermark"] }] }),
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

    chat(&mut client, &session_id, "lần một");
    let added = client.event("notification", "notification.added");
    assert_eq!(added["level"], "warning", "{added}");
    wait_idle(&mut client, &session_id);
    let listed = client.call("notification.list", json!({}));
    assert!(
        listed["items"]
            .as_array()
            .expect("items")
            .iter()
            .all(|item| item["target"]["type"] != "session"),
        "no session error while failed notifications are off: {listed}"
    );

    let current = client.call("setting.get", json!({}));
    client.call(
        "setting.update",
        json!({
            "expected_revision": current["setting"]["revision"],
            "notification": { "needs_decision": true, "failed": true, "done": true },
        }),
    );
    chat(&mut client, &session_id, "lần hai");
    let session_notice = loop {
        let event = client.event("notification", "notification.added");
        if event["target"]["type"] == "session" {
            break event;
        }
    };
    assert_eq!(session_notice["level"], "error", "{session_notice}");
    assert_eq!(
        session_notice["target"]["session_id"], session_id,
        "{session_notice}"
    );
    wait_idle(&mut client, &session_id);
    client.close();
}

#[test]
fn m2_settings_validation_rejects_out_of_range_values() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);
    let initial = client.call("setting.get", json!({}));
    let revision = initial["setting"]["revision"].clone();

    let rejected = client.error(
        "setting.update",
        json!({
            "expected_revision": revision,
            "budget": {
                "items": [{
                    "budget_id": "daily",
                    "scope": "total",
                    "period": "day",
                    "limit_usd": "-1",
                }]
            }
        }),
    );
    assert_eq!(rejected["code"], "invalid_params", "{rejected}");

    let rejected = client.error(
        "setting.update",
        json!({
            "expected_revision": revision,
            "budget": {
                "items": [{
                    "budget_id": "eng",
                    "scope": "department",
                    "period": "day",
                    "limit_usd": "5",
                }]
            }
        }),
    );
    assert_eq!(rejected["code"], "invalid_params", "{rejected}");
    assert!(
        rejected["message"]
            .as_str()
            .is_some_and(|message| message.contains("scope_id")),
        "{rejected}"
    );

    let rejected = client.error(
        "setting.update",
        json!({
            "expected_revision": revision,
            "browser": { "enabled": true, "max_steps": 201 },
        }),
    );
    assert_eq!(rejected["code"], "invalid_params", "{rejected}");

    let accepted = client.call(
        "setting.update",
        json!({
            "expected_revision": revision,
            "budget": {
                "items": [{
                    "budget_id": "daily",
                    "scope": "total",
                    "period": "day",
                    "limit_usd": "5.25",
                }]
            },
            "browser": { "enabled": true, "max_steps": 40 },
        }),
    );
    assert_eq!(
        accepted["budget"]["items"][0]["limit_usd"], "5.25",
        "{accepted}"
    );
    assert_eq!(accepted["browser"]["max_steps"], 40, "{accepted}");
    client.close();
}

#[test]
fn m1_settings_file_on_disk_loads_with_defaults() {
    let profile = ProfileFixture::new();
    std::fs::write(
        profile.root().join("config").join("settings.json"),
        r#"{
            "default_model": { "provider_id": "nvidia", "model_id": "minimax" },
            "summary_model": { "provider_id": "nvidia", "model_id": "minimax" },
            "max_steps": 120,
            "command_timeout_s": 90,
            "external_agents": [{ "agent": "codex", "enabled": true }],
            "acp_agents": []
        }"#,
    )
    .expect("write M1 settings");

    let (mut client, _) = Client::open(&profile);
    let response = client.call("setting.get", json!({}));
    let setting = &response["setting"];
    assert_eq!(setting["agent"]["max_steps"], 120, "{response}");
    assert_eq!(setting["agent"]["command_timeout_ms"], 90_000, "{response}");
    assert_eq!(
        setting["agent"]["default_model"],
        json!({ "provider_id": "nvidia", "model_id": "minimax" }),
        "{response}"
    );
    assert_eq!(
        setting["agent"]["summary_model"],
        json!({ "provider_id": "nvidia", "model_id": "minimax" }),
        "{response}"
    );
    assert_eq!(setting["budget"]["items"], json!([]), "{response}");
    assert_eq!(setting["routing"]["free_first"], true, "{response}");
    assert_eq!(setting["routing"]["breaker"]["failures"], 5, "{response}");
    assert_eq!(setting["browser"]["enabled"], true, "{response}");
    assert_eq!(setting["browser"]["max_steps"], 30, "{response}");
    assert_eq!(setting["sandbox"]["mode"], "restricted", "{response}");
    assert_eq!(setting["lsp"]["enabled"], true, "{response}");
    assert_eq!(setting["checkpoint"]["keep_turns"], 50, "{response}");
    assert_eq!(setting["background"]["max_parallel_runs"], 6, "{response}");
    assert_eq!(
        setting["background"]["per_run_max_tokens"], 2_000_000,
        "{response}"
    );
    assert_eq!(setting["acp_agents"]["items"], json!([]), "{response}");
    assert_eq!(
        setting["external_agents"]["items"][0]["agent"], "codex",
        "{response}"
    );
    assert_eq!(
        setting["external_agents"]["items"][0]["enabled"], true,
        "{response}"
    );
    assert!(
        setting["external_agents"]["items"][0]
            .get("model_ref")
            .is_none_or(Value::is_null),
        "{response}"
    );
    client.close();
}
