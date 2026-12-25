//! API v4 for `workspace.*`, `file.*` and `change.*` on the real host.

use crate::common;

use std::fs;
use std::io::{Read as _, Write as _};
use std::path::Path;
use std::time::Duration;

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

#[test]
fn workspace_commands_publish_views_and_survive_a_restart() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);

    let empty = client.call("workspace.list", json!({}));
    assert_eq!(empty["items"], json!([]), "{empty}");
    let watermark = empty["watermark"].clone();
    subscribe(&mut client, "workspaces", &watermark);

    let opened = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    assert_eq!(opened["is_open"], true, "{opened}");
    assert_eq!(opened["storage_mode"], "app_data", "{opened}");
    assert_eq!(opened["write_grant"], "granted", "{opened}");
    assert_eq!(opened["session_count"], 0, "{opened}");
    assert_eq!(opened["running_worker_count"], 0, "{opened}");
    let id = opened["workspace_id"].as_str().expect("id").to_owned();
    let created = client.event("workspaces", "workspace.created");
    assert_eq!(created["workspace_id"], id, "{created}");
    assert_eq!(created["is_open"], true, "{created}");

    // The same folder with another spelling is the same workspace.
    let again = client.call(
        "workspace.open",
        json!({ "path": workspace.path().to_string_lossy() }),
    );
    assert_eq!(again["workspace_id"], id, "{again}");

    let stored = client.call(
        "workspace.storage.set",
        json!({ "workspace_id": id, "mode": "workspace" }),
    );
    assert_eq!(stored["storage_mode"], "workspace", "{stored}");
    let updated = client.event("workspaces", "workspace.updated");
    assert_eq!(updated["storage_mode"], "workspace", "{updated}");

    let revoked = client.call("workspace.write.revoke", json!({ "workspace_id": id }));
    assert_eq!(revoked["workspace"]["write_grant"], "revoked", "{revoked}");
    assert_eq!(revoked["active_runs"], 0, "{revoked}");
    let updated = client.event("workspaces", "workspace.updated");
    assert_eq!(updated["write_grant"], "revoked", "{updated}");

    let granted = client.call("workspace.write.grant", json!({ "workspace_id": id }));
    assert_eq!(granted["write_grant"], "granted", "{granted}");
    let updated = client.event("workspaces", "workspace.updated");
    assert_eq!(updated["write_grant"], "granted", "{updated}");

    let closed = client.call("workspace.close", json!({ "workspace_id": id }));
    assert_eq!(closed["is_open"], false, "{closed}");
    assert_eq!(closed["storage_mode"], "workspace", "{closed}");
    assert_eq!(closed["write_grant"], "granted", "{closed}");
    let updated = client.event("workspaces", "workspace.updated");
    assert_eq!(updated["is_open"], false, "{updated}");

    let gone = workspace.path().join("khong-co");
    let file = workspace.path().join("README.md");
    for bad in [
        "",
        "   ",
        "du-an/Mau",
        &gone.to_string_lossy(),
        &file.to_string_lossy(),
    ] {
        let error = client.error("workspace.open", json!({ "path": bad }));
        assert_eq!(error["code"], "invalid_params", "{bad}: {error}");
        assert_eq!(error["details"]["field"], "path", "{bad}: {error}");
    }
    let missing = client.error("workspace.close", json!({ "workspace_id": "ws_none" }));
    assert_eq!(missing["code"], "not_found", "{missing}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let listed = client.call("workspace.list", json!({}));
    let items = listed["items"].as_array().expect("items");
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(items[0]["workspace_id"], id, "{listed}");
    assert_eq!(items[0]["is_open"], false, "{listed}");
    assert_eq!(items[0]["storage_mode"], "workspace", "{listed}");
    assert_eq!(items[0]["write_grant"], "granted", "{listed}");
    assert!(
        listed["watermark"]["epoch"]
            .as_str()
            .is_some_and(|epoch| !epoch.is_empty()),
        "{listed}"
    );
    client.close();
}

