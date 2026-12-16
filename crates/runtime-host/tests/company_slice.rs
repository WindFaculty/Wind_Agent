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
    Budget, BudgetPeriod, BudgetScope, ChangeSetId, CompanyStartParams, CompanyTask, CompanyTaskId,
    DepartmentId, EmployeeId, Goal, GoalId, GoalState, ReviewVerdict, RunId, SafeU64, TaskCheckout,
    TaskKind, TaskReview, TaskState, WorkspaceId,
};
use windagent_runtime_host::scheduler::company::{
    ReviewOutcome, apply_review, parse_employee_marker, validate_company_start,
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

#[test]
fn company_start_refuses_without_background_budget() {
    // Pure validator: missing/empty inputs refused.
    assert!(validate_company_start("Title", "Statement", &[]).is_err());
    assert!(validate_company_start("Title", " ", &[background_budget()]).is_err());
    assert!(validate_company_start("", "Statement", &[background_budget()]).is_err());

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
    let refused = scheduler.company_start(&WorkspaceId::from("ws-1"), &params, &[]);
    assert!(
        matches!(refused, Err(SchedulerError::InvalidParams(_))),
        "{refused:?}"
    );
    assert!(scheduler.store().list_goals().unwrap().is_empty());

    // With a Background budget the demo org, goal, CEO task and one
    // marked schedule per employee are created.
    let goal_id = scheduler
        .company_start(&WorkspaceId::from("ws-1"), &params, &[background_budget()])
        .unwrap();
    let (departments, employees, goals) = scheduler.company_org().unwrap();
    assert_eq!(departments.len(), 3);
    assert_eq!(employees.len(), 4);
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].id, goal_id);
    assert_eq!(goals[0].state, GoalState::Active);

    let tasks = scheduler.company_tasks(Some(&goal_id), None).unwrap();
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0].kind, TaskKind::Synthesis);
    assert_eq!(tasks[0].state, TaskState::Ready);
    assert_eq!(
        tasks[0].assignee.as_ref().map(|id| id.as_str()),
        Some("ceo")
    );

    let schedules = scheduler.store().list_schedules(None).unwrap();
    assert_eq!(schedules.len(), 4);
    for schedule in &schedules {
        let (employee_id, _) =
            parse_employee_marker(&schedule.prompt).expect("company schedule has marker");
        assert!(
            employees.iter().any(|e| e.id.as_str() == employee_id),
            "marker {employee_id} must name a demo employee"
        );
    }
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
