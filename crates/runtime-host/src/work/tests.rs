use super::company::*;
use super::runs::*;
use super::schedules::*;
use super::skills::*;
use super::*;
use rusqlite::params;
use std::sync::Arc;
use windagent_company_api::{
    AutonomyLevel, CompanyTask, Department, EmployeeHarness, EmployeeProfile, EvalResult, EvalRun,
    EvalSuite, Goal, GoalState, ModelPolicy, Project, ProjectState, ReviewVerdict,
    ReviewedCriterion, TaskCheckout, TaskKind, TaskReview, TaskState,
};
use windagent_extension_api::SkillBinding;
use windagent_policy_api::PermissionCategory;
use windagent_run_api::{ApprovalEntry, RunIsolation};
use windagent_schedule_api::{SchedulePolicy, ScheduleTrigger, SessionReuse};
use windagent_types::{
    ChangeSetId, CompanyTaskId, DepartmentId, EmployeeId, GoalId, ModelId, ModelRef, ProjectId,
    ProviderId, RunId, RunState, SafeU64, ScheduleId, WorkspaceId,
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

fn sample_review() -> TaskReview {
    TaskReview {
        reviewer: EmployeeId::from("emp-2"),
        reviewer_model: Some(model("openai", "gpt-5.2")),
        verdict: ReviewVerdict::ChangesRequested,
        criteria: vec![ReviewedCriterion {
            criterion: "types round-trip".to_string(),
            met: false,
            evidence: "missing test".to_string(),
        }],
        blocking: vec!["add the round-trip test".to_string()],
        non_blocking: vec!["rename a field".to_string()],
        decided_ms: SafeU64::new(1_800_000_001_000),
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

fn sample_task(id: &str) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::from(id),
        project_id: None,
        goal_id: GoalId::from("goal-1"),
        parent_id: None,
        kind: TaskKind::Work,
        title: format!("Task {id}"),
        brief: "brief".to_string(),
        acceptance: vec!["done when tested".to_string()],
        assignee: None,
        department_id: None,
        state: TaskState::Ready,
        depends_on: Vec::new(),
        checkout: None,
        review_of: None,
        worktree_id: None,
        changeset_id: None,
        review: None,
        attempt: SafeU64::new(0),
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

    let mut full = sample_task("task-1");
    full.project_id = Some(windagent_types::ProjectId::from("proj-1"));
    full.parent_id = Some(CompanyTaskId::from("task-0"));
    full.kind = TaskKind::Review;
    full.assignee = Some(EmployeeId::from("emp-1"));
    full.department_id = Some(DepartmentId::from("dept-eng"));
    full.state = TaskState::InProgress;
    full.depends_on = vec![CompanyTaskId::from("task-0")];
    full.checkout = Some(TaskCheckout {
        run_id: RunId::from("run-1"),
        employee_id: EmployeeId::from("emp-1"),
        claim_token: "claim-1".to_string(),
        lease_expires_at_ms: SafeU64::new(1_800_000_000_000),
    });
    full.review_of = Some(CompanyTaskId::from("task-0"));
    full.worktree_id = Some("wt-1".to_string());
    full.changeset_id = Some(ChangeSetId::from("cs-1"));
    full.review = Some(sample_review());
    full.attempt = SafeU64::new(3);
    store.insert_task(&full).unwrap();
    assert_eq!(store.get_task(&full.id).unwrap(), Some(full.clone()));

    let minimal = sample_task("task-2");
    store.insert_task(&minimal).unwrap();
    assert_eq!(store.get_task(&minimal.id).unwrap(), Some(minimal.clone()));
    assert_eq!(
        store.get_task(&CompanyTaskId::from("missing")).unwrap(),
        None
    );
    assert_eq!(
        store
            .list_tasks(Some(&full.goal_id), Some(TaskState::InProgress))
            .unwrap(),
        vec![full.clone()]
    );
    assert_eq!(
        store.list_tasks(None, Some(TaskState::Ready)).unwrap(),
        vec![minimal.clone()]
    );
    assert_eq!(store.list_tasks(None, None).unwrap().len(), 2);
}

#[test]
fn claim_task_cas_one_winner_among_eight_threads() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("scheduler.sqlite");
    let store = Arc::new(WorkStore::open(&path).unwrap());
    let task = sample_task("task-1");
    store.insert_task(&task).unwrap();
    let winners = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..8)
            .map(|index| {
                let store = Arc::clone(&store);
                let task_id = task.id.clone();
                scope.spawn(move || {
                    let won = store
                        .claim_task(
                            &task_id,
                            &EmployeeId::from(format!("emp-{index}")),
                            &RunId::from(format!("run-{index}")),
                            &format!("token-{index}"),
                            1_800_000_000_000,
                        )
                        .unwrap();
                    won.then(|| format!("token-{index}"))
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| handle.join().unwrap())
            .collect::<Vec<_>>()
    });
    let won: Vec<_> = winners.into_iter().flatten().collect();
    assert_eq!(won.len(), 1, "exactly one claim may win");
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.state, TaskState::Claimed);
    let checkout = stored.checkout.expect("checkout stored");
    assert_eq!(checkout.claim_token, won[0]);
}