#[test]
fn workspace_counts_follow_sessions() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "demo\n")]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    let listed = client.call("workspace.list", json!({}));
    let watermark = listed["watermark"].clone();
    subscribe(&mut client, "workspaces", &watermark);

    let created = client.call(
        "session.create",
        json!({
            "workspace_id": id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .unwrap_or_else(|| panic!("session id: {created}"))
        .to_owned();
    let updated = client.event("workspaces", "workspace.updated");
    assert_eq!(updated["workspace_id"], id, "{updated}");
    assert_eq!(updated["session_count"], 1, "{updated}");
    assert_eq!(updated["running_worker_count"], 0, "{updated}");

    client.call("session.delete", json!({ "session_id": session_id }));
    let updated = client.event("workspaces", "workspace.updated");
    assert_eq!(updated["session_count"], 0, "{updated}");
    let listed = client.call("workspace.list", json!({}));
    assert_eq!(listed["items"][0]["session_count"], 0, "{listed}");
    client.close();
}

#[test]
fn file_commands_read_write_search_and_survive_a_restart() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        ("README.md", "line1\nline2\nline3\n"),
        ("src/main.rs", "fn main() {}\n"),
        (".env", "SECRET=1\n"),
        (".gitignore", "dist/\n"),
        ("dist/bundle.js", "x\n"),
    ]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);

    let listed = client.call(
        "file.list",
        json!({ "workspace_id": id, "path": "", "depth": 3 }),
    );
    let paths: Vec<_> = listed["items"]
        .as_array()
        .expect("items")
        .iter()
        .map(|item| item["path"].as_str().expect("path").to_owned())
        .collect();
    assert_eq!(
        paths,
        [
            ".env",
            ".gitignore",
            "README.md",
            "dist",
            "dist/bundle.js",
            "src",
            "src/main.rs"
        ],
        "{listed}"
    );
    let items = listed["items"].as_array().expect("items");
    let env = items
        .iter()
        .find(|item| item["path"] == ".env")
        .expect("env");
    assert_eq!(env["is_secret"], true, "{listed}");
    let src = items
        .iter()
        .find(|item| item["path"] == "src")
        .expect("src");
    assert_eq!(src["kind"], "directory", "{listed}");
    let readme = items
        .iter()
        .find(|item| item["path"] == "README.md")
        .expect("readme");
    assert_eq!(readme["kind"], "file", "{listed}");
    assert_eq!(listed["next_cursor"], Value::Null, "{listed}");
    let watermark = listed["watermark"].clone();

    // Pages continue after the last path seen.
    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut params = json!({ "workspace_id": id, "path": "", "depth": 3, "limit": 1 });
        if let Some(at) = &cursor {
            params["cursor"] = json!(at);
        }
        let page = client.call("file.list", params);
        let rows = page["items"].as_array().expect("items");
        assert_eq!(rows.len(), 1, "{page}");
        paged.push(rows[0]["path"].as_str().expect("path").to_owned());
        match page["next_cursor"].as_str() {
            Some(next) => cursor = Some(next.to_owned()),
            None => break,
        }
    }
    assert_eq!(paged, paths);

    let topic = format!("workspace:{id}");
    subscribe(&mut client, &topic, &watermark);

    let read = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    assert_eq!(read["encoding"], "utf8", "{read}");
    assert_eq!(read["eol"], "lf", "{read}");
    assert_eq!(read["has_bom"], false, "{read}");
    assert_eq!(read["total_lines"], 3, "{read}");
    assert_eq!(read["truncated"], false, "{read}");
    assert_eq!(read["content"], "line1\nline2\nline3\n", "{read}");
    assert_eq!(
        read["version"]["sha256"].as_str().map(str::len),
        Some(64),
        "{read}"
    );

    let part = client.call(
        "file.read",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "range": { "start_line": 2, "end_line": 2 },
        }),
    );
    assert_eq!(part["content"], "line2\n", "{part}");
    assert_eq!(part["total_lines"], 3, "{part}");
    assert_eq!(part["truncated"], true, "{part}");

    let unknown = client.error("file.read", json!({ "workspace_id": id, "path": ".env" }));
    assert_eq!(unknown["code"], "secret_file", "{unknown}");
    let missing = client.error(
        "file.read",
        json!({ "workspace_id": id, "path": "missing.txt" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");
    let bad_range = client.error(
        "file.read",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "range": { "start_line": 0, "end_line": 1 },
        }),
    );
    assert_eq!(bad_range["code"], "invalid_params", "{bad_range}");
    assert_eq!(bad_range["details"]["field"], "range", "{bad_range}");

    let written = client.call(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "expected_version": read["version"],
            "content": "line1\nline2 changed\nline3\n",
        }),
    );
    let change_id = written["change_id"].as_str().expect("change id");
    assert!(!change_id.is_empty(), "{written}");
    assert_ne!(
        written["version"]["sha256"], read["version"]["sha256"],
        "{written}"
    );
    let changed = client.event_where(&topic, "files.changed", |data| {
        data["source"] == "user"
            && data["external"] == false
            && data["paths"]
                .as_array()
                .is_some_and(|paths| paths.iter().any(|path| path == "README.md"))
    });
    assert_eq!(changed["paths"], json!(["README.md"]), "{changed}");
    assert_eq!(changed["source"], "user", "{changed}");
    assert_eq!(changed["external"], false, "{changed}");

    let reread = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    assert_eq!(
        reread["content"], "line1\nline2 changed\nline3\n",
        "{reread}"
    );
    assert_eq!(
        reread["version"]["sha256"], written["version"]["sha256"],
        "{reread}"
    );

    let stale = client.error(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "expected_version": read["version"],
            "content": "old base\n",
        }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(stale["details"]["path"], "README.md", "{stale}");
    assert_eq!(
        stale["details"]["current_version"]["sha256"], written["version"]["sha256"],
        "{stale}"
    );
    let secret = client.error(
        "file.write",
        json!({
            "workspace_id": id,
            "path": ".env",
            "expected_version": { "sha256": "", "size": 0, "mtime_ms": 0 },
            "content": "x\n",
        }),
    );
    assert_eq!(secret["code"], "secret_file", "{secret}");

    let found = client.call(
        "file.search",
        json!({ "workspace_id": id, "query": "line2", "max_results": 10 }),
    );
    let hits = found["items"].as_array().expect("hits");
    assert_eq!(hits.len(), 1, "{found}");
    assert_eq!(hits[0]["path"], "README.md", "{found}");
    assert_eq!(hits[0]["line"], 2, "{found}");
    assert_eq!(found["truncated"], false, "{found}");
    let regex = client.call(
        "file.search",
        json!({
            "workspace_id": id,
            "query": "line[0-9]",
            "regex": true,
            "max_results": 2,
        }),
    );
    assert_eq!(regex["items"].as_array().map(Vec::len), Some(2), "{regex}");
    assert_eq!(regex["truncated"], true, "{regex}");
    let any_case = client.call(
        "file.search",
        json!({ "workspace_id": id, "query": "LINE2", "max_results": 10 }),
    );
    assert_eq!(
        any_case["items"].as_array().map(Vec::len),
        Some(1),
        "{any_case}"
    );
    let strict = client.call(
        "file.search",
        json!({ "workspace_id": id, "query": "LINE2", "case_sensitive": true, "max_results": 10 }),
    );
    assert_eq!(strict["items"], json!([]), "{strict}");
    let bad_regex = client.error(
        "file.search",
        json!({ "workspace_id": id, "query": "(", "regex": true, "max_results": 10 }),
    );
    assert_eq!(bad_regex["code"], "invalid_params", "{bad_regex}");
    assert_eq!(bad_regex["details"]["field"], "query", "{bad_regex}");
    let by_name = client.call("file.find", json!({ "workspace_id": id, "query": "main" }));
    assert_eq!(
        by_name["items"],
        json!([{ "path": "src/main.rs" }]),
        "{by_name}"
    );
    let ignored = client.call(
        "file.find",
        json!({ "workspace_id": id, "query": "bundle" }),
    );
    assert_eq!(ignored["items"], json!([]), "{ignored}");
    let empty_query = client.error(
        "file.search",
        json!({ "workspace_id": id, "query": "", "max_results": 10 }),
    );
    assert_eq!(empty_query["code"], "invalid_params", "{empty_query}");
    assert_eq!(empty_query["details"]["field"], "query", "{empty_query}");
    client.close();

    let (mut client, _) = Client::open(&profile);
    let reread = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    assert_eq!(
        reread["content"], "line1\nline2 changed\nline3\n",
        "{reread}"
    );
    client.close();
}

