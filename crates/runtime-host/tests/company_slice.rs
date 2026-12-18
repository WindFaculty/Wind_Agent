//! Phase-1 company slice: budget refusal at the service level and the
//! review-gate invariant (merge never runs without an Approved review).
//! The executor's review finalization is factored into
//! `scheduler::company::apply_review`, driven here with a counting fake
//! merge future — no VM, no network, no sleeps.

use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicUsize, Ordering},
};

use windagent_protocol::v3::{
    Budget, BudgetPeriod, BudgetScope, ChangeSetId, CompanySettings, CompanyStartParams,
    CompanyTask, CompanyTaskId, DepartmentId, EmployeeId, Goal, GoalId, GoalState, Project,
    ProjectId, ProjectState, ReviewVerdict, RunId, RunState, SafeU64, TaskCheckout, TaskKind,
    TaskReview, TaskState, WorkspaceId,
};
use windagent_runtime_host::scheduler::company::{
    ReviewOutcome, apply_review, claimable_task_for_employee, finalize_ceo_plan,
    parse_employee_marker, validate_company_start,
};
use windagent_runtime_host::scheduler::store::SchedulerStore;
use windagent_runtime_host::scheduler::{Scheduler, SchedulerClock, SchedulerError};

struct FakeClock {
    wall: AtomicI64,
}

impl SchedulerClock for FakeClock {
    fn wall_ms(&self) -> i64 {
        self.wall.load(Ordering::SeqCst)
    }
    fn mono_ms(&self) -> i64 {
        0
    }
}

fn background_budget() -> Budget {
    Budget {
        id: "b1".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        period: BudgetPeriod::Month,
        limit_usd: "50".to_string(),
    }
}

fn enabled_company() -> CompanySettings {
    CompanySettings {
        enabled: true,
        ..CompanySettings::default()
    }
}

#[test]
fn company_start_refuses_without_background_budget() {
    // Pure validator: disabled/absent settings always refuse (Phase 2
    // gate); with settings enabled, missing/empty inputs refuse.
    let company = enabled_company();
    assert_eq!(
        validate_company_start("Title", "Statement", &[background_budget()], None).unwrap_err(),
        "company disabled"
    );
    assert_eq!(
        validate_company_start(
            "Title",
            "Statement",
            &[background_budget()],
            Some(&CompanySettings::default()),
        )
        .unwrap_err(),
        "company disabled"
    );
    assert!(validate_company_start("Title", "Statement", &[], Some(&company)).is_err());
    assert!(validate_company_start("Title", " ", &[background_budget()], Some(&company)).is_err());
    assert!(
        validate_company_start("", "Statement", &[background_budget()], Some(&company)).is_err()
    );

    // Service level: refusal leaves no goal/org behind.
    let dir = tempfile::tempdir().unwrap();
    let scheduler = Scheduler::open(
        &dir.path().join("schedules.sqlite"),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
    )
    .unwrap();
    let params = CompanyStartParams {
        goal_title: "Ship it".to_string(),
        goal_statement: "Deliver the thing".to_string(),
    };
    let refused = scheduler.company_start(
        &WorkspaceId::from("ws-1"),
        &params,
        &[],
        Some(&CompanySettings::default()),
    );
    assert!(
        matches!(refused, Err(SchedulerError::InvalidParams(ref msg)) if msg == "company disabled"),
        "{refused:?}"
    );
    assert!(scheduler.store().list_goals().unwrap().is_empty());

    // With settings enabled but no Background budget: still refused.
    let refused = scheduler.company_start(
        &WorkspaceId::from("ws-1"),
        &params,
        &[],
        Some(&enabled_company()),
    );
    assert!(
        matches!(refused, Err(SchedulerError::InvalidParams(_))),
        "{refused:?}"
    );
    assert!(scheduler.store().list_goals().unwrap().is_empty());

    // Enabled + a Background budget: the demo org, goal, CEO task and
    // one marked schedule per employee are created.
    let goal_id = scheduler
        .company_start(
            &WorkspaceId::from("ws-1"),
            &params,
            &[background_budget()],
            Some(&enabled_company()),
        )
        .unwrap();
    let (departments, employees, goals, projects) = scheduler.company_org().unwrap();
    assert_eq!(departments.len(), 3);
    assert_eq!(employees.len(), 4);
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, GoalState::Active);
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0].goal_id, goal_id);
    assert_eq!(projects[0].name, "Ship it");
    assert_eq!(projects[0].state, ProjectState::Active);

    let tasks = scheduler.company_tasks(Some(&goal_id), None).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].kind, TaskKind::Synthesis);
    assert_eq!(tasks[0].state, TaskState::Ready);
    assert_eq!(
        tasks[0].assignee.as_ref().map(|id| id.as_str()),
        Some("ceo")
    );
    assert_eq!(tasks[0].project_id, Some(projects[0].id.clone()));

    let schedules = scheduler.store().list_schedules(None).unwrap();
    assert_eq!(schedules.len(), 4);
    for schedule in &schedules {
        // Phase 4: the employee_id column carries the link, no marker.
        let employee_id = schedule
            .employee_id
            .as_ref()
            .expect("company schedule has employee_id");
        assert!(
            employees.iter().any(|e| &e.id == employee_id),
            "employee_id {employee_id} must name a demo employee"
        );
        assert_eq!(parse_employee_marker(&schedule.prompt), None);
        let expected_kinds = match employee_id.as_str() {
            "ceo" => vec![TaskKind::Synthesis],
            "reviewer" => vec![TaskKind::Review],
            _ => vec![TaskKind::Work],
        };
        assert_eq!(schedule.task_kinds, expected_kinds, "{employee_id}");
    }
}

