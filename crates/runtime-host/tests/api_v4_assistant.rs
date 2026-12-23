//! `assistant.*` và `voice.call.*` trên host thật.

mod common;

use common::v4::Client;
use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn create_session(profile: &ProfileFixture) -> (String, WorkspaceFixture) {
    let mock = MockProvider::start(vec![MockStep::Text("Chào.".to_owned())]);
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    assert!(host.shutdown().success());
    (session_id, workspace)
}

fn has_method(hello: &Value, name: &str) -> bool {
    hello["methods"]
        .as_array()
        .is_some_and(|methods| methods.iter().any(|method| method == name))
}

#[test]
fn assistant_status_mode_and_errors_work() {
    let profile = ProfileFixture::new();
    let (mut client, hello) = Client::open(&profile);
    for method in [
        "assistant.status",
        "assistant.history.list",
        "assistant.mode.set",
        "assistant.confirm",
        "voice.call.start",
        "voice.call.stop",
        "voice.call.get",
    ] {
        assert!(has_method(&hello, method), "missing {method}: {hello}");
    }
    let status = client.call("assistant.status", json!({}));
    assert_eq!(status["status"]["state"], "idle", "{status}");
    assert!(status["watermark"]["seq"].as_u64().is_some(), "{status}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "assistant", "since": status["watermark"] }] }),
    );
    let changed = client.call("assistant.mode.set", json!({ "mode": "guide" }));
    assert_eq!(changed["mode"], "guide", "{changed}");
    let event = client.event("assistant", "status.changed");
    assert_eq!(event["mode"], "guide", "{event}");
    let status = client.call("assistant.status", json!({}));
    assert_eq!(status["status"]["mode"], "guide", "{status}");

    let history = client.call("assistant.history.list", json!({}));
    assert!(history["items"].is_array(), "{history}");
    assert!(history["watermark"]["seq"].as_u64().is_some(), "{history}");

    let expired = client.error(
        "assistant.confirm",
        json!({ "confirm_id": "không-có", "approved": true }),
    );
    assert_eq!(expired["code"], "approval_expired", "{expired}");

    let unsupported = client.error(
        "assistant.config.set",
        json!({ "model_id": "gemini-other" }),
    );
    assert_eq!(unsupported["code"], "unsupported", "{unsupported}");
    assert_eq!(unsupported["details"]["field"], "model_id", "{unsupported}");
    client.close();
}

#[test]
fn a_voice_call_holds_the_microphone_and_stops_cleanly() {
    let profile = ProfileFixture::new();
    let (session_id, _workspace) = create_session(&profile);
    let (mut client, _) = Client::open(&profile);
    let before = client.call("voice.call.get", json!({}));
    assert!(before["active"].is_null(), "{before}");
    assert!(before["paused"].is_null(), "{before}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": "voice", "since": before["watermark"] }] }),
    );
    let started = client.call(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": session_id } }),
    );
    let call = &started["call"];
    assert_eq!(call["target"]["kind"], "session", "{started}");
    assert_eq!(call["target"]["session_id"], session_id, "{started}");
    assert_eq!(call["state"], "connecting", "{started}");
    let call_id = call["call_id"].as_str().expect("call id").to_owned();
    assert!(
        started["audio"]["url"]
            .as_str()
            .is_some_and(|url| url.starts_with("ws://127.0.0.1:")),
        "{started}"
    );
    let event = client.event("voice", "call.updated");
    assert_eq!(event["call_id"], call_id, "{event}");
    let current = client.call("voice.call.get", json!({}));
    assert_eq!(current["active"]["call_id"], call_id, "{current}");
    assert!(current["paused"].is_null(), "{current}");

    let stopped = client.call("voice.call.stop", json!({ "call_id": call_id }));
    assert_eq!(stopped, json!({}), "{stopped}");
    let current = client.call("voice.call.get", json!({}));
    assert!(current["active"].is_null(), "{current}");
    client.call("voice.call.stop", json!({ "call_id": call_id }));

    let missing = client.error(
        "voice.call.start",
        json!({ "target": { "kind": "session", "session_id": "không-có" } }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    client.close();
}
