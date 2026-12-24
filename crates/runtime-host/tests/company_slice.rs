//! The company tier without a model or a VM: starting a goal over RPC, and
//! what switching an employee or the whole company off does to its schedules
//! and runs.

mod common;

use std::fs;
use std::sync::{
    Arc,
    atomic::{AtomicI64, Ordering},
};

use common::company::{GOAL, seed_goal};
use common::{HostProcess, ProfileFixture, error_code};
use serde_json::{Value, json};
use windagent_clock::Clock;
use windagent_company_api::{
    CompanySettings, Project, ProjectState, ReviewVerdict, TaskKind, TaskReview,
};
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_policy_api::PermissionCategory;
use windagent_run_api::PendingApproval;
use windagent_runtime_host::scheduler::company::{
    demo_departments, demo_employees, resolve_review_for_run,
};
use windagent_runtime_host::scheduler::{Scheduler, SchedulerError};
use windagent_runtime_host::work::WorkStore;
use windagent_schedule_api::{Schedule, ScheduleTrigger};
use windagent_types::{EmployeeId, GoalId, ProjectId, RunId, RunState, SafeU64, WorkspaceId};

struct FakeClock {
    wall: AtomicI64,
}

impl Clock for FakeClock {
    fn wall_ms(&self) -> i64 {
        self.wall.load(Ordering::SeqCst)
    }
    fn mono_ms(&self) -> i64 {
        0
    }
}

fn schedule(name: &str, employee: Option<&str>) -> Schedule {
    Schedule {
        id: None,
        name: name.to_string(),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: SafeU64::new(3_600),
        },
        workspace_id: WorkspaceId::from("ws-1"),
        prompt: format!("{name} work"),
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
        employee_id: employee.map(EmployeeId::from),
        task_kinds: vec![TaskKind::Work],
        policy: Default::default(),
        session_reuse: Default::default(),
    }
}

/// The demo org with one schedule for each of its four employees.
fn org() -> (Arc<Scheduler>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let scheduler = Scheduler::open(
        Arc::new(WorkStore::open(&dir.path().join("schedules.sqlite")).unwrap()),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
        windagent_events::Events::default(),
    )
    .unwrap();
    for department in demo_departments() {
        scheduler.store().upsert_department(&department).unwrap();
    }
    for employee in demo_employees(0) {
        let id = employee.id.as_str();
        scheduler.store().upsert_employee(&employee).unwrap();
        scheduler.schedules.upsert(schedule(id, Some(id))).unwrap();
    }
    (scheduler, dir)
}

fn host_with(
    company: Option<CompanySettings>,
    budgets: Vec<Budget>,
) -> (HostProcess, ProfileFixture) {
    let profile = ProfileFixture::new();
    let mut settings = windagent_runtime_host::base::settings::default_settings();
    settings.budgets = budgets;
    settings.company = company;
    let config = profile.root().join("config");
    fs::create_dir_all(&config).unwrap();
    fs::write(
        config.join("settings.json"),
        serde_json::to_string(&settings).unwrap(),
    )
    .unwrap();
    profile.write_catalog(&[]);
    let mut host = HostProcess::spawn(&profile);
    host.initialize();
    (host, profile)
}

fn start(host: &mut HostProcess) -> Value {
    host.request(
        "company/start",
        json!({ "goal_title": "Ship it", "goal_statement": "Deliver the thing" }),
    )
}

fn enabled_company() -> CompanySettings {
    CompanySettings {
        enabled: true,
        ..CompanySettings::default()
    }
}

#[test]
fn a_refused_start_leaves_nothing_behind() {
    for company in [
        None,
        Some(CompanySettings::default()),
        // On, but without the background budget it asks for.
        Some(enabled_company()),
    ] {
        let (mut host, _profile) = host_with(company, Vec::new());
        let workspace = tempfile::tempdir().unwrap();
        host.open_workspace(workspace.path());
        assert_eq!(error_code(&start(&mut host)), "invalid_params");
        let org = host.request("company/org/get", json!({}))["result"].clone();
        for part in ["departments", "employees", "goals", "projects"] {
            assert_eq!(org[part], json!([]), "{part}: {org}");
        }
        assert_eq!(host.shutdown().code(), Some(0));
    }
}

