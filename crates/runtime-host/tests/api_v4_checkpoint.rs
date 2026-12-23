//! API v4 `checkpoint.*` on the real host: a turn over v3 leaves checkpoints,
//! then v4 lists, diffs, restores and reads them after a restart.

mod common;

use std::time::Duration;

use common::v4::Client;
use common::{HostProcess, MockProvider, MockStep, ProfileFixture, WorkspaceFixture};
use serde_json::json;

/// Runs one text-only turn with the checkpoint capability and returns the
/// workspace and its turn start and end checkpoint ids.
fn turn_with_checkpoints(
    profile: &ProfileFixture,
    workspace: &WorkspaceFixture,
) -> (String, String, String) {
    let mock = MockProvider::start(vec![MockStep::Text("xong".to_owned())]);
    profile.write_catalog(&[("mock".to_owned(), mock.port)]);
    let mut host = HostProcess::spawn(profile);
    let initialized = host.request(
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
    assert!(initialized.get("error").is_none(), "{initialized}");
    let key = json!({ "provider_id": "mock", "value": "wa-test-key" });
    let saved = host.request("debug/set_test_credential", key);
    assert!(saved.get("error").is_none(), "{saved}");
    let workspace_id = host.open_workspace(workspace.path());
    let session_id = host.new_session(&workspace_id, "mock");
    let turn_id = host.prompt(&session_id, "xin chào");
    let start = host
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "checkpoint_created"
                && update["kind"] == "turn_start"
                && update["turn_id"] == turn_id.as_str()
        })
        .expect("turn_start checkpoint");
    let end = host
        .wait_for_session_update(&session_id, Duration::from_secs(30), |update| {
            update["type"] == "checkpoint_created"
                && update["kind"] == "turn_end"
                && update["turn_id"] == turn_id.as_str()
        })
        .expect("turn_end checkpoint");
    host.wait_for_turn_completed(&session_id, Duration::from_secs(30));
    assert!(host.shutdown().success());
    (
        workspace_id,
        start["params"]["update"]["checkpoint_id"]
            .as_str()
            .expect("start id")
            .to_owned(),
        end["params"]["update"]["checkpoint_id"]
            .as_str()
            .expect("end id")
            .to_owned(),
    )
}