#[test]
fn claim_refused_until_dependency_done() {
    let (store, _dir) = open_store();
    let dependency = sample_task("task-0");
    let mut dependent = sample_task("task-1");
    dependent.depends_on = vec![CompanyTaskId::from("task-0")];
    let mut orphan = sample_task("task-orphan");
    orphan.depends_on = vec![CompanyTaskId::from("missing")];
    let mut backlog = sample_task("task-backlog");
    backlog.state = TaskState::Backlog;
    for task in [&dependency, &dependent, &orphan, &backlog] {
        store.insert_task(task).unwrap();
    }
    let employee = EmployeeId::from("emp-1");
    let run = RunId::from("run-1");
    assert!(
        !store
            .claim_task(&dependent.id, &employee, &run, "t1", 100)
            .unwrap()
    );
    assert!(
        !store
            .claim_task(&orphan.id, &employee, &run, "t2", 100)
            .unwrap()
    );
    // Backlog is claimable when it has no dependencies.
    assert!(
        store
            .claim_task(&backlog.id, &employee, &run, "tb", 100)
            .unwrap()
    );

    assert!(
        store
            .claim_task(&dependency.id, &employee, &run, "t0", 100)
            .unwrap()
    );
    assert!(
        store
            .settle_task(
                &dependency.id,
                "t0",
                TaskState::Done,
                Some("wt-0"),
                Some("cs-0"),
                None,
            )
            .unwrap()
    );
    let settled = store.get_task(&dependency.id).unwrap().unwrap();
    assert_eq!(settled.state, TaskState::Done);
    assert_eq!(settled.checkout, None);
    assert_eq!(settled.worktree_id.as_deref(), Some("wt-0"));

    assert!(
        store
            .claim_task(&dependent.id, &employee, &run, "t1", 100)
            .unwrap()
    );
}

#[test]
fn settle_task_guard_and_checkout_retention() {
    let (store, _dir) = open_store();
    let task = sample_task("task-1");
    store.insert_task(&task).unwrap();
    let employee = EmployeeId::from("emp-1");
    assert!(
        store
            .claim_task(&task.id, &employee, &RunId::from("run-1"), "good", 100)
            .unwrap()
    );

    assert!(
        !store
            .settle_task(&task.id, "wrong", TaskState::Done, None, None, None)
            .unwrap()
    );
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.state, TaskState::Claimed);
    assert_eq!(stored.checkout.expect("checkout kept").claim_token, "good");

    // Settling to InProgress keeps the checkout (still owned).
    assert!(
        store
            .settle_task(
                &task.id,
                "good",
                TaskState::InProgress,
                Some("wt-1"),
                None,
                None,
            )
            .unwrap()
    );
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.state, TaskState::InProgress);
    assert!(stored.checkout.is_some());
    assert_eq!(stored.worktree_id.as_deref(), Some("wt-1"));

    // Settling out of an owned state clears checkout; omitted
    // worktree/change-set keep prior values, provided review replaces.
    let review = sample_review();
    assert!(
        store
            .settle_task(
                &task.id,
                "good",
                TaskState::Review,
                None,
                None,
                Some(&review)
            )
            .unwrap()
    );
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.state, TaskState::Review);
    assert_eq!(stored.checkout, None);
    assert_eq!(stored.worktree_id.as_deref(), Some("wt-1"));
    assert_eq!(stored.review, Some(review));
    // Token is spent: a second settle is refused.
    assert!(
        !store
            .settle_task(&task.id, "good", TaskState::Done, None, None, None)
            .unwrap()
    );
}

