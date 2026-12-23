//! API v4 over stdio, as the desktop app uses it. The shared scenarios of the
//! contract are in `packages/api-client/test/contract`; here are the parts that
//! need v3 beside v4 or a second run of the host.

mod common;

use std::time::Duration;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::{Value, json};

/// A connection that speaks v4.
struct Client {
    host: HostProcess,
    next_id: u64,
}

impl Client {
    fn open(profile: &ProfileFixture) -> (Self, Value) {
        let mut client = Self {
            host: HostProcess::spawn(profile),
            next_id: 1,
        };
        let hello = client.call(
            "system.handshake",
            json!({ "api_version": 4, "client": { "name": "test", "version": "1" } }),
        );
        (client, hello)
    }

    fn reply(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.host.send(&json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": params,
            "request_id": format!("r{id}"),
        }));
        self.host
            .wait_for(Duration::from_secs(60), |message| message["id"] == id)
            .unwrap_or_else(|| panic!("no reply to {method}"))
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.reply(method, params);
        assert!(reply.get("error").is_none(), "{method}: {reply}");
        reply["result"].take()
    }

    fn error(&mut self, method: &str, params: Value) -> Value {
        let mut reply = self.reply(method, params);
        assert!(reply.get("error").is_some(), "{method}: {reply}");
        reply["error"]["data"].take()
    }

    fn event(&mut self, topic: &str, kind: &str) -> Value {
        self.host
            .wait_for(Duration::from_secs(30), |message| {
                message["method"] == "event"
                    && message["params"]["topic"] == topic
                    && message["params"]["type"] == kind
            })
            .unwrap_or_else(|| panic!("no {kind} on {topic}"))["params"]["data"]
            .take()
    }

    fn close(mut self) {
        self.call("system.shutdown", json!({}));
        let status = self
            .host
            .wait_for_exit(Duration::from_secs(10))
            .expect("the host stops after system.shutdown");
        assert!(status.success(), "{status}");
    }
}

/// Runs one turn over v3 and returns the workspace and the session.
fn talk_over_v3(profile: &ProfileFixture, workspace: &WorkspaceFixture) -> (String, String) {
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    let key = json!({ "provider_id": "mock", "value": "wa-test-key" });
    let saved = host.request("debug/set_test_credential", key);
    assert!(saved.get("error").is_none(), "{saved}");
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    host.prompt(&session_id, "xin chào");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert!(host.shutdown().success());
    (workspace_id, session_id)
}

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
    let added = client.event("notification", "notification.added");
    assert_eq!(added["level"], "error", "{added}");
    assert_eq!(added["workspace_id"], workspace_id, "{added}");
    assert_eq!(added["target"]["type"], "session", "{added}");
    assert_eq!(added["target"]["session_id"], session_id, "{added}");
    assert!(added["body"].is_string(), "{added}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let kept = client.call("notification.list", json!({ "only_unread": true }));
    assert_eq!(kept["items"], json!([added]), "{kept}");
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
