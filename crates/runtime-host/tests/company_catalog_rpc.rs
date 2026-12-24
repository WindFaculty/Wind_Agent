#![cfg(windows)]

//! Phase 8 catalog/connector/summary RPCs over the real stdio host: install a
//! manifest-verified local team bundle, list teams/connectors, seed summary
//! counts, uninstall without deleting rows, and refuse drifted manifests.

mod common;

use std::fs;

use common::{HostProcess, ProfileFixture, error_code};
use serde_json::{Value, json};
use windagent_company_api::{
    AutonomyLevel, CompanyTask, ConnectorAccount, Department, EmployeeHarness, EmployeeProfile,
    Goal, GoalState, ModelPolicy, TaskKind, TaskState,
};
use windagent_runtime_host::work::WorkStore;
use windagent_schedule_api::{Schedule, ScheduleTrigger};
use windagent_store::ProfileRoot;
use windagent_text::sha256_hex;
use windagent_types::{
    CompanyTaskId, DepartmentId, EmployeeId, GoalId, RunId, RunState, SafeU64, ScheduleId,
    WorkspaceId,
};
use windagent_vm_api::SessionExecution;

const TEAM_KEY: &str = "demo-team";
const TEAM_VERSION: &str = "1.0.0";

fn store_for(profile: &ProfileFixture) -> WorkStore {
    WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).schedules_path())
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

fn task(id: &str, state: TaskState) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::from(id),
        project_id: None,
        goal_id: GoalId::from("goal-1"),
        parent_id: None,
        kind: TaskKind::Work,
        title: format!("Task {id}"),
        brief: "brief".to_string(),
        acceptance: vec!["done".to_string()],
        assignee: None,
        department_id: None,
        state,
        depends_on: Vec::new(),
        checkout: None,
        review_of: None,
        worktree_id: None,
        changeset_id: None,
        review: None,
        attempt: SafeU64::new(0),
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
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

fn spawn_host(profile: &ProfileFixture) -> HostProcess {
    profile.write_catalog(&[]);
    let mut host = HostProcess::spawn(profile);
    host.initialize();
    host
}

/// PH22: enables company.orchestration_core, running the one-way migration
/// over the fixtures seeded so far.
fn enable_core(host: &mut HostProcess) {
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    let object = settings.as_object_mut().expect("settings object");
    let company = object
        .entry("company".to_string())
        .or_insert_with(|| json!({}));
    company["enabled"] = json!(true);
    company["orchestration_core"] = json!(true);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
}