/// Minimal HTTP/1.1 GET for the preview server on loopback.
fn http_get(url: &str) -> (u16, String, String) {
    let rest = url.strip_prefix("http://").expect("http url");
    let (authority, path) = rest.split_once('/').expect("path in url");
    let mut stream = std::net::TcpStream::connect(authority).expect("connect to preview");
    let timeout = Some(Duration::from_secs(10));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);
    write!(
        stream,
        "GET /{path} HTTP/1.1\r\nHost: {authority}\r\nConnection: close\r\n\r\n"
    )
    .expect("send request");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read reply");
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((text.as_str(), ""));
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0);
    (status, head.to_owned(), body.to_owned())
}

#[test]
fn preview_serves_html_with_assets_and_refuses_escapes() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        (
            "docs/index.html",
            "<!doctype html><html><head><link rel=\"stylesheet\" href=\"style.css\"></head><body><h1>Xin chào</h1></body></html>",
        ),
        ("docs/style.css", "h1 { color: red; }\n"),
        (".env", "SECRET=1\n"),
        (".git/config", "[core]\n"),
    ]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);

    let opened = client.call(
        "file.preview.open",
        json!({ "workspace_id": id, "path": "docs/index.html" }),
    );
    let url = opened["url"].as_str().expect("url").to_owned();
    assert!(url.starts_with("http://127.0.0.1:"), "{opened}");
    assert!(
        opened["expires_ms"].as_u64().is_some_and(|ms| ms > 0),
        "{opened}"
    );
    let rest = url.strip_prefix("http://").expect("http");
    let (authority, path) = rest.split_once('/').expect("slash");
    let ticket = path.split('/').next().expect("ticket");

    let (status, head, body) = http_get(&url);
    assert_eq!(status, 200, "{head}");
    assert!(
        head.to_lowercase().contains("content-security-policy"),
        "{head}"
    );
    assert!(head.contains("sandbox"), "{head}");
    assert!(body.contains("<h1>Xin chào</h1>"), "{body}");
    assert!(body.contains("makeQuote"), "{body}");
    let asset = format!("http://{authority}/{ticket}/docs/style.css");
    let (status, _, body) = http_get(&asset);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("color: red"), "{body}");

    // The source checks again on every read, not only when the ticket is made.
    let (status, _, _) = http_get(&format!("http://{authority}/{ticket}/.env"));
    assert_eq!(status, 403);
    let (status, _, _) = http_get(&format!("http://{authority}/{ticket}/%2e%2e/%2e%2e/.env"));
    assert_eq!(status, 404);

    for (path, code) in [
        (".env", "secret_file"),
        (".git/config", "policy_denied"),
        ("../outside.html", "path_out_of_scope"),
        ("docs/../docs/index.html", "path_out_of_scope"),
        ("docs/missing.html", "not_found"),
        ("docs", "not_found"),
    ] {
        let error = client.error(
            "file.preview.open",
            json!({ "workspace_id": id, "path": path }),
        );
        assert_eq!(error["code"], code, "{path}: {error}");
    }
    let absolute = workspace
        .path()
        .join("docs/index.html")
        .to_string_lossy()
        .into_owned();
    let outside = client.error(
        "file.preview.open",
        json!({ "workspace_id": id, "path": absolute }),
    );
    assert_eq!(outside["code"], "path_out_of_scope", "{outside}");
    let unknown = client.error(
        "file.preview.open",
        json!({ "workspace_id": "ws_none", "path": "docs/index.html" }),
    );
    assert_eq!(unknown["code"], "not_found", "{unknown}");
    client.close();
}

