//! API v4 `code.*` on the real host: the code graph, traces and jobs.

use crate::common;

use std::time::{Duration, Instant};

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

fn wait_ready(client: &mut Client, workspace_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let status = client.call("code.graph.status", json!({ "workspace_id": workspace_id }));
        if status["state"] == "ready" {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "code graph never became ready: {status}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn wait_job(client: &mut Client, job_id: &str) -> Value {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let job = client.call("job.get", json!({ "job_id": job_id }));
        if job["state"] != "running" && job["state"] != "queued" {
            return job;
        }
        assert!(Instant::now() < deadline, "job never ended: {job}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// The graph lives in another process: the search must not overtake the save.
#[test]
fn a_search_right_after_a_save_finds_the_new_code() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("src/lib.rs", "pub fn first_name() {}\n")]);
    let (mut client, _) = Client::open(&profile);
    let id = open_workspace(&mut client, &workspace);
    wait_ready(&mut client, &id);
    let file = json!({ "workspace_id": id, "path": "src/lib.rs" });
    let mut version = client.call("file.read", file)["version"].clone();
    for round in 0..40 {
        let name = format!("renamed_in_round_{round}");
        let written = client.call(
            "file.write",
            json!({
                "workspace_id": id,
                "path": "src/lib.rs",
                "expected_version": version,
                "content": format!("pub fn {name}() {{}}\n"),
            }),
        );
        version = written["version"].clone();
        let found = client.call(
            "code.graph.search",
            json!({ "workspace_id": id, "query": name, "limit": 5 }),
        );
        assert!(
            found["hits"]
                .as_array()
                .is_some_and(|hits| hits.iter().any(|hit| hit["node"]["name"] == name.as_str())),
            "round {round}: {found}"
        );
    }
}