#[test]
fn reconcile_returns_task_to_ready_when_run_finished() {
    let (store, _dir) = open_store();
    let schedule = ScheduleRow {
        id: ScheduleId::new("sched-1"),
        name: "nightly".to_string(),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: SafeU64::new(60),
        },
        workspace_id: WorkspaceId::new("ws-1"),
        prompt: "do the work".to_string(),
        model_ref: None,
        mode: Default::default(),
        isolation: RunIsolation::Worktree,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: None,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: 0,
        skipped_count: 0,
        created_at_ms: 1_000,
        updated_at_ms: 1_000,
        employee_id: None,
        task_kinds: vec![TaskKind::Work],
        policy: SchedulePolicy::default(),
        session_reuse: SessionReuse::Fresh,
        runs_today: 0,
        runs_day_key: None,
    };
    let run = RunRow::from_schedule(&schedule, RunId::new("run-1"), 1_000, false, 1_000);
    store.insert_schedule(&schedule).unwrap();
    store.insert_run(&run).unwrap();

    let task = sample_task("task-1");
    store.insert_task(&task).unwrap();
    assert!(
        store
            .claim_task(
                &task.id,
                &EmployeeId::from("emp-1"),
                &RunId::from("run-1"),
                "task-token",
                9_999,
            )
            .unwrap()
    );
    // Queued (then running) runs are active: nothing reconciles.
    assert_eq!(store.reconcile_tasks().unwrap(), 0);
    assert!(store.claim_run(&run.id, "run-token", 1_000, 9_999).unwrap());
    assert_eq!(store.reconcile_tasks().unwrap(), 0);

    assert!(
        store
            .settle_run(
                &run.id,
                "run-token",
                &SettleFields {
                    state: RunState::Failed,
                    ..SettleFields::default()
                },
                2_000,
            )
            .unwrap()
    );
    assert_eq!(store.reconcile_tasks().unwrap(), 1);
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(stored.state, TaskState::Ready);
    assert_eq!(stored.checkout, None);
    assert_eq!(stored.attempt, SafeU64::new(1));
    assert_eq!(store.reconcile_tasks().unwrap(), 0);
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

fn raw_sql(store: &WorkStore, sql: &str, task_id: &str) {
    let conn = store.conn.lock().unwrap();
    conn.execute(sql, rusqlite::params![task_id]).unwrap();
}

#[test]
fn claim_honours_join_deps_when_json_cleared() {
    let (store, _dir) = open_store();
    let dependency = sample_task("task-0");
    let mut dependent = sample_task("task-1");
    dependent.depends_on = vec![CompanyTaskId::from("task-0")];
    let mut orphan = sample_task("task-orphan");
    orphan.depends_on = vec![CompanyTaskId::from("missing")];
    for task in [&dependency, &dependent, &orphan] {
        store.insert_task(task).unwrap();
    }
    // Join rows are the claim authority: clearing the JSON column
    // must not unblock dependent tasks.
    raw_sql(
        &store,
        "UPDATE company_tasks SET depends_on='[]' WHERE id=?1",
        dependent.id.as_str(),
    );
    raw_sql(
        &store,
        "UPDATE company_tasks SET depends_on='[]' WHERE id=?1",
        orphan.id.as_str(),
    );
    let employee = EmployeeId::from("emp-1");
    let run = RunId::from("run-1");
    assert!(
        !store
            .claim_task(&dependent.id, &employee, &run, "t1", 100)
            .unwrap()
    );
    // A dangling join row (missing dep task) also blocks.
    assert!(
        !store
            .claim_task(&orphan.id, &employee, &run, "t2", 100)
            .unwrap()
    );

    assert!(
        store
            .claim_task(&dependency.id, &employee, &run, "t0", 100)
            .unwrap()
    );
    assert!(
        store
            .settle_task(&dependency.id, "t0", TaskState::Done, None, None, None)
            .unwrap()
    );
    assert!(
        store
            .claim_task(&dependent.id, &employee, &run, "t1", 100)
            .unwrap()
    );
    assert!(
        !store
            .claim_task(&orphan.id, &employee, &run, "t2", 100)
            .unwrap()
    );

    let missing = sample_task("missing");
    store.insert_task(&missing).unwrap();
    assert!(
        store
            .claim_task(&missing.id, &employee, &run, "tm", 100)
            .unwrap()
    );
    assert!(
        store
            .settle_task(&missing.id, "tm", TaskState::Done, None, None, None)
            .unwrap()
    );
    assert!(
        store
            .claim_task(&orphan.id, &employee, &run, "t2", 100)
            .unwrap()
    );
}

