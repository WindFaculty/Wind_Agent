//! F22 (PH22): company tier on the orchestration core through the real host
//! and scripted mock provider: CEO plan via orch_plan core, work dispatch with
//! employee profile, review gate maker-checker, approved merge.

use crate::common;

use std::fs;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::v4::Client;
use common::{MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool};
use serde_json::{Value, json};
use windagent_company_api::CompanySettings;
use windagent_disk::ProfileRoot;
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_runtime_host::orchestration::approvals::background_approval_id;
use windagent_runtime_host::work::WorkStore;
use windagent_setting_api::{BackgroundSettings, HostSettings, OrchestrationSettings};
use windagent_testkit::git_repo;
use windagent_testkit::wait_for_value as wait_until;
use windagent_types::SafeU64;

fn write_settings(profile: &ProfileFixture, mutate: impl FnOnce(&mut HostSettings)) {
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.background = Some(BackgroundSettings::default());
    settings.budgets = vec![Budget {
        id: "bg".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Month,
        limit_usd: "100".to_string(),
    }];
    settings.orchestration = Some(OrchestrationSettings {
        enabled: true,
        min_free_disk_gb: SafeU64::new(0),
        ..OrchestrationSettings::default()
    });
    settings.company = Some(CompanySettings {
        enabled: true,
        require_background_budget: true,
        review_rounds_before_escalation: SafeU64::new(2),
        require_independent_reviewer: true,
        ..CompanySettings::default()
    });
    mutate(&mut settings);
    let config = profile.root().join("config");
    fs::create_dir_all(&config).expect("config dir");
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).expect("settings json"),
    )
    .expect("write settings.json");
}

fn model_ref(provider: &str) -> Value {
    json!({ "provider_id": provider, "model_id": provider })
}

fn seed_org(client: &mut Client) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        client.call(
            "company.org.upsert",
            json!({
                "department_id": id,
                "spec": { "name": name, "enabled": true },
            }),
        );
    }
    let employees = [
        (
            "ceo",
            "CEO",
            "Chief Executive",
            "exec",
            None,
            "ceo",
            "mock-ceo",
        ),
        (
            "eng-1",
            "Eng One",
            "Engineer",
            "eng",
            Some("ceo"),
            "engineer",
            "mock-eng",
        ),
        (
            "reviewer",
            "Reviewer",
            "Independent Reviewer",
            "qa",
            Some("ceo"),
            "reviewer",
            "mock-reviewer",
        ),
    ];
    for (id, name, title, dept, reports_to, role, provider) in employees {
        let mut spec = json!({
            "name": name,
            "title": title,
            "department_id": dept,
            "role_template": role,
            "harness": { "type": "native" },
            "model_policy": {
                "free_first": true,
                "default_model": model_ref(provider),
                "light": [model_ref(provider)],
                "standard": [model_ref(provider)],
                "strong": [model_ref(provider)]
            },
            "skills": [],
            "mcp_servers": [],
            "acp_agents": [],
            "connector_accounts": [],
            "execution": "host",
            "max_parallel_runs": 1,
            "autonomy": "auto_inside_policy",
            "enabled": true
        });
        if let Some(manager) = reports_to {
            spec["reports_to"] = json!(manager);
        }
        client.call(
            "company.employee.upsert",
            json!({ "employee_id": id, "spec": spec }),
        );
    }
}

fn company_tasks(client: &mut Client) -> Vec<Value> {
    let res = client.call("company.task.list", json!({}));
    res["items"].as_array().cloned().unwrap_or_default()
}