#[test]
fn code_graph_queries_traces_and_jobs() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[
        ("src/lib.rs", "pub fn answer() -> u32 {\n    42\n}\n"),
        (
            "src/main.rs",
            "fn main() {\n    let value = answer();\n    println!(\"{}\", value);\n}\n",
        ),
    ]);
    let (mut client, hello) = Client::open(&profile);
    for method in [
        "code.graph.status",
        "code.graph.map",
        "code.graph.search",
        "code.graph.inspect",
        "code.graph.neighbors",
        "code.graph.flow",
        "code.graph.impact",
        "code.graph.refresh",
        "code.trace.control",
        "code.trace.list",
        "code.trace.get",
        "code.lsp.install",
    ] {
        assert!(
            hello["methods"]
                .as_array()
                .is_some_and(|methods| methods.iter().any(|value| value == method)),
            "{method} missing from handshake: {hello}"
        );
    }
    let id = open_workspace(&mut client, &workspace);
    let listed = client.call(
        "file.list",
        json!({ "workspace_id": id, "path": "", "depth": 1 }),
    );
    let topic = format!("workspace:{id}");
    client.call(
        "event.subscribe",
        json!({ "topics": [{ "topic": topic, "since": listed["watermark"] }] }),
    );
    let status = wait_ready(&mut client, &id);
    assert_eq!(status["state"], "ready", "{status}");
    assert!(
        status["snapshot"].as_u64().is_some_and(|value| value >= 1),
        "{status}"
    );
    assert!(
        status["languages"].as_array().is_some_and(|languages| {
            languages.iter().any(|stats| {
                stats["language"] == "rust"
                    && stats["files"].as_u64().is_some_and(|files| files >= 1)
            })
        }),
        "{status}"
    );
    assert_eq!(status["semantic"], "idle", "{status}");
    assert!(status["trace_enabled"].is_boolean(), "{status}");
    let event = client.event(&topic, "code_graph.changed");
    assert!(
        event["snapshot"].as_u64().is_some_and(|value| value >= 1),
        "{event}"
    );
    assert_eq!(event["state"], "ready", "{event}");

    let unknown = client.error(
        "code.graph.status",
        json!({ "workspace_id": "ws_khong_co" }),
    );
    assert_eq!(unknown["code"], "not_found", "{unknown}");

    let map = client.call(
        "code.graph.map",
        json!({ "workspace_id": id, "include_tests": false }),
    );
    let files = map["files"].as_array().expect("files");
    assert!(
        files.iter().any(|file| file["path"] == "src/lib.rs"),
        "{map}"
    );
    assert!(
        files.iter().any(|file| file["path"] == "src/main.rs"),
        "{map}"
    );
    assert!(
        map["files_total"]
            .as_u64()
            .is_some_and(|total| total >= files.len() as u64),
        "{map}"
    );
    assert!(map["links"].is_array(), "{map}");
    let filtered = client.call(
        "code.graph.map",
        json!({ "workspace_id": id, "path": "src", "include_tests": false }),
    );
    assert!(
        filtered["files"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|file| file["path"]
                .as_str()
                .is_some_and(|path| path.starts_with("src")))),
        "{filtered}"
    );

    let found = client.call(
        "code.graph.search",
        json!({ "workspace_id": id, "query": "answer", "limit": 10 }),
    );
    let hits = found["hits"].as_array().expect("hits");
    assert!(!hits.is_empty(), "{found}");
    let hit = hits
        .iter()
        .find(|hit| hit["node"]["file"] == "src/lib.rs" && hit["node"]["name"] == "answer")
        .unwrap_or_else(|| panic!("no answer hit: {found}"));
    assert_eq!(hit["kind"], "function", "{found}");
    assert!(
        hit["score"].as_u64().is_some_and(|score| score > 0),
        "{found}"
    );
    assert!(
        hit["reason"]
            .as_str()
            .is_some_and(|reason| !reason.is_empty()),
        "{found}"
    );
    let empty_query = client.error(
        "code.graph.search",
        json!({ "workspace_id": id, "query": "   " }),
    );
    assert_eq!(empty_query["code"], "invalid_params", "{empty_query}");
    assert_eq!(empty_query["details"]["field"], "query", "{empty_query}");
    assert!(
        empty_query["message"]
            .as_str()
            .is_some_and(|message| message.contains("Chuỗi")),
        "{empty_query}"
    );
    let zero_limit = client.error(
        "code.graph.search",
        json!({ "workspace_id": id, "query": "answer", "limit": 0 }),
    );
    assert_eq!(zero_limit["code"], "invalid_params", "{zero_limit}");
    assert_eq!(zero_limit["details"]["field"], "limit", "{zero_limit}");

    let inspected = client.call(
        "code.graph.inspect",
        json!({ "workspace_id": id, "target": "src/lib.rs" }),
    );
    assert_eq!(inspected["file"]["path"], "src/lib.rs", "{inspected}");
    let symbols = inspected["symbols"].as_array().expect("symbols");
    let answer = symbols
        .iter()
        .find(|symbol| symbol["name"] == "answer")
        .unwrap_or_else(|| panic!("no answer symbol: {inspected}"));
    let symbol_id = answer["id"].as_str().expect("symbol id").to_owned();
    assert_eq!(symbol_id, "src/lib.rs#answer", "{inspected}");
    assert!(
        inspected["incoming"].is_array() && inspected["outgoing"].is_array(),
        "{inspected}"
    );
    let one = client.call(
        "code.graph.inspect",
        json!({ "workspace_id": id, "target": symbol_id }),
    );
    assert_eq!(one["symbols"].as_array().map(Vec::len), Some(1), "{one}");
    assert_eq!(one["symbols"][0]["id"], symbol_id, "{one}");
    let missing = client.error(
        "code.graph.inspect",
        json!({ "workspace_id": id, "target": "khong/co.rs" }),
    );
    assert_eq!(missing["code"], "invalid_params", "{missing}");
    assert!(
        missing["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("Không tìm thấy")),
        "{missing}"
    );

    let neighbors = client.call(
        "code.graph.neighbors",
        json!({
            "workspace_id": id,
            "target": symbol_id,
            "direction": "both",
            "depth": 1,
            "limit": 10,
        }),
    );
    assert!(neighbors["edges"].is_array(), "{neighbors}");
    assert!(neighbors["total"].as_u64().is_some(), "{neighbors}");
    let bad_depth = client.error(
        "code.graph.neighbors",
        json!({ "workspace_id": id, "target": symbol_id, "direction": "out", "depth": 0 }),
    );
    assert_eq!(bad_depth["code"], "invalid_params", "{bad_depth}");
    assert_eq!(bad_depth["details"]["field"], "depth", "{bad_depth}");

    let flow = client.call(
        "code.graph.flow",
        json!({ "workspace_id": id, "entry": symbol_id, "depth": 3, "limit": 20 }),
    );
    assert_eq!(flow["entry"]["name"], "answer", "{flow}");
    assert_eq!(flow["entry"]["symbol_id"], symbol_id, "{flow}");
    assert!(flow["steps"].is_array(), "{flow}");
    assert!(flow["entry_params"].is_array(), "{flow}");
    let file_flow = client.error(
        "code.graph.flow",
        json!({ "workspace_id": id, "entry": "src/lib.rs" }),
    );
    assert_eq!(file_flow["code"], "invalid_params", "{file_flow}");
    assert_eq!(file_flow["details"]["field"], "entry", "{file_flow}");

    let impact = client.call(
        "code.graph.impact",
        json!({ "workspace_id": id, "targets": ["src/lib.rs"], "depth": 2, "limit": 50 }),
    );
    let changed = impact["changed"].as_array().expect("changed");
    assert!(!changed.is_empty(), "{impact}");
    assert_eq!(changed[0]["file"], "src/lib.rs", "{impact}");
    assert!(impact["items"].is_array(), "{impact}");
    assert!(impact["total"].as_u64().is_some(), "{impact}");

    let accepted = client.call("code.graph.refresh", json!({ "workspace_id": id }));
    let job_id = accepted["job_id"].as_str().expect("job id");
    let job = wait_job(&mut client, job_id);
    assert_eq!(job["state"], "succeeded", "{job}");
    let semantic = job["result"]["semantic"].as_str().expect("semantic");
    assert!(
        ["unavailable", "idle", "running", "ready", "stale", "failed"].contains(&semantic),
        "{job}"
    );
    let bad_refresh = client.error(
        "code.graph.refresh",
        json!({ "workspace_id": "ws_khong_co" }),
    );
    assert_eq!(bad_refresh["code"], "not_found", "{bad_refresh}");

    let on = client.call("code.trace.control", json!({ "enabled": true }));
    assert_eq!(on["enabled"], true, "{on}");
    let traces = client.call("code.trace.list", json!({}));
    assert!(traces["items"].is_array(), "{traces}");
    let off = client.call("code.trace.control", json!({ "enabled": false }));
    assert_eq!(off["enabled"], false, "{off}");
    let missing_trace = client.error("code.trace.get", json!({ "trace_id": "tr_khong_co" }));
    assert_eq!(missing_trace["code"], "not_found", "{missing_trace}");
    client.close();

    // The graph is derived from the workspace; it is indexed again after a restart.
    let (mut client, _) = Client::open(&profile);
    wait_ready(&mut client, &id);
    let map = client.call("code.graph.map", json!({ "workspace_id": id }));
    assert!(
        map["files"]
            .as_array()
            .is_some_and(|files| files.iter().any(|file| file["path"] == "src/lib.rs")),
        "{map}"
    );
    client.close();
}