#[test]
fn preview_refuses_a_large_file() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[]);
    let big = workspace.path().join("big.html");
    fs::write(&big, vec![b'a'; 16 * 1024 * 1024 + 1]).expect("write big file");
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    let error = client.error(
        "file.preview.open",
        json!({ "workspace_id": id, "path": "big.html" }),
    );
    assert_eq!(error["code"], "invalid_params", "{error}");
    assert_eq!(error["details"]["field"], "path", "{error}");
    client.close();
}

#[cfg(windows)]
#[test]
fn preview_refuses_junctions_links_and_short_names() {
    use std::os::windows::process::CommandExt as _;
    use std::process::Command;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    fn first_segment(url: &str) -> (String, String) {
        let rest = url.strip_prefix("http://").expect("http");
        let (authority, path) = rest.split_once('/').expect("slash");
        let ticket = path.split('/').next().expect("ticket").to_owned();
        (authority.to_owned(), ticket)
    }

    fn junction(link: &Path, target: &Path) {
        let output = Command::new("cmd.exe")
            .args(["/D", "/C"])
            .raw_arg(format!(
                "mklink /J \"{}\" \"{}\"",
                link.display(),
                target.display()
            ))
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .expect("run mklink");
        assert!(output.status.success(), "{output:?}");
    }

    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("docs/index.html", "<h1>trong</h1>")]);
    let outside = tempfile::tempdir().expect("outside dir");
    fs::write(outside.path().join("outside.html"), "<h1>ngoài</h1>").expect("outside file");
    let linked = workspace.path().join("linked");
    junction(&linked, outside.path());
    let alias = workspace.path().join("alias");
    junction(&alias, &workspace.path().join("docs"));
    fs::write(
        workspace.path().join("long-preview-file.html"),
        "<h1>dài</h1>",
    )
    .expect("long name file");

    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);

    let ticket = {
        let opened = client.call(
            "file.preview.open",
            json!({ "workspace_id": id, "path": "docs/index.html" }),
        );
        opened["url"].as_str().expect("url").to_owned()
    };
    let (authority, ticket) = first_segment(&ticket);

    for path in ["linked/outside.html", "alias/index.html"] {
        let error = client.error(
            "file.preview.open",
            json!({ "workspace_id": id, "path": path }),
        );
        assert_eq!(error["code"], "path_out_of_scope", "{path}: {error}");
        let url = format!("http://{authority}/{ticket}/{path}");
        let (status, _, _) = http_get(&url);
        assert_eq!(status, 403, "{path}");
    }

    // A short 8.3 name of a long file name.
    let output = Command::new("cmd.exe")
        .args(["/D", "/C"])
        .raw_arg("for %I in (\"long-preview-file.html\") do @echo %~sI")
        .current_dir(workspace.path())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .expect("ask short name");
    let printed = String::from_utf8_lossy(&output.stdout)
        .trim()
        .replace('\\', "/");
    let short = printed.rsplit('/').next().unwrap_or_default().to_owned();
    if output.status.success()
        && !short.is_empty()
        && !short.eq_ignore_ascii_case("long-preview-file.html")
    {
        let error = client.error(
            "file.preview.open",
            json!({ "workspace_id": id, "path": short }),
        );
        assert_eq!(error["code"], "path_out_of_scope", "{short}: {error}");
        let (status, _, _) = http_get(&format!("http://{authority}/{ticket}/{short}"));
        assert_eq!(status, 403, "{short}");
    }

    // A symbolic link is refused too when the system lets the test make one.
    let link = workspace.path().join("link.html");
    if std::os::windows::fs::symlink_file(workspace.path().join("docs/index.html"), &link).is_ok() {
        let error = client.error(
            "file.preview.open",
            json!({ "workspace_id": id, "path": "link.html" }),
        );
        assert_eq!(error["code"], "path_out_of_scope", "{error}");
        let (status, _, _) = http_get(&format!("http://{authority}/{ticket}/link.html"));
        assert_eq!(status, 403);
    }

    client.close();
    let _ = fs::remove_dir(&alias);
    let _ = fs::remove_dir(&linked);
    let _ = outside;
}

