//! PH21: employee SOUL.md / MEMORY.md documents (RPC, caps, secrets,
//! optimistic concurrency and path safety).

use crate::common;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture};
use serde_json::{Value, json};

fn employee_spec() -> Value {
    json!({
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
        "enabled": true
    })
}

#[test]
fn employee_docs_roundtrip_caps_secrets_conflicts_and_path_safety() {
    let mock = MockProvider::start(vec![MockStep::Text("ok".to_string())]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[("mock".to_string(), mock.port)]);
    let (mut client, _) = Client::open(&profile);

    client.call(
        "company.org.upsert",
        json!({
            "department_id": "dept-eng",
            "spec": { "name": "Kỹ thuật", "enabled": true }
        }),
    );

    client.call(
        "company.employee.upsert",
        json!({ "employee_id": "emp-1", "spec": employee_spec() }),
    );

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
    let got = client.call(
        "company.employee.doc.get",
        json!({ "employee_id": "emp-1", "kind": "soul" }),
    );
    assert_eq!(got["content"], default_soul.as_str());
    assert_eq!(got["max_bytes"], 2048);
    let revision = got["revision"].as_u64().expect("revision");
    assert_eq!(got["updated_ms"].as_u64(), Some(revision));

    // update roundtrip + stale expected conflict.
    let saved = client.call(
        "company.employee.doc.update",
        json!({
            "employee_id": "emp-1",
            "kind": "soul",
            "content": "Luôn trả lời ngắn gọn.\n",
            "expected_revision": revision
        }),
    );
    assert_eq!(saved["content"], "Luôn trả lời ngắn gọn.\n");
    assert_eq!(saved["max_bytes"], 2048);
    let got = client.call(
        "company.employee.doc.get",
        json!({ "employee_id": "emp-1", "kind": "soul" }),
    );
    assert_eq!(got["content"], "Luôn trả lời ngắn gọn.\n");
    let stale = client.error(
        "company.employee.doc.update",
        json!({
            "employee_id": "emp-1",
            "kind": "soul",
            "content": "ghi đè mù",
            "expected_revision": 1
        }),
    );
    assert_eq!(stale["code"], "invalid_state", "{stale}");

    // Size caps per kind; CRLF is normalised for MEMORY.md.
    let too_big_soul = "a".repeat(2049);
    let res = client.error(
        "company.employee.doc.update",
        json!({ "employee_id": "emp-1", "kind": "soul", "content": too_big_soul }),
    );
    assert_eq!(res["code"], "invalid_params", "{res}");
    let memory = client.call(
        "company.employee.doc.update",
        json!({
            "employee_id": "emp-1",
            "kind": "memory",
            "content": "Dòng 1\r\nDòng 2\r\n"
        }),
    );
    assert_eq!(memory["content"], "Dòng 1\nDòng 2\n");
    assert_eq!(memory["max_bytes"], 4096);
    let too_big_memory = "b".repeat(4097);
    let res = client.error(
        "company.employee.doc.update",
        json!({ "employee_id": "emp-1", "kind": "memory", "content": too_big_memory }),
    );
    assert_eq!(res["code"], "invalid_params", "{res}");

    // Secrets are rejected and never written.
    let secret = "Dùng key sk-proj-extractsecret1234567890abcd để gọi API";
    let res = client.error(
        "company.employee.doc.update",
        json!({ "employee_id": "emp-1", "kind": "memory", "content": secret }),
    );
    assert_eq!(res["code"], "invalid_params", "{res}");
    let memory_text = std::fs::read_to_string(&memory_path).expect("memory file");
    assert_eq!(memory_text, "Dòng 1\nDòng 2\n");

    // Unknown employee -> not_found.
    let missing = client.error(
        "company.employee.doc.get",
        json!({ "employee_id": "emp-missing", "kind": "soul" }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    // Path traversal ids are mapped to a safe `_h_<hex>` directory key.
    client.call(
        "company.employee.upsert",
        json!({ "employee_id": "../evil", "spec": employee_spec() }),
    );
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
    client.call(
        "company.employee.doc.get",
        json!({ "employee_id": "../evil", "kind": "memory" }),
    );
    client.close();
}