#[test]
fn claim_honours_json_deps_when_join_rows_absent() {
    let (store, _dir) = open_store();
    let dependency = sample_task("task-0");
    let mut dependent = sample_task("task-1");
    dependent.depends_on = vec![CompanyTaskId::from("task-0")];
    store.insert_task(&dependency).unwrap();
    store.insert_task(&dependent).unwrap();
    // Task inserted before the join table existed: no join rows, so
    // the JSON list must still block the claim.
    raw_sql(
        &store,
        "DELETE FROM company_task_deps WHERE task_id=?1",
        dependent.id.as_str(),
    );
    let employee = EmployeeId::from("emp-1");
    let run = RunId::from("run-1");
    assert!(
        !store
            .claim_task(&dependent.id, &employee, &run, "t1", 100)
            .unwrap()
    );
    assert!(
        store
            .claim_task(&dependency.id, &employee, &run, "t0", 100)
            .unwrap()
    );
    assert!(
        store
            .settle_task(&dependency.id, "t0", TaskState::Done, None, None, None)
            .unwrap()
    );
    assert!(
        store
            .claim_task(&dependent.id, &employee, &run, "t1", 100)
            .unwrap()
    );
}

#[test]
fn renew_task_lease_guard() {
    let (store, _dir) = open_store();
    let task = sample_task("task-1");
    store.insert_task(&task).unwrap();
    assert!(
        !store.renew_task_lease(&task.id, "good", 555).unwrap(),
        "unclaimed task has no lease to renew"
    );

    let employee = EmployeeId::from("emp-1");
    assert!(
        store
            .claim_task(&task.id, &employee, &RunId::from("run-1"), "good", 100)
            .unwrap()
    );
    assert!(!store.renew_task_lease(&task.id, "wrong", 555).unwrap());
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored.checkout.expect("checkout").lease_expires_at_ms.get(),
        100
    );

    assert!(store.renew_task_lease(&task.id, "good", 555).unwrap());
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored.checkout.expect("checkout").lease_expires_at_ms.get(),
        555
    );

    assert!(
        store
            .settle_task(&task.id, "good", TaskState::InProgress, None, None, None)
            .unwrap()
    );
    assert!(store.renew_task_lease(&task.id, "good", 777).unwrap());
    let stored = store.get_task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored.checkout.expect("checkout").lease_expires_at_ms.get(),
        777
    );

    // Settling out of an owned state clears the checkout: no renewal.
    assert!(
        store
            .settle_task(&task.id, "good", TaskState::Review, None, None, None)
            .unwrap()
    );
    assert!(!store.renew_task_lease(&task.id, "good", 999).unwrap());
}

// -- Phase 4 schedules: employee/policy columns + materialize policy --

/// 2026-01-01T00:00:00Z.
const DAY0: i64 = 1_767_225_600_000;

fn sample_schedule(id: &str) -> ScheduleRow {
    ScheduleRow {
        id: ScheduleId::new(id),
        name: "routine".to_string(),
        enabled: true,
        paused: false,
        trigger: ScheduleTrigger::Every {
            every_seconds: SafeU64::new(60),
        },
        workspace_id: WorkspaceId::new("ws-1"),
        prompt: "do the work".to_string(),
        model_ref: None,
        mode: Default::default(),
        isolation: RunIsolation::Worktree,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: Some(DAY0),
        last_run_at_ms: None,
        last_outcome: None,
        run_count: 0,
        skipped_count: 0,
        created_at_ms: DAY0,
        updated_at_ms: DAY0,
        employee_id: None,
        task_kinds: vec![TaskKind::Work],
        policy: SchedulePolicy::default(),
        session_reuse: SessionReuse::Fresh,
        runs_today: 0,
        runs_day_key: None,
    }
}

fn materialize(store: &WorkStore, schedule: &ScheduleRow, wall: i64) -> MaterializeOutcome {
    store
        .materialize_one(
            &schedule.id,
            wall,
            RunId::new(format!("run-{}-{wall}", schedule.id.as_str())),
            |fresh| Ok((fresh.next_run_at_ms.map(|fired| fired + 60_000), false)),
        )
        .unwrap()
        .unwrap()
}

