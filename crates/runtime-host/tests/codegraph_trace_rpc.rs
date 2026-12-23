//! `codegraph/trace_*` through a real host process.

mod common;

use common::{HostProcess, ProfileFixture, WorkspaceFixture};
use serde_json::{Value, json};

fn names(traces: &Value) -> Vec<&str> {
    traces["result"]["traces"]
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
    let mut host = HostProcess::spawn(&profile);
    let initialized = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "e2e", "version": "0.1.0" },
            "requested_capabilities": ["workspace", "fs", "codegraph"],
        }),
    );
    assert!(initialized.get("error").is_none(), "{initialized}");
    let workspace_id = host.open_workspace(workspace.path());

    let off = host.request("codegraph/trace_list", json!({}));
    assert!(names(&off).is_empty(), "recording must start off: {off}");

    let on = host.request("codegraph/trace_control", json!({ "enabled": true }));
    assert_eq!(on["result"]["enabled"], true, "{on}");
    let ok = host.request(
        "fs/read",
        json!({ "workspace_id": workspace_id, "path": "zz-private-name.txt" }),
    );
    assert!(ok.get("error").is_none(), "{ok}");
    let failed = host.request(
        "fs/read",
        json!({ "workspace_id": workspace_id, "path": "zz-private-missing.txt" }),
    );
    assert!(failed.get("error").is_some(), "{failed}");

    let traces = host.request("codegraph/trace_list", json!({}));
    assert_eq!(names(&traces), ["fs/read", "fs/read"], "{traces}");
    let list = traces["result"]["traces"].as_array().expect("traces");
    // Newest first: the failed read.
    assert_eq!(list[0]["error"], true);
    assert_eq!(list[1]["error"], false);

    let mut seen = traces.to_string();
    for trace in list {
        let detail = host.request(
            "codegraph/trace_get",
            json!({ "trace_id": trace["trace_id"], "workspace_id": workspace_id }),
        );
        assert_eq!(detail["result"]["spans"][0]["category"], "rpc", "{detail}");
        assert!(
            detail["result"]["spans"][0]["duration_us"].is_u64(),
            "{detail}"
        );
        seen.push_str(&detail.to_string());
    }
    for private in ["zz-private", &workspace_id] {
        assert!(
            !seen.contains(private),
            "{private} leaked into a trace: {seen}"
        );
    }

    let unknown = host.request("codegraph/trace_get", json!({ "trace_id": "t999" }));
    assert!(unknown.get("error").is_some(), "{unknown}");
    assert_eq!(host.shutdown().code(), Some(0));
}
