//! `company.*` trên host thật: tổ chức, nhân viên, tài liệu và dữ liệu còn
//! sau khi khởi động lại.

use crate::common;

use common::ProfileFixture;
use common::v4::Client;
use serde_json::{Value, json};

fn has_method(hello: &Value, name: &str) -> bool {
    hello["methods"]
        .as_array()
        .is_some_and(|methods| methods.iter().any(|method| method == name))
}

fn employee_spec(department_id: &str) -> Value {
    json!({
        "name": "An",
        "title": "Kỹ sư",
        "department_id": department_id,
        "role_template": "worker",
        "harness": { "type": "native" },
        "model_policy": {
            "free_first": true,
            "light": [],
            "standard": [],
            "strong": [],
        },
        "skills": [],
        "mcp_servers": [],
        "acp_agents": [],
        "connector_accounts": [],
        "execution": "host",
        "max_parallel_runs": 1,
        "autonomy": "ask_always",
        "enabled": true,
    })
}

#[test]
fn an_employee_is_added_read_updated_and_kept() {
    let profile = ProfileFixture::new();
    let (mut client, hello) = Client::open(&profile);
    for method in [
        "company.org.get",
        "company.org.upsert",
        "company.employee.upsert",
        "company.employee.doc.get",
        "company.employee.doc.update",
        "company.summary",
        "company.project.list",
        "company.connector.list",
    ] {
        assert!(has_method(&hello, method), "missing {method}: {hello}");
    }
    let organization = client.call("company.org.get", json!({}));
    assert!(organization["departments"].is_array(), "{organization}");

    let department = client.call(
        "company.org.upsert",
        json!({ "spec": { "name": "Kỹ thuật", "enabled": true } }),
    );
    let department_id = department["department_id"]
        .as_str()
        .expect("department id")
        .to_owned();
    assert_eq!(department["spec"]["name"], "Kỹ thuật", "{department}");
    assert_eq!(department["path"], department_id, "{department}");
    assert!(
        department["revision"]
            .as_u64()
            .is_some_and(|value| value > 0),
        "{department}"
    );
    let department_revision = department["revision"].clone();
    let changed = client.call(
        "company.org.upsert",
        json!({
            "department_id": department_id,
            "spec": { "name": "Kỹ thuật 2", "enabled": true },
            "expected_revision": department_revision,
        }),
    );
    assert_eq!(changed["spec"]["name"], "Kỹ thuật 2", "{changed}");
    assert_ne!(changed["revision"], department_revision, "{changed}");
    let stale = client.error(
        "company.org.upsert",
        json!({
            "department_id": department_id,
            "spec": { "name": "Kỹ thuật 3", "enabled": true },
            "expected_revision": department_revision,
        }),
    );
    assert_eq!(stale["code"], "conflict", "{stale}");
    assert_eq!(
        stale["details"]["current_revision"], changed["revision"],
        "{stale}"
    );
    client.call(
        "company.org.upsert",
        json!({
            "department_id": department_id,
            "spec": { "name": "Kỹ thuật", "enabled": true },
            "expected_revision": changed["revision"],
        }),
    );

    let employee = client.call(
        "company.employee.upsert",
        json!({ "spec": employee_spec(&department_id) }),
    );
    let employee_id = employee["employee_id"]
        .as_str()
        .expect("employee id")
        .to_owned();
    assert_eq!(employee["spec"]["name"], "An", "{employee}");
    assert_eq!(
        employee["spec"]["department_id"], department_id,
        "{employee}"
    );
    assert_eq!(employee["spec"]["harness"]["type"], "native", "{employee}");

    let organization = client.call("company.org.get", json!({}));
    assert!(
        organization["departments"]
            .as_array()
            .is_some_and(|items| items
                .iter()
                .any(|item| item["department_id"] == department_id)),
        "{organization}"
    );
    assert!(
        organization["employees"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["employee_id"] == employee_id)),
        "{organization}"
    );

    let summary = client.call("company.summary", json!({}));
    assert!(summary["employees_total"].as_u64().is_some(), "{summary}");
    assert!(
        summary["employees_total"].as_u64().unwrap_or(0) >= 1,
        "{summary}"
    );

    let doc = client.call(
        "company.employee.doc.get",
        json!({ "employee_id": employee_id, "kind": "soul" }),
    );
    assert_eq!(doc["kind"], "soul", "{doc}");
    let revision = doc["revision"].clone();
    let updated = client.call(
        "company.employee.doc.update",
        json!({
            "employee_id": employee_id,
            "kind": "soul",
            "content": "Bạn là nhân viên kiểm thử.\n",
            "expected_revision": revision,
        }),
    );
    assert_eq!(
        updated["content"], "Bạn là nhân viên kiểm thử.\n",
        "{updated}"
    );
    let stale = client.error(
        "company.employee.doc.update",
        json!({
            "employee_id": employee_id,
            "kind": "soul",
            "content": "Đổi lần nữa.\n",
            "expected_revision": revision,
        }),
    );
    assert_eq!(stale["code"], "invalid_state", "{stale}");

    let bad = client.error(
        "company.employee.upsert",
        json!({ "spec": employee_spec("không-có") }),
    );
    assert_eq!(bad["code"], "invalid_params", "{bad}");

    let projects = client.call("company.project.list", json!({}));
    assert!(projects["items"].is_array(), "{projects}");
    let connectors = client.call("company.connector.list", json!({}));
    assert!(connectors["items"].is_array(), "{connectors}");
    client.close();

    // Tổ chức, nhân viên và tài liệu còn sau khi khởi động lại.
    let (mut client, _) = Client::open(&profile);
    let organization = client.call("company.org.get", json!({}));
    assert!(
        organization["employees"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["employee_id"] == employee_id)),
        "{organization}"
    );
    let doc = client.call(
        "company.employee.doc.get",
        json!({ "employee_id": employee_id, "kind": "soul" }),
    );
    assert_eq!(doc["content"], "Bạn là nhân viên kiểm thử.\n", "{doc}");
    client.close();
}
