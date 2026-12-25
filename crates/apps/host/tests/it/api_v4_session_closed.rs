//! A background run closes its session as soon as its turn ends, often before
//! the interface has been told everything the turn did.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::json;
use windagent_session_api::ContentBlock;

#[test]
fn an_open_history_keeps_the_end_of_a_session_that_was_closed() {
    let mock = MockProvider::start(vec![MockStep::Text("câu trả lời cuối".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let mut client = Client::in_process(&profile);
    let workspace_id = client.open_workspace(workspace.path());
    let created = client.call(
        "session.create",
        json!({
            "workspace_id": workspace_id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
            "mode": "normal",
            "execution": "host"
        }),
    );
    let id = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_string();
    let get = json!({ "session_id": id, "limit": 200 });
    client.call("session.get", get.clone());

    // Closing the session first is the order that a loaded machine produces.
    let state = Arc::clone(&client.host.state);
    let actor = state.session(&id.as_str().into()).expect("open session");
    state.unregister_session(actor.session.id());
    client.host.runtime.block_on(async {
        let text = "xin chào".to_string();
        let turn = actor
            .session
            .prompt(vec![ContentBlock::Text { text }], None)
            .await
            .expect("prompt");
        actor
            .session
            .run_turn(&turn, Arc::clone(&state.gateway))
            .await
            .expect("turn");
        // Like a background run, so that the host still finds the session.
        while !actor.index_now().await {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    });

    let shown = client.call("session.get", get);
    let items = shown["items"].to_string();
    assert!(items.contains("xin chào"), "{shown}");
    assert!(items.contains("câu trả lời cuối"), "{shown}");
    assert_eq!(shown["turns"][0]["state"], "completed", "{shown}");
    assert!(shown["session"]["active_turn_id"].is_null(), "{shown}");
    client.close();
}