#[test]
fn schedule_phase4_fields_round_trip() {
    let (store, _dir) = open_store();
    let mut schedule = sample_schedule("sched-p4");
    schedule.employee_id = Some(EmployeeId::from("eng-1"));
    schedule.task_kinds = vec![TaskKind::Work, TaskKind::Review];
    schedule.policy = SchedulePolicy {
        max_runs_per_day: Some(SafeU64::new(3)),
        cooldown_secs: Some(SafeU64::new(120)),
        expires_at_ms: Some(SafeU64::new(1_900_000_000_000)),
    };
    schedule.session_reuse = SessionReuse::Thread;
    schedule.runs_today = 2;
    schedule.runs_day_key = Some("2026-01-01".to_string());
    store.insert_schedule(&schedule).unwrap();
    assert_eq!(
        store.get_schedule(&schedule.id).unwrap(),
        Some(schedule.clone())
    );
    let dto = schedule.to_dto();
    assert_eq!(
        dto.employee_id.as_ref().map(|id| id.as_str()),
        Some("eng-1")
    );
    assert_eq!(dto.task_kinds, vec![TaskKind::Work, TaskKind::Review]);
    assert_eq!(dto.policy, schedule.policy);
    assert_eq!(dto.session_reuse, SessionReuse::Thread);
}

#[test]
fn schedule_columns_migrate_pre_phase4_database() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("old.sqlite");
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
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
            );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO schedules VALUES \
             ('sched-old','old',1,0,'every',\
             '{\"type\":\"every\",\"every_seconds\":60}','ws-1','legacy',NULL,\
             'normal','worktree','[]','[]',NULL,NULL,NULL,NULL,NULL,NULL,0,0,1,1)",
            [],
        )
        .unwrap();
    }
    let store = WorkStore::open(&path).unwrap();
    let migrated = store
        .get_schedule(&ScheduleId::new("sched-old"))
        .unwrap()
        .expect("pre-phase4 row survives migration");
    assert_eq!(migrated.employee_id, None);
    assert_eq!(migrated.task_kinds, vec![TaskKind::Work]);
    assert_eq!(migrated.policy, SchedulePolicy::default());
    assert_eq!(migrated.session_reuse, SessionReuse::Fresh);
    assert_eq!(migrated.runs_today, 0);
    assert_eq!(migrated.runs_day_key, None);
}

#[test]
fn materialize_expiry_disables_and_skips() {
    let (store, _dir) = open_store();
    let mut schedule = sample_schedule("sched-exp");
    schedule.policy.expires_at_ms = Some(SafeU64::new(DAY0 as u64));
    store.insert_schedule(&schedule).unwrap();
    // expires_at_ms == now counts as expired.
    assert_eq!(
        materialize(&store, &schedule, DAY0),
        MaterializeOutcome::Skipped
    );
    let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
    assert!(!stored.enabled, "expired schedule disables itself");
    assert!(store.list_runs(None, None, None, 10).unwrap().is_empty());
}

#[test]
fn materialize_cooldown_boundary_before_at_after() {
    let (store, _dir) = open_store();
    let mut schedule = sample_schedule("sched-cd");
    schedule.policy.cooldown_secs = Some(SafeU64::new(180));
    schedule.last_run_at_ms = Some(DAY0 - 120_000);
    store.insert_schedule(&schedule).unwrap();
    // Before the boundary (last + 180s = DAY0 + 60s): blocked, the
    // slot moves to the cooldown end instead of being lost.
    assert_eq!(
        materialize(&store, &schedule, DAY0),
        MaterializeOutcome::Skipped
    );
    let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.next_run_at_ms, Some(DAY0 + 60_000));
    assert!(store.list_runs(None, None, None, 10).unwrap().is_empty());
    // At the boundary exactly: allowed.
    let outcome = materialize(&store, &stored, DAY0 + 60_000);
    assert!(matches!(outcome, MaterializeOutcome::Materialized(_)));
    // After: a fresh schedule whose cooldown ended long ago runs.
    let mut later = sample_schedule("sched-cd2");
    later.policy.cooldown_secs = Some(SafeU64::new(180));
    later.last_run_at_ms = Some(DAY0 - 3_600_000);
    later.next_run_at_ms = Some(DAY0);
    store.insert_schedule(&later).unwrap();
    assert!(matches!(
        materialize(&store, &later, DAY0),
        MaterializeOutcome::Materialized(_)
    ));
}

