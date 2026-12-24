mod common;

use common::{demo, store};
use windagent_company::context;
use windagent_company::plan::PlanTask;
use windagent_company::store::CompanyStore;
use windagent_company::store::tasks::{self, CompanyTaskMeta};
use windagent_company_api::{
    AutonomyLevel, Department, EmployeeHarness, EmployeeProfile, EvalResult, EvalRun, EvalSuite,
    Goal, GoalState, ModelPolicy, Project, ProjectState, TaskKind, TaskState,
};
use windagent_disk::ProfileRoot;
use windagent_types::{
    DepartmentId, EmployeeId, GoalId, ModelId, ModelRef, OrchRunId, OrchTaskId, ProjectId,
    ProviderId, RunState, SafeU64, WorkspaceId,
};
use windagent_vm_api::{SessionExecution, VmSettings};

fn model(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn sample_employee() -> EmployeeProfile {
    EmployeeProfile {
        id: EmployeeId::from("emp-1"),
        name: "An Nguyen".to_string(),
        title: "Senior Engineer".to_string(),
        department_id: DepartmentId::from("dept-eng"),
        reports_to: Some(EmployeeId::from("emp-0")),
        role_template: "engineer".to_string(),
        harness: EmployeeHarness::Acp {
            agent_id: "opencode".to_string(),
        },
        model_policy: ModelPolicy {
            free_first: true,
            default_model: Some(ModelRef::auto()),
            light: vec![model("ollama", "qwen3:4b")],
            standard: vec![model("openrouter", "flint")],
            strong: vec![model("openai", "gpt-5.2")],
        },
        skills: vec!["rust".to_string(), "sql".to_string()],
        mcp_servers: vec!["fs".to_string()],
        acp_agents: vec!["opencode".to_string()],
        connector_accounts: vec!["github-work".to_string()],
        execution: SessionExecution::Vm,
        vm: Some(VmSettings::default()),
        max_parallel_runs: SafeU64::new(2),
        autonomy: AutonomyLevel::AutoInsidePolicy,
        enabled: true,
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    }
}

#[test]
fn company_round_trips() {
    let (store, _dir) = store();

    let root = Department {
        id: DepartmentId::from("dept-eng"),
        name: "Engineering".to_string(),
        parent_id: None,
        path: "/engineering".to_string(),
        enabled: true,
    };
    let child = Department {
        id: DepartmentId::from("dept-backend"),
        name: "Backend".to_string(),
        parent_id: Some(DepartmentId::from("dept-eng")),
        path: "/engineering/backend".to_string(),
        enabled: false,
    };
    store.upsert_department(&root).unwrap();
    store.upsert_department(&child).unwrap();
    assert_eq!(store.list_departments().unwrap(), vec![root.clone(), child]);
    let mut renamed = root.clone();
    renamed.name = "Platform".to_string();
    renamed.enabled = false;
    store.upsert_department(&renamed).unwrap();
    let departments = store.list_departments().unwrap();
    assert_eq!(departments.len(), 2);
    assert_eq!(departments[0], renamed);

    let employee = sample_employee();
    let mut native = sample_employee();
    native.id = EmployeeId::from("emp-2");
    native.harness = EmployeeHarness::Native;
    native.vm = None;
    native.reports_to = None;
    native.execution = SessionExecution::Host;
    native.autonomy = AutonomyLevel::Unsupervised;
    native.skills = Vec::new();
    native.created_ms = SafeU64::new(1_699_000_000_000);
    store.upsert_employee(&employee).unwrap();
    store.upsert_employee(&native).unwrap();
    assert_eq!(
        store.get_employee(&employee.id).unwrap(),
        Some(employee.clone())
    );
    assert_eq!(
        store.get_employee(&native.id).unwrap(),
        Some(native.clone())
    );
    assert_eq!(
        store.get_employee(&EmployeeId::from("missing")).unwrap(),
        None
    );
    let mut updated = employee.clone();
    updated.title = "Staff Engineer".to_string();
    updated.enabled = false;
    store.upsert_employee(&updated).unwrap();
    assert_eq!(
        store.list_employees().unwrap(),
        vec![native.clone(), updated.clone()]
    );

    let goal = Goal {
        id: GoalId::from("goal-1"),
        parent_id: Some(GoalId::from("goal-0")),
        title: "Ship the company tier".to_string(),
        statement: "Deliver the AI company layer".to_string(),
        done_criteria: vec!["protocol types land".to_string(), "tests pass".to_string()],
        owner: "emp-0".to_string(),
        state: GoalState::Paused,
        created_ms: SafeU64::new(1_700_000_000_000),
        updated_ms: SafeU64::new(1_700_000_001_000),
    };
    store.insert_goal(&goal).unwrap();
    assert_eq!(store.get_goal(&goal.id).unwrap(), Some(goal.clone()));
    assert_eq!(store.list_goals().unwrap(), vec![goal.clone()]);
    assert!(store.set_goal_state(&goal.id, GoalState::Done).unwrap());
    assert!(
        !store
            .set_goal_state(&GoalId::from("missing"), GoalState::Done)
            .unwrap()
    );
    let mut done_goal = goal.clone();
    done_goal.state = GoalState::Done;
    assert_eq!(store.get_goal(&goal.id).unwrap(), Some(done_goal));
}

fn project(id: &str, goal_id: &str) -> Project {
    Project {
        id: ProjectId::from(id),
        goal_id: GoalId::from(goal_id),
        name: format!("Project {id}"),
        instructions_path: String::new(),
        state: ProjectState::Active,
    }
}

#[test]
fn project_crud_round_trip_and_goal_filter() {
    let (store, _dir) = store();
    let p1 = project("proj-1", "goal-1");
    let mut p2 = project("proj-2", "goal-2");
    p2.instructions_path = "AGENTS.md".to_string();
    p2.state = ProjectState::Paused;
    store.upsert_project(&p1).unwrap();
    store.upsert_project(&p2).unwrap();
    assert_eq!(store.get_project(&p1.id).unwrap(), Some(p1.clone()));
    assert_eq!(
        store.get_project(&ProjectId::from("missing")).unwrap(),
        None
    );
    assert_eq!(
        store.list_projects(None).unwrap(),
        vec![p1.clone(), p2.clone()]
    );
    assert_eq!(
        store.list_projects(Some(&p2.goal_id)).unwrap(),
        vec![p2.clone()]
    );
    assert!(
        store
            .list_projects(Some(&GoalId::from("goal-9")))
            .unwrap()
            .is_empty()
    );

    let mut renamed = p1.clone();
    renamed.name = "Alpha renamed".to_string();
    renamed.state = ProjectState::Done;
    store.upsert_project(&renamed).unwrap();
    assert_eq!(store.get_project(&p1.id).unwrap(), Some(renamed.clone()));
    assert_eq!(store.list_projects(None).unwrap().len(), 2);
}

#[test]
fn eval_runs_track_passing_gate() {
    let (store, _dir) = store();
    let suite = EvalSuite {
        id: "suite-1".to_string(),
        name: "Smoke".to_string(),
        workspace_id: WorkspaceId::from("ws-1"),
        cases: Vec::new(),
    };
    store.upsert_eval_suite(&suite, 10).unwrap();
    store
        .upsert_eval_suite(
            &EvalSuite {
                name: "Smoke v2".to_string(),
                ..suite.clone()
            },
            20,
        )
        .unwrap();
    let loaded = store.get_eval_suite("suite-1").unwrap().unwrap();
    assert_eq!(loaded.name, "Smoke v2");
    assert_eq!(loaded.cases, suite.cases);

    let mut run = EvalRun {
        id: "eval-1".to_string(),
        suite_id: "suite-1".to_string(),
        skill_version: Some("v2".to_string()),
        employee_id: EmployeeId::from("emp-1"),
        model_ref: model("mock", "mock"),
        state: RunState::Running,
        case_ids: vec!["c1".to_string()],
        results: Vec::new(),
        spent_usd: "0".to_string(),
        notes: String::new(),
        created_ms: SafeU64::new(1),
    };
    store.insert_eval_run(&run).unwrap();
    assert_eq!(store.get_eval_run("eval-1").unwrap(), Some(run.clone()));
    assert!(
        !store
            .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
            .unwrap()
    );
    run.state = RunState::Done;
    run.results = vec![EvalResult {
        case_id: "c1".to_string(),
        passed: true,
        score: None,
        notes: "ok".to_string(),
        changeset_id: None,
    }];
    assert!(store.save_eval_run(&run).unwrap());
    assert!(
        store
            .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
            .unwrap()
    );
    assert!(
        !store
            .has_passing_eval_run(&EmployeeId::from("emp-1"), "v1")
            .unwrap()
    );
    assert!(
        !store
            .has_passing_eval_run(&EmployeeId::from("emp-2"), "v2")
            .unwrap()
    );
    run.results.push(EvalResult {
        case_id: "c2".to_string(),
        passed: false,
        score: None,
        notes: "no".to_string(),
        changeset_id: None,
    });
    store.save_eval_run(&run).unwrap();
    assert!(
        !store
            .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
            .unwrap()
    );
    // A failed run does not satisfy the gate even when every result passed.
    run.state = RunState::Failed;
    run.results.pop();
    store.save_eval_run(&run).unwrap();
    assert!(
        !store
            .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
            .unwrap()
    );
    // An empty result list never passes.
    run.state = RunState::Done;
    run.results.clear();
    store.save_eval_run(&run).unwrap();
    assert!(
        !store
            .has_passing_eval_run(&EmployeeId::from("emp-1"), "v2")
            .unwrap()
    );
}

#[test]
fn promotion_gate_requires_exact_snapshotted_case_coverage() {
    let (store, _dir) = store();
    let employee = EmployeeId::from("emp-1");
    let passing = |case_id: &str| EvalResult {
        case_id: case_id.to_string(),
        passed: true,
        score: None,
        notes: "ok".to_string(),
        changeset_id: None,
    };
    let mut run = EvalRun {
        id: "eval-gate".to_string(),
        suite_id: "suite-1".to_string(),
        skill_version: Some("v1".to_string()),
        employee_id: employee.clone(),
        model_ref: model("mock", "mock"),
        state: RunState::Done,
        case_ids: vec!["c1".to_string(), "c2".to_string()],
        results: Vec::new(),
        spent_usd: "0".to_string(),
        notes: String::new(),
        created_ms: SafeU64::new(1),
    };
    store.insert_eval_run(&run).unwrap();

    // Partial results (one of two snapshotted cases) must not pass.
    run.results = vec![passing("c1")];
    store.save_eval_run(&run).unwrap();
    assert!(!store.has_passing_eval_run(&employee, "v1").unwrap());

    // A duplicate result covering only one id must not pass.
    run.results = vec![passing("c1"), passing("c1")];
    store.save_eval_run(&run).unwrap();
    assert!(!store.has_passing_eval_run(&employee, "v1").unwrap());

    // An extra/unknown case id must not pass.
    run.results = vec![passing("c1"), passing("c3")];
    store.save_eval_run(&run).unwrap();
    assert!(!store.has_passing_eval_run(&employee, "v1").unwrap());

    // Exact coverage, all passed, no duplicates passes.
    run.results = vec![passing("c1"), passing("c2")];
    store.save_eval_run(&run).unwrap();
    assert!(store.has_passing_eval_run(&employee, "v1").unwrap());

    // A row without the case ids never passes.
    let passed = serde_json::to_string(&[passing("c1")]).unwrap();
    store
        .with_conn(|conn| {
            conn.execute(
                "INSERT INTO company_eval_runs (id, suite_id, skill_version, employee_id, model_ref, \
                 state, results_json, spent_usd, created_ms) \
                 SELECT 'eval-2', suite_id, 'v2', employee_id, model_ref, state, ?1, spent_usd, 1 \
                 FROM company_eval_runs",
                [&passed],
            )?;
            Ok(())
        })
        .unwrap();
    assert!(!store.has_passing_eval_run(&employee, "v2").unwrap());
}

fn goal() -> Goal {
    Goal {
        id: GoalId::from("goal-1"),
        parent_id: None,
        title: "Ship it".to_string(),
        statement: "Deliver".to_string(),
        done_criteria: Vec::new(),
        owner: "owner".to_string(),
        state: GoalState::Active,
        created_ms: SafeU64::new(1),
        updated_ms: SafeU64::new(1),
    }
}

/// The plan of `goal()` and two tasks from it, the second needing the first.
fn planned(store: &CompanyStore) -> [CompanyTaskMeta; 3] {
    let project = ProjectId::from("project-1");
    let run = OrchRunId::from("run-1");
    let ceo = CompanyTaskMeta::for_goal(&OrchTaskId::from("orch-1"), &run, &goal(), &project, 1);
    let plan = |key: &str| PlanTask {
        key: key.to_string(),
        title: format!("Task {key}"),
        department: "eng".to_string(),
        brief: format!("brief {key}"),
        acceptance: vec!["done".to_string()],
        depends_on: Vec::new(),
    };
    let engineer = EmployeeId::from("eng-1");
    let first = ceo.planned(
        &OrchTaskId::from("orch-2"),
        &plan("a"),
        &engineer,
        Vec::new(),
        2,
    );
    let needs = vec![first.company_task_id.clone()];
    let second = ceo.planned(&OrchTaskId::from("orch-3"), &plan("b"), &engineer, needs, 3);
    let all = [ceo, first, second];
    store
        .with_conn(|conn| {
            all.iter()
                .try_for_each(|task| tasks::insert_meta(conn, task))
        })
        .unwrap();
    all
}

#[test]
fn an_employee_takes_their_own_tasks_oldest_first() {
    let (store, _dir) = store();
    let [ceo, first, mut second] = planned(&store);
    let ready = |id: &str, kinds: Option<&[TaskKind]>| -> Vec<String> {
        let tasks = store
            .with_conn(|conn| tasks::ready_for(conn, &demo(id), kinds))
            .unwrap();
        tasks.into_iter().map(|task| task.company_task_id).collect()
    };
    assert_eq!(ready("ceo", None), [ceo.company_task_id.as_str()]);
    let both = [&first, &second].map(|task| task.company_task_id.clone());
    assert_eq!(ready("eng-1", None), both);
    assert!(ready("eng-1", Some(&[TaskKind::Synthesis])).is_empty());
    assert!(ready("qa-1", None).is_empty());

    // Handed to the reviewer it is still work, so nobody but its department
    // may take it, and only once it has no assignee.
    second.assignee = Some("reviewer".to_string());
    store
        .with_conn(|conn| tasks::update_meta(conn, &second))
        .unwrap();
    assert!(ready("reviewer", None).is_empty());
    second.assignee = None;
    store
        .with_conn(|conn| tasks::set_state(conn, &mut second, TaskState::Ready, 9))
        .unwrap();
    assert_eq!(ready("eng-1", None), both);

    store
        .with_conn(|conn| tasks::set_state(conn, &mut second, TaskState::Done, 10))
        .unwrap();
    assert_eq!(ready("eng-1", None), both[..1]);
}

#[test]
fn only_the_latest_attempt_is_current() {
    let (store, _dir) = store();
    let [_, first, _] = planned(&store);
    let next = first.revision(&OrchTaskId::from("orch-9"), "again".to_string(), 5);
    let current = store
        .with_conn(|conn| {
            tasks::retire(conn, &first.company_task_id)?;
            tasks::insert_meta(conn, &next)?;
            tasks::get_current_meta_by_company_id(conn, &first.company_task_id)
        })
        .unwrap();
    assert_eq!(current, Some(next));
    let old = store
        .with_conn(|conn| tasks::get_meta(conn, "orch-2"))
        .unwrap();
    assert!(!old.unwrap().is_current);
}

#[test]
fn a_briefing_uses_the_report_of_a_finished_task() {
    let (store, dir) = store();
    let [_, first, second] = planned(&store);
    let root = ProfileRoot::new(dir.path().join("profile"));
    let brief = |report: Option<&str>| {
        context::briefing(&store, &root, &second, &[], |done| {
            assert_eq!(done.company_task_id, first.company_task_id);
            report.map(String::from)
        })
        .unwrap()
    };
    assert!(brief(None).is_none(), "no goal and no employee yet");
    store.insert_goal(&goal()).unwrap();
    store.upsert_employee(&demo("eng-1")).unwrap();
    let briefing = brief(Some("all of it works")).unwrap();
    assert_eq!(briefing.department_id.as_deref(), Some("eng"));
    assert!(briefing.text.contains("Task a: all of it works"));
    assert!(brief(None).unwrap().text.contains("Task a: brief a"));
}