#[test]
fn company_start_creates_default_project_and_ceo_tasks_carry_its_id() {
    let dir = tempfile::tempdir().unwrap();
    let scheduler = Scheduler::open(
        &dir.path().join("schedules.sqlite"),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
    )
    .unwrap();
    let params = CompanyStartParams {
        goal_title: "Ship it".to_string(),
        goal_statement: "Deliver the thing".to_string(),
    };
    let goal_id = scheduler
        .company_start(
            &WorkspaceId::from("ws-1"),
            &params,
            &[background_budget()],
            Some(&enabled_company()),
        )
        .unwrap();

    // Default project, filterable by goal.
    let projects = scheduler.company_projects(Some(&goal_id)).unwrap();
    assert_eq!(projects.len(), 1);
    let default_project = projects[0].clone();
    assert_eq!(default_project.name, "Ship it");
    assert_eq!(default_project.state, ProjectState::Active);
    assert_eq!(scheduler.company_projects(None).unwrap(), projects);

    // Project upsert validation: unknown goal and empty name refuse.
    let mut bad_goal = default_project.clone();
    bad_goal.id = ProjectId::from("proj-other");
    bad_goal.goal_id = GoalId::from("goal-missing");
    assert!(matches!(
        scheduler.company_upsert_project(&bad_goal),
        Err(SchedulerError::InvalidParams(_))
    ));
    let mut bad_name = default_project.clone();
    bad_name.name = "  ".to_string();
    assert!(matches!(
        scheduler.company_upsert_project(&bad_name),
        Err(SchedulerError::InvalidParams(_))
    ));
    // A valid second project for the goal round-trips through the list.
    let second = Project {
        id: ProjectId::from("proj-second"),
        goal_id: goal_id.clone(),
        name: "Second".to_string(),
        instructions_path: "AGENTS.md".to_string(),
        state: ProjectState::Active,
    };
    assert_eq!(scheduler.company_upsert_project(&second).unwrap(), second);
    assert_eq!(scheduler.company_projects(Some(&goal_id)).unwrap().len(), 2);

    // The CEO synthesis task carries the default project id, and the
    // Work tasks the CEO plan creates inherit it.
    let tasks = scheduler.company_tasks(Some(&goal_id), None).unwrap();
    let ceo_task = tasks
        .iter()
        .find(|task| task.kind == TaskKind::Synthesis)
        .expect("CEO synthesis task")
        .clone();
    assert_eq!(ceo_task.project_id, Some(default_project.id.clone()));
    assert!(
        scheduler
            .store()
            .claim_task(
                &ceo_task.id,
                &EmployeeId::from("ceo"),
                &RunId::from("run-ceo"),
                "ceo-token",
                9_999_999_999,
            )
            .unwrap()
    );
    let claimed_ceo = scheduler.store().get_task(&ceo_task.id).unwrap().unwrap();
    let plan = format!(
        "```json\n{{\"goal_id\":\"{}\",\"tasks\":[{{\"key\":\"t1\",\"title\":\"Build it\",\"department\":\"eng\",\"brief\":\"do it\",\"acceptance\":[\"works\"],\"depends_on\":[]}}]}}\n```",
        goal_id.as_str()
    );
    let created = finalize_ceo_plan(
        scheduler.store(),
        &claimed_ceo,
        "ceo-token",
        &plan,
        1_700_000_001_000,
    )
    .unwrap();
    assert_eq!(created.len(), 1);
    let work = scheduler.store().get_task(&created[0]).unwrap().unwrap();
    assert_eq!(work.project_id, Some(default_project.id.clone()));
    assert_eq!(work.goal_id, goal_id);
}

