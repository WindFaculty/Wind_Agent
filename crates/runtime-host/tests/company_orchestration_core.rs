//! F22 (PH22): company tier on the orchestration core through the real host
//! and scripted mock provider: CEO plan via orch_plan core, work dispatch with
//! employee profile, review gate maker-checker, approved merge.

mod common;

use std::fs;
use std::os::windows::process::CommandExt as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{HostProcess, MockProvider, MockStep, ProfileFixture, ToolCallSpec, tool};
use serde_json::{Value, json};
use windagent_protocol::v3::{
    BackgroundSettings, Budget, BudgetPeriod, BudgetScope, CompanySettings, HostSettings,
    OrchestrationSettings, SafeU64,
};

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
        orchestration_core: true,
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

fn set_credential(host: &mut HostProcess, provider: &str) {
    let res = host.request(
        "debug/set_test_credential",
        json!({ "provider_id": provider, "value": "wa-test-key" }),
    );
    assert!(res.get("error").is_none(), "{provider}: {res}");
}

fn git_repo(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("repo temp");
    let root = dir.path();
    for (path, content) in files {
        let target = root.join(path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).expect("fixture dir");
        }
        fs::write(&target, content).expect("fixture file");
    }
    let run = |args: &[&str]| {
        let mut command = std::process::Command::new("git");
        command
            .creation_flags(0x08000000)
            .args(args)
            .current_dir(root)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com");
        let status = command.status().expect("git");
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "--quiet"]);
    run(&["add", "."]);
    run(&["commit", "--quiet", "-m", "init"]);
    dir
}

