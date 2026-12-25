#![cfg(windows)]

//! Phase 8 catalog/connector/summary RPCs over the real stdio host: install a
//! manifest-verified local team bundle, list teams/connectors, seed summary
//! counts, uninstall without deleting rows, and refuse drifted manifests.

use crate::common;

use std::fs;

use common::ProfileFixture;
use common::company::seed_task;
use common::v4::Client;
use serde_json::{Value, json};
use windagent_company_api::{
    AutonomyLevel, ConnectorAccount, Department, EmployeeHarness, EmployeeProfile, ModelPolicy,
    TaskKind, TaskState,
};
use windagent_disk::ProfileRoot;
use windagent_runtime_host::work::WorkStore;
use windagent_schedule_api::{Schedule, ScheduleTrigger};
use windagent_text::sha256_hex;
use windagent_types::{
    DepartmentId, EmployeeId, RunId, RunState, SafeU64, ScheduleId, WorkspaceId,
};
use windagent_vm_api::SessionExecution;

const TEAM_KEY: &str = "demo-team";
const TEAM_VERSION: &str = "1.0.0";

fn store_for(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open scheduler store")
}

fn department(id: &str, parent: Option<&str>) -> Department {
    Department {
        id: DepartmentId::from(id),
        name: format!("Dept {id}"),
        parent_id: parent.map(DepartmentId::from),
        path: String::new(),
        enabled: true,
    }
}

fn employee(id: &str, department: &str, reports_to: Option<&str>) -> EmployeeProfile {
    EmployeeProfile {
        id: EmployeeId::from(id),
        name: format!("Employee {id}"),
        title: "Engineer".to_string(),
        department_id: DepartmentId::from(department),
        reports_to: reports_to.map(EmployeeId::from),
        role_template: "engineer".to_string(),
        harness: EmployeeHarness::Native,
        model_policy: ModelPolicy {
            free_first: true,
            default_model: None,
            light: Vec::new(),
            standard: Vec::new(),
            strong: Vec::new(),
        },
        skills: Vec::new(),
        mcp_servers: Vec::new(),
        acp_agents: Vec::new(),
        connector_accounts: Vec::new(),
        execution: SessionExecution::Host,
        vm: None,
        max_parallel_runs: SafeU64::new(1),
        autonomy: AutonomyLevel::AutoInsidePolicy,
        enabled: true,
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
    }
}

fn routine(employee_id: &str) -> Schedule {
    Schedule {
        id: None,
        name: format!("routine-{employee_id}"),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: SafeU64::new(3600),
        },
        workspace_id: WorkspaceId::from("ws-1"),
        prompt: "heartbeat".to_string(),
        model_ref: None,
        mode: Default::default(),
        isolation: Default::default(),
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: None,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: SafeU64::new(0),
        skipped_count: SafeU64::new(0),
        created_at_ms: SafeU64::new(0),
        updated_at_ms: SafeU64::new(0),
        warnings: Vec::new(),
        employee_id: Some(EmployeeId::from(employee_id)),
        task_kinds: vec![TaskKind::Work],
        policy: Default::default(),
        session_reuse: Default::default(),
    }
}

fn write_bundle(profile: &ProfileFixture) -> std::path::PathBuf {
    let catalog = ProfileRoot::new(profile.root().to_path_buf()).catalog_dir();
    let dir = catalog.join("teams").join(TEAM_KEY);
    fs::create_dir_all(&dir).expect("create bundle dir");
    let mut second = employee("emp-2", "eng", Some("emp-1"));
    second.connector_accounts = vec!["acct-2".to_string()];
    let account = ConnectorAccount {
        id: "acct-2".to_string(),
        label: "Worker GitHub".to_string(),
        kind: "github".to_string(),
        credential_target: "mcp:emp-2:github:api_token".to_string(),
        owner_employee: Some(EmployeeId::from("emp-2")),
        enabled: true,
    };
    let files: Vec<(&str, Vec<u8>)> = vec![
        (
            "TEAM.json",
            serde_json::to_vec(&json!({
                "key": TEAM_KEY,
                "version": TEAM_VERSION,
                "name": "Demo Team",
                "description": "Minimal fixture team",
                "includes": [],
            }))
            .unwrap(),
        ),
        (
            "departments.json",
            serde_json::to_vec(&vec![department("eng", None)]).unwrap(),
        ),
        (
            "employees.json",
            serde_json::to_vec(&vec![employee("emp-1", "eng", None), second]).unwrap(),
        ),
        (
            "routines.json",
            serde_json::to_vec(&vec![routine("emp-2")]).unwrap(),
        ),
        ("accounts.json", serde_json::to_vec(&vec![account]).unwrap()),
    ];
    let mut manifest = String::new();
    for (name, bytes) in &files {
        fs::write(dir.join(name), bytes).expect("write bundle file");
        manifest.push_str(&format!("{}  {}\n", sha256_hex(bytes), name));
    }
    fs::write(dir.join("manifest.sha256"), manifest).expect("write manifest");
    dir
}