#[test]
fn a_start_creates_the_org_its_project_the_plan_task_and_a_schedule_each() {
    let budget = Budget {
        id: "b1".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
        period: BudgetPeriod::Month,
        limit_usd: "50".to_string(),
    };
    // Nothing runs while the background budget is spent on nothing: the CEO
    // schedule fires at once, but there is no model to call.
    let (mut host, _profile) = host_with(Some(enabled_company()), vec![budget]);
    let workspace = tempfile::tempdir().unwrap();
    host.open_workspace(workspace.path());
    let started = start(&mut host);
    let goal_id = started["result"]["goal_id"].clone();
    assert!(goal_id.is_string(), "{started}");

    let org = host.request("company/org/get", json!({}))["result"].clone();
    assert_eq!(org["departments"].as_array().map(Vec::len), Some(3));
    assert_eq!(org["employees"].as_array().map(Vec::len), Some(4));
    assert_eq!(org["goals"][0]["id"], goal_id);
    assert_eq!(org["goals"][0]["state"], "active");
    let project = &org["projects"][0];
    assert_eq!(project["goal_id"], goal_id);
    assert_eq!(project["name"], "Ship it");

    let tasks = host.request("company/task/list", json!({}))["result"]["tasks"].clone();
    assert_eq!(tasks.as_array().map(Vec::len), Some(1), "{tasks}");
    assert_eq!(tasks[0]["kind"], "synthesis");
    assert_eq!(tasks[0]["assignee"], "ceo");
    assert_eq!(tasks[0]["project_id"], project["id"]);

    let listed = host.request("schedule/list", json!({}))["result"]["schedules"].clone();
    let mut kinds: Vec<(String, Value)> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|schedule| {
            let employee = schedule["employee_id"].as_str().expect("employee");
            (employee.to_string(), schedule["task_kinds"].clone())
        })
        .collect();
    kinds.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(kinds.len(), 4, "{kinds:?}");
    for (employee, kinds) in kinds {
        let expected = match employee.as_str() {
            "ceo" => json!(["synthesis"]),
            "reviewer" => json!(["review"]),
            _ => json!(["work"]),
        };
        assert_eq!(kinds, expected, "{employee}");
    }
    assert_eq!(host.shutdown().code(), Some(0));
}

#[test]
fn a_project_needs_a_name_and_a_known_goal() {
    let (scheduler, _dir) = org();
    seed_goal(scheduler.store());
    let project = Project {
        id: ProjectId::from("proj-1"),
        goal_id: GoalId::from(GOAL),
        name: "First".to_string(),
        instructions_path: "AGENTS.md".to_string(),
        state: ProjectState::Active,
    };
    for bad in [
        Project {
            goal_id: GoalId::from("goal-missing"),
            ..project.clone()
        },
        Project {
            name: "  ".to_string(),
            ..project.clone()
        },
    ] {
        assert!(matches!(
            scheduler.company_upsert_project(&bad),
            Err(SchedulerError::InvalidParams(_))
        ));
    }
    assert_eq!(scheduler.company_upsert_project(&project).unwrap(), project);
    let listed = |goal: &str| {
        scheduler
            .company_projects(Some(&GoalId::from(goal)))
            .unwrap()
    };
    assert_eq!(listed(GOAL), vec![project]);
    assert!(listed("goal-other").is_empty());
}

#[test]
fn an_employee_switched_off_stops_its_schedules_and_queued_runs_only() {
    let (scheduler, _dir) = org();
    let eng_id = EmployeeId::from("eng-1");
    let schedules = scheduler.store().schedules().list(None).unwrap();
    let schedule_of = |id: &str| {
        schedules
            .iter()
            .find(|schedule| {
                schedule
                    .employee_id
                    .as_ref()
                    .is_some_and(|e| e.as_str() == id)
            })
            .expect("schedule")
            .id
            .clone()
    };
    let queued = scheduler.schedules.run_now(&schedule_of("eng-1")).unwrap();
    let other = scheduler
        .schedules
        .run_now(&schedule_of("reviewer"))
        .unwrap();

    assert!(
        !scheduler
            .company_set_employee_enabled(&eng_id, false)
            .unwrap()
            .enabled
    );
    for schedule in scheduler.store().schedules().list(None).unwrap() {
        let owner = schedule.employee_id.as_ref().map(|id| id.as_str());
        assert_eq!(schedule.paused, owner == Some("eng-1"), "{owner:?}");
    }
    assert_eq!(
        scheduler.run_row(&queued).unwrap().state,
        RunState::Cancelled
    );
    assert_eq!(scheduler.run_row(&other).unwrap().state, RunState::Queued);

    // Back on: the owner decides when the schedules start again.
    assert!(
        scheduler
            .company_set_employee_enabled(&eng_id, true)
            .unwrap()
            .enabled
    );
    let schedule = scheduler
        .store()
        .schedules()
        .get(&schedule_of("eng-1"))
        .unwrap()
        .unwrap();
    assert!(schedule.paused);
}

