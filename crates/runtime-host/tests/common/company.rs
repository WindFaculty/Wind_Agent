//! Company rows as the host writes them: a task is an orchestration task with
//! its company row next to it.

use windagent_company::store::tasks::{self, CompanyTaskMeta};
use windagent_company_api::{Goal, GoalState, TaskKind, TaskState};
use windagent_orchestration::store::{insert_company_review_approval_row, insert_orch_task_row};
use windagent_orchestration_api::{OrchTask, OrchTaskKind, OrchTaskState};
use windagent_policy_api::PermissionCategory;
use windagent_run_api::ApprovalEntry;
use windagent_runtime_host::work::WorkStore;
use windagent_types::{
    CompanyTaskId, EmployeeId, GoalId, OrchRunId, OrchTaskId, RunId, SafeU64, WorkspaceId,
};

pub const GOAL: &str = "goal-1";

pub fn seed_goal(store: &WorkStore) {
    let id = GoalId::from(GOAL);
    if store.company().get_goal(&id).unwrap().is_some() {
        return;
    }
    store
        .company()
        .insert_goal(&Goal {
            id,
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

/// A work task of `eng-1` in the seeded goal.
pub fn seed_task(store: &WorkStore, id: &str, state: TaskState, worktree_id: Option<&str>) {
    seed_goal(store);
    let one = SafeU64::new(1);
    let task = OrchTask {
        id: OrchTaskId::from(format!("orch-{id}")),
        run_id: OrchRunId::from("run-goal-1"),
        parent_id: None,
        kind: OrchTaskKind::Work,
        title: format!("Task {id}"),
        spec: "do the work".to_string(),
        deps: Vec::new(),
        state: match state {
            TaskState::Ready => OrchTaskState::Ready,
            TaskState::Claimed | TaskState::InProgress => OrchTaskState::Dispatched,
            _ => OrchTaskState::Completed,
        },
        result: None,
        note: None,
        attempt: one,
        created_ms: one,
        updated_ms: one,
    };
    let mut meta = CompanyTaskMeta {
        orch_task_id: task.id.as_str().to_string(),
        company_task_id: id.to_string(),
        run_id: task.run_id.as_str().to_string(),
        goal_id: GOAL.to_string(),
        project_id: None,
        parent_company_task_id: None,
        kind: TaskKind::Work,
        assignee: Some("eng-1".to_string()),
        department_id: Some("eng".to_string()),
        title: task.title.clone(),
        brief: task.spec.clone(),
        acceptance: vec!["it works".to_string()],
        company_deps: Vec::new(),
        review_of_company_task_id: None,
        company_state: String::new(),
        review: None,
        resolved_model: None,
        worktree_id: worktree_id.map(str::to_string),
        changeset_id: None,
        checkout: None,
        attempt: 1,
        is_current: true,
        created_ms: 1,
        updated_ms: 1,
    };
    meta.set_state(state);
    store
        .with_conn(|conn| {
            insert_orch_task_row(conn, &task)?;
            tasks::insert_meta(conn, &meta)
        })
        .unwrap();
}

/// The approval an escalated review of `work_id` leaves for the owner.
pub fn seed_escalation(
    store: &WorkStore,
    action_key: &str,
    work_id: &str,
    workspace: Option<&WorkspaceId>,
) {
    let entry = ApprovalEntry {
        run_id: RunId::from(format!("company-review-{work_id}")),
        session_id: None,
        schedule_id: None,
        category: PermissionCategory::ExternalAgent,
        reason: format!("Review escalated for task {work_id}"),
        details: "stuck".to_string(),
        action_key: action_key.to_string(),
        since_at_ms: SafeU64::new(1),
        dispatch_id: None,
        task_id: Some(CompanyTaskId::from(format!("review-{work_id}"))),
        review_of: Some(CompanyTaskId::from(work_id)),
        requested_by: Some(EmployeeId::from("reviewer")),
    };
    store
        .with_conn(|conn| {
            insert_company_review_approval_row(conn, &entry, workspace.map(WorkspaceId::as_str))
        })
        .unwrap();
}