#[test]
fn code_lsp_install_rust_discovers_or_reports_not_found_and_rejects_unknown_fields() {
    let profile = ProfileFixture::new();
    let (mut client, _) = Client::open(&profile);

    // Rust discovery works on machines both with and without the component.
    // Unlike the npm entries, this request can never download a server.
    let accepted = client.call("code.lsp.install", json!({ "language": "rust" }));
    let job_id = accepted["job_id"].as_str().expect("job id");
    let job = wait_job(&mut client, job_id);
    if job["state"] == "failed" {
        assert_eq!(job["error"]["code"], "not_found", "{job}");
        assert!(
            job["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("rust-analyzer")),
            "{job}"
        );
    } else {
        assert_eq!(job["state"], "succeeded", "{job}");
        let result = &job["result"];
        assert_eq!(result["language"], "rust", "{job}");
        assert_eq!(result["downloaded"], false, "{job}");
        assert_eq!(result["artifacts"], json!([]), "{job}");
        let settings = client.call("setting.get", json!({}));
        let entry = &settings["setting"]["lsp"]["installed"][0];
        for field in ["language", "path", "version", "artifacts"] {
            assert_eq!(entry[field], result[field], "{settings}");
        }
    }

    let invalid = client.error(
        "code.lsp.install",
        json!({ "language": "rust", "url": "ignored" }),
    );
    assert_eq!(invalid["code"], "invalid_params", "{invalid}");
    client.close();
}