#[test]
fn materialize_daily_cap_blocks_and_day_rollover_resets() {
    let (store, _dir) = open_store();
    let mut schedule = sample_schedule("sched-cap");
    schedule.policy.max_runs_per_day = Some(SafeU64::new(2));
    schedule.runs_today = 2;
    schedule.runs_day_key = Some("2026-01-01".to_string());
    store.insert_schedule(&schedule).unwrap();
    assert_eq!(
        materialize(&store, &schedule, DAY0),
        MaterializeOutcome::Skipped
    );
    let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.next_run_at_ms, Some(DAY0 + 60_000), "cap advances");
    assert_eq!(stored.runs_today, 2);
    assert!(store.list_runs(None, None, None, 10).unwrap().is_empty());
    // Next UTC day: the counter resets and the run materializes,
    // counting as the first run of the new day.
    let next_day = DAY0 + 86_400_000;
    assert!(matches!(
        materialize(&store, &stored, next_day),
        MaterializeOutcome::Materialized(_)
    ));
    let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.runs_today, 1);
    assert_eq!(stored.runs_day_key.as_deref(), Some("2026-01-02"));
}

#[test]
fn materialize_allowed_path_still_collapses_catch_up() {
    let (store, _dir) = open_store();
    let schedule = sample_schedule("sched-cu");
    store.insert_schedule(&schedule).unwrap();
    // The caller-side advance logic collapses missed slots; the
    // store trusts the computed next slot verbatim on the allowed
    // path (here: an hour of missed minute slots at once).
    let outcome = store
        .materialize_one(
            &schedule.id,
            DAY0 + 3_600_000,
            RunId::new("run-cu"),
            |fresh| Ok((fresh.next_run_at_ms.map(|fired| fired + 3_600_000), true)),
        )
        .unwrap()
        .unwrap();
    let MaterializeOutcome::Materialized(run) = outcome else {
        panic!("expected materialized, got {outcome:?}");
    };
    assert!(run.catch_up);
    let stored = store.get_schedule(&schedule.id).unwrap().unwrap();
    assert_eq!(stored.next_run_at_ms, Some(DAY0 + 3_600_000));
    assert_eq!(stored.last_run_at_ms, Some(DAY0 + 3_600_000));
    assert_eq!(stored.runs_today, 1);
    assert_eq!(stored.runs_day_key.as_deref(), Some("2026-01-01"));
}

fn review_pair(prefix: &str) -> (CompanyTask, CompanyTask) {
    let work_id = format!("{prefix}-work");
    let review_id = format!("{prefix}-review");
    let mut work = sample_task(&work_id);
    work.state = TaskState::Review;
    let mut review = sample_task(&review_id);
    review.kind = TaskKind::Review;
    review.state = TaskState::Claimed;
    review.checkout = Some(TaskCheckout {
        run_id: RunId::from("run-1"),
        employee_id: EmployeeId::from("reviewer"),
        claim_token: "tok".to_string(),
        lease_expires_at_ms: SafeU64::new(9_999),
    });
    (work, review)
}

fn approval_entry(action_key: &str) -> ApprovalEntry {
    ApprovalEntry {
        run_id: RunId::from("company-review-review-1"),
        session_id: None,
        schedule_id: None,
        category: PermissionCategory::ExternalAgent,
        reason: "Review escalated".to_string(),
        details: "stuck".to_string(),
        action_key: action_key.to_string(),
        since_at_ms: SafeU64::new(10),
        dispatch_id: None,
        task_id: Some(CompanyTaskId::from("review-1")),
        review_of: Some(CompanyTaskId::from("work-1")),
        requested_by: Some(EmployeeId::from("reviewer")),
    }
}

#[test]
fn settle_review_and_requeue_is_atomic() {
    let (store, _dir) = open_store();
    let (work, review) = review_pair("first");
    store.insert_task(&work).unwrap();
    store.insert_task(&review).unwrap();
    let task_review = sample_review();
    let outcome = store
        .settle_review_and_requeue(&review.id, "tok", &task_review, &work.id, "new brief")
        .unwrap();
    assert_eq!(outcome, FinalizeReviewOutcome::Applied);
    let stored_review = store.get_task(&review.id).unwrap().unwrap();
    assert_eq!(stored_review.state, TaskState::Done);
    assert_eq!(stored_review.review.as_ref(), Some(&task_review));
    assert!(stored_review.checkout.is_none());
    let stored_work = store.get_task(&work.id).unwrap().unwrap();
    assert_eq!(stored_work.state, TaskState::Ready);
    assert_eq!(stored_work.attempt, SafeU64::new(1));
    assert_eq!(stored_work.brief, "new brief");

    // A non-review work task makes the whole transition roll back.
    let (work2, review2) = review_pair("second");
    let mut work2 = work2;
    work2.state = TaskState::Done;
    store.insert_task(&work2).unwrap();
    store.insert_task(&review2).unwrap();
    let outcome = store
        .settle_review_and_requeue(&review2.id, "tok", &task_review, &work2.id, "brief")
        .unwrap();
    assert_eq!(outcome, FinalizeReviewOutcome::WorkNotReview);
    let stored_review2 = store.get_task(&review2.id).unwrap().unwrap();
    assert_eq!(stored_review2.state, TaskState::Claimed);
    assert!(stored_review2.review.is_none());
    assert_eq!(
        stored_review2.checkout.expect("checkout kept").claim_token,
        "tok"
    );

    // Wrong claim token changes neither row.
    let outcome = store
        .settle_review_and_requeue(&review2.id, "wrong", &task_review, &work2.id, "brief")
        .unwrap();
    assert_eq!(outcome, FinalizeReviewOutcome::ReviewNotOwned);
    let stored_review2 = store.get_task(&review2.id).unwrap().unwrap();
    assert_eq!(stored_review2.state, TaskState::Claimed);
    assert_eq!(
        store.get_task(&work2.id).unwrap().unwrap().state,
        TaskState::Done
    );
}