fn wait_until<T>(label: &str, timeout: Duration, mut probe: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if Instant::now() >= deadline {
            panic!("timed out waiting for {label}");
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn model_ref(provider: &str) -> Value {
    json!({ "provider_id": provider, "model_id": provider })
}

fn seed_org(host: &mut HostProcess) {
    for (id, name) in [
        ("exec", "Executive"),
        ("eng", "Engineering"),
        ("qa", "Quality"),
    ] {
        let dept = json!({
            "id": id,
            "name": name,
            "path": id,
            "enabled": true,
        });
        let res = host.request("company/org/upsert", json!({ "department": dept }));
        assert!(res.get("error").is_none(), "{res}");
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
        let mut employee = json!({
            "id": id,
            "name": name,
            "title": title,
            "department_id": dept,
            "role_template": role,
            "harness": { "type": "native" },
            "model_policy": { "free_first": true, "default_model": model_ref(provider), "light": [model_ref(provider)], "standard": [model_ref(provider)], "strong": [model_ref(provider)] },
            "skills": [],
            "mcp_servers": [],
            "acp_agents": [],
            "connector_accounts": [],
            "execution": "host",
            "max_parallel_runs": 1,
            "autonomy": "auto_inside_policy",
            "enabled": true,
            "created_ms": 1,
            "updated_ms": 1
        });
        if let Some(manager) = reports_to {
            employee["reports_to"] = json!(manager);
        }
        let res = host.request("company/employee/upsert", json!({ "employee": employee }));
        assert!(res.get("error").is_none(), "{res}");
    }
}

fn company_tasks(host: &mut HostProcess) -> Vec<Value> {
    let res = host.request("company/task/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["tasks"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

fn schedule_for(host: &mut HostProcess, employee_id: &str) -> String {
    let res = host.request("schedule/list", json!({}));
    assert!(res.get("error").is_none(), "{res}");
    res["result"]["schedules"]
        .as_array()
        .expect("schedules")
        .iter()
        .find(|schedule| schedule["employee_id"] == employee_id)
        .and_then(|schedule| schedule["id"].as_str())
        .unwrap_or_else(|| panic!("schedule for {employee_id} not found: {res}"))
        .to_string()
}

fn run_now(host: &mut HostProcess, schedule_id: &str) {
    let res = host.request("schedule/run_now", json!({ "schedule_id": schedule_id }));
    assert!(res.get("error").is_none(), "{res}");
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
    profile.write_catalog(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let stderr_path = std::env::temp_dir().join("ph22-host-stderr.log");
    let mut host = HostProcess::spawn_with_env_and_stderr(&profile, true, &[], Some(&stderr_path));
    host.initialize();
    set_credential(&mut host, "mock-ceo");
    set_credential(&mut host, "mock-eng");
    set_credential(&mut host, "mock-reviewer");
    let _workspace_id = host.open_workspace(repo.path());
    seed_org(&mut host);
    let soul = host.request(
        "company/employee/doc/update",
        json!({
            "employee_id": "eng-1",
            "kind": "soul",
            "content": "SOUL-MARKER: write hello.txt"
        }),
    );
    assert!(soul.get("error").is_none(), "{soul}");

    let started = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    assert!(started.get("error").is_none(), "{started}");
    let goal_id = started["result"]["goal_id"]
        .as_str()
        .expect("goal id")
        .to_string();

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
        let tasks = company_tasks(&mut host);
        tasks
            .iter()
            .find(|task| task["title"] == "Build it")
            .cloned()
    });
    assert_eq!(work["kind"], "work");
    assert_eq!(work["state"], "ready");
    assert_eq!(work["assignee"], "eng-1");
    let work_id = work["id"].as_str().unwrap().to_string();

    // Orchestration Run is visible with kind=synthesis/work.
    let runs = host.request("orch/run.list", json!({}));
    let runs = runs["result"]["runs"].as_array().expect("runs");
    assert_eq!(runs.len(), 1, "{runs:?}");
    let run_id = runs[0]["id"].as_str().unwrap().to_string();
    let orch_tasks = host.request("orch/task.list", json!({ "run_id": run_id }));
    let orch_tasks = orch_tasks["result"]["tasks"].as_array().expect("tasks");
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
    let eng_schedule = schedule_for(&mut host, "eng-1");
    run_now(&mut host, &eng_schedule);
    let (work_review, review) = wait_until("work review task", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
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
    let review_id = review["id"].as_str().unwrap().to_string();

    // Dispatch the review task; approved -> merge + done.
    let reviewer_schedule = schedule_for(&mut host, "reviewer");
    run_now(&mut host, &reviewer_schedule);
    wait_until("review done", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        let review = tasks.iter().find(|task| task["id"] == review_id.as_str())?;
        (work["state"] == "done" && review["state"] == "done").then_some(())
    });
    let tasks = company_tasks(&mut host);
    let work_done = tasks
        .iter()
        .find(|task| task["id"] == work_id.as_str())
        .unwrap();
    assert!(work_done["changeset_id"].is_string(), "{work_done}");
    let review_done = tasks
        .iter()
        .find(|task| task["id"] == review_id.as_str())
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
    assert_eq!(host.shutdown().code(), Some(0));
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
    profile.write_catalog(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-ceo");
    set_credential(&mut host, "mock-eng");
    set_credential(&mut host, "mock-reviewer");
    let _workspace_id = host.open_workspace(repo.path());
    seed_org(&mut host);

    let started = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    assert!(started.get("error").is_none(), "{started}");
    let goal_id = started["result"]["goal_id"]
        .as_str()
        .expect("goal id")
        .to_string();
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
        company_tasks(&mut host)
            .into_iter()
            .find(|task| task["title"] == "Build it")
    });
    let work_id = work["id"].as_str().unwrap().to_string();
    let eng_schedule = schedule_for(&mut host, "eng-1");
    let reviewer_schedule = schedule_for(&mut host, "reviewer");

    // Attempt 0 -> review task -> changes_requested.
    run_now(&mut host, &eng_schedule);
    let review_id = wait_until("first review ready", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        if work["state"] != "review" {
            return None;
        }
        tasks
            .iter()
            .find(|task| task["kind"] == "review" && task["state"] == "ready")
            .and_then(|task| task["id"].as_str().map(str::to_string))
    });
    run_now(&mut host, &reviewer_schedule);
    wait_until("changes requested applied", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        let review = tasks.iter().find(|task| task["id"] == review_id.as_str())?;
        (work["state"] == "ready"
            && work["attempt"] == 1
            && review["state"] == "done"
            && review["review"]["verdict"] == "changes_requested")
            .then_some(())
    });
    let tasks = company_tasks(&mut host);
    let work = tasks
        .iter()
        .find(|task| task["id"] == work_id.as_str())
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
    run_now(&mut host, &eng_schedule);
    let second_review = wait_until("second review ready", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        if work["state"] != "review" || work["attempt"] != 1 {
            return None;
        }
        tasks
            .iter()
            .find(|task| {
                task["kind"] == "review"
                    && task["state"] == "ready"
                    && task["id"] != review_id.as_str()
            })
            .and_then(|task| task["id"].as_str().map(str::to_string))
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
    run_now(&mut host, &reviewer_schedule);
    wait_until("revision approved", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        let review = tasks
            .iter()
            .find(|task| task["id"] == second_review.as_str())?;
        (work["state"] == "done" && review["state"] == "done").then_some(())
    });
    assert_eq!(
        fs::read_to_string(repo.path().join("hello.txt")).expect("merged file"),
        "v2\n"
    );
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn f22_legacy_company_path_blocked_after_migration_until_restore() {
    let profile = ProfileFixture::new();
    write_settings(&profile, |_| {});
    let workspace = tempfile::tempdir().expect("workspace temp");
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    host.open_workspace(workspace.path());
    // Disable the flag while the migration marker is applied.
    let mut settings = host.request("settings/get", json!({}))["result"]["settings"].clone();
    settings["company"]["orchestration_core"] = json!(false);
    let saved = host.request("settings/update", json!({ "settings": settings }));
    assert!(saved.get("error").is_none(), "{saved}");
    let started = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    assert_eq!(common::error_code(&started), "policy_denied", "{started}");
    let listed = host.request("company/task/list", json!({}));
    assert_eq!(common::error_code(&listed), "policy_denied", "{listed}");
    assert_eq!(host.shutdown().code(), Some(0));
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
    profile.write_catalog(&[
        ("mock-ceo".to_string(), ceo_mock.port),
        ("mock-eng".to_string(), eng_mock.port),
        ("mock-reviewer".to_string(), review_mock.port),
    ]);
    write_settings(&profile, |_| {});
    let repo = git_repo(&[("README.md", "base\n")]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    set_credential(&mut host, "mock-ceo");
    set_credential(&mut host, "mock-eng");
    set_credential(&mut host, "mock-reviewer");
    let _workspace_id = host.open_workspace(repo.path());
    seed_org(&mut host);

    let started = host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    );
    assert!(started.get("error").is_none(), "{started}");
    let goal_id = started["result"]["goal_id"]
        .as_str()
        .expect("goal id")
        .to_string();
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
        company_tasks(&mut host)
            .into_iter()
            .find(|task| task["title"] == "Build it")
    });
    let work_id = work["id"].as_str().unwrap().to_string();
    let eng_schedule = schedule_for(&mut host, "eng-1");
    let reviewer_schedule = schedule_for(&mut host, "reviewer");

    run_now(&mut host, &eng_schedule);
    let review_id = wait_until("review ready", Duration::from_secs(60), || {
        let tasks = company_tasks(&mut host);
        let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
        if work["state"] != "review" {
            return None;
        }
        tasks
            .iter()
            .find(|task| task["kind"] == "review" && task["state"] == "ready")
            .and_then(|task| task["id"].as_str().map(str::to_string))
    });
    run_now(&mut host, &reviewer_schedule);

    let action_key = format!("company-review-{review_id}");
    let entry = wait_until("escalation approval", Duration::from_secs(60), || {
        let listed = host.request("approvals/list", json!({}));
        let approvals = listed["result"]["approvals"].as_array()?;
        approvals
            .iter()
            .find(|entry| entry["action_key"] == action_key.as_str())
            .cloned()
    });
    assert_eq!(entry["task_id"], review_id.as_str(), "{entry}");
    assert_eq!(entry["review_of"], work_id.as_str(), "{entry}");
    assert_eq!(entry["requested_by"], "reviewer", "{entry}");
    assert_eq!(entry["category"], "external_agent", "{entry}");
    assert!(
        entry["dispatch_id"].is_null(),
        "company approval has no worker dispatch: {entry}"
    );
    assert!(
        entry["reason"]
            .as_str()
            .unwrap_or_default()
            .contains("escalated"),
        "{entry}"
    );
    assert!(
        entry["details"]
            .as_str()
            .unwrap_or_default()
            .contains("needs owner"),
        "{entry}"
    );
    let run_id = entry["run_id"].as_str().unwrap().to_string();

    // The escalation row lives in the unified table; the legacy table is empty.
    {
        let conn =
            rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
                .expect("open scheduler db");
        let legacy: i64 = conn
            .query_row("SELECT COUNT(*) FROM company_approvals", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(
            legacy, 0,
            "core escalation must not write company_approvals"
        );
        let (kind, state, message_id): (String, String, Option<String>) = conn
            .query_row(
                "SELECT kind, state, message_id FROM orch_approvals WHERE action_key=?1",
                [action_key.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(kind, "company_review");
        assert_eq!(state, "pending");
        assert_eq!(message_id, None);
    }

    let decided = host.request(
        "approvals/decide",
        json!({
            "run_id": run_id,
            "action_key": action_key,
            "decision": "allow",
            "comment": "đồng ý gộp nhé",
        }),
    );
    assert!(decided.get("error").is_none(), "{decided}");
    wait_until(
        "work done after owner approval",
        Duration::from_secs(30),
        || {
            let tasks = company_tasks(&mut host);
            let work = tasks.iter().find(|task| task["id"] == work_id.as_str())?;
            (work["state"] == "done").then_some(())
        },
    );
    assert_eq!(
        fs::read_to_string(repo.path().join("hello.txt")).expect("merged file"),
        "owner\n"
    );
    let listed = host.request("approvals/list", json!({}));
    assert_eq!(
        listed["result"]["approvals"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );
    // Second decide sees the retained history and answers answer_conflict.
    let again = host.request(
        "approvals/decide",
        json!({
            "run_id": run_id,
            "action_key": action_key,
            "decision": "allow",
        }),
    );
    assert_eq!(common::error_code(&again), "answer_conflict", "{again}");
    {
        let conn =
            rusqlite::Connection::open(profile.root().join("usage").join("schedules.sqlite"))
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
    assert_eq!(host.shutdown().code(), Some(0));
}