fn schedule_for(profile: &ProfileFixture, client: &mut Client, employee_id: &str) -> String {
    let store = WorkStore::open(&ProfileRoot::new(profile.root().to_path_buf()).work_db())
        .expect("open work db");
    let schedule_id = store
        .schedules()
        .list(None)
        .expect("list schedules")
        .into_iter()
        .find(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .is_some_and(|id| id.as_str() == employee_id)
        })
        .map(|schedule| schedule.id.as_str().to_string())
        .unwrap_or_else(|| panic!("schedule for {employee_id} not found"));
    let listed = client.call("schedule.list", json!({}));
    assert!(
        listed["items"]
            .as_array()
            .is_some_and(|items| items.iter().any(|item| item["schedule_id"] == schedule_id)),
        "schedule {schedule_id} missing from schedule.list: {listed}"
    );
    schedule_id
}

fn run_now(client: &mut Client, schedule_id: &str) {
    client.call("schedule.run_now", json!({ "schedule_id": schedule_id }));
}

#[test]
fn f22_company_core_ceo_plan_work_review_and_merge() {
    let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    let ceo_mock = MockProvider::start(vec![
        MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
        MockStep::Text("plan written".to_string()),
    ]);
    let eng_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "hello.txt", "content": "hi\n" }),
        )]),
        MockStep::Text("work done".to_string()),
    ]);
    let review_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "submit_review",
            json!({
                "verdict": "approved",
                "criteria": [{ "criterion": "works", "met": true, "evidence": "hello.txt" }],
                "blocking": [],
                "non_blocking": []
            }),
        )]),
        MockStep::Text("review done".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let stderr_path = std::env::temp_dir().join("ph22-host-stderr.log");
    let (mut client, _) = Client::open_logged(&profile, &[], &stderr_path);
    let _workspace_id = client.open_workspace(repo.path());
    seed_org(&mut client);
    client.call(
        "company.employee.doc.update",
        json!({
            "employee_id": "eng-1",
            "kind": "soul",
            "content": "SOUL-MARKER: write hello.txt"
        }),
    );

    let started = client.call(
        "company.start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    let goal_id = started["goal_id"].as_str().expect("goal id").to_string();

    // CEO worker asks the model for the plan; publish write_plan now that the
    // goal id is known.
    let plan = json!({
        "goal_id": goal_id,
        "tasks": [{
            "key": "t1",
            "title": "Build it",
            "department": "eng",
            "brief": "do it",
            "acceptance": ["works"],
            "depends_on": []
        }]
    });
    let body = format!("```json\n{plan}\n```");
    *ceo_calls.lock().unwrap() = Some(vec![tool(
        "write_plan",
        json!({ "title": "Plan", "body": body }),
    )]);

    // Wait for the CEO synthesis task to complete and create the work task.
    let work = wait_until("ceo plan work task", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        tasks
            .iter()
            .find(|task| task["title"] == "Build it")
            .cloned()
    });
    assert_eq!(work["kind"], "work");
    assert_eq!(work["state"], "ready");
    assert_eq!(work["assignee"], "eng-1");
    let work_id = work["task_id"].as_str().unwrap().to_string();

    // Orchestration Run is visible with kind=synthesis/work.
    let runs = client.call("orchestration.run.list", json!({}));
    let runs = runs["items"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run_id = runs[0]["run_id"].as_str().unwrap().to_string();
    let orch_tasks = client.call("orchestration.task.list", json!({ "run_id": run_id }));
    let orch_tasks = orch_tasks["items"].as_array().expect("tasks");
    assert!(
        orch_tasks
            .iter()
            .any(|task| task["kind"] == "synthesis" && task["state"] == "completed"),
        "{orch_tasks:?}"
    );
    assert!(
        orch_tasks
            .iter()
            .any(|task| task["kind"] == "work" && task["state"] == "ready"),
        "{orch_tasks:?}"
    );

    // Dispatch the work task via the employee heartbeat schedule.
    let eng_schedule = schedule_for(&profile, &mut client, "eng-1");
    run_now(&mut client, &eng_schedule);
    let (work_review, review) = wait_until("work review task", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        if work["state"] != "review" {
            return None;
        }
        let review = tasks
            .iter()
            .find(|task| task["kind"] == "review")
            .cloned()?;
        Some((work.clone(), review))
    });
    assert!(work_review["worktree_id"].is_string(), "{work_review}");
    assert_eq!(review["state"], "ready", "{review}");
    assert_eq!(review["assignee"], "reviewer", "{review}");
    assert_eq!(review["review_of"], work_id.as_str(), "{review}");
    assert_eq!(review["depends_on"], json!([work_id]), "{review}");
    // The worktree is not merged before the review approves.
    assert!(!repo.path().join("hello.txt").exists());
    let review_id = review["task_id"].as_str().unwrap().to_string();

    // Dispatch the review task; approved -> merge + done.
    let reviewer_schedule = schedule_for(&profile, &mut client, "reviewer");
    run_now(&mut client, &reviewer_schedule);
    wait_until("review done", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        let review = tasks
            .iter()
            .find(|task| task["task_id"] == review_id.as_str())?;
        (work["state"] == "done" && review["state"] == "done").then_some(())
    });
    let tasks = company_tasks(&mut client);
    let work_done = tasks
        .iter()
        .find(|task| task["task_id"] == work_id.as_str())
        .unwrap();
    assert!(work_done["change_id"].is_string(), "{work_done}");
    let review_done = tasks
        .iter()
        .find(|task| task["task_id"] == review_id.as_str())
        .unwrap();
    assert_eq!(
        review_done["review"]["verdict"], "approved",
        "{review_done}"
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("hello.txt")).expect("merged file"),
        "hi\n"
    );
    // PH21: the employee SOUL.md reached the work worker's context.
    let first_eng_request = eng_mock
        .requests()
        .into_iter()
        .next()
        .expect("eng model request");
    assert!(
        first_eng_request.to_string().contains("SOUL-MARKER"),
        "SOUL.md missing from company worker context"
    );
    client.close();
}

