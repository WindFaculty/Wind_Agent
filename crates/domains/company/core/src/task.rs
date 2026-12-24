//! The company's side of an orchestration task, from the goal to a revision
//! after review.

use windagent_company_api::{CompanyTask, EmployeeProfile, Goal, TaskKind, TaskState};
use windagent_orchestration_api::{OrchTask, OrchTaskKind, OrchTaskState};
use windagent_types::{
    ChangeSetId, CompanyTaskId, DepartmentId, EmployeeId, GoalId, OrchRunId, OrchTaskId, ProjectId,
    SafeU64,
};

use crate::plan::PlanTask;
use crate::store::tasks::CompanyTaskMeta;

#[must_use]
pub fn new_company_task_id() -> CompanyTaskId {
    CompanyTaskId::new(format!("task-{}", uuid::Uuid::new_v4()))
}

fn stamp(ms: i64) -> SafeU64 {
    SafeU64::saturating(u64::try_from(ms).unwrap_or(0))
}

impl CompanyTaskMeta {
    fn open(id: &OrchTaskId, run: &OrchRunId, goal: &str, kind: TaskKind, now: i64) -> Self {
        Self {
            orch_task_id: id.to_string(),
            company_task_id: new_company_task_id().to_string(),
            run_id: run.to_string(),
            goal_id: goal.to_string(),
            project_id: None,
            parent_company_task_id: None,
            kind,
            assignee: None,
            department_id: None,
            title: String::new(),
            brief: String::new(),
            acceptance: Vec::new(),
            company_deps: Vec::new(),
            review_of_company_task_id: None,
            company_state: "ready".to_string(),
            review: None,
            resolved_model: None,
            worktree_id: None,
            changeset_id: None,
            checkout: None,
            attempt: 0,
            is_current: true,
            created_ms: now,
            updated_ms: now,
        }
    }

    /// The first task of a goal: the CEO plans it.
    #[must_use]
    pub fn for_goal(
        id: &OrchTaskId,
        run: &OrchRunId,
        goal: &Goal,
        project: &ProjectId,
        now: i64,
    ) -> Self {
        Self {
            project_id: Some(project.to_string()),
            assignee: Some("ceo".to_string()),
            department_id: Some("exec".to_string()),
            title: format!("Plan: {}", goal.title),
            brief: goal.statement.clone(),
            acceptance: vec!["A valid plan with at least one task was produced".to_string()],
            ..Self::open(id, run, goal.id.as_str(), TaskKind::Synthesis, now)
        }
    }

    /// One task of the plan the CEO made in this task.
    #[must_use]
    pub fn planned(
        &self,
        id: &OrchTaskId,
        plan: &PlanTask,
        assignee: &EmployeeId,
        depends_on: Vec<String>,
        now: i64,
    ) -> Self {
        Self {
            project_id: self.project_id.clone(),
            parent_company_task_id: Some(self.company_task_id.clone()),
            assignee: Some(assignee.to_string()),
            department_id: Some(plan.department.clone()),
            title: plan.title.clone(),
            brief: plan.brief.clone(),
            acceptance: plan.acceptance.clone(),
            company_deps: depends_on,
            ..Self::open(id, &self.run(), &self.goal_id, TaskKind::Work, now)
        }
    }

    /// The review of this finished work, in the same worktree.
    #[must_use]
    pub fn review_by(&self, id: &OrchTaskId, reviewer: &EmployeeProfile, now: i64) -> Self {
        let criteria: Vec<String> = self.acceptance.iter().map(|c| format!("- {c}")).collect();
        Self {
            project_id: self.project_id.clone(),
            parent_company_task_id: Some(self.company_task_id.clone()),
            assignee: Some(reviewer.id.to_string()),
            department_id: Some(reviewer.department_id.to_string()),
            title: format!("Review: {}", self.title),
            brief: format!(
                "Independent review of task {} ({}). Acceptance criteria:\n{}",
                self.company_task_id,
                kind_label(self.kind),
                criteria.join("\n")
            ),
            acceptance: self.acceptance.clone(),
            company_deps: vec![self.company_task_id.clone()],
            review_of_company_task_id: Some(self.company_task_id.clone()),
            worktree_id: self.worktree_id.clone(),
            ..Self::open(id, &self.run(), &self.goal_id, TaskKind::Review, now)
        }
    }