fn catalog_install_connectors_summary_and_uninstall_over_rpc_mode(core: bool) {
    let profile = ProfileFixture::new();
    write_bundle(&profile);
    let mut host = spawn_host(&profile);
    let _ws_dir = tempfile::tempdir().expect("workspace temp");
    if core {
        host.open_workspace(_ws_dir.path());
    }

    let listed = host.request("company/team/list", json!({}));
    assert!(listed.get("error").is_none(), "{listed}");
    assert_eq!(listed["result"]["teams"].as_array().map(Vec::len), Some(1));
    assert_eq!(listed["result"]["teams"][0]["key"], TEAM_KEY);
    assert_eq!(listed["result"]["teams"][0]["version"], TEAM_VERSION);

    let installed = host.request(
        "company/team/install",
        json!({ "key": TEAM_KEY, "version": TEAM_VERSION }),
    );
    assert!(installed.get("error").is_none(), "{installed}");
    assert_eq!(installed["result"]["installed_employees"], 2);
    assert_eq!(installed["result"]["departments"], 1);

    let org = host.request("company/org/get", json!({}));
    assert!(org.get("error").is_none(), "{org}");
    assert_eq!(
        org["result"]["departments"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(org["result"]["departments"][0]["path"], "eng");
    assert_eq!(org["result"]["employees"].as_array().map(Vec::len), Some(2));

    // Connector upsert/list and validation over the RPC surface.
    let bad_owner = host.request(
        "company/connector/upsert",
        json!({
            "account": {
                "id": "acct-bad",
                "label": "Bad",
                "kind": "github",
                "credential_target": "mcp:ghost:github:api_token",
                "owner_employee": "ghost",
                "enabled": true
            }
        }),
    );
    assert_eq!(error_code(&bad_owner), "invalid_params", "{bad_owner}");
    let blank_label = host.request(
        "company/connector/upsert",
        json!({
            "account": {
                "id": "acct-bad",
                "label": " ",
                "kind": "github",
                "credential_target": "mcp:emp-1:github:api_token",
                "owner_employee": "emp-1",
                "enabled": true
            }
        }),
    );
    assert_eq!(error_code(&blank_label), "invalid_params", "{blank_label}");
    let added = host.request(
        "company/connector/upsert",
        json!({
            "account": {
                "id": "acct-1",
                "label": "Admin GitHub",
                "kind": "github",
                "credential_target": "mcp:emp-1:github:api_token",
                "owner_employee": "emp-1",
                "enabled": true
            }
        }),
    );
    assert!(added.get("error").is_none(), "{added}");
    assert_eq!(added["result"]["account"]["id"], "acct-1");
    let accounts = host.request("company/connector/list", json!({}));
    assert!(accounts.get("error").is_none(), "{accounts}");
    let listed_accounts = accounts["result"]["accounts"].as_array().expect("accounts");
    assert_eq!(listed_accounts.len(), 2, "{accounts}");
    assert_eq!(listed_accounts[0]["id"], "acct-1");
    assert_eq!(listed_accounts[1]["id"], "acct-2");

    // Budgets come from the gateway status service (reused DTO).
    let settings = host.request("settings/get", json!({}));
    let mut updated = settings["result"]["settings"].clone();
    updated["budgets"] = json!([{
        "id": "company-total",
        "scope": "total",
        "period": "day",
        "limit_usd": "10"
    }]);
    let saved_settings = host.request("settings/update", json!({ "settings": updated }));
    assert!(saved_settings.get("error").is_none(), "{saved_settings}");

    // Seed two tasks and a company/legacy-marker/plain run mix.
    let store = store_for(&profile);
    store
        .insert_task(&task("task-ready", TaskState::Ready))
        .unwrap();
    store
        .insert_task(&task("task-active", TaskState::InProgress))
        .unwrap();
    if core {
        if store.get_goal(&GoalId::from("goal-1")).unwrap().is_none() {
            store
                .insert_goal(&Goal {
                    id: GoalId::from("goal-1"),
                    parent_id: None,
                    title: "Goal".to_string(),
                    statement: "Statement".to_string(),
                    done_criteria: Vec::new(),
                    owner: "owner".to_string(),
                    state: GoalState::Active,
                    created_ms: SafeU64::new(1),
                    updated_ms: SafeU64::new(1),
                })
                .unwrap();
        }
        enable_core(&mut host);
    }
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
    let mut marker_run =
        windagent_run::RunRow::from(&schedule.new_run(RunId::from("run-marker"), 1_000, false, 2));
    marker_run.schedule_id = ScheduleId::from("other-schedule");
    marker_run.prompt = "COMPANY_EMPLOYEE:emp-2\nlegacy".to_string();
    marker_run.state = RunState::Queued;
    store.runs().insert_run(&marker_run).unwrap();
    let mut plain_run =
        windagent_run::RunRow::from(&schedule.new_run(RunId::from("run-plain"), 1_000, false, 3));
    plain_run.schedule_id = ScheduleId::from("other-schedule");
    plain_run.prompt = "plain".to_string();
    plain_run.state = RunState::Failed;
    store.runs().insert_run(&plain_run).unwrap();

    let summary = host.request("company/summary", json!({}));
    assert!(summary.get("error").is_none(), "{summary}");
    let summary = &summary["result"]["summary"];
    assert_eq!(summary["tasks_by_state"]["ready"], 1, "{summary}");
    assert_eq!(summary["tasks_by_state"]["in_progress"], 1, "{summary}");
    assert_eq!(summary["runs_by_state"]["done"], 1, "{summary}");
    assert_eq!(summary["runs_by_state"]["queued"], 1, "{summary}");
    assert_eq!(summary["runs_by_state"]["failed"], Value::Null, "{summary}");
    assert_eq!(summary["employees_total"], 2);
    assert_eq!(summary["employees_enabled"], 2);
    assert_eq!(summary["budgets"].as_array().map(Vec::len), Some(1));
    assert_eq!(summary["budgets"][0]["id"], "company-total");

    // Uninstall disables employees and pauses their schedules, keeps rows.
    let uninstalled = host.request("company/team/uninstall", json!({ "key": TEAM_KEY }));
    assert!(uninstalled.get("error").is_none(), "{uninstalled}");
    let org_after = host.request("company/org/get", json!({}));
    assert_eq!(
        org_after["result"]["employees"].as_array().map(Vec::len),
        Some(2)
    );
    assert!(
        org_after["result"]["employees"]
            .as_array()
            .unwrap()
            .iter()
            .all(|employee| employee["enabled"] == false),
        "{org_after}"
    );
    let schedules = host.request("schedule/list", json!({}));
    assert!(schedules.get("error").is_none(), "{schedules}");
    assert!(
        schedules["result"]["schedules"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|schedule| schedule["employee_id"].is_string())
            .all(|schedule| schedule["paused"] == true),
        "{schedules}"
    );
    let summary_after = host.request("company/summary", json!({}));
    assert_eq!(
        summary_after["result"]["summary"]["employees_total"], 2,
        "{summary_after}"
    );
    assert_eq!(
        summary_after["result"]["summary"]["employees_enabled"], 0,
        "{summary_after}"
    );
    let again = host.request("company/team/uninstall", json!({ "key": TEAM_KEY }));
    assert_eq!(error_code(&again), "not_found", "{again}");

    assert_eq!(host.shutdown().code(), Some(0));
}

fn catalog_install_refuses_tampered_manifest_with_zero_rows_mode(core: bool) {
    let profile = ProfileFixture::new();
    let dir = write_bundle(&profile);
    let mut employees = fs::read(dir.join("employees.json")).unwrap();
    employees.push(b'\n');
    fs::write(dir.join("employees.json"), employees).unwrap();
    let mut host = spawn_host(&profile);
    if core {
        enable_core(&mut host);
    }

    let refused = host.request(
        "company/team/install",
        json!({ "key": TEAM_KEY, "version": TEAM_VERSION }),
    );
    assert_eq!(error_code(&refused), "invalid_params", "{refused}");

    let org = host.request("company/org/get", json!({}));
    assert!(org.get("error").is_none(), "{org}");
    assert_eq!(
        org["result"]["departments"].as_array().map(Vec::len),
        Some(0)
    );
    assert_eq!(org["result"]["employees"].as_array().map(Vec::len), Some(0));
    let accounts = host.request("company/connector/list", json!({}));
    assert_eq!(
        accounts["result"]["accounts"].as_array().map(Vec::len),
        Some(0),
        "{accounts}"
    );
    let summary = host.request("company/summary", json!({}));
    assert_eq!(summary["result"]["summary"]["employees_total"], 0);

    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn catalog_install_connectors_summary_and_uninstall_over_rpc() {
    for core in [false, true] {
        catalog_install_connectors_summary_and_uninstall_over_rpc_mode(core);
    }
}

#[test]
fn catalog_install_refuses_tampered_manifest_with_zero_rows() {
    for core in [false, true] {
        catalog_install_refuses_tampered_manifest_with_zero_rows_mode(core);
    }
}