#[test]
fn f22_company_core_changes_requested_creates_revision_then_merges() {
    let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    let ceo_mock = MockProvider::start(vec![
        MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
        MockStep::Text("plan written".to_string()),
    ]);
    let eng_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "hello.txt", "content": "v1\n" }),
        )]),
        MockStep::Text("work v1".to_string()),
    ]);
    let review_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "submit_review",
            json!({
                "verdict": "changes_requested",
                "criteria": [{ "criterion": "works", "met": false, "evidence": "hello.txt v1" }],
                "blocking": ["update to v2"],
                "non_blocking": []
            }),
        )]),
        MockStep::Text("changes requested".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let (mut client, _) = Client::open(&profile);
    let _workspace_id = client.open_workspace(repo.path());
    seed_org(&mut client);

    let started = client.call(
        "company.start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    let goal_id = started["goal_id"].as_str().expect("goal id").to_string();
    let plan = json!({
        "goal_id": goal_id,
        "tasks": [{
            "key": "t1",
            "title": "Build it",
            "department": "eng",
            "brief": "do it",
            "acceptance": ["works"],
            "depends_on": []
        }]
    });
    *ceo_calls.lock().unwrap() = Some(vec![tool(
        "write_plan",
        json!({ "title": "Plan", "body": format!("```json\n{plan}\n```") }),
    )]);
    let work = wait_until("work ready", Duration::from_secs(60), || {
        company_tasks(&mut client)
            .into_iter()
            .find(|task| task["title"] == "Build it")
    });
    let work_id = work["task_id"].as_str().unwrap().to_string();
    let eng_schedule = schedule_for(&profile, &mut client, "eng-1");
    let reviewer_schedule = schedule_for(&profile, &mut client, "reviewer");

    // Attempt 0 -> review task -> changes_requested.
    run_now(&mut client, &eng_schedule);
    let review_id = wait_until("first review ready", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        if work["state"] != "review" {
            return None;
        }
        tasks
            .iter()
            .find(|task| task["kind"] == "review" && task["state"] == "ready")
            .and_then(|task| task["task_id"].as_str().map(str::to_string))
    });
    run_now(&mut client, &reviewer_schedule);
    wait_until("changes requested applied", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        let review = tasks
            .iter()
            .find(|task| task["task_id"] == review_id.as_str())?;
        (work["state"] == "ready"
            && work["attempt"] == 1
            && review["state"] == "done"
            && review["review"]["verdict"] == "changes_requested")
            .then_some(())
    });
    let tasks = company_tasks(&mut client);
    let work = tasks
        .iter()
        .find(|task| task["task_id"] == work_id.as_str())
        .unwrap();
    assert!(
        work["brief"]
            .as_str()
            .unwrap_or_default()
            .contains("Reviewer blocking notes"),
        "{work}"
    );
    assert!(!repo.path().join("hello.txt").exists());

    // Attempt 1 (revision): new model steps, new review task, approved merge.
    eng_mock.set_steps(vec![
        MockStep::ToolCalls(vec![tool("read_file", json!({ "path": "hello.txt" }))]),
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "hello.txt", "content": "v2\n" }),
        )]),
        MockStep::Text("work v2".to_string()),
    ]);
    run_now(&mut client, &eng_schedule);
    let second_review = wait_until("second review ready", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        if work["state"] != "review" || work["attempt"] != 1 {
            return None;
        }
        tasks
            .iter()
            .find(|task| {
                task["kind"] == "review"
                    && task["state"] == "ready"
                    && task["task_id"] != review_id.as_str()
            })
            .and_then(|task| task["task_id"].as_str().map(str::to_string))
    });
    review_mock.set_steps(vec![
        MockStep::ToolCalls(vec![tool(
            "submit_review",
            json!({
                "verdict": "approved",
                "criteria": [{ "criterion": "works", "met": true, "evidence": "hello.txt v2" }],
                "blocking": [],
                "non_blocking": []
            }),
        )]),
        MockStep::Text("approved".to_string()),
    ]);
    run_now(&mut client, &reviewer_schedule);
    wait_until("revision approved", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        let review = tasks
            .iter()
            .find(|task| task["task_id"] == second_review.as_str())?;
        (work["state"] == "done" && review["state"] == "done").then_some(())
    });
    assert_eq!(
        fs::read_to_string(repo.path().join("hello.txt")).expect("merged file"),
        "v2\n"
    );
    client.close();
}

