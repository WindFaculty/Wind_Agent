use crate::common;

use std::time::{Duration, Instant};

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::json;

fn wait_for_checkpoint(
    client: &mut Client,
    workspace_id: &str,
    session_id: &str,
    turn_id: &str,
    kind: &str,
) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    let checkpoint_id = loop {
        let listed = client.call("checkpoint.list", json!({ "workspace_id": workspace_id }));
        let found = listed["items"]
            .as_array()
            .expect("checkpoints")
            .iter()
            .find(|item| item["turn_id"] == turn_id && item["kind"] == kind)
            .and_then(|item| item["checkpoint_id"].as_str())
            .map(str::to_owned);
        if let Some(id) = found {
            break id;
        }
        assert!(
            Instant::now() < deadline,
            "checkpoint {kind} for {turn_id} missing: {listed}"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    let topic = format!("session:{session_id}");
    client.event_where_within(&topic, "item.added", Duration::from_secs(30), |data| {
        data["body"]["type"] == "checkpoint" && data["body"]["checkpoint_id"] == checkpoint_id
    });
    checkpoint_id
}

#[test]
fn rpc_end_to_end_turn_capture_diff_and_multi_rewind() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("a.txt", "v0\n")]);
    let provider = MockProvider::start(vec![
        // Turn 1: read a.txt, pause for permission, overwrite a.txt -> v1, reply.
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "a.txt" }))]),
        MockStep::ToolCalls(vec![tool(
            "run_command",
            json!({ "command": "npm install --help" }),
        )]),
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "a.txt" }))]),
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "a.txt", "content": "v1\n" }),
        )]),
        MockStep::Text("turn 1 done".to_string()),
        // Turn 2: create b.txt -> b1, reply.
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "b.txt", "content": "b1\n" }),
        )]),
        MockStep::Text("turn 2 done".to_string()),
    ]);
    profile.write_catalog(&[("mock".to_string(), provider.port)]);

    let (mut client, _) = Client::open(&profile);
    client.store_key("mock", "test-key");
    let ws_id = client.open_workspace(workspace.path());
    let session_id = client.new_session(&ws_id, "mock");
    let session_topic = format!("session:{session_id}");
    client.subscribe(&[&session_topic, "approval"]);

    // Turn 1
    let turn1 = client.prompt(&session_id, "write v1");
    let permission = client.event_where_within(
        "approval",
        "approval.requested",
        Duration::from_secs(30),
        |data| data["source"]["session_id"] == session_id,
    );
    let cp_t1_start = wait_for_checkpoint(&mut client, &ws_id, &session_id, &turn1, "turn_start");
    workspace.write("a.txt", "changed before first edit\n");
    client.call(
        "approval.decide",
        json!({
            "approval_id": permission["approval_id"],
            "decision": "deny",
        }),
    );
    let done1 = client.wait_for_turn_end(&session_id, &turn1, Duration::from_secs(30));
    assert_eq!(done1["state"], "completed", "{done1}");
    assert_eq!(workspace.read("a.txt"), b"v1\n");

    // Turn 2
    let turn2 = client.prompt(&session_id, "write b1");
    let done2 = client.wait_for_turn_end(&session_id, &turn2, Duration::from_secs(30));
    assert_eq!(done2["state"], "completed", "{done2}");
    assert_eq!(workspace.read("b.txt"), b"b1\n");
    wait_for_checkpoint(&mut client, &ws_id, &session_id, &turn2, "turn_end");

    // Verify checkpoint items were emitted for Turn 1 and Turn 2.
    let cp_notifications: Vec<_> = client
        .topic_events(&session_topic)
        .into_iter()
        .filter(|event| {
            event["type"] == "item.added" && event["data"]["body"]["type"] == "checkpoint"
        })
        .collect();
    assert_eq!(
        cp_notifications.len(),
        4,
        "expected 4 checkpoint items: {cp_notifications:?}"
    );

    // checkpoint.list returns 4 checkpoints (turn1 start/end, turn2 start/end).
    let list = client.call("checkpoint.list", json!({ "workspace_id": ws_id }));
    let cps = list["items"].as_array().expect("checkpoints array");
    assert_eq!(cps.len(), 4, "expected 4 checkpoints: {list}");
    let cp_t1_end = cps
        .iter()
        .find(|c| c["turn_id"] == turn1 && c["kind"] == "turn_end")
        .expect("t1 end")["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_string();
    let cp_t2_end = cps
        .iter()
        .find(|c| c["turn_id"] == turn2 && c["kind"] == "turn_end")
        .expect("t2 end")["checkpoint_id"]
        .as_str()
        .unwrap()
        .to_string();

    // checkpoint.diff on turn2 end defaults to turn2 start -> shows b.txt created.
    let diff = client.call(
        "checkpoint.diff",
        json!({ "workspace_id": ws_id, "checkpoint_id": cp_t2_end }),
    );
    assert_eq!(diff["files"].as_array().unwrap().len(), 1);
    assert_eq!(diff["files"][0]["path"], "b.txt");
    assert_eq!(diff["files"][0]["kind"], "created");

    // checkpoint.restore scope=both back to turn1 end: b.txt deleted, conversation rewound.
    let restore1 = client.call(
        "checkpoint.restore",
        json!({
            "workspace_id": ws_id,
            "checkpoint_id": cp_t1_end,
            "scope": "both",
            "session_id": session_id,
        }),
    );
    assert!(restore1["rescue_checkpoint_id"].as_str().is_some());
    assert!(restore1["cutoff_seq"].as_u64().is_some());
    assert!(!workspace.path().join("b.txt").exists());

    // Continue with Turn 3; verify Turn 2 is absent from model request history!
    provider.set_steps(vec![MockStep::Text("turn 3 done".to_string())]);
    let turn3 = client.prompt(&session_id, "after rewind");
    let done3 = client.wait_for_turn_end(&session_id, &turn3, Duration::from_secs(30));
    assert_eq!(done3["state"], "completed", "{done3}");

    let req3 = provider.requests().last().cloned().expect("turn 3 request");
    let req3_str = req3.to_string();
    assert!(req3_str.contains("write v1"), "{req3_str}");
    assert!(req3_str.contains("after rewind"), "{req3_str}");
    assert!(
        !req3_str.contains("write b1") && !req3_str.contains("turn 2 done"),
        "rewound turn 2 leaked into turn 3 context: {req3_str}"
    );
    wait_for_checkpoint(&mut client, &ws_id, &session_id, &turn3, "turn_end");

    client.call(
        "checkpoint.restore",
        json!({
            "workspace_id": ws_id,
            "checkpoint_id": cp_t1_start,
            "scope": "files",
            "files": ["a.txt"],
        }),
    );
    assert_eq!(workspace.read("a.txt"), b"v0\n");

    for id in [
        "missing-workspace",
        "../unknown-workspace",
        r"..\unknown-workspace",
    ] {
        let err = client.error("checkpoint.list", json!({"workspace_id": id}));
        assert_eq!(err["code"], "not_found", "{err}");
    }

    // A checkpoint from another workspace is not found.
    let ws2_dir = WorkspaceFixture::new(&[]);
    let ws2_id = client.open_workspace(ws2_dir.path());
    let err = client.error(
        "checkpoint.restore",
        json!({
            "workspace_id": ws2_id,
            "checkpoint_id": cp_t1_end,
            "scope": "both",
            "session_id": session_id,
        }),
    );
    assert_eq!(err["code"], "not_found", "{err}");

    // Once the checkpoint exists in workspace 2, a workspace 1 session is invalid.
    let session2 = client.new_session(&ws2_id, "mock");
    provider.set_steps(vec![MockStep::Text("workspace 2".to_string())]);
    let done_ws2 = client.talk(&session2, "create a checkpoint here");
    assert_eq!(done_ws2["state"], "completed", "{done_ws2}");
    let ws2_turn = done_ws2["turn_id"]
        .as_str()
        .expect("ws2 turn id")
        .to_string();
    let ws2_checkpoint =
        wait_for_checkpoint(&mut client, &ws2_id, &session2, &ws2_turn, "turn_end");
    let err = client.error(
        "checkpoint.restore",
        json!({
            "workspace_id": ws2_id,
            "checkpoint_id": ws2_checkpoint,
            "scope": "both",
            "session_id": session_id,
        }),
    );
    assert_eq!(err["code"], "invalid_params", "{err}");

    // Validate `files` with scope=both is rejected with invalid_params.
    let err_files = client.error(
        "checkpoint.restore",
        json!({
            "workspace_id": ws_id,
            "checkpoint_id": cp_t1_end,
            "scope": "both",
            "session_id": session_id,
            "files": ["a.txt"],
        }),
    );
    assert_eq!(err_files["code"], "invalid_params", "{err_files}");

    client.close();
}