#[test]
fn settle_review_and_insert_approval_is_atomic() {
    let (store, _dir) = open_store();
    let (work, review) = review_pair("first");
    store.insert_task(&work).unwrap();
    store.insert_task(&review).unwrap();
    let entry = approval_entry("company-review-review-1");
    let outcome = store
        .settle_review_and_insert_approval(
            &review.id,
            "tok",
            &sample_review(),
            &entry,
            Some(&WorkspaceId::from("ws-1")),
        )
        .unwrap();
    assert_eq!(outcome, FinalizeReviewOutcome::Applied);
    assert_eq!(
        store.get_task(&review.id).unwrap().unwrap().state,
        TaskState::Done
    );
    assert_eq!(
        store.get_company_approval(&entry.action_key).unwrap(),
        Some(entry.clone())
    );

    let (work2, review2) = review_pair("second");
    store.insert_task(&work2).unwrap();
    store.insert_task(&review2).unwrap();
    let entry2 = approval_entry("company-review-review-2");
    let outcome = store
        .settle_review_and_insert_approval(
            &review2.id,
            "wrong",
            &sample_review(),
            &entry2,
            Some(&WorkspaceId::from("ws-1")),
        )
        .unwrap();
    assert_eq!(outcome, FinalizeReviewOutcome::ReviewNotOwned);
    assert_eq!(
        store.get_task(&review2.id).unwrap().unwrap().state,
        TaskState::Claimed
    );
    assert_eq!(
        store.get_company_approval(&entry2.action_key).unwrap(),
        None
    );
}

#[test]
fn company_approvals_filter_by_workspace_and_legacy_null() {
    let (store, _dir) = open_store();
    let first = approval_entry("key-1");
    let mut second = approval_entry("key-2");
    second.since_at_ms = SafeU64::new(11);
    let legacy = approval_entry("key-legacy");
    let ws1 = WorkspaceId::from("ws-1");
    let ws2 = WorkspaceId::from("ws-2");
    store.insert_company_approval(&first, Some(&ws1)).unwrap();
    store.insert_company_approval(&second, Some(&ws2)).unwrap();
    store.insert_company_approval(&legacy, None).unwrap();
    let all = store.list_company_approvals(None).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(
        store.list_company_approvals(Some(&ws1)).unwrap(),
        vec![first]
    );
    assert_eq!(
        store.list_company_approvals(Some(&ws2)).unwrap(),
        vec![second]
    );
    assert!(store.delete_company_approval("key-1").unwrap());
    assert!(!store.delete_company_approval("key-1").unwrap());
    assert_eq!(store.get_company_approval("key-1").unwrap(), None);
}

#[test]
fn task_resolved_model_round_trips_and_clears() {
    let (store, _dir) = open_store();
    let task = sample_task("task-model");
    store.insert_task(&task).unwrap();
    assert_eq!(store.task_resolved_model(&task.id).unwrap(), None);
    let resolved = model("mock", "resolved-same");
    assert!(
        store
            .set_task_resolved_model(&task.id, Some(&resolved))
            .unwrap()
    );
    assert_eq!(store.task_resolved_model(&task.id).unwrap(), Some(resolved));
    assert!(store.set_task_resolved_model(&task.id, None).unwrap());
    assert_eq!(store.task_resolved_model(&task.id).unwrap(), None);
}