#[test]
fn set_employee_enabled_false_pauses_employee_schedules_cancels_queued_and_blocks_claim() {
    let dir = tempfile::tempdir().unwrap();
    let scheduler = Scheduler::open(
        &dir.path().join("schedules.sqlite"),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
    )
    .unwrap();
    let params = CompanyStartParams {
        goal_title: "Ship it".to_string(),
        goal_statement: "Deliver the thing".to_string(),
    };
    let goal_id = scheduler
        .company_start(
            &WorkspaceId::from("ws-1"),
            &params,
            &[background_budget()],
            Some(&enabled_company()),
        )
        .unwrap();

    // A Ready task for eng-1 and a queued run on eng-1's schedule.
    let mut work = task("work-eng-1", TaskKind::Work, TaskState::Ready);
    work.goal_id = goal_id.clone();
    work.assignee = Some(EmployeeId::from("eng-1"));
    scheduler.store().insert_task(&work).unwrap();
    let eng_schedule = scheduler
        .store()
        .list_schedules(None)
        .unwrap()
        .into_iter()
        .find(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .is_some_and(|id| id.as_str() == "eng-1")
        })
        .expect("eng-1 schedule");
    let queued_run = scheduler.run_now(&eng_schedule.id).unwrap();
    assert_eq!(
        scheduler.run_row(&queued_run).unwrap().state,
        RunState::Queued
    );

    // Disable: the employee's schedule pauses, its queued run cancels,
    // other employees' schedules stay unpaused.
    let eng_id = EmployeeId::from("eng-1");
    let disabled = scheduler
        .company_set_employee_enabled(&eng_id, false)
        .unwrap();
    assert!(!disabled.enabled);
    let schedules = scheduler.store().list_schedules(None).unwrap();
    for schedule in &schedules {
        let owner = schedule.employee_id.as_ref().map(|id| id.as_str());
        assert_eq!(schedule.paused, owner == Some("eng-1"), "{owner:?}");
    }
    assert_eq!(
        scheduler.run_row(&queued_run).unwrap().state,
        RunState::Cancelled
    );

    // A disabled employee claims nothing; the task stays Ready.
    let claimed = claimable_task_for_employee(
        scheduler.store(),
        &disabled,
        &RunId::from("run-x"),
        "tok-x",
        9_999_999,
        None,
    )
    .unwrap();
    assert_eq!(claimed, None);
    assert_eq!(
        scheduler.store().get_task(&work.id).unwrap().unwrap().state,
        TaskState::Ready
    );

    // Re-enable: flag flips, schedules stay paused (owner re-enables
    // them explicitly), and the employee can claim again.
    let enabled = scheduler
        .company_set_employee_enabled(&eng_id, true)
        .unwrap();
    assert!(enabled.enabled);
    let schedule = scheduler
        .store()
        .get_schedule(&eng_schedule.id)
        .unwrap()
        .unwrap();
    assert!(schedule.paused, "schedules stay paused after re-enable");
    let claimed = claimable_task_for_employee(
        scheduler.store(),
        &enabled,
        &RunId::from("run-y"),
        "tok-y",
        9_999_999,
        None,
    )
    .unwrap();
    assert_eq!(claimed.map(|task| task.id), Some(work.id));
}

fn started_scheduler() -> (Arc<Scheduler>, tempfile::TempDir, GoalId) {
    let dir = tempfile::tempdir().unwrap();
    let scheduler = Scheduler::open(
        &dir.path().join("schedules.sqlite"),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
    )
    .unwrap();
    let goal_id = scheduler
        .company_start(
            &WorkspaceId::from("ws-1"),
            &CompanyStartParams {
                goal_title: "Ship it".to_string(),
                goal_statement: "Deliver the thing".to_string(),
            },
            &[background_budget()],
            Some(&enabled_company()),
        )
        .unwrap();
    (scheduler, dir, goal_id)
}

