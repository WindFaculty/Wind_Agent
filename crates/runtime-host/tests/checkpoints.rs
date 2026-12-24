mod common;

use std::time::Duration;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture, tool};
use serde_json::json;

fn init_host_with_checkpoint_cap(host: &mut HostProcess) {
    let response = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "checkpoint-test", "version": "0.1.0" },
            "requested_capabilities": [
                "workspace", "fs", "session", "permission", "changeset",
                "models", "credentials", "usage", "settings", "agents", "blob",
                "checkpoint"
            ],
        }),
    );
    assert!(
        response.get("error").is_none(),
        "initialize failed: {response}"
    );
}

fn wait_for_checkpoint(host: &mut HostProcess, session: &str, turn: &str, kind: &str) -> String {
    let event = host
        .wait_for_session_update(session, Duration::from_secs(30), |update| {
            update["type"] == "checkpoint_created"
                && update["turn_id"] == turn
                && update["kind"] == kind
        })
        .expect("checkpoint_created");
    event["params"]["update"]["checkpoint_id"]
        .as_str()
        .expect("checkpoint id")
        .to_string()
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

    let mut host = HostProcess::spawn(&profile);
    init_host_with_checkpoint_cap(&mut host);
    let cred_res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": "mock", "value": "test-key" }),
    );
    assert!(
        cred_res.get("error").is_none(),
        "set_test_credential: {cred_res}"
    );
    let ws_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&ws_id, "mock");

    // Turn 1
    let turn1 = host.prompt(&session_id, "write v1");
    let request = host
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "permission_requested"
        })
        .expect("permission before the first edit");
    let cp_t1_start = wait_for_checkpoint(&mut host, &session_id, &turn1, "turn_start");
    workspace.write("a.txt", "changed before first edit\n");
    let permission = &request["params"]["update"];
    host.try_request(
        "permission/respond",
        json!({
            "request_id": permission["request_id"],
            "approval_token": permission["approval_token"],
            "decision": "deny",
        }),
    )
    .expect("deny the command without executing it");
    let done1 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(done1["params"]["update"]["state"], "completed");
    assert_eq!(workspace.read("a.txt"), b"v1\n");

    // Turn 2
    let turn2 = host.prompt(&session_id, "write b1");
    let done2 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(done2["params"]["update"]["state"], "completed");
    assert_eq!(workspace.read("b.txt"), b"b1\n");
    wait_for_checkpoint(&mut host, &session_id, &turn2, "turn_end");

    // Verify CheckpointCreated notifications were emitted for Turn 1 and Turn 2.
    let cp_notifications: Vec<_> = host
        .session_updates(&session_id)
        .into_iter()
        .filter(|u| u["update"]["type"] == "checkpoint_created")
        .collect();
    assert_eq!(
        cp_notifications.len(),
        4,
        "expected 4 CheckpointCreated updates: {cp_notifications:?}"
    );

    // checkpoint/list returns 4 checkpoints (turn1 start/end, turn2 start/end).
    let list = host
        .try_request("checkpoint/list", json!({ "workspace_id": ws_id }))
        .expect("checkpoint/list");
    let cps = list["checkpoints"].as_array().expect("checkpoints array");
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

    // checkpoint/diff on turn2 end defaults to turn2 start -> shows b.txt added.
    let diff = host
        .try_request(
            "checkpoint/diff",
            json!({ "workspace_id": ws_id, "checkpoint_id": cp_t2_end }),
        )
        .expect("checkpoint/diff");
    assert_eq!(diff["files"].as_array().unwrap().len(), 1);
    assert_eq!(diff["files"][0]["path"], "b.txt");
    assert_eq!(diff["files"][0]["status"], "added");

    // checkpoint/restore scope=both back to turn1 end: b.txt deleted, conversation rewound.
    let restore1 = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws_id,
                "checkpoint_id": cp_t1_end,
                "scope": "both",
                "session_id": session_id,
            }),
        )
        .expect("checkpoint/restore");
    assert!(restore1["rescue_checkpoint_id"].as_str().is_some());
    assert!(restore1["cutoff_seq"].as_u64().is_some());
    assert!(!workspace.path().join("b.txt").exists());

    // Continue with Turn 3; verify Turn 2 is absent from model request history!
    provider.set_steps(vec![MockStep::Text("turn 3 done".to_string())]);
    let turn3 = host.prompt(&session_id, "after rewind");
    let done3 = host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert_eq!(done3["params"]["update"]["state"], "completed");

    let req3 = provider.requests().last().cloned().expect("turn 3 request");
    let req3_str = req3.to_string();
    assert!(req3_str.contains("write v1"), "{req3_str}");
    assert!(req3_str.contains("after rewind"), "{req3_str}");
    assert!(
        !req3_str.contains("write b1") && !req3_str.contains("turn 2 done"),
        "rewound turn 2 leaked into turn 3 context: {req3_str}"
    );
    wait_for_checkpoint(&mut host, &session_id, &turn3, "turn_end");

    host.try_request(
        "checkpoint/restore",
        json!({
            "workspace_id": ws_id,
            "checkpoint_id": cp_t1_start,
            "scope": "files",
            "files": ["a.txt"],
        }),
    )
    .expect("restore the first turn start");
    assert_eq!(workspace.read("a.txt"), b"v0\n");

    for id in [
        "missing-workspace",
        "../unknown-workspace",
        r"..\unknown-workspace",
    ] {
        let err = host
            .try_request("checkpoint/list", json!({"workspace_id": id}))
            .expect_err("unregistered workspace");
        assert_eq!(err["data"]["code"], "not_found");
    }

    // A checkpoint from another workspace is not found.
    let ws2_dir = WorkspaceFixture::new(&[]);
    let ws2_id = host.open_workspace(ws2_dir.path());
    let err = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws2_id,
                "checkpoint_id": cp_t1_end,
                "scope": "both",
                "session_id": session_id,
            }),
        )
        .expect_err("checkpoint is missing from workspace 2");
    assert_eq!(err["data"]["code"], "not_found");

    // Once the checkpoint exists in workspace 2, a workspace 1 session is invalid.
    let session2 = host.new_session(&ws2_id, "mock");
    provider.set_steps(vec![MockStep::Text("workspace 2".to_string())]);
    let ws2_turn = host.prompt(&session2, "create a checkpoint here");
    host.wait_for_turn_completed(&session2, Duration::from_secs(30));
    let ws2_checkpoint = wait_for_checkpoint(&mut host, &session2, &ws2_turn, "turn_end");
    let err = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws2_id,
                "checkpoint_id": ws2_checkpoint,
                "scope": "both",
                "session_id": session_id,
            }),
        )
        .expect_err("session belongs to workspace 1");
    assert_eq!(err["data"]["code"], "invalid_params");

    // Validate `files` with scope=both is rejected with invalid_params.
    let err_files = host
        .try_request(
            "checkpoint/restore",
            json!({
                "workspace_id": ws_id,
                "checkpoint_id": cp_t1_end,
                "scope": "both",
                "session_id": session_id,
                "files": ["a.txt"],
            }),
        )
        .expect_err("files with scope=both must fail");
    assert_eq!(err_files["data"]["code"], "invalid_params");

    host.shutdown();
}