#[test]
fn f22_company_core_review_escalation_lands_in_orch_approvals_and_decides() {
    let ceo_calls: Arc<Mutex<Option<Vec<ToolCallSpec>>>> = Arc::new(Mutex::new(None));
    let ceo_mock = MockProvider::start(vec![
        MockStep::ToolCallsWhen(Arc::clone(&ceo_calls)),
        MockStep::Text("plan written".to_string()),
    ]);
    let eng_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "write_file",
            json!({ "path": "hello.txt", "content": "owner\n" }),
        )]),
        MockStep::Text("work done".to_string()),
    ]);
    let review_mock = MockProvider::start(vec![
        MockStep::ToolCalls(vec![tool(
            "submit_review",
            json!({
                "verdict": "escalated",
                "criteria": [{ "criterion": "works", "met": false, "evidence": "needs owner" }],
                "blocking": ["needs owner"],
                "non_blocking": []
            }),
        )]),
        MockStep::Text("escalated".to_string()),
    ]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let (mut client, _) = Client::open(&profile);
    let _workspace_id = client.open_workspace(repo.path());
    seed_org(&mut client);

    let started = client.call(
        "company.start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    let goal_id = started["goal_id"].as_str().expect("goal id").to_string();
    let plan = json!({
        "goal_id": goal_id,
        "tasks": [{
            "key": "t1",
            "title": "Build it",
            "department": "eng",
            "brief": "do it",
            "acceptance": ["works"],
            "depends_on": []
        }]
    });
    *ceo_calls.lock().unwrap() = Some(vec![tool(
        "write_plan",
        json!({ "title": "Plan", "body": format!("```json\n{plan}\n```") }),
    )]);
    let work = wait_until("work ready", Duration::from_secs(60), || {
        company_tasks(&mut client)
            .into_iter()
            .find(|task| task["title"] == "Build it")
    });
    let work_id = work["task_id"].as_str().unwrap().to_string();
    let eng_schedule = schedule_for(&profile, &mut client, "eng-1");
    let reviewer_schedule = schedule_for(&profile, &mut client, "reviewer");

    run_now(&mut client, &eng_schedule);
    let review_id = wait_until("review ready", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut client);
        let work = tasks
            .iter()
            .find(|task| task["task_id"] == work_id.as_str())?;
        if work["state"] != "review" {
            return None;
        }
        tasks
            .iter()
            .find(|task| task["kind"] == "review" && task["state"] == "ready")
            .and_then(|task| task["task_id"].as_str().map(str::to_string))
    });
    run_now(&mut client, &reviewer_schedule);

    let action_key = format!("company-review-{review_id}");
    let entry = wait_until("escalation approval", Duration::from_secs(60), || {
        let listed = client.call("approval.list", json!({ "state": "pending" }));
        let approvals = listed["items"].as_array()?;
        approvals
            .iter()
            .find(|entry| {
                let summary = entry["summary"].as_str().unwrap_or_default();
                summary.contains(&work_id)
            })
            .cloned()
    });
    let expected_run_id: String =
        rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
            .expect("open scheduler db")
            .query_row(
                "SELECT run_id FROM orch_approvals WHERE action_key=?1",
                [action_key.as_str()],
                |row| row.get(0),
            )
            .expect("approval row");
    let expected_approval_id = background_approval_id(&expected_run_id, None, &action_key);
    assert_eq!(
        entry["approval_id"],
        expected_approval_id.as_str(),
        "{entry}"
    );
    assert_eq!(entry["category"], "merge", "{entry}");
    assert_eq!(
        entry["source"]["run_id"],
        expected_run_id.as_str(),
        "{entry}"
    );
    assert!(
        entry["source"]["worker_id"].is_null(),
        "company approval has no worker dispatch: {entry}"
    );
    let summary = entry["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("escalated"), "{entry}");
    assert!(summary.contains("needs owner"), "{entry}");

    // The escalation is a row of the approvals table, sent by no message.
    {
        let conn = rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
            .expect("open scheduler db");
        let (kind, state, message_id, task_id, review_of, requested_by, category, dispatch_id) =
            conn.query_row(
                "SELECT kind, state, message_id, task_id, review_of, requested_by, category, \
                 dispatch_id FROM orch_approvals WHERE action_key=?1",
                [action_key.as_str()],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, Option<String>>(5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                    ))
                },
            )
            .unwrap();
        assert_eq!(kind, "company_review");
        assert_eq!(state, "pending");
        assert_eq!(message_id, None);
        assert_eq!(task_id.as_deref(), Some(review_id.as_str()));
        assert_eq!(review_of.as_deref(), Some(work_id.as_str()));
        assert_eq!(requested_by.as_deref(), Some("reviewer"));
        assert_eq!(category, "external_agent");
        assert_eq!(dispatch_id, None);
    }

    client.call(
        "approval.decide",
        json!({
            "approval_id": expected_approval_id,
            "decision": "allow",
            "comment": "đồng ý gộp nhé",
        }),
    );
    wait_until(
        "work done after owner approval",
        Duration::from_secs(30),
        || {
            let tasks = company_tasks(&mut client);
            let work = tasks
                .iter()
                .find(|task| task["task_id"] == work_id.as_str())?;
            (work["state"] == "done").then_some(())
        },
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("hello.txt")).expect("merged file"),
        "owner\n"
    );
    let listed = client.call("approval.list", json!({ "state": "pending" }));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    // Second decide sees the resolved entry and answers approval_expired.
    let again = client.error(
        "approval.decide",
        json!({
            "approval_id": expected_approval_id,
            "decision": "allow",
        }),
    );
    assert_eq!(again["code"], "approval_expired", "{again}");
    {
        let conn = rusqlite::Connection::open(profile.root().join("data-v4").join("work.db"))
            .expect("open scheduler db");
        let (state, decided_by, decision_reason, decided_ms): (
            String,
            Option<String>,
            Option<String>,
            Option<i64>,
        ) = conn
            .query_row(
                "SELECT state, decided_by, decision_reason, decided_ms FROM orch_approvals \
                 WHERE action_key=?1",
                [action_key.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(state, "allowed");
        assert_eq!(decided_by.as_deref(), Some("human"));
        assert_eq!(decision_reason.as_deref(), Some("đồng ý gộp nhé"));
        assert!(decided_ms.is_some());
    }
    client.close();
}

#[test]
fn pausing_the_company_stops_its_work_and_projects_and_switches_survive_a_restart() {
    // The CEO's model never answers, so its run is still going at the pause.
    let ceo_mock = MockProvider::start(vec![MockStep::ToolCallsWhen(Arc::new(Mutex::new(None)))]);
    let profile = ProfileFixture::new();
    profile.write_catalog_no_auth(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), ceo_mock.port),
        ("mock-reviewer".to_string(), ceo_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let (mut client, _) = Client::open(&profile);
    client.open_workspace(repo.path());
    seed_org(&mut client);
    let goal = client.call(
        "company.start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    wait_until("the CEO asks its model", Duration::from_secs(60), || {
        (!ceo_mock.requests().is_empty()).then_some(())
    });

    let project = client.call(
        "company.project.upsert",
        json!({ "spec": {
            "goal_id": goal["goal_id"],
            "name": "Web",
            "instructions_path": "docs/web.md",
            "state": "active",
        } }),
    );
    let project_id = project["project_id"].as_str().expect("project id");
    let mut spec = project["spec"].clone();
    spec["state"] = json!("paused");
    client.call(
        "company.project.upsert",
        json!({ "project_id": project_id, "spec": spec }),
    );
    spec["goal_id"] = json!("goal_khong_co");
    let refused = client.error("company.project.upsert", json!({ "spec": spec }));
    assert_eq!(refused["code"], "invalid_params", "{refused}");

    let off = client.call(
        "company.employee.enabled.set",
        json!({ "employee_id": "eng-1", "enabled": false }),
    );
    assert_eq!(off["spec"]["enabled"], false, "{off}");
    let missing = client.error(
        "company.employee.enabled.set",
        json!({ "employee_id": "emp_khong_co", "enabled": false }),
    );
    assert_eq!(missing["code"], "not_found", "{missing}");

    let paused = client.call("company.pause", json!({}));
    assert_eq!(paused["cancelled_runs"], 1, "{paused}");
    let run_id = client.call("orchestration.run.list", json!({}))["items"][0]["run_id"].clone();
    wait_until("the CEO stops", Duration::from_secs(30), || {
        let run = client.call("orchestration.run.get", json!({ "run_id": run_id }));
        (run["tasks"][0]["workers"][0]["state"] == "stopped").then_some(())
    });
    client.close();

    let (mut client, _) = Client::open(&profile);
    let projects = client.call(
        "company.project.list",
        json!({ "goal_id": goal["goal_id"] }),
    );
    assert_eq!(projects["items"][0]["project_id"], project_id, "{projects}");
    assert_eq!(
        projects["items"][0]["spec"]["state"], "paused",
        "{projects}"
    );
    let org = client.call("company.org.get", json!({}));
    let engineer = org["employees"]
        .as_array()
        .and_then(|items| items.iter().find(|item| item["employee_id"] == "eng-1"))
        .unwrap_or_else(|| panic!("{org}"));
    assert_eq!(engineer["spec"]["enabled"], false, "{engineer}");
    let schedules = client.call("schedule.list", json!({}));
    let schedules = schedules["items"].as_array().expect("schedules");
    assert!(!schedules.is_empty());
    for schedule in schedules {
        assert_eq!(schedule["paused"], true, "{schedule}");
    }
    client.close();
}
