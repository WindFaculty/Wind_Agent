//! API v4 `change.note.*` on the real host: events, relocation and survival
//! across a restart.

use crate::common;

use std::fs;

use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn open_workspace(client: &mut Client, workspace: &WorkspaceFixture) -> String {
    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    opened["workspace_id"]
        .as_str()
        .unwrap_or_else(|| panic!("workspace id: {opened}"))
        .to_owned()
}

fn subscribe(client: &mut Client, topic: &str, since: &Value) {
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": since }] }),
    );
}

fn line(range: u64, end: u64) -> Value {
    json!({ "kind": "line", "range": { "start_line": range, "end_line": end } })
}

#[test]
fn notes_are_kept_published_and_survive_a_restart() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "alpha\nbeta\ngamma\ndelta\n"),
        (".env", "SECRET=1\n"),
    ]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    let listed = client.call(
        "file.list",
        json!({ "workspace_id": id, "path": "", "depth": 3 }),
    );
    let topic = format!("workspace:{id}");
    subscribe(&mut client, &topic, &listed["watermark"]);

    let added = client.call(
        "change.note.add",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "anchor": line(2, 2),
            "body": "Sửa dòng này",
        }),
    );
    let note_id = added["note_id"].as_str().expect("note id").to_owned();
    assert_eq!(added["workspace_id"], id, "{added}");
    assert_eq!(added["path"], "README.md", "{added}");
    assert_eq!(added["anchor"]["kind"], "line", "{added}");
    assert_eq!(added["anchor"]["range"]["start_line"], 2, "{added}");
    assert_eq!(added["anchor"]["range"]["end_line"], 2, "{added}");
    assert_eq!(added["body"], "Sửa dòng này", "{added}");
    assert_eq!(added["resolved"], false, "{added}");
    assert_eq!(added["outdated"], false, "{added}");
    assert_eq!(added["revision"], 1, "{added}");
    assert!(added["change_id"].is_null(), "{added}");
    let event = client.event(&topic, "note.added");
    assert_eq!(event["note_id"], added["note_id"], "{event}");
    assert_eq!(event["body"], "Sửa dòng này", "{event}");

    let listed = client.call("change.note.list", json!({ "workspace_id": id }));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(items[0]["note_id"], note_id, "{listed}");
    assert!(
        listed["watermark"]["epoch"]
            .as_str()
            .is_some_and(|epoch| !epoch.is_empty()),
        "{listed}"
    );

    let updated = client.call(
        "change.note.update",
        json!({
            "note_id": note_id,
            "expected_revision": 1,
            "body": "Đã sửa chữ",
        }),
    );
    assert_eq!(updated["revision"], 2, "{updated}");
    assert_eq!(updated["body"], "Đã sửa chữ", "{updated}");
    assert_eq!(updated["anchor"]["range"]["start_line"], 2, "{updated}");
    let event = client.event(&topic, "note.updated");
    assert_eq!(event["note_id"], note_id, "{event}");
    assert_eq!(event["revision"], 2, "{event}");

    let stale = client.error(
        "change.note.update",
        json!({ "note_id": note_id, "expected_revision": 1, "body": "cũ" }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(stale["details"]["current_revision"], 2, "{stale}");

    let resolved = client.call(
        "change.note.resolve",
        json!({ "note_id": note_id, "expected_revision": 2, "resolved": true }),
    );
    assert_eq!(resolved["resolved"], true, "{resolved}");
    assert_eq!(resolved["revision"], 3, "{resolved}");
    let event = client.event(&topic, "note.updated");
    assert_eq!(event["resolved"], true, "{event}");

    let moved = client.call(
        "change.note.update",
        json!({
            "note_id": note_id,
            "expected_revision": 3,
            "anchor": line(3, 3),
        }),
    );
    assert_eq!(moved["revision"], 4, "{moved}");
    assert_eq!(moved["anchor"]["range"]["start_line"], 3, "{moved}");
    let event = client.event(&topic, "note.updated");
    assert_eq!(event["anchor"]["range"]["start_line"], 3, "{event}");

    for (method, params, field) in [
        (
            "change.note.add",
            json!({
                "workspace_id": id,
                "path": "README.md",
                "anchor": line(2, 2),
                "body": "   ",
            }),
            "body",
        ),
        (
            "change.note.add",
            json!({
                "workspace_id": id,
                "path": "README.md",
                "anchor": line(0, 1),
                "body": "x",
            }),
            "anchor.range",
        ),
        (
            "change.note.add",
            json!({
                "workspace_id": id,
                "path": "README.md",
                "anchor": { "kind": "quote", "quote": { "exact": "  " } },
                "body": "x",
            }),
            "anchor.quote.exact",
        ),
        (
            "change.note.update",
            json!({ "note_id": note_id, "body": "" }),
            "body",
        ),
    ] {
        let error = client.error(method, params);
        assert_eq!(error["code"], "invalid_params", "{method}: {error}");
        assert_eq!(error["details"]["field"], field, "{method}: {error}");
    }
    let missing = client.error(
        "change.note.add",
        json!({
            "workspace_id": id,
            "path": "nope.txt",
            "anchor": line(1, 1),
            "body": "x",
        }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    assert_eq!(missing["details"]["path"], "nope.txt", "{missing}");
    let secret = client.error(
        "change.note.add",
        json!({ "workspace_id": id, "path": ".env", "anchor": line(1, 1), "body": "x" }),
    );
    assert_eq!(secret["code"], "secret_file", "{secret}");
    let missing_resolve = client.error(
        "change.note.resolve",
        json!({ "note_id": "note_none", "resolved": true }),
    );
    assert_eq!(missing_resolve["code"], "not_found", "{missing_resolve}");
    let missing_delete = client.error("change.note.delete", json!({ "note_id": "note_none" }));
    assert_eq!(missing_delete["code"], "not_found", "{missing_delete}");

    let deleted = client.call(
        "change.note.delete",
        json!({ "note_id": note_id, "expected_revision": 4 }),
    );
    assert_eq!(deleted, json!({}), "{deleted}");
    let event = client.event(&topic, "note.deleted");
    assert_eq!(event["note_id"], note_id, "{event}");
    let listed = client.call("change.note.list", json!({ "workspace_id": id }));
    assert_eq!(listed["items"], json!([]), "{listed}");

    // Kept in the profile across a restart of the host.
    let kept = client.call(
        "change.note.add",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "anchor": { "kind": "quote", "quote": { "exact": "gamma" } },
            "body": "Ghi chú còn sau khởi động lại",
        }),
    );
    assert_eq!(kept["anchor"]["kind"], "quote", "{kept}");
    assert_eq!(kept["anchor"]["quote"]["exact"], "gamma", "{kept}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let listed = client.call("change.note.list", json!({ "workspace_id": id }));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(items[0]["note_id"], kept["note_id"], "{listed}");
    assert_eq!(
        items[0]["body"], "Ghi chú còn sau khởi động lại",
        "{listed}"
    );
    assert_eq!(items[0]["revision"], 1, "{listed}");
    assert_eq!(items[0]["anchor"]["quote"]["exact"], "gamma", "{listed}");
    client.close();
}

#[test]
fn notes_follow_edits_and_the_page_keeps_its_own_quote() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "one\ntwo\nthree\nfour\n"),
        (
            "docs/index.html",
            "<!doctype html><html><body><h1>Xin chào</h1><p>Mở đầu</p></body></html>",
        ),
    ]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    let listed = client.call(
        "file.list",
        json!({ "workspace_id": id, "path": "", "depth": 3 }),
    );
    let topic = format!("workspace:{id}");
    subscribe(&mut client, &topic, &listed["watermark"]);

    let line_note = client.call(
        "change.note.add",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "anchor": line(2, 2),
            "body": "Dòng hai",
        }),
    );
    let line_id = line_note["note_id"].as_str().expect("note id").to_owned();
    assert_eq!(client.event(&topic, "note.added")["note_id"], line_id);
    let html_note = client.call(
        "change.note.add",
        json!({
            "workspace_id": id,
            "path": "docs/index.html",
            "anchor": {
                "kind": "quote",
                "quote": { "exact": "Xin chào", "selector": "h1" },
            },
            "body": "Tiêu đề",
        }),
    );
    assert_eq!(
        html_note["anchor"]["quote"]["selector"], "h1",
        "{html_note}"
    );
    let html_id = html_note["note_id"].as_str().expect("note id").to_owned();
    assert_eq!(client.event(&topic, "note.added")["note_id"], html_id);

    // Moving lines down follows the line anchor and publishes the new range.
    let read = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    let written = client.call(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "expected_version": read["version"],
            "content": "zero\none\ntwo\nthree\nfour\n",
        }),
    );
    let moved = client.event(&topic, "note.updated");
    assert_eq!(moved["note_id"], line_id, "{moved}");
    assert_eq!(moved["anchor"]["range"]["start_line"], 3, "{moved}");
    assert_eq!(moved["anchor"]["range"]["end_line"], 3, "{moved}");
    assert_eq!(moved["outdated"], false, "{moved}");
    assert_eq!(moved["revision"], 2, "{moved}");

    // A note on a change set stays attached to it.
    let change_id = written["change_id"].as_str().expect("change id");
    let on_change = client.call(
        "change.note.add",
        json!({
            "workspace_id": id,
            "change_id": change_id,
            "path": "README.md",
            "anchor": line(4, 4),
            "body": "Ghi chú theo thay đổi",
        }),
    );
    assert_eq!(on_change["change_id"], change_id, "{on_change}");
    assert_eq!(
        client.event(&topic, "note.added")["note_id"],
        on_change["note_id"]
    );
    let by_change = client.call(
        "change.note.list",
        json!({ "workspace_id": id, "change_id": change_id }),
    );
    let filtered = by_change["items"].as_array().expect("items");
    assert_eq!(filtered.len(), 1, "{by_change}");
    assert_eq!(filtered[0]["note_id"], on_change["note_id"], "{by_change}");
    let by_path = client.call(
        "change.note.list",
        json!({ "workspace_id": id, "path": "docs/index.html" }),
    );
    let filtered = by_path["items"].as_array().expect("items");
    assert_eq!(filtered.len(), 1, "{by_path}");
    assert_eq!(filtered[0]["note_id"], html_id, "{by_path}");

    // Changing the HTML page does not mark the page quote outdated: the page
    // finds that passage itself.
    let read_html = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "docs/index.html" }),
    );
    client.call(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "docs/index.html",
            "expected_version": read_html["version"],
            "content": "<!doctype html><html><body><h1>Chào</h1><p>Mở đầu</p></body></html>",
        }),
    );
    let by_path = client.call(
        "change.note.list",
        json!({ "workspace_id": id, "path": "docs/index.html" }),
    );
    let html = &by_path["items"][0];
    assert_eq!(html["outdated"], false, "{by_path}");
    assert_eq!(html["revision"], 1, "{by_path}");

    // Replacing the text under a line anchor marks the note outdated.
    let read = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    client.call(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "expected_version": read["version"],
            "content": "không còn dòng đó\n",
        }),
    );
    let mut lost = vec![
        client.event(&topic, "note.updated"),
        client.event(&topic, "note.updated"),
    ];
    lost.sort_by_key(|event| event["note_id"].as_str().unwrap_or_default().to_owned());
    let mut expected = vec![
        line_id.clone(),
        on_change["note_id"].as_str().unwrap_or_default().to_owned(),
    ];
    expected.sort();
    let ids: Vec<_> = lost
        .iter()
        .map(|event| event["note_id"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(ids, expected, "{lost:?}");
    for event in &lost {
        assert_eq!(event["outdated"], true, "{event}");
        let revision = if event["note_id"] == line_id.as_str() {
            3
        } else {
            2
        };
        assert_eq!(event["revision"], revision, "{event}");
    }
    let by_path = client.call(
        "change.note.list",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    let listed = by_path["items"].as_array().expect("items");
    assert_eq!(listed.len(), 2, "{by_path}");
    let line_note = listed
        .iter()
        .find(|note| note["note_id"] == line_id)
        .expect("line note");
    assert_eq!(line_note["outdated"], true, "{by_path}");
    let changed_note = listed
        .iter()
        .find(|note| note["note_id"] == on_change["note_id"])
        .expect("change note");
    assert_eq!(changed_note["outdated"], true, "{by_path}");
    client.close();
}

#[test]
fn notes_are_refreshed_when_files_changed_while_the_host_was_off() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        ("src/lib.rs", "a\nb\nc\nd\n"),
        ("gone.txt", "x\ny\nz\n"),
        ("keep.txt", "k1\nk2\nk3\n"),
        ("same.txt", "s1\ns2\ns3\n"),
    ]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    let mut notes = Vec::new();
    for (path, number) in [
        ("src/lib.rs", 2),
        ("gone.txt", 2),
        ("keep.txt", 2),
        ("same.txt", 2),
    ] {
        let added = client.call(
            "change.note.add",
            json!({
                "workspace_id": id,
                "path": path,
                "anchor": line(number, number),
                "body": format!("note {path}"),
            }),
        );
        notes.push(added["note_id"].as_str().expect("note id").to_owned());
    }
    client.close();

    // Host is off: one file gains a line at the top, one is deleted, and one
    // is written again with the same content (a new modification time).
    std::thread::sleep(std::time::Duration::from_millis(50));
    fs::write(workspace.path().join("src/lib.rs"), "top\na\nb\nc\nd\n").expect("edit lib.rs");
    fs::remove_file(workspace.path().join("gone.txt")).expect("delete gone.txt");
    fs::write(workspace.path().join("same.txt"), "s1\ns2\ns3\n").expect("rewrite same.txt");

    let (mut client, _) = Client::open(&profile);
    let topic = format!("workspace:{id}");
    client.call("event.subscribe", json!({ "topics": [{ "topic": topic }] }));
    // Another file changes while the host runs, before the workspace is open.
    fs::write(workspace.path().join("keep.txt"), "k0\nk1\nk2\nk3\n").expect("edit keep.txt");

    let listed = client.call("change.note.list", json!({ "workspace_id": id }));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 4, "{listed}");
    let find = |note_id: &str| {
        items
            .iter()
            .find(|note| note["note_id"] == note_id)
            .unwrap_or_else(|| panic!("note {note_id} missing: {listed}"))
    };

    let shifted = find(&notes[0]);
    assert_eq!(shifted["anchor"]["range"]["start_line"], 3, "{shifted}");
    assert_eq!(shifted["anchor"]["range"]["end_line"], 3, "{shifted}");
    assert_eq!(shifted["outdated"], false, "{shifted}");
    assert_eq!(shifted["revision"], 2, "{shifted}");

    let gone = find(&notes[1]);
    assert_eq!(gone["outdated"], true, "{gone}");
    assert_eq!(gone["revision"], 2, "{gone}");

    let moved_unopened = find(&notes[2]);
    assert_eq!(
        moved_unopened["anchor"]["range"]["start_line"], 3,
        "{moved_unopened}"
    );
    assert_eq!(moved_unopened["outdated"], false, "{moved_unopened}");
    assert_eq!(moved_unopened["revision"], 2, "{moved_unopened}");

    let unchanged = find(&notes[3]);
    assert_eq!(unchanged["anchor"]["range"]["start_line"], 2, "{unchanged}");
    assert_eq!(unchanged["outdated"], false, "{unchanged}");
    assert_eq!(unchanged["revision"], 1, "{unchanged}");

    let mut updated = vec![
        client.event(&topic, "note.updated"),
        client.event(&topic, "note.updated"),
        client.event(&topic, "note.updated"),
    ];
    updated.sort_by_key(|event| event["note_id"].as_str().unwrap_or_default().to_owned());
    let mut expected = vec![notes[0].clone(), notes[1].clone(), notes[2].clone()];
    expected.sort();
    let got: Vec<_> = updated
        .iter()
        .map(|event| event["note_id"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(got, expected, "{updated:?}");
    for event in &updated {
        assert_eq!(event["revision"], 2, "{event}");
    }

    // Listing the notes did not open the workspace.
    let workspaces = client.call("workspace.list", json!({}));
    assert_eq!(workspaces["items"][0]["workspace_id"], id, "{workspaces}");
    assert_eq!(workspaces["items"][0]["is_open"], false, "{workspaces}");

    // A second list reports the same notes and reads no moved file again.
    let again = client.call("change.note.list", json!({ "workspace_id": id }));
    assert_eq!(again["items"], listed["items"], "{again}");
    client.close();
}
