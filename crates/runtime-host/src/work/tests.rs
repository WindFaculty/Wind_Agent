use super::*;
use rusqlite::params;
use windagent_company_api::{
    AutonomyLevel, Department, EmployeeHarness, EmployeeProfile, EvalResult, EvalRun, EvalSuite,
    Goal, GoalState, ModelPolicy, Project, ProjectState,
};
use windagent_types::{
    DepartmentId, EmployeeId, GoalId, ModelId, ModelRef, ProjectId, ProviderId, RunState, SafeU64,
    WorkspaceId,
};
use windagent_vm_api::{SessionExecution, VmSettings};

fn open_store() -> (WorkStore, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    (WorkStore::open(&path).unwrap(), dir)
}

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
    let (store, _dir) = open_store();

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
    let (store, _dir) = open_store();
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
    let (store, _dir) = open_store();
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
    let (store, _dir) = open_store();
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

    // Legacy rows without the case-id snapshot never pass.
    {
        let conn = store.lock().unwrap();
        conn.execute(
            "INSERT INTO eval_runs (id, suite_id, skill_version, employee_id, model_ref, \
             state, results_json, spent_usd, created_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                "eval-legacy",
                "suite-1",
                "v2",
                "emp-1",
                json_text(&model("mock", "mock")),
                bare(&RunState::Done),
                json_text(&vec![passing("c1")]),
                "0",
                1_i64,
            ],
        )
        .unwrap();
    }
    assert!(!store.has_passing_eval_run(&employee, "v2").unwrap());
}

fn table_names(store: &WorkStore) -> Vec<String> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'orch_%' \
                 ORDER BY name",
            )?;
            let names = stmt
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(names)
        })
        .unwrap()
}

fn schema_snapshot(store: &WorkStore) -> Vec<(String, String, String)> {
    store
        .with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT type, name, COALESCE(sql, '') FROM sqlite_master ORDER BY type, name",
            )?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(rows)
        })
        .unwrap()
}

#[test]
fn pre_ph03_database_gains_orch_tables_and_keeps_old_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE schedules (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL,
                paused INTEGER NOT NULL, trigger_kind TEXT NOT NULL,
                trigger_params TEXT NOT NULL, workspace_id TEXT NOT NULL,
                prompt TEXT NOT NULL, model_ref TEXT, mode TEXT NOT NULL,
                isolation TEXT NOT NULL, delegate_agents TEXT NOT NULL,
                mcp_servers TEXT NOT NULL, per_run_max_turns INTEGER,
                per_run_max_tokens INTEGER, per_run_timeout_secs INTEGER,
                next_run_at_ms INTEGER, last_run_at_ms INTEGER, last_outcome TEXT,
                run_count INTEGER NOT NULL, skipped_count INTEGER NOT NULL,
                created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
            );
            INSERT INTO schedules VALUES (
                'sched-old','old',1,0,'every',
                '{\"type\":\"every\",\"every_seconds\":60}','ws-1','legacy',NULL,
                'normal','worktree','[]','[]',NULL,NULL,NULL,NULL,NULL,NULL,0,0,1,1
            );
            CREATE TABLE company_departments (
                id TEXT PRIMARY KEY, name TEXT NOT NULL, parent_id TEXT,
                path TEXT NOT NULL, enabled INTEGER NOT NULL
            );
            INSERT INTO company_departments VALUES ('dept-old','Old',NULL,'/old',1);",
        )
        .unwrap();
    }

    let store = WorkStore::open(&path).unwrap();
    assert_eq!(
        table_names(&store),
        vec![
            "orch_approvals",
            "orch_attention_items",
            "orch_changes",
            "orch_company_runs",
            "orch_company_task_meta",
            "orch_deliveries",
            "orch_dispatches",
            "orch_gates",
            "orch_message_recipients",
            "orch_messages",
            "orch_receipts",
            "orch_runs",
            "orch_tasks",
            "orch_trigger_runs",
            "orch_worker_logs",
            "orch_worker_tokens",
            "orch_workers",
        ]
    );
    let old_schedule = store
        .schedules()
        .get(&windagent_types::ScheduleId::new("sched-old"))
        .unwrap()
        .expect("pre-PH03 schedule survives");
    assert_eq!(old_schedule.name, "old");
    let old_department: String = store
        .with_conn(|conn| {
            Ok(conn.query_row(
                "SELECT name FROM company_departments WHERE id='dept-old'",
                [],
                |row| row.get(0),
            )?)
        })
        .unwrap();
    assert_eq!(old_department, "Old");
    let before = schema_snapshot(&store);
    drop(store);

    // Reopening is idempotent: no schema change and the old row is intact.
    let reopened = WorkStore::open(&path).unwrap();
    assert_eq!(schema_snapshot(&reopened), before);
    assert!(
        reopened
            .schedules()
            .get(&windagent_types::ScheduleId::new("sched-old"))
            .unwrap()
            .is_some()
    );
    // Thirteen orch_* tables from PH01–PH11 (the original nine,
    // orch_changes, orch_worker_tokens and orch_approvals) plus
    // orch_trigger_runs, orch_attention_items, the PH22 company mapping
    // tables and orch_worker_logs. The trigger domain opens its own tables.
    assert_eq!(table_names(&reopened).len(), 17);
}
