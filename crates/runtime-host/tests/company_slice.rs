//! Phase-1 company slice: budget refusal at the service level and the
//! review-gate invariant (merge never runs without an Approved review).
//! The executor's review finalization is factored into
//! `scheduler::company::apply_review`, driven here with a counting fake
//! merge future — no VM, no network, no sleeps.

use std::sync::{
    Arc,
    atomic::{AtomicI64, AtomicUsize, Ordering},
};

use windagent_agent::SubmittedReview;
use windagent_clock::Clock;
use windagent_company_api::{
    CompanySettings, CompanyStartParams, CompanyTask, Goal, GoalState, Project, ProjectState,
    ReviewVerdict, TaskCheckout, TaskKind, TaskReview, TaskState,
};
use windagent_gateway_api::{Budget, BudgetPeriod, BudgetScope};
use windagent_policy_api::PermissionCategory;
use windagent_run_api::PendingApproval;
use windagent_runtime_host::scheduler::company::{
    ReviewBinding, ReviewOutcome, apply_review, author_model_for_task, claimable_task_for_employee,
    demo_employees, finalize_ceo_plan, finalize_review, parse_employee_marker,
    resolve_review_for_run, submit_review, validate_company_start,
};
use windagent_runtime_host::scheduler::{Scheduler, SchedulerError};
use windagent_runtime_host::work::WorkStore;
use windagent_schedule_api::{Schedule, ScheduleTrigger};
use windagent_types::{
    ChangeSetId, CompanyTaskId, DepartmentId, EmployeeId, GoalId, ModelId, ModelRef, ProjectId,
    ProviderId, RunId, RunState, SafeU64, WorkspaceId,
};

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