#[test]
fn routing_no_eligible_settles_ceo_failed_and_inserts_nothing() {
    let (scheduler, _dir, goal_id) = started_scheduler();
    // eng has exactly one worker (eng-1); disabling it leaves the
    // plan's eng task with no eligible employee.
    scheduler
        .company_set_employee_enabled(&EmployeeId::from("eng-1"), false)
        .unwrap();
    let ceo_task = scheduler
        .company_tasks(Some(&goal_id), None)
        .unwrap()
        .into_iter()
        .find(|task| task.kind == TaskKind::Synthesis)
        .expect("CEO synthesis task");
    assert!(
        scheduler
            .store()
            .claim_task(
                &ceo_task.id,
                &EmployeeId::from("ceo"),
                &RunId::from("run-ceo"),
                "ceo-token",
                9_999_999_999,
            )
            .unwrap()
    );
    let claimed_ceo = scheduler.store().get_task(&ceo_task.id).unwrap().unwrap();
    let plan = format!(
        "```json\n{{\"goal_id\":\"{}\",\"tasks\":[{{\"key\":\"t1\",\"title\":\"Build it\",\"department\":\"eng\",\"brief\":\"do it\",\"acceptance\":[\"works\"],\"depends_on\":[]}}]}}\n```",
        goal_id.as_str()
    );
    let error = finalize_ceo_plan(
        scheduler.store(),
        &claimed_ceo,
        "ceo-token",
        &plan,
        1_700_000_001_000,
    )
    .unwrap_err();
    assert!(error.contains("no eligible"), "{error}");
    let settled = scheduler.store().get_task(&ceo_task.id).unwrap().unwrap();
    assert_eq!(settled.state, TaskState::Failed);
    // Atomicity: the CEO task is the only task in the goal.
    let tasks = scheduler.company_tasks(Some(&goal_id), None).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].id, ceo_task.id);
}

#[test]
fn claim_kind_filter_and_marker_fallback_semantics() {
    let (scheduler, _dir, goal_id) = started_scheduler();
    let employee = scheduler
        .store()
        .get_employee(&EmployeeId::from("eng-1"))
        .unwrap()
        .expect("eng-1 employee");
    // Ids sort the Synthesis task first in Ready order, so the kind
    // filter (not listing order) decides what gets claimed first.
    let mut synthesis = task("a-synthesis", TaskKind::Synthesis, TaskState::Ready);
    synthesis.goal_id = goal_id.clone();
    synthesis.assignee = Some(employee.id.clone());
    let mut work = task("b-work", TaskKind::Work, TaskState::Ready);
    work.goal_id = goal_id.clone();
    work.assignee = Some(employee.id.clone());
    scheduler.store().insert_task(&synthesis).unwrap();
    scheduler.store().insert_task(&work).unwrap();

    // employee_id-linked schedule ([Work]): Synthesis is filtered out.
    let claimed = claimable_task_for_employee(
        scheduler.store(),
        &employee,
        &RunId::from("run-filter"),
        "tok-filter",
        9_999_999,
        Some(&[TaskKind::Work]),
    )
    .unwrap();
    assert_eq!(claimed.map(|task| task.id), Some(work.id.clone()));

    // Marker-only schedule (no kinds): no filter, Synthesis claims.
    let claimed = claimable_task_for_employee(
        scheduler.store(),
        &employee,
        &RunId::from("run-marker"),
        "tok-marker",
        9_999_999,
        None,
    )
    .unwrap();
    assert_eq!(claimed.map(|task| task.id), Some(synthesis.id.clone()));
}

fn task(id: &str, kind: TaskKind, state: TaskState) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::from(id),
        project_id: None,
        goal_id: GoalId::from("goal-1"),
        parent_id: None,
        kind,
        title: format!("Task {id}"),
        brief: "do the work".to_string(),
        acceptance: vec!["it works".to_string()],
        assignee: None,
        department_id: Some(DepartmentId::from("eng")),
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

struct Fixture {
    store: SchedulerStore,
    work: CompanyTask,
    review_task: CompanyTask,
    counter: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

fn fixture(work_assignee: &str) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = SchedulerStore::open(&dir.path().join("schedules.sqlite")).unwrap();
    store
        .insert_goal(&Goal {
            id: GoalId::from("goal-1"),
            parent_id: None,
            title: "Goal".to_string(),
            statement: "Statement".to_string(),
            done_criteria: vec!["done".to_string()],
            owner: "owner".to_string(),
            state: GoalState::Active,
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        })
        .unwrap();
    let mut work = task("work-1", TaskKind::Work, TaskState::Review);
    work.assignee = Some(EmployeeId::from(work_assignee));
    work.worktree_id = Some("wt-1".to_string());
    store.insert_task(&work).unwrap();
    let mut review_task = task("review-1", TaskKind::Review, TaskState::Claimed);
    review_task.assignee = Some(EmployeeId::from("reviewer"));
    review_task.review_of = Some(work.id.clone());
    review_task.worktree_id = Some("wt-1".to_string());
    review_task.checkout = Some(TaskCheckout {
        run_id: RunId::from("run-1"),
        employee_id: EmployeeId::from("reviewer"),
        claim_token: "tok".to_string(),
        lease_expires_at_ms: SafeU64::new(9_999),
    });
    store.insert_task(&review_task).unwrap();
    Fixture {
        store,
        work,
        review_task,
        counter: Arc::new(AtomicUsize::new(0)),
        _dir: dir,
    }
}