#[test]
fn resolve_review_falls_back_to_json_only_when_tool_unused() {
    let reviewer = EmployeeId::from("reviewer");
    let approved = "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}";
    let from_json = resolve_review_for_run(None, false, &reviewer, None, approved, 10);
    assert_eq!(from_json.verdict, ReviewVerdict::Approved);

    // Tool was called (even refused): valid JSON must not be trusted.
    let tool_refused = resolve_review_for_run(None, true, &reviewer, None, approved, 10);
    assert_eq!(tool_refused.verdict, ReviewVerdict::ChangesRequested);

    // Malformed JSON still becomes changes_requested.
    let malformed = resolve_review_for_run(None, false, &reviewer, None, "not json", 10);
    assert_eq!(malformed.verdict, ReviewVerdict::ChangesRequested);

    // Recorded tool verdict wins over the artifact.
    let recorded = TaskReview {
        reviewer: reviewer.clone(),
        reviewer_model: None,
        verdict: ReviewVerdict::Escalated,
        criteria: Vec::new(),
        blocking: vec!["stuck".to_string()],
        non_blocking: Vec::new(),
        decided_ms: SafeU64::new(55),
    };
    let from_tool =
        resolve_review_for_run(Some(recorded.clone()), false, &reviewer, None, approved, 10);
    assert_eq!(from_tool, recorded);
}

#[test]
fn pause_cancels_the_runs_of_the_company_and_nothing_else() {
    let (scheduler, _dir) = org();
    let schedules = scheduler.store().schedules().list(None).unwrap();
    assert_eq!(schedules.len(), 4);
    let eng_schedule = schedules
        .iter()
        .find(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .is_some_and(|id| id.as_str() == "eng-1")
        })
        .expect("eng-1 company schedule")
        .clone();

    let queued = windagent_run::RunRow::from(&eng_schedule.new_run(
        RunId::from("run-company-queued"),
        1_000,
        false,
        1,
    ));
    let mut running = queued.clone();
    running.id = RunId::from("run-company-running");
    running.state = RunState::Running;
    running.claim_token = Some("token-running".to_string());
    running.started_at_ms = Some(1_000);
    let mut needs_approval = queued.clone();
    needs_approval.id = RunId::from("run-company-approval");
    needs_approval.state = RunState::NeedsApproval;
    needs_approval.pending_approval = Some(PendingApproval {
        category: PermissionCategory::Delete,
        reason: "cần duyệt".to_string(),
        details: "file".to_string(),
        action_key: "key".to_string(),
    });
    let mut done = queued.clone();
    done.id = RunId::from("run-company-done");
    done.state = RunState::Done;
    done.finished_at_ms = Some(1_500);
    for run in [&queued, &running, &needs_approval, &done] {
        scheduler.store().runs().insert_run(run).unwrap();
    }

    // A schedule of nobody in the company, with a queued run.
    let other_schedule = scheduler.schedules.upsert(schedule("other", None)).unwrap();
    let other_row = scheduler
        .store()
        .schedules()
        .get(&other_schedule.id.expect("schedule id"))
        .unwrap()
        .expect("other schedule row");
    let plain_run = windagent_run::RunRow::from(&other_row.new_run(
        RunId::from("run-plain-queued"),
        1_000,
        false,
        2,
    ));
    scheduler.store().runs().insert_run(&plain_run).unwrap();

    let cancelled = scheduler.company_pause().unwrap();
    assert_eq!(cancelled, 3, "queued, running and needs_approval");

    for schedule in scheduler.store().schedules().list(None).unwrap() {
        let is_company = schedule.employee_id.is_some();
        assert_eq!(
            schedule.paused, is_company,
            "company schedules pause, others keep their paused flag"
        );
    }
    for id in [
        "run-company-queued",
        "run-company-running",
        "run-company-approval",
    ] {
        let run = scheduler.run_row(&RunId::from(id)).unwrap();
        assert_eq!(run.state, RunState::Cancelled, "{id}");
    }
    let approval = scheduler
        .run_row(&RunId::from("run-company-approval"))
        .unwrap();
    assert!(approval.pending_approval.is_none());
    assert_eq!(
        scheduler
            .run_row(&RunId::from("run-company-done"))
            .unwrap()
            .state,
        RunState::Done
    );
    assert_eq!(
        scheduler
            .run_row(&RunId::from("run-plain-queued"))
            .unwrap()
            .state,
        RunState::Queued
    );

    // While paused, a fresh queued company run is not claimable; the plain
    // run on the unpaused schedule is.
    let fresh = windagent_run::RunRow::from(&eng_schedule.new_run(
        RunId::from("run-company-fresh"),
        2_000,
        false,
        4,
    ));
    scheduler.store().runs().insert_run(&fresh).unwrap();
    let eligible: Vec<String> = scheduler
        .store()
        .runs()
        .eligible_queued(windagent_schedule::is_open)
        .unwrap()
        .into_iter()
        .map(|run| run.id.as_str().to_string())
        .collect();
    assert!(
        !eligible.contains(&"run-company-fresh".to_string()),
        "{eligible:?}"
    );
    assert!(
        eligible.contains(&"run-plain-queued".to_string()),
        "{eligible:?}"
    );
}