fn background_budget() -> Budget {
    Budget {
        id: "b1".to_string(),
        scope: BudgetScope::Background,
        provider_id: None,
        scope_id: None,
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
        Arc::new(
            windagent_runtime_host::work::WorkStore::open(&dir.path().join("schedules.sqlite"))
                .unwrap(),
        ),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
        windagent_events::Events::default(),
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

    let schedules = scheduler.store().schedules().list(None).unwrap();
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
        Arc::new(
            windagent_runtime_host::work::WorkStore::open(&dir.path().join("schedules.sqlite"))
                .unwrap(),
        ),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
        windagent_events::Events::default(),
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
        Arc::new(
            windagent_runtime_host::work::WorkStore::open(&dir.path().join("schedules.sqlite"))
                .unwrap(),
        ),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
        windagent_events::Events::default(),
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
        .schedules()
        .list(None)
        .unwrap()
        .into_iter()
        .find(|schedule| {
            schedule
                .employee_id
                .as_ref()
                .is_some_and(|id| id.as_str() == "eng-1")
        })
        .expect("eng-1 schedule");
    let queued_run = scheduler.schedules.run_now(&eng_schedule.id).unwrap();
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
    let schedules = scheduler.store().schedules().list(None).unwrap();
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
        .schedules()
        .get(&eng_schedule.id)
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
        Arc::new(
            windagent_runtime_host::work::WorkStore::open(&dir.path().join("schedules.sqlite"))
                .unwrap(),
        ),
        Arc::new(FakeClock {
            wall: AtomicI64::new(1_700_000_000_000),
        }),
        windagent_events::Events::default(),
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
    store: WorkStore,
    work: CompanyTask,
    review_task: CompanyTask,
    counter: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

fn fixture(work_assignee: &str) -> Fixture {
    fixture_with_attempt(work_assignee, 0)
}

fn fixture_with_attempt(work_assignee: &str, attempt: u64) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let store = WorkStore::open(&dir.path().join("schedules.sqlite")).unwrap();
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
    work.attempt = SafeU64::new(attempt);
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

fn model_ref(provider: &str, model: &str) -> ModelRef {
    ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: ModelId::from(model),
    }
}

fn review_settings(
    require_independent_reviewer: bool,
    allow_same_model_review: bool,
    rounds: u64,
) -> CompanySettings {
    CompanySettings {
        enabled: true,
        review_required: true,
        review_rounds_before_escalation: SafeU64::new(rounds),
        require_independent_reviewer,
        allow_same_model_review,
        ..CompanySettings::default()
    }
}

fn binding(fixture: &Fixture, reviewer: &str, reviewer_model: Option<ModelRef>) -> ReviewBinding {
    ReviewBinding {
        review_task_id: fixture.review_task.id.clone(),
        run_id: RunId::from("run-1"),
        claim_token: "tok".to_string(),
        reviewer: EmployeeId::from(reviewer),
        reviewer_model,
    }
}

fn submitted(verdict: ReviewVerdict) -> SubmittedReview {
    SubmittedReview {
        verdict,
        criteria: Vec::new(),
        blocking: vec!["blocking note".to_string()],
        non_blocking: Vec::new(),
    }
}

fn seed_author_model(fixture: &Fixture, model: ModelRef) {
    fixture
        .store
        .set_task_resolved_model(&fixture.work.id, Some(&model))
        .unwrap();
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
async fn escalated_review_parks_work_and_creates_owner_approval_without_merge() {
    let fixture = fixture("eng-1");
    let outcome = run_review(
        &fixture,
        "{\"verdict\":\"escalated\",\"criteria\":[],\"blocking\":[\"stuck\"],\"non_blocking\":[]}",
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Escalated);
    assert_eq!(
        fixture.counter.load(Ordering::SeqCst),
        0,
        "merge must not run"
    );
    // Work stays parked in review for the owner; review task is Done.
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Review);
    let review_task = fixture
        .store
        .get_task(&fixture.review_task.id)
        .unwrap()
        .unwrap();
    assert_eq!(review_task.state, TaskState::Done);
    assert_eq!(
        review_task.review.expect("review recorded").verdict,
        ReviewVerdict::Escalated
    );
    let goal = fixture
        .store
        .get_goal(&GoalId::from("goal-1"))
        .unwrap()
        .unwrap();
    assert_eq!(goal.state, GoalState::Active);
    let approvals = fixture.store.list_company_approvals(None).unwrap();
    assert_eq!(approvals.len(), 1);
    let entry = &approvals[0];
    assert_eq!(entry.task_id, Some(fixture.review_task.id.clone()));
    assert_eq!(entry.review_of, Some(fixture.work.id.clone()));
    assert_eq!(entry.requested_by, Some(EmployeeId::from("reviewer")));
    assert_eq!(entry.run_id, RunId::from("run-1"));
    assert!(!entry.action_key.is_empty());
    assert!(entry.details.contains("stuck"), "{}", entry.details);
}

#[tokio::test]
async fn maker_cannot_be_own_reviewer() {
    let fixture = fixture("reviewer");
    let outcome = finalize_doc(
        &fixture,
        "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}",
        Some(&review_settings(true, false, 0)),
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

#[tokio::test]
async fn maker_checker_allowed_when_independent_reviewer_not_required() {
    let fixture = fixture("reviewer");
    let outcome = finalize_doc(
        &fixture,
        "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}",
        Some(&review_settings(false, false, 0)),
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
    let review_task = fixture
        .store
        .get_task(&fixture.review_task.id)
        .unwrap()
        .unwrap();
    assert_eq!(review_task.state, TaskState::Done);
}

#[tokio::test]
async fn approved_double_finalize_merges_exactly_once() {
    let fixture = fixture("eng-1");
    let approved = "{\"verdict\":\"approved\",\"criteria\":[],\"blocking\":[],\"non_blocking\":[]}";
    let first = run_review(&fixture, approved).await.unwrap();
    assert_eq!(
        first,
        ReviewOutcome::Merged(Some(ChangeSetId::from("cs-1")))
    );
    assert_eq!(fixture.counter.load(Ordering::SeqCst), 1);
    let second = run_review(&fixture, approved).await.unwrap();
    assert_eq!(
        second,
        ReviewOutcome::Merged(Some(ChangeSetId::from("cs-1")))
    );
    assert_eq!(
        fixture.counter.load(Ordering::SeqCst),
        1,
        "second finalize must not merge again"
    );
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Done);
}

async fn finalize_doc(
    fixture: &Fixture,
    doc_json: &str,
    settings: Option<&CompanySettings>,
) -> Result<ReviewOutcome, String> {
    let doc = windagent_runtime_host::scheduler::company::parse_review_doc(doc_json)?;
    let review = TaskReview {
        reviewer: EmployeeId::from("reviewer"),
        reviewer_model: None,
        verdict: doc.verdict,
        criteria: doc.criteria,
        blocking: doc.blocking,
        non_blocking: doc.non_blocking,
        decided_ms: SafeU64::new(2_000),
    };
    let counter = Arc::clone(&fixture.counter);
    let merge = async move {
        counter.fetch_add(1, Ordering::SeqCst);
        Ok(Some(ChangeSetId::from("cs-1")))
    };
    finalize_review(
        &fixture.store,
        &fixture.review_task,
        "tok",
        &fixture.work,
        &review,
        settings,
        merge,
    )
    .await
}

#[tokio::test]
async fn changes_requested_escalates_at_round_limit_and_custom_round() {
    // Default 0 is treated as 2: attempt 2 escalates.
    let fixture = fixture_with_attempt("eng-1", 2);
    let outcome = finalize_doc(
        &fixture,
        "{\"verdict\":\"changes_requested\",\"criteria\":[],\"blocking\":[\"still broken\"],\"non_blocking\":[]}",
        Some(&review_settings(false, false, 0)),
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Escalated);
    assert_eq!(fixture.counter.load(Ordering::SeqCst), 0);
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Review, "work parked in review");
    let approvals = fixture.store.list_company_approvals(None).unwrap();
    assert_eq!(approvals.len(), 1);
    assert_eq!(
        approvals[0].requested_by,
        Some(EmployeeId::from("reviewer"))
    );
    assert_eq!(approvals[0].task_id, Some(fixture.review_task.id.clone()));
    assert_eq!(approvals[0].review_of, Some(fixture.work.id.clone()));

    // Explicit round limit N=1 escalates at attempt 1.
    let fixture = fixture_with_attempt("eng-1", 1);
    let outcome = finalize_doc(
        &fixture,
        "{\"verdict\":\"changes_requested\",\"criteria\":[],\"blocking\":[\"nope\"],\"non_blocking\":[]}",
        Some(&review_settings(false, false, 1)),
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Escalated);
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Review);
}

#[tokio::test]
async fn changes_requested_below_round_limit_requeues_with_notes_and_attempt_plus_one() {
    let fixture = fixture_with_attempt("eng-1", 1);
    let outcome = finalize_doc(
        &fixture,
        "{\"verdict\":\"changes_requested\",\"criteria\":[],\"blocking\":[\"fix edge\"],\"non_blocking\":[]}",
        Some(&review_settings(false, false, 2)),
    )
    .await
    .unwrap();
    assert_eq!(outcome, ReviewOutcome::Requeued);
    assert_eq!(fixture.counter.load(Ordering::SeqCst), 0);
    let work = fixture.store.get_task(&fixture.work.id).unwrap().unwrap();
    assert_eq!(work.state, TaskState::Ready);
    assert_eq!(work.attempt, SafeU64::new(2));
    assert!(work.brief.contains("fix edge"), "{}", work.brief);
}

#[tokio::test]
async fn submit_review_records_once_and_rejects_duplicate_and_stale() {
    let first_fixture = fixture("eng-1");
    let settings = review_settings(false, false, 0);
    let first = submit_review(
        &first_fixture.store,
        &binding(&first_fixture, "reviewer", None),
        &submitted(ReviewVerdict::Approved),
        &settings,
        2_000,
    )
    .unwrap();
    assert!(first.applied, "{}", first.reason);
    assert_eq!(
        first_fixture
            .store
            .get_task(&first_fixture.review_task.id)
            .unwrap()
            .unwrap()
            .review
            .expect("review recorded")
            .verdict,
        ReviewVerdict::Approved
    );
    let second = submit_review(
        &first_fixture.store,
        &binding(&first_fixture, "reviewer", None),
        &submitted(ReviewVerdict::Approved),
        &settings,
        2_001,
    )
    .unwrap();
    assert!(!second.applied);
    assert_eq!(second.reason, "already decided");

    // Stale claim token refuses without recording a verdict.
    let stale_fixture = fixture("eng-1");
    let mut stale_binding = binding(&stale_fixture, "reviewer", None);
    stale_binding.claim_token = "old-token".to_string();
    let stale = submit_review(
        &stale_fixture.store,
        &stale_binding,
        &submitted(ReviewVerdict::Approved),
        &settings,
        2_000,
    )
    .unwrap();
    assert!(!stale.applied);
    assert_eq!(stale.reason, "stale claim token");
    assert!(
        stale_fixture
            .store
            .get_task(&stale_fixture.review_task.id)
            .unwrap()
            .unwrap()
            .review
            .is_none()
    );

    // Non-claimant and missing review task refuse.
    let not_claimant = submit_review(
        &stale_fixture.store,
        &binding(&stale_fixture, "other", None),
        &submitted(ReviewVerdict::Approved),
        &settings,
        2_000,
    )
    .unwrap();
    assert!(!not_claimant.applied);
    assert_eq!(not_claimant.reason, "not claimant");

    let mut missing_binding = binding(&stale_fixture, "reviewer", None);
    missing_binding.review_task_id = CompanyTaskId::from("missing");
    let missing = submit_review(
        &stale_fixture.store,
        &missing_binding,
        &submitted(ReviewVerdict::Approved),
        &settings,
        2_000,
    )
    .unwrap();
    assert!(!missing.applied);
    assert_eq!(missing.reason, "review task not found");
}

#[test]
fn submit_review_maker_checker_and_same_model_matrix() {
    // Maker != checker: author == reviewer refused when independent review is required.
    let maker_fixture = fixture("reviewer");
    let independent = review_settings(true, false, 0);
    let refused = submit_review(
        &maker_fixture.store,
        &binding(&maker_fixture, "reviewer", None),
        &submitted(ReviewVerdict::Approved),
        &independent,
        2_000,
    )
    .unwrap();
    assert!(!refused.applied);
    assert_eq!(refused.reason, "maker cannot review own work");

    // Same model: refused by default, allowed when allow_same_model_review is on.
    let same_model = model_ref("mock", "same-model");
    let same_fixture = fixture("eng-1");
    seed_author_model(&same_fixture, same_model.clone());
    let refused = submit_review(
        &same_fixture.store,
        &binding(&same_fixture, "reviewer", Some(same_model.clone())),
        &submitted(ReviewVerdict::Approved),
        &independent,
        2_000,
    )
    .unwrap();
    assert!(!refused.applied);
    assert_eq!(
        refused.reason,
        "same model review refused; escalate or enable allow_same_model_review"
    );

    let allowed_fixture = fixture("eng-1");
    seed_author_model(&allowed_fixture, same_model.clone());
    let allowed = submit_review(
        &allowed_fixture.store,
        &binding(&allowed_fixture, "reviewer", Some(same_model.clone())),
        &submitted(ReviewVerdict::Approved),
        &review_settings(true, true, 0),
        2_000,
    )
    .unwrap();
    assert!(allowed.applied, "{}", allowed.reason);

    // require_independent_reviewer=false disables both checks (Phase 1 behaviour).
    let disabled_fixture = fixture("reviewer");
    let disabled = submit_review(
        &disabled_fixture.store,
        &binding(
            &disabled_fixture,
            "reviewer",
            Some(model_ref("mock", "same")),
        ),
        &submitted(ReviewVerdict::Approved),
        &review_settings(false, false, 0),
        2_000,
    )
    .unwrap();
    assert!(disabled.applied, "{}", disabled.reason);
}

#[test]
fn submit_review_same_model_refused_when_auto_resolves_to_same_concrete_model() {
    let auto_fixture = fixture("eng-1");
    for id in ["eng-1", "reviewer"] {
        let mut profile = demo_employees(0)
            .into_iter()
            .find(|employee| employee.id.as_str() == id)
            .expect("demo employee");
        profile.model_policy.default_model = Some(ModelRef::auto());
        profile.model_policy.standard = vec![ModelRef::auto()];
        auto_fixture.store.upsert_employee(&profile).unwrap();
    }
    let resolved = model_ref("mock", "resolved-same");
    seed_author_model(&auto_fixture, resolved.clone());
    assert_eq!(
        author_model_for_task(&auto_fixture.store, &auto_fixture.work),
        Some(resolved.clone())
    );
    let refused = submit_review(
        &auto_fixture.store,
        &binding(&auto_fixture, "reviewer", Some(resolved.clone())),
        &submitted(ReviewVerdict::Approved),
        &review_settings(true, false, 0),
        2_000,
    )
    .unwrap();
    assert!(!refused.applied);
    assert_eq!(
        refused.reason,
        "same model review refused; escalate or enable allow_same_model_review"
    );

    // Unknown concrete model on the review side skips the check silently.
    let unknown_fixture = fixture("eng-1");
    seed_author_model(&unknown_fixture, resolved);
    let allowed = submit_review(
        &unknown_fixture.store,
        &binding(&unknown_fixture, "reviewer", None),
        &submitted(ReviewVerdict::Approved),
        &review_settings(true, false, 0),
        2_000,
    )
    .unwrap();
    assert!(allowed.applied, "{}", allowed.reason);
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
fn company_pause_cancels_active_company_runs_and_blocks_claims() {
    let (scheduler, _dir, _goal_id) = started_scheduler();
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

    // A non-company schedule with a plain queued run and a legacy
    // prompt-marker company run.
    let other_schedule = scheduler
        .schedules
        .upsert(Schedule {
            id: None,
            name: "other".to_string(),
            enabled: true,
            paused: false,
            trigger: ScheduleTrigger::Every {
                every_seconds: SafeU64::new(3_600),
            },
            workspace_id: WorkspaceId::from("ws-1"),
            prompt: "other work".to_string(),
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
            employee_id: None,
            task_kinds: vec![TaskKind::Work],
            policy: Default::default(),
            session_reuse: Default::default(),
        })
        .unwrap();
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
    let mut marker_run = windagent_run::RunRow::from(&other_row.new_run(
        RunId::from("run-marker-queued"),
        1_000,
        false,
        3,
    ));
    marker_run.prompt = "COMPANY_EMPLOYEE:eng-1
legacy marker work"
        .to_string();
    scheduler.store().runs().insert_run(&plain_run).unwrap();
    scheduler.store().runs().insert_run(&marker_run).unwrap();

    let cancelled = scheduler.company_pause().unwrap();
    assert_eq!(
        cancelled, 4,
        "queued, running, needs_approval and marker runs"
    );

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
        "run-marker-queued",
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