#[test]
fn checkpoints_are_listed_diffed_restored_and_kept_across_restart() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "v0\n")]);
    let (workspace_id, start, end) = turn_with_checkpoints(&profile, &workspace);

    let (mut client, _) = Client::open(&profile);
    let listed = client.call("checkpoint.list", json!({ "workspace_id": workspace_id }));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "{listed}");
    for item in items {
        assert!(
            item["session_id"].as_str().is_some_and(|id| !id.is_empty()),
            "{listed}"
        );
        assert!(item["created_ms"].as_u64().is_some(), "{listed}");
        assert!(item["files_changed"].as_u64().is_some(), "{listed}");
        assert!(item["ignored_skipped"].as_u64().is_some(), "{listed}");
    }
    let kinds: Vec<_> = items.iter().map(|item| item["kind"].clone()).collect();
    assert!(
        kinds.contains(&json!("turn_start")) && kinds.contains(&json!("turn_end")),
        "{listed}"
    );

    // Default base of a turn-end checkpoint is the start of its turn.
    let no_change = client.call(
        "checkpoint.diff",
        json!({ "workspace_id": workspace_id, "checkpoint_id": end }),
    );
    assert_eq!(no_change["files"], json!([]), "{no_change}");
    let paired = client.call(
        "checkpoint.diff",
        json!({
            "workspace_id": workspace_id,
            "checkpoint_id": end,
            "against": { "kind": "checkpoint", "checkpoint_id": start },
        }),
    );
    assert_eq!(paired["files"], json!([]), "{paired}");

    // A change after the checkpoint differs from the working tree.
    let read = client.call(
        "file.read",
        json!({ "workspace_id": workspace_id, "path": "README.md" }),
    );
    client.call(
        "file.write",
        json!({
            "workspace_id": workspace_id,
            "path": "README.md",
            "expected_version": read["version"],
            "content": "v1\nnew line\n",
        }),
    );
    let listed_files = client.call(
        "file.list",
        json!({ "workspace_id": workspace_id, "path": "", "depth": 3 }),
    );
    let topic = format!("workspace:{workspace_id}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": listed_files["watermark"] }] }),
    );
    let note = client.call(
        "change.note.add",
        json!({
            "workspace_id": workspace_id,
            "path": "README.md",
            "anchor": { "kind": "line", "range": { "start_line": 2, "end_line": 2 } },
            "body": "Dòng mới",
        }),
    );
    let note_id = note["note_id"].as_str().expect("note id").to_owned();
    assert_eq!(client.event(&topic, "note.added")["note_id"], note_id);
    let against_tree = client.call(
        "checkpoint.diff",
        json!({
            "workspace_id": workspace_id,
            "checkpoint_id": end,
            "against": { "kind": "working_tree" },
        }),
    );
    let files = against_tree["files"].as_array().expect("files");
    assert_eq!(files.len(), 1, "{against_tree}");
    assert_eq!(files[0]["path"], "README.md", "{against_tree}");
    assert_eq!(files[0]["kind"], "modified", "{against_tree}");
    assert!(
        files[0]["removed_lines"].as_u64().is_some(),
        "{against_tree}"
    );

    // Restoring files puts the checkpoint content back and keeps a rescue.
    let restored = client.call(
        "checkpoint.restore",
        json!({
            "workspace_id": workspace_id,
            "checkpoint_id": start,
            "scope": "files",
        }),
    );
    let rescue = restored["rescue_checkpoint_id"]
        .as_str()
        .unwrap_or_else(|| panic!("rescue id: {restored}"))
        .to_owned();
    assert!(restored["cutoff_seq"].is_null(), "{restored}");
    assert_eq!(workspace.read("README.md"), b"v0\n");
    let changed = client.event_where(&topic, "files.changed", |data| {
        data["source"] == "revert"
            && data["external"] == false
            && data["paths"]
                .as_array()
                .is_some_and(|paths| paths.iter().any(|path| path == "README.md"))
    });
    assert_eq!(changed["paths"], json!(["README.md"]), "{changed}");
    assert_eq!(changed["source"], "revert", "{changed}");
    assert_eq!(changed["external"], false, "{changed}");
    let updated = client.event(&topic, "note.updated");
    assert_eq!(updated["note_id"], note_id, "{updated}");
    assert_eq!(updated["outdated"], true, "{updated}");
    assert_eq!(updated["revision"], 2, "{updated}");
    let listed = client.call("checkpoint.list", json!({ "workspace_id": workspace_id }));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 3, "{listed}");
    let rescue_item = items
        .iter()
        .find(|item| item["checkpoint_id"] == rescue.as_str())
        .unwrap_or_else(|| panic!("rescue checkpoint missing: {listed}"));
    assert_eq!(rescue_item["kind"], "rescue", "{listed}");

    let missing = client.error(
        "checkpoint.diff",
        json!({ "workspace_id": workspace_id, "checkpoint_id": "cp_none" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    let missing_restore = client.error(
        "checkpoint.restore",
        json!({
            "workspace_id": workspace_id,
            "checkpoint_id": "cp_none",
            "scope": "files",
        }),
    );
    assert_eq!(missing_restore["code"], "not_found", "{missing_restore}");
    let no_session = client.error(
        "checkpoint.restore",
        json!({
            "workspace_id": workspace_id,
            "checkpoint_id": start,
            "scope": "both",
        }),
    );
    assert_eq!(no_session["code"], "invalid_params", "{no_session}");
    assert_eq!(no_session["details"]["field"], "session_id", "{no_session}");
    let bad_files = client.error(
        "checkpoint.restore",
        json!({
            "workspace_id": workspace_id,
            "checkpoint_id": start,
            "scope": "both",
            "session_id": "s_none",
            "files": ["README.md"],
        }),
    );
    assert_eq!(bad_files["code"], "invalid_params", "{bad_files}");
    assert_eq!(bad_files["details"]["field"], "files", "{bad_files}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let listed = client.call("checkpoint.list", json!({ "workspace_id": workspace_id }));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 3, "{listed}");
    assert!(
        items
            .iter()
            .any(|item| item["checkpoint_id"] == rescue.as_str()),
        "{listed}"
    );
    client.close();
}
