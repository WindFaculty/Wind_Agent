//! API v4 over stdio, as the desktop app uses it. The shared scenarios of the
//! contract are in `packages/api-client/test/contract`; here are the parts that
//! need v3 beside v4 or a second run of the host.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::v4::{Client, talk_over_v3};
use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};

#[test]
fn a_session_from_v3_is_read_changed_and_deleted_over_v4() {
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_owned())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (workspace_id, session_id) = talk_over_v3(&profile, &workspace);

    let (mut client, hello) = Client::open(&profile);
    assert_eq!(hello["api_version"], 4);
    let methods = hello["methods"].as_array().expect("methods");
    assert!(methods.contains(&json!("turn.start")), "{hello}");

    let listed = client.call("session.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(listed["items"][0]["session_id"], session_id, "{listed}");
    assert_eq!(
        listed["items"][0]["last_turn_state"], "completed",
        "{listed}"
    );

    let whole = client.call("session.get", json!({ "session_id": session_id }));
    let texts: Vec<_> = whole["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter(|item| item["body"]["type"] == "assistant_message")
        .map(|item| item["body"]["text"].clone())
        .collect();
    assert_eq!(texts, [json!("Chào bạn.")], "{whole}");
    assert_eq!(whole["turns"][0]["state"], "completed", "{whole}");

    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "sessions", "since": listed["watermark"] }] }),
    );
    let renamed = client.call(
        "session.rename",
        json!({ "session_id": session_id, "title": "Tên mới" }),
    );
    assert_eq!(renamed["title"], "Tên mới");
    assert_eq!(
        client.event("sessions", "session.updated")["title"],
        "Tên mới"
    );
    client.close();

    let (mut client, second) = Client::open(&profile);
    assert_eq!(hello["build_id"], second["build_id"]);
    let whole = client.call("session.get", json!({ "session_id": session_id }));
    assert_eq!(whole["session"]["title"], "Tên mới", "{whole}");
    let listed = client.call("session.list", json!({ "workspace_id": workspace_id }));
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "sessions", "since": listed["watermark"] }] }),
    );
    client.call("session.delete", json!({ "session_id": session_id }));
    let deleted = client.event("sessions", "session.deleted");
    assert_eq!(deleted["session_id"], session_id);
    assert_eq!(deleted["workspace_id"], workspace_id);
    let gone = client.error("session.get", json!({ "session_id": session_id }));
    assert_eq!(gone["code"], "not_found", "{gone}");
    client.close();
}

