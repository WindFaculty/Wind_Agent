//! `code.trace.*` through a real host process.

use crate::common;

use common::v4::Client;
use common::{ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn names(traces: &Value) -> Vec<&str> {
    traces["items"]
        .as_array()
        .expect("traces")
        .iter()
        .filter_map(|trace| trace["name"].as_str())
        .collect()
}

#[test]
fn rpc_calls_are_traced_without_their_parameters() {
    let profile = ProfileFixture::new();
    let workspace = WorkspaceFixture::new(&[("zz-private-name.txt", "zz-private-body")]);
    let (mut client, _) = Client::open(&profile);
    let workspace_id = client.open_workspace(workspace.path());

    let off = client.call("code.trace.list", json!({}));
    assert!(names(&off).is_empty(), "recording must start off: {off}");

    let on = client.call("code.trace.control", json!({ "enabled": true }));
    assert_eq!(on["enabled"], true, "{on}");
    client.call(
        "file.read",
        json!({ "workspace_id": workspace_id, "path": "zz-private-name.txt" }),
    );
    client.error(
        "file.read",
        json!({ "workspace_id": workspace_id, "path": "zz-private-missing.txt" }),
    );

    let traces = client.call("code.trace.list", json!({}));
    assert_eq!(names(&traces), ["file.read", "file.read"], "{traces}");
    let list = traces["items"].as_array().expect("traces");
    // Newest first: the failed read.
    assert_eq!(list[0]["error"], true);
    assert_eq!(list[1]["error"], false);

    let mut seen = traces.to_string();
    for trace in list {
        let detail = client.call(
            "code.trace.get",
            json!({ "trace_id": trace["trace_id"], "workspace_id": workspace_id }),
        );
        assert_eq!(detail["spans"][0]["category"], "rpc", "{detail}");
        assert!(detail["spans"][0]["duration_us"].is_u64(), "{detail}");
        seen.push_str(&detail.to_string());
    }
    for private in ["zz-private", &workspace_id] {
        assert!(
            !seen.contains(private),
            "{private} leaked into a trace: {seen}"
        );
    }

    client.error("code.trace.get", json!({ "trace_id": "t999" }));
    client.close();
}