    /// The next attempt at this work: the same company task and worktree with
    /// a new brief.
    #[must_use]
    pub fn revision(&self, id: &OrchTaskId, brief: String, now: i64) -> Self {
        Self {
            company_task_id: self.company_task_id.clone(),
            project_id: self.project_id.clone(),
            parent_company_task_id: self.parent_company_task_id.clone(),
            assignee: self.assignee.clone(),
            department_id: self.department_id.clone(),
            title: self.title.clone(),
            brief,
            acceptance: self.acceptance.clone(),
            company_deps: self.company_deps.clone(),
            worktree_id: self.worktree_id.clone(),
            attempt: self.attempt.saturating_add(1),
            ..Self::open(id, &self.run(), &self.goal_id, TaskKind::Work, now)
        }
    }

    #[must_use]
    pub fn id(&self) -> CompanyTaskId {
        CompanyTaskId::new(self.company_task_id.clone())
    }

    #[must_use]
    pub fn run(&self) -> OrchRunId {
        OrchRunId::new(self.run_id.clone())
    }

    #[must_use]
    pub fn orch_id(&self) -> OrchTaskId {
        OrchTaskId::new(self.orch_task_id.clone())
    }

    /// Whether this employee did the work, or holds it now. Such an employee
    /// may not review it.
    #[must_use]
    pub fn made_by(&self, employee: &EmployeeId) -> bool {
        self.assignee.as_deref() == Some(employee.as_str())
            || self
                .checkout
                .as_ref()
                .is_some_and(|checkout| &checkout.employee_id == employee)
    }

    /// The orchestration task that does this work.
    #[must_use]
    pub fn orch_task(
        &self,
        parent: Option<OrchTaskId>,
        deps: Vec<OrchTaskId>,
        state: OrchTaskState,
    ) -> OrchTask {
        OrchTask {
            id: self.orch_id(),
            run_id: self.run(),
            parent_id: parent,
            kind: match self.kind {
                TaskKind::Work => OrchTaskKind::Work,
                TaskKind::Review => OrchTaskKind::Review,
                TaskKind::Synthesis => OrchTaskKind::Synthesis,
            },
            title: self.title.clone(),
            spec: self.brief.clone(),
            deps,
            state,
            result: None,
            note: None,
            attempt: SafeU64::saturating(self.attempt),
            created_ms: stamp(self.created_ms),
            updated_ms: stamp(self.updated_ms),
        }
    }

    /// The task as clients see it.
    #[must_use]
    pub fn view(&self) -> CompanyTask {
        CompanyTask {
            id: self.id(),
            project_id: self.project_id.as_deref().map(ProjectId::new),
            goal_id: GoalId::new(self.goal_id.clone()),
            parent_id: self
                .parent_company_task_id
                .as_deref()
                .map(CompanyTaskId::new),
            kind: self.kind,
            title: self.title.clone(),
            brief: self.brief.clone(),
            acceptance: self.acceptance.clone(),
            assignee: self.assignee.as_deref().map(EmployeeId::new),
            department_id: self.department_id.as_deref().map(DepartmentId::new),
            state: self.state(),
            depends_on: self
                .company_deps
                .iter()
                .map(|id| CompanyTaskId::new(id.clone()))
                .collect(),
            checkout: self.checkout.clone(),
            review_of: self
                .review_of_company_task_id
                .as_deref()
                .map(CompanyTaskId::new),
            worktree_id: self.worktree_id.clone(),
            changeset_id: self.changeset_id.as_deref().map(ChangeSetId::new),
            review: self.review.clone(),
            attempt: SafeU64::saturating(self.attempt),
            created_ms: stamp(self.created_ms),
            updated_ms: stamp(self.updated_ms),
        }
    }