#[test]
fn a_read_only_session_refuses_changes_and_stays_so_after_a_restart() {
    let write = tool(
        "write_file",
        json!({ "path": "new.txt", "content": "không được ghi" }),
    );
    let mock = MockProvider::start(vec![
        MockStep::Text("Chào bạn.".to_owned()),
        MockStep::ToolCalls(vec![write]),
        MockStep::Text("Không ghi được.".to_owned()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (workspace_id, session_id) = talk_over_v3(&profile, &workspace);

    let (mut client, _) = Client::open(&profile);
    let changed = client.call(
        "session.config.set",
        json!({ "session_id": session_id, "permission": "read_only", "max_workers": 2 }),
    );
    assert_eq!(changed["permission"], "read_only", "{changed}");
    client.close();

    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let key = json!({ "provider_id": "mock", "value": "wa-test-key" });
    host.request("debug/set_test_credential", key);
    host.prompt(&session_id, "ghi tệp mới");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert!(host.shutdown().success());
    assert!(!workspace.path().join("new.txt").exists());

    let (mut client, _) = Client::open(&profile);
    // The list reads a session that is not open; the snapshot opens it.
    let listed = client.call("session.list", json!({ "workspace_id": workspace_id }));
    let whole = client.call("session.get", json!({ "session_id": session_id }));
    for session in [&listed["items"][0], &whole["session"]] {
        assert_eq!(session["permission"], "read_only", "{session}");
        assert_eq!(session["max_workers"], 2, "{session}");
    }
    assert!(whole.to_string().contains("chỉ được đọc"), "{whole}");
    client.close();
}

#[test]
fn a_failed_turn_is_notified_once_and_kept_after_a_restart() {
    let mock = MockProvider::start(vec![MockStep::Text("Chào bạn.".to_owned())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (workspace_id, session_id) = talk_over_v3(&profile, &workspace);

    // This host run has no key for the provider, so the turn fails.
    let (mut client, _) = Client::open(&profile);
    let empty = client.call("notification.list", json!({}));
    assert_eq!(empty["items"], json!([]), "{empty}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "notification", "since": empty["watermark"] }] }),
    );
    let text = json!([{ "type": "text", "text": "chào lại" }]);
    let params = json!({ "session_id": session_id, "content": text });
    client.call("turn.start", params);
    // The provider lacks a key, so a provider warning is added beside the
    // turn's own error notification.
    let added = loop {
        let event = client.event("notification", "notification.added");
        if event["target"]["type"] == "session" {
            break event;
        }
    };
    assert_eq!(added["level"], "error", "{added}");
    assert_eq!(added["workspace_id"], workspace_id, "{added}");
    assert_eq!(added["target"]["type"], "session", "{added}");
    assert_eq!(added["target"]["session_id"], session_id, "{added}");
    assert!(added["body"].is_string(), "{added}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let kept = client.call("notification.list", json!({ "only_unread": true }));
    let kept_item = kept["items"]
        .as_array()
        .expect("kept items")
        .iter()
        .find(|item| item["notification_id"] == added["notification_id"])
        .unwrap_or_else(|| panic!("turn notification not kept: {kept}"));
    assert_eq!(kept_item, &added, "{kept}");
    let read = client.call("notification.read", json!({}));
    assert_eq!(read["unread_count"], 0, "{read}");
    client.close();
}

#[test]
fn a_new_session_starts_with_the_permission_and_limit_it_was_given() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    assert!(host.shutdown().success());

    let (mut client, _) = Client::open(&profile);
    let mut params = json!({
        "workspace_id": workspace_id,
        "model_ref": { "provider_id": "mock", "model_id": "mock" },
        "execution": "host", "permission": "read_only", "max_workers": 0,
    });
    let refused = client.error("session.create", params.clone());
    assert_eq!(refused["code"], "invalid_params", "{refused}");
    let listed = client.call("session.list", json!({ "workspace_id": workspace_id }));
    assert_eq!(listed["items"], json!([]), "{listed}");

    params["max_workers"] = json!(3);
    let created = client.call("session.create", params);
    assert_eq!(created["session"]["permission"], "read_only", "{created}");
    assert_eq!(created["session"]["max_workers"], 3, "{created}");
    assert!(
        created["session"].get("title").is_none_or(Value::is_null),
        "{created}"
    );
    let opened = client.call(
        "session.config.set",
        json!({ "session_id": created["session"]["session_id"], "permission": "auto" }),
    );
    assert_eq!(opened["permission"], "auto", "{opened}");
    assert_eq!(opened["max_workers"], 3, "{opened}");

    let bad = client.error(
        "session.list",
        json!({ "workspace_id": workspace_id, "cursor": "không phải" }),
    );
    assert_eq!(bad["code"], "invalid_params", "{bad}");
    client.close();
}

fn find_session_log(dir: &Path, session_id: &str) -> Option<PathBuf> {
    let file_name = format!("{session_id}.jsonl");
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.file_name().and_then(|name| name.to_str()) == Some(file_name.as_str()) {
                return Some(path);
            }
        }
    }
    None
}

fn mode_changed_payloads(profile: &ProfileFixture, session_id: &str) -> Vec<Value> {
    let log_path = find_session_log(&profile.root().join("data-v4").join("sessions"), session_id)
        .expect("session log file");
    let raw = std::fs::read_to_string(&log_path).expect("read session log");
    raw.lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["type"] == "mode_changed")
        .map(|record| record["payload"].clone())
        .collect()
}

#[test]
fn session_new_optional_mode_round_trips_and_defaults_to_normal() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let auto_model = json!({ "provider_id": "auto", "model_id": "auto" });

    let (ws_id, default_id, normal_id, plan_id, spec_id) = {
        let (mut client, _) = Client::open(&profile);
        let ws_id = client.open_workspace(workspace.path());

        // 1. Omitted mode -> defaults to normal, persists no mode_changed.
        let res = client.call(
            "session.create",
            json!({ "workspace_id": ws_id, "model_ref": auto_model }),
        );
        let default_id = res["session"]["session_id"]
            .as_str()
            .expect("default session_id")
            .to_string();
        assert_eq!(res["session"]["mode"], "normal", "{res}");
        let loaded = client.call("session.get", json!({ "session_id": default_id }));
        assert_eq!(loaded["session"]["mode"], "normal", "{loaded}");
        assert_eq!(loaded["items"], json!([]), "{loaded}");

        // 2. Explicit mode = "normal" -> same default behaviour.
        let res = client.call(
            "session.create",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "normal" }),
        );
        let normal_id = res["session"]["session_id"]
            .as_str()
            .expect("normal session_id")
            .to_string();
        assert_eq!(res["session"]["mode"], "normal", "{res}");
        let loaded = client.call("session.get", json!({ "session_id": normal_id }));
        assert_eq!(loaded["session"]["mode"], "normal", "{loaded}");
        assert_eq!(loaded["items"], json!([]), "{loaded}");

        // 3. mode = "plan" -> persists mode_changed (normal -> plan, user).
        let res = client.call(
            "session.create",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "plan" }),
        );
        let plan_id = res["session"]["session_id"]
            .as_str()
            .expect("plan session_id")
            .to_string();
        assert_eq!(res["session"]["mode"], "plan", "{res}");
        let loaded = client.call("session.get", json!({ "session_id": plan_id }));
        assert_eq!(loaded["session"]["mode"], "plan", "{loaded}");

        // 4. mode = "spec" -> persists mode_changed (normal -> spec, user).
        let res = client.call(
            "session.create",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "spec" }),
        );
        let spec_id = res["session"]["session_id"]
            .as_str()
            .expect("spec session_id")
            .to_string();
        assert_eq!(res["session"]["mode"], "spec", "{res}");
        let loaded = client.call("session.get", json!({ "session_id": spec_id }));
        assert_eq!(loaded["session"]["mode"], "spec", "{loaded}");

        // 5. Invalid mode is rejected with invalid_params.
        let bad = client.error(
            "session.create",
            json!({ "workspace_id": ws_id, "model_ref": auto_model, "mode": "bogus" }),
        );
        assert_eq!(bad["code"], "invalid_params", "{bad}");

        client.close();
        (ws_id, default_id, normal_id, plan_id, spec_id)
    };

    assert_eq!(
        mode_changed_payloads(&profile, &default_id),
        Vec::<Value>::new()
    );
    assert_eq!(
        mode_changed_payloads(&profile, &normal_id),
        Vec::<Value>::new()
    );
    assert_eq!(
        mode_changed_payloads(&profile, &plan_id),
        vec![json!({
            "mode": "plan",
            "previous_mode": "normal",
            "source": "user",
        })]
    );
    assert_eq!(
        mode_changed_payloads(&profile, &spec_id),
        vec![json!({
            "mode": "spec",
            "previous_mode": "normal",
            "source": "user",
        })]
    );

    // Restart the host and verify persisted modes survive reload (both unloaded list and get).
    let (mut restarted, _) = Client::open(&profile);
    restarted.open_workspace(workspace.path());

    let listed = restarted.call("session.list", json!({ "workspace_id": ws_id }));
    let items = listed["items"].as_array().expect("session list items");
    let listed_mode = |id: &str| {
        items
            .iter()
            .find(|item| item["session_id"] == id)
            .unwrap_or_else(|| panic!("session {id} missing from {listed}"))["mode"]
            .clone()
    };
    assert_eq!(listed_mode(&default_id), "normal");
    assert_eq!(listed_mode(&normal_id), "normal");
    assert_eq!(listed_mode(&plan_id), "plan");
    assert_eq!(listed_mode(&spec_id), "spec");

    for (id, expected) in [
        (&default_id, "normal"),
        (&normal_id, "normal"),
        (&plan_id, "plan"),
        (&spec_id, "spec"),
    ] {
        let reloaded = restarted.call("session.get", json!({ "session_id": id }));
        assert_eq!(reloaded["session"]["mode"], expected, "{reloaded}");
        assert_eq!(reloaded["items"], json!([]), "{reloaded}");
    }

    restarted.close();
}