#[test]
fn change_list_get_diff_review_and_session_files() {
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_owned(), 1)]);
    let workspace = WorkspaceFixture::new(&[("README.md", "line1\nline2\nline3\n")]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    let listed = client.call(
        "file.list",
        json!({ "workspace_id": id, "path": "", "depth": 3 }),
    );
    let topic = format!("workspace:{id}");
    subscribe(&mut client, &topic, &listed["watermark"]);

    let read = client.call(
        "file.read",
        json!({ "workspace_id": id, "path": "README.md" }),
    );
    let write1 = client.call(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "expected_version": read["version"],
            "content": "line1\nline2 changed\nline3\n",
        }),
    );
    let write2 = client.call(
        "file.write",
        json!({
            "workspace_id": id,
            "path": "README.md",
            "expected_version": write1["version"],
            "content": "line1\nline2 changed\nline3\nline4\n",
        }),
    );
    let change1 = write1["change_id"].as_str().expect("change1").to_owned();
    let change2 = write2["change_id"].as_str().expect("change2").to_owned();

    let got = client.call("change.get", json!({ "change_id": change2 }));
    assert_eq!(got["change_id"], change2, "{got}");
    assert_eq!(got["workspace_id"], id, "{got}");
    assert_eq!(got["source"], "user", "{got}");
    assert_eq!(got["review_state"], "unreviewed", "{got}");
    let files = got["files"].as_array().expect("files");
    assert_eq!(files.len(), 1, "{got}");
    let file = &files[0];
    assert_eq!(file["path"], "README.md", "{got}");
    assert_eq!(file["kind"], "modified", "{got}");
    assert_eq!(file["added_lines"], 1, "{got}");
    assert_eq!(file["removed_lines"], 0, "{got}");
    assert_eq!(file["binary"], false, "{got}");
    let hunks = file["hunks"].as_array().expect("hunks");
    assert_eq!(hunks.len(), 1, "{got}");
    assert!(hunks[0]["hunk_id"].as_str().is_some(), "{got}");
    assert!(
        hunks[0]["preview"]
            .as_str()
            .is_some_and(|text| text.contains("+line4")),
        "{got}"
    );
    assert_eq!(hunks[0]["review_state"], "unreviewed", "{got}");
    let before_blob = file["before"].as_str().expect("before blob");
    let after_blob = file["after"].as_str().expect("after blob");

    let before = client.call("blob.read", json!({ "blob_id": before_blob }));
    assert_eq!(before["encoding"], "utf8", "{before}");
    assert_eq!(before["data"], "line1\nline2 changed\nline3\n", "{before}");
    let after = client.call("blob.read", json!({ "blob_id": after_blob }));
    assert_eq!(
        after["data"], "line1\nline2 changed\nline3\nline4\n",
        "{after}"
    );

    let only = client.call(
        "change.get",
        json!({ "change_id": change2, "path": "README.md" }),
    );
    assert_eq!(only["files"].as_array().map(Vec::len), Some(1), "{only}");
    let no_file = client.error(
        "change.get",
        json!({ "change_id": change2, "path": "nope.txt" }),
    );
    assert_eq!(no_file["code"], "not_found", "{no_file}");
    assert_eq!(no_file["details"]["path"], "nope.txt", "{no_file}");
    let no_change = client.error("change.get", json!({ "change_id": "chg_none" }));
    assert_eq!(no_change["code"], "not_found", "{no_change}");

    let all = client.call("change.list", json!({ "workspace_id": id }));
    let items = all["items"].as_array().expect("items");
    assert_eq!(items.len(), 2, "{all}");
    let ids: Vec<_> = items
        .iter()
        .map(|item| item["change_id"].as_str().expect("id").to_owned())
        .collect();
    assert!(ids.contains(&change1) && ids.contains(&change2), "{all}");
    for item in items {
        assert_eq!(item["files"].as_array().map(Vec::len), Some(1), "{item}");
        assert_eq!(item["files"][0]["path"], "README.md", "{item}");
    }
    let page1 = client.call("change.list", json!({ "workspace_id": id, "limit": 1 }));
    let first = page1["items"].as_array().expect("items");
    assert_eq!(first.len(), 1, "{page1}");
    assert_eq!(first[0]["change_id"], ids[0], "{page1}");
    let cursor = page1["next_cursor"].as_str().expect("next cursor");
    let page2 = client.call(
        "change.list",
        json!({ "workspace_id": id, "limit": 1, "cursor": cursor }),
    );
    let second = page2["items"].as_array().expect("items");
    assert_eq!(second.len(), 1, "{page2}");
    assert_eq!(second[0]["change_id"], ids[1], "{page2}");
    assert_eq!(page2["next_cursor"], Value::Null, "{page2}");
    let kept = client.call(
        "change.list",
        json!({ "workspace_id": id, "review_state": "kept" }),
    );
    assert_eq!(kept["items"], json!([]), "{kept}");
    let bad_cursor = client.error(
        "change.list",
        json!({ "workspace_id": id, "cursor": "không-phải" }),
    );
    assert_eq!(bad_cursor["code"], "invalid_params", "{bad_cursor}");
    assert_eq!(bad_cursor["details"]["field"], "cursor", "{bad_cursor}");

    let diff = client.call(
        "change.diff.get",
        json!({ "change_id": change2, "path": "README.md" }),
    );
    assert_eq!(diff["binary"], false, "{diff}");
    let blob = client.call("blob.read", json!({ "blob_id": diff["diff"] }));
    let text = blob["data"].as_str().expect("diff text");
    assert!(
        text.starts_with("--- a/README.md\n+++ b/README.md\n"),
        "{text}"
    );
    assert!(text.contains("@@ -"), "{text}");
    assert!(text.contains("+line4\n"), "{text}");
    assert!(text.contains(" line3\n"), "{text}");
    let diff_missing = client.error(
        "change.diff.get",
        json!({ "change_id": change2, "path": "nope.txt" }),
    );
    assert_eq!(diff_missing["code"], "not_found", "{diff_missing}");
    let diff_unknown = client.error(
        "change.diff.get",
        json!({ "change_id": "chg_none", "path": "README.md" }),
    );
    assert_eq!(diff_unknown["code"], "not_found", "{diff_unknown}");

    let reverted = client.call(
        "change.review",
        json!({
            "change_id": change2,
            "action": "revert",
            "target": { "kind": "all" },
        }),
    );
    assert_eq!(reverted["reverted"], json!(["README.md"]), "{reverted}");
    assert_eq!(reverted["conflicts"], json!([]), "{reverted}");
    let changes = reverted["changes"].as_array().expect("changes");
    assert_eq!(changes.len(), 1, "{reverted}");
    assert_eq!(changes[0]["change_id"], change2, "{reverted}");
    assert_eq!(changes[0]["review_state"], "reverted", "{reverted}");
    assert_eq!(
        changes[0]["files"][0]["review_state"], "reverted",
        "{reverted}"
    );
    let event = client.event(&topic, "review.changed");
    assert_eq!(event["change_id"], change2, "{event}");
    assert_eq!(event["review_state"], "reverted", "{event}");
    assert_eq!(event["files"][0]["path"], "README.md", "{event}");
    assert_eq!(
        workspace.read("README.md"),
        b"line1\nline2 changed\nline3\n"
    );

    let kept_change = client.call(
        "change.review",
        json!({
            "change_id": change2,
            "action": "keep",
            "target": { "kind": "all" },
        }),
    );
    assert_eq!(
        kept_change["changes"][0]["review_state"], "kept",
        "{kept_change}"
    );
    let event = client.event(&topic, "review.changed");
    assert_eq!(event["change_id"], change2, "{event}");
    assert_eq!(event["review_state"], "kept", "{event}");

    let first_change = client.call("change.get", json!({ "change_id": change1 }));
    let hunk_id = first_change["files"][0]["hunks"][0]["hunk_id"]
        .as_str()
        .expect("hunk id")
        .to_owned();
    let kept_hunk = client.call(
        "change.review",
        json!({
            "change_id": change1,
            "action": "keep",
            "target": { "kind": "hunks", "hunk_ids": [hunk_id] },
        }),
    );
    assert_eq!(
        kept_hunk["changes"][0]["review_state"], "kept",
        "{kept_hunk}"
    );
    let event = client.event(&topic, "review.changed");
    assert_eq!(event["change_id"], change1, "{event}");

    let reverted_file = client.call(
        "change.review",
        json!({
            "change_id": change1,
            "action": "revert",
            "target": { "kind": "files", "paths": ["README.md"] },
        }),
    );
    assert_eq!(
        reverted_file["reverted"],
        json!(["README.md"]),
        "{reverted_file}"
    );
    assert_eq!(
        reverted_file["changes"][0]["review_state"], "reverted",
        "{reverted_file}"
    );
    let event = client.event(&topic, "review.changed");
    assert_eq!(event["change_id"], change1, "{event}");
    assert_eq!(workspace.read("README.md"), b"line1\nline2\nline3\n");

    let no_target = client.error(
        "change.review",
        json!({ "action": "keep", "target": { "kind": "all" } }),
    );
    assert_eq!(no_target["code"], "invalid_params", "{no_target}");
    assert_eq!(no_target["details"]["field"], "change_id", "{no_target}");
    let unknown_change = client.error(
        "change.review",
        json!({
            "change_id": "chg_none",
            "action": "keep",
            "target": { "kind": "all" },
        }),
    );
    assert_eq!(unknown_change["code"], "not_found", "{unknown_change}");

    let created = client.call(
        "session.create",
        json!({
            "workspace_id": id,
            "model_ref": { "provider_id": "mock", "model_id": "mock" },
        }),
    );
    let session_id = created["session"]["session_id"]
        .as_str()
        .expect("session id")
        .to_owned();
    let session_files = client.call("change.file.list", json!({ "session_id": session_id }));
    assert_eq!(session_files["items"], json!([]), "{session_files}");
    assert!(
        session_files["watermark"]["epoch"].as_str().is_some(),
        "{session_files}"
    );
    let no_session = client.error("change.file.list", json!({ "session_id": "s_none" }));
    assert_eq!(no_session["code"], "not_found", "{no_session}");
    client.close();
}