async fn run_review(fixture: &Fixture, doc_json: &str) -> Result<ReviewOutcome, String> {
    let doc = windagent_runtime_host::scheduler::company::parse_review_doc(doc_json)?;
    let counter = Arc::clone(&fixture.counter);
    let merge = async move {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Some(ChangeSetId::from("cs-1")))
    };
    apply_review(
        &fixture.store,
        &fixture.review_task,
        "tok",
        &fixture.work,
        &doc,
        &EmployeeId::from("reviewer"),
        None,
        2_000,
        merge,
    )
    .await
}

#[tokio::test]
async fn approved_review_merges_exactly_once() {
    let fixture = fixture("eng-1");
    let outcome = run_review(
        &fixture,
        "{\"verdict\":\"approved\",\"criteria\":[{\"criterion\":\"it works\",\"met\":true,\"evidence\":\"src/lib.rs:1\"}],\"blocking\":[],\"non_blocking\":[]}",
    )
    .await
    .unwrap();
    assert_eq!(
        outcome,
        ReviewOutcome::Merged(Some(ChangeSetId::from("cs-1")))
    );
    assert_eq!(fixture.counter.load(Ordering::SeqCst), 1);
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Done);
    assert_eq!(
        work.changeset_id.as_ref().map(|id| id.as_str()),
        Some("cs-1")
    );
    let review_task = fixture
        .store
        .get_task(&fixture.review_task.id)
        .unwrap()
        .unwrap();
    assert_eq!(review_task.state, TaskState::Done);
    let review: TaskReview = review_task.review.expect("review recorded");
    assert_eq!(review.verdict, ReviewVerdict::Approved);
    assert_eq!(review.reviewer, EmployeeId::from("reviewer"));
    assert_eq!(review.criteria.len(), 1);
}

#[tokio::test]
async fn changes_requested_never_merges_and_requeues_work() {
    let fixture = fixture("eng-1");
    let outcome = run_review(
        &fixture,
        "{\"verdict\":\"changes_requested\",\"criteria\":[],\"blocking\":[\"fix the edge case\"],\"non_blocking\":[]}",
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Requeued);
    assert_eq!(
        fixture.counter.load(Ordering::SeqCst),
        0,
        "merge must not run"
    );
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Ready);
    assert_eq!(work.attempt, SafeU64::new(1));
    assert!(work.brief.contains("fix the edge case"));
    let review_task = fixture
        .store
        .get_task(&fixture.review_task.id)
        .unwrap()
        .unwrap();
    assert_eq!(review_task.state, TaskState::Done);
    assert_eq!(
        review_task.review.expect("review recorded").verdict,
        ReviewVerdict::ChangesRequested
    );
}

#[tokio::test]
async fn escalated_review_fails_work_and_pauses_goal_without_merge() {
    let fixture = fixture("eng-1");
    let outcome = run_review(
        &fixture,
        "{\"verdict\":\"escalated\",\"criteria\":[],\"blocking\":[\"stuck\"],\"non_blocking\":[]}",
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Failed);
    assert_eq!(
        fixture.counter.load(Ordering::SeqCst),
        0,
        "merge must not run"
    );
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Failed);
    let goal = fixture
        .store
        .get_goal(&GoalId::from("goal-1"))
        .unwrap()
        .unwrap();
    assert_eq!(goal.state, GoalState::Paused);
}

#[tokio::test]
async fn maker_cannot_be_own_reviewer() {
    let fixture = fixture("reviewer");
    let outcome = run_review(
        &fixture,
        "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}",
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Failed);
    assert_eq!(
        fixture.counter.load(Ordering::SeqCst),
        0,
        "merge must not run"
    );
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Failed);
    let review_task = fixture
        .store
        .get_task(&fixture.review_task.id)
        .unwrap()
        .unwrap();
    assert_eq!(review_task.state, TaskState::Failed);
}