    /// Whether someone still has to do something for this task.
    #[must_use]
    pub fn is_active(&self) -> bool {
        matches!(
            self.state(),
            TaskState::Ready | TaskState::Claimed | TaskState::InProgress | TaskState::Review
        )
    }
}

pub(crate) fn kind_label(kind: TaskKind) -> &'static str {
    match kind {
        TaskKind::Work => "work",
        TaskKind::Review => "review",
        TaskKind::Synthesis => "synthesis",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_company_api::GoalState;
    use windagent_types::RunId;

    fn planned_work() -> (CompanyTaskMeta, CompanyTaskMeta) {
        let goal = Goal {
            id: GoalId::from("goal-1"),
            parent_id: None,
            title: "Ship it".to_string(),
            statement: "Deliver".to_string(),
            done_criteria: Vec::new(),
            owner: "owner".to_string(),
            state: GoalState::Active,
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        };
        let ceo = CompanyTaskMeta::for_goal(
            &OrchTaskId::from("orch-1"),
            &OrchRunId::from("run-1"),
            &goal,
            &ProjectId::from("project-1"),
            5,
        );
        let plan = PlanTask {
            key: "t1".to_string(),
            title: "Build".to_string(),
            department: "eng".to_string(),
            brief: "do it".to_string(),
            acceptance: vec!["works".to_string(), "tested".to_string()],
            depends_on: Vec::new(),
        };
        let work = ceo.planned(
            &OrchTaskId::from("orch-2"),
            &plan,
            &EmployeeId::from("eng-1"),
            Vec::new(),
            6,
        );
        (ceo, work)
    }

    #[test]
    fn a_goal_leads_to_a_plan_and_the_plan_to_work() {
        let (ceo, work) = planned_work();
        let orch = ceo.orch_task(None, Vec::new(), OrchTaskState::Ready);
        assert_eq!(orch.kind, OrchTaskKind::Synthesis);
        assert_eq!(
            (orch.title.as_str(), orch.spec.as_str()),
            ("Plan: Ship it", "Deliver")
        );
        let view = work.view();
        assert_eq!(view.parent_id, Some(ceo.id()));
        assert_eq!(view.goal_id, GoalId::from("goal-1"));
        assert_eq!(view.project_id, Some(ProjectId::from("project-1")));
        assert_eq!(view.state, TaskState::Ready);
        assert_ne!(work.company_task_id, ceo.company_task_id);
    }

    #[test]
    fn a_review_takes_over_the_worktree_and_a_revision_keeps_the_task() {
        let (_, mut work) = planned_work();
        work.worktree_id = Some("wt-1".to_string());
        let reviewer = crate::demo::demo_employees(0)
            .into_iter()
            .find(|employee| employee.role_template == "reviewer")
            .unwrap();
        let review = work.review_by(&OrchTaskId::from("orch-3"), &reviewer, 7);
        assert_eq!(review.worktree_id.as_deref(), Some("wt-1"));
        assert_eq!(
            review.review_of_company_task_id.as_ref(),
            Some(&work.company_task_id)
        );
        assert!(
            review
                .brief
                .ends_with("(work). Acceptance criteria:\n- works\n- tested")
        );

        let next = work.revision(&OrchTaskId::from("orch-4"), "again".to_string(), 8);
        assert_eq!(next.company_task_id, work.company_task_id);
        assert_eq!((next.attempt, next.brief.as_str()), (1, "again"));
        assert_eq!(next.worktree_id, work.worktree_id);
        assert_eq!(next.review_of_company_task_id, None);
    }

    #[test]
    fn whoever_holds_the_work_made_it() {
        let (_, mut work) = planned_work();
        let other = EmployeeId::from("eng-2");
        assert!(work.made_by(&EmployeeId::from("eng-1")));
        assert!(!work.made_by(&other));
        work.checkout = Some(windagent_company_api::TaskCheckout {
            run_id: RunId::from("run-9"),
            employee_id: other.clone(),
            claim_token: "t".to_string(),
            lease_expires_at_ms: SafeU64::new(9),
        });
        assert!(work.made_by(&other));
    }
}