#[test]
fn skill_version_store_records_heads_orders_and_cas_restores() {
    let (store, _dir) = open_store();
    store
        .record_skill_version("rust", "v1", "body-1", "upsert", 100)
        .unwrap();
    store
        .record_skill_version("rust", "v2", "body-2", "upsert", 200)
        .unwrap();
    store
        .record_skill_version("rust", "v3", "body-3", "install", 200)
        .unwrap();
    let versions = store.list_skill_versions("rust").unwrap();
    assert_eq!(
        versions
            .iter()
            .map(|version| version.version.as_str())
            .collect::<Vec<_>>(),
        vec!["v3", "v2", "v1"]
    );
    assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v3"));
    let (meta, body) = store.get_skill_version("rust", "v1").unwrap().unwrap();
    assert_eq!((meta.version.as_str(), body.as_str()), ("v1", "body-1"));

    assert_eq!(
        store.restore_skill_head("rust", "v1", "v2", 300).unwrap(),
        SkillRestoreOutcome::StaleHead {
            head: Some("v3".to_string())
        }
    );
    match store.restore_skill_head("rust", "v1", "v3", 300).unwrap() {
        SkillRestoreOutcome::Restored { version, body } => {
            assert_eq!(version.version, "v1");
            assert_eq!(body, "body-1");
        }
        other => panic!("expected restored, got {other:?}"),
    }
    assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v1"));
    // Same-hash content keeps the immutable row and still moves the head.
    store
        .record_skill_version("rust", "v1", "body-1", "ignored", 400)
        .unwrap();
    assert_eq!(store.get_skill_head("rust").unwrap().as_deref(), Some("v1"));
    let versions = store.list_skill_versions("rust").unwrap();
    assert_eq!(versions.len(), 3);
    let v1 = versions
        .iter()
        .find(|version| version.version == "v1")
        .unwrap();
    assert_eq!(v1.created_ms, SafeU64::new(100));
    assert_eq!(v1.note, "upsert");
    assert_eq!(
        store
            .restore_skill_head("rust", "missing", "v1", 500)
            .unwrap(),
        SkillRestoreOutcome::NotFound
    );
}

#[test]
fn skill_binding_round_trips_and_eval_runs_track_passing_gate() {
    let (store, _dir) = open_store();
    let binding = SkillBinding {
        employee_id: EmployeeId::from("emp-1"),
        skill: "rust".to_string(),
        version: "v1".to_string(),
        override_reason: "owner".to_string(),
    };
    store.upsert_skill_binding(&binding).unwrap();
    assert_eq!(
        store
            .get_skill_binding(&EmployeeId::from("emp-1"), "rust")
            .unwrap(),
        Some(binding.clone())
    );
    let mut updated = binding.clone();
    updated.version = "v2".to_string();
    updated.override_reason = String::new();
    store.upsert_skill_binding(&updated).unwrap();
    assert_eq!(
        store
            .get_skill_binding(&EmployeeId::from("emp-1"), "rust")
            .unwrap(),
        Some(updated.clone())
    );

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

#[test]
fn consume_preapproved_keys_removes_only_consumed_keys_of_claimed_run() {
    let (store, _dir) = open_store();
    let schedule = sample_schedule("sched-budget");
    store.insert_schedule(&schedule).unwrap();
    let mut run = RunRow::from_schedule(&schedule, RunId::new("run-budget"), 1_000, false, 1_000);
    run.preapproved_keys = vec!["budget-key".to_string(), "perm-key".to_string()];
    store.insert_run(&run).unwrap();
    assert!(store.claim_run(&run.id, "tok", 1_000, 9_999).unwrap());

    let consumed = vec!["budget-key".to_string()];
    assert!(
        !store
            .consume_preapproved_keys(&run.id, "wrong", &consumed)
            .unwrap()
    );
    assert_eq!(
        store.get_run(&run.id).unwrap().unwrap().preapproved_keys,
        vec!["budget-key", "perm-key"]
    );

    assert!(
        store
            .consume_preapproved_keys(&run.id, "tok", &consumed)
            .unwrap()
    );
    assert_eq!(
        store.get_run(&run.id).unwrap().unwrap().preapproved_keys,
        vec!["perm-key"]
    );
    // A future attempt sees the permission approval but not the budget one.
    assert!(
        store
            .consume_preapproved_keys(&run.id, "tok", &consumed)
            .unwrap()
    );
    assert_eq!(
        store.get_run(&run.id).unwrap().unwrap().preapproved_keys,
        vec!["perm-key"]
    );
}