fn spawn_client(profile: &ProfileFixture) -> Client {
    profile.write_catalog_no_auth(&[]);
    let (client, _) = Client::open(profile);
    client
}

fn count_for_state(counts: &Value, state: &str) -> Option<u64> {
    counts
        .as_array()?
        .iter()
        .find(|entry| entry["state"] == state)
        .and_then(|entry| entry["count"].as_u64())
}

#[test]
fn catalog_install_connectors_summary_and_uninstall_over_rpc() {
    let profile = ProfileFixture::new();
    write_bundle(&profile);
    let mut client = spawn_client(&profile);

    let listed = client.call("company.team.list", json!({}));
    assert_eq!(listed["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["items"][0]["key"], TEAM_KEY);
    assert_eq!(listed["items"][0]["version"], TEAM_VERSION);

    let installed = client.call(
        "company.team.install",
        json!({ "key": TEAM_KEY, "version": TEAM_VERSION }),
    );
    assert_eq!(installed["installed_employees"], 2);
    assert_eq!(installed["departments"], 1);

    let org = client.call("company.org.get", json!({}));
    assert_eq!(org["departments"].as_array().map(Vec::len), Some(1));
    assert_eq!(org["departments"][0]["path"], "eng");
    assert_eq!(org["employees"].as_array().map(Vec::len), Some(2));

    // Connector upsert/list and validation over the RPC surface.
    let bad_owner = client.error(
        "company.connector.upsert",
        json!({
            "account_id": "acct-bad",
            "spec": {
                "label": "Bad",
                "kind": "github",
                "credential_target": "mcp:ghost:github:api_token",
                "owner_employee": "ghost",
                "enabled": true
            }
        }),
    );
    assert_eq!(bad_owner["code"], "invalid_params", "{bad_owner}");
    let blank_label = client.error(
        "company.connector.upsert",
        json!({
            "account_id": "acct-bad",
            "spec": {
                "label": " ",
                "kind": "github",
                "credential_target": "mcp:emp-1:github:api_token",
                "owner_employee": "emp-1",
                "enabled": true
            }
        }),
    );
    assert_eq!(blank_label["code"], "invalid_params", "{blank_label}");
    let added = client.call(
        "company.connector.upsert",
        json!({
            "account_id": "acct-1",
            "spec": {
                "label": "Admin GitHub",
                "kind": "github",
                "credential_target": "mcp:emp-1:github:api_token",
                "owner_employee": "emp-1",
                "enabled": true
            }
        }),
    );
    assert_eq!(added["account_id"], "acct-1");
    let accounts = client.call("company.connector.list", json!({}));
    let listed_accounts = accounts["items"].as_array().expect("accounts");
    assert_eq!(listed_accounts.len(), 2, "{accounts}");
    assert_eq!(listed_accounts[0]["account_id"], "acct-1");
    assert_eq!(listed_accounts[1]["account_id"], "acct-2");

    // Budgets come from the gateway status service (reused DTO).
    let settings = client.call("setting.get", json!({}));
    let revision = settings["setting"]["revision"].clone();
    client.call(
        "setting.update",
        json!({
            "expected_revision": revision,
            "budget": {
                "items": [{
                    "budget_id": "company-total",
                    "scope": "total",
                    "period": "day",
                    "limit_usd": "10"
                }]
            }
        }),
    );

    // Two tasks, one run of the company and one that is not.
    let store = store_for(&profile);
    seed_task(&store, "task-ready", TaskState::Ready, None);
    seed_task(&store, "task-active", TaskState::InProgress, None);
    let schedule = store
        .schedules()
        .list(None)
        .unwrap()
        .into_iter()
        .find(|schedule| schedule.employee_id.is_some())
        .expect("company schedule");
    let mut company_run =
        windagent_run::RunRow::from(&schedule.new_run(RunId::from("run-company"), 1_000, false, 1));
    company_run.state = RunState::Done;
    store.runs().insert_run(&company_run).unwrap();
    let mut plain_run =
        windagent_run::RunRow::from(&schedule.new_run(RunId::from("run-plain"), 1_000, false, 3));
    plain_run.schedule_id = ScheduleId::from("other-schedule");
    plain_run.prompt = "plain".to_string();
    plain_run.state = RunState::Failed;
    store.runs().insert_run(&plain_run).unwrap();

    let summary = client.call("company.summary", json!({}));
    assert_eq!(
        count_for_state(&summary["tasks"], "ready"),
        Some(1),
        "{summary}"
    );
    assert_eq!(
        count_for_state(&summary["tasks"], "in_progress"),
        Some(1),
        "{summary}"
    );
    assert_eq!(
        count_for_state(&summary["runs"], "done"),
        Some(1),
        "{summary}"
    );
    assert_eq!(
        count_for_state(&summary["runs"], "failed"),
        None,
        "{summary}"
    );
    assert_eq!(summary["employees_total"], 2);
    assert_eq!(summary["employees_enabled"], 2);
    assert_eq!(summary["budgets"].as_array().map(Vec::len), Some(1));
    assert_eq!(summary["budgets"][0]["budget_id"], "company-total");

    // Uninstall disables employees and pauses their schedules, keeps rows.
    client.call("company.team.uninstall", json!({ "key": TEAM_KEY }));
    let org_after = client.call("company.org.get", json!({}));
    assert_eq!(org_after["employees"].as_array().map(Vec::len), Some(2));
    assert!(
        org_after["employees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|employee| employee["spec"]["enabled"] == false),
        "{org_after}"
    );
    let schedules = client.call("schedule.list", json!({}));
    let schedule_items = schedules["items"].as_array().expect("schedules");
    assert!(!schedule_items.is_empty(), "{schedules}");
    assert!(
        schedule_items
            .iter()
            .all(|schedule| schedule["paused"] == true),
        "{schedules}"
    );
    assert!(
        store
            .schedules()
            .list(None)
            .unwrap()
            .into_iter()
            .filter(|schedule| schedule.employee_id.is_some())
            .all(|schedule| schedule.paused),
        "company schedules must be paused in store"
    );
    let summary_after = client.call("company.summary", json!({}));
    assert_eq!(summary_after["employees_total"], 2, "{summary_after}");
    assert_eq!(summary_after["employees_enabled"], 0, "{summary_after}");
    let again = client.error("company.team.uninstall", json!({ "key": TEAM_KEY }));
    assert_eq!(again["code"], "not_found", "{again}");

    client.close();
}

#[test]
fn catalog_install_refuses_tampered_manifest_with_zero_rows() {
    let profile = ProfileFixture::new();
    let dir = write_bundle(&profile);
    let mut employees = fs::read(dir.join("employees.json")).unwrap();
    employees.push(b'\n');
    fs::write(dir.join("employees.json"), employees).unwrap();
    let mut client = spawn_client(&profile);

    let refused = client.error(
        "company.team.install",
        json!({ "key": TEAM_KEY, "version": TEAM_VERSION }),
    );
    assert_eq!(refused["code"], "invalid_params", "{refused}");

    let org = client.call("company.org.get", json!({}));
    assert_eq!(org["departments"].as_array().map(Vec::len), Some(0));
    assert_eq!(org["employees"].as_array().map(Vec::len), Some(0));
    let accounts = client.call("company.connector.list", json!({}));
    assert_eq!(
        accounts["items"].as_array().map(Vec::len),
        Some(0),
        "{accounts}"
    );
    let summary = client.call("company.summary", json!({}));
    assert_eq!(summary["employees_total"], 0);

    client.close();
}
