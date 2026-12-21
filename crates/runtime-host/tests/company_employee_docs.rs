//! PH21: employee SOUL.md / MEMORY.md documents (RPC, caps, secrets,
//! optimistic concurrency and path safety).

mod common;

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, error_code};
use serde_json::{Value, json};

fn initialize(host: &mut HostProcess) {
    let response = host.request(
        "initialize",
        json!({
            "protocol_versions": [3],
            "client_info": { "name": "e2e", "version": "0.1.0" },
            "requested_capabilities": [
                "workspace", "fs", "session", "permission", "changeset",
                "models", "credentials", "usage", "settings", "agents", "blob",
                "memory", "hooks", "schedules", "runs", "orch", "vm"
            ],
        }),
    );
    assert!(response.get("error").is_none(), "{response}");
}

fn employee_json(id: &str) -> Value {
    json!({
        "id": id,
        "name": "An Nguyễn",
        "title": "Kỹ sư phần mềm",
        "department_id": "dept-eng",
        "role_template": "worker",
        "harness": { "type": "native" },
        "model_policy": { "free_first": true, "light": [], "standard": [], "strong": [] },
        "skills": [],
        "mcp_servers": [],
        "acp_agents": [],
        "connector_accounts": [],
        "execution": "host",
        "max_parallel_runs": 1,
        "autonomy": "ask_always",
        "enabled": true,
        "created_ms": 0,
        "updated_ms": 0
    })
}

#[test]
fn employee_docs_roundtrip_caps_secrets_conflicts_and_path_safety() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog(&[("mock".to_string(), mock.port)]);
    let mut host = HostProcess::spawn(&profile);
    initialize(&mut host);

    let dept = host.request(
        "company/org/upsert",
        json!({
            "department": {
                "id": "dept-eng", "name": "Kỹ thuật", "path": "eng", "enabled": true
            }
        }),
    );
    assert!(dept.get("error").is_none(), "{dept}");

    let upsert = host.request(
        "company/employee/upsert",
        json!({ "employee": employee_json("emp-1") }),
    );
    assert!(upsert.get("error").is_none(), "{upsert}");

    // Default files are created on upsert.
    let emp_dir = profile
        .root()
        .join("company")
        .join("employees")
        .join("emp-1");
    let soul_path = emp_dir.join("SOUL.md");
    let memory_path = emp_dir.join("MEMORY.md");
    assert!(soul_path.exists(), "default SOUL.md created");
    assert!(memory_path.exists(), "default MEMORY.md created");
    let default_soul = std::fs::read_to_string(&soul_path).expect("default soul");
    assert!(default_soul.contains("An Nguyễn"), "{default_soul}");

    // get returns the default document and its max bytes.
    let got = host.request(
        "company/employee/doc/get",
        json!({ "employee_id": "emp-1", "kind": "soul" }),
    );
    assert!(got.get("error").is_none(), "{got}");
    assert_eq!(got["result"]["content"], default_soul.as_str());
    assert_eq!(got["result"]["max_bytes"], 2048);
    let updated_ms = got["result"]["updated_ms"].as_u64().expect("updated_ms");

    // update roundtrip + stale expected conflict.
    let saved = host.request(
        "company/employee/doc/update",
        json!({
            "employee_id": "emp-1",
            "kind": "soul",
            "content": "Luôn trả lời ngắn gọn.\n",
            "expected_updated_ms": updated_ms
        }),
    );
    assert!(saved.get("error").is_none(), "{saved}");
    assert_eq!(saved["result"]["content"], "Luôn trả lời ngắn gọn.\n");
    assert_eq!(saved["result"]["max_bytes"], 2048);
    let got = host.request(
        "company/employee/doc/get",
        json!({ "employee_id": "emp-1", "kind": "soul" }),
    );
    assert_eq!(got["result"]["content"], "Luôn trả lời ngắn gọn.\n");
    let stale = host.request(
        "company/employee/doc/update",
        json!({
            "employee_id": "emp-1",
            "kind": "soul",
            "content": "ghi đè mù",
            "expected_updated_ms": 1
        }),
    );
    assert_eq!(error_code(&stale), "lifecycle_conflict", "{stale}");

    // Size caps per kind; CRLF is normalised for MEMORY.md.
    let too_big_soul = "a".repeat(2049);
    let res = host.request(
        "company/employee/doc/update",
        json!({ "employee_id": "emp-1", "kind": "soul", "content": too_big_soul }),
    );
    assert_eq!(error_code(&res), "invalid_params", "{res}");
    let memory = host.request(
        "company/employee/doc/update",
        json!({
            "employee_id": "emp-1",
            "kind": "memory",
            "content": "Dòng 1\r\nDòng 2\r\n"
        }),
    );
    assert!(memory.get("error").is_none(), "{memory}");
    assert_eq!(memory["result"]["content"], "Dòng 1\nDòng 2\n");
    assert_eq!(memory["result"]["max_bytes"], 4096);
    let too_big_memory = "b".repeat(4097);
    let res = host.request(
        "company/employee/doc/update",
        json!({ "employee_id": "emp-1", "kind": "memory", "content": too_big_memory }),
    );
    assert_eq!(error_code(&res), "invalid_params", "{res}");

    // Secrets are rejected and never written.
    let secret = "Dùng key sk-proj-extractsecret1234567890abcd để gọi API";
    let res = host.request(
        "company/employee/doc/update",
        json!({ "employee_id": "emp-1", "kind": "memory", "content": secret }),
    );
    assert_eq!(error_code(&res), "invalid_params", "{res}");
    let memory_text = std::fs::read_to_string(&memory_path).expect("memory file");
    assert_eq!(memory_text, "Dòng 1\nDòng 2\n");

    // Unknown employee -> not_found.
    let missing = host.request(
        "company/employee/doc/get",
        json!({ "employee_id": "emp-missing", "kind": "soul" }),
    );
    assert_eq!(error_code(&missing), "not_found", "{missing}");

    // Path traversal ids are mapped to a safe `_h_<hex>` directory key.
    let evil = host.request(
        "company/employee/upsert",
        json!({ "employee": employee_json("../evil") }),
    );
    assert!(evil.get("error").is_none(), "{evil}");
    let expected_key = "_h_2e2e2f6576696c";
    assert!(
        profile
            .root()
            .join("company")
            .join("employees")
            .join(expected_key)
            .join("SOUL.md")
            .exists(),
        "traversal id must use a hashed storage key"
    );
    assert!(!profile.root().join("company").join("evil").exists());
    let got = host.request(
        "company/employee/doc/get",
        json!({ "employee_id": "../evil", "kind": "memory" }),
    );
    assert!(got.get("error").is_none(), "{got}");
    assert!(host.shutdown().success());
}
