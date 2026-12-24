//! Projection between the orchestration core rows and the legacy
//! `company/*` DTO surface (PH22).

use windagent_company_api::{CompanyTask, TaskKind};
use windagent_orchestration_api::{OrchTask, OrchTaskKind};
use windagent_types::{CompanyTaskId, DepartmentId, EmployeeId, GoalId, ProjectId, SafeU64};

use crate::work::company_runs::CompanyTaskMeta;

#[must_use]
pub fn new_company_task_id() -> CompanyTaskId {
    CompanyTaskId::new(format!("task-{}", uuid::Uuid::new_v4()))
}

#[must_use]
pub fn task_kind_to_orch(kind: TaskKind) -> OrchTaskKind {
    match kind {
        TaskKind::Work => OrchTaskKind::Work,
        TaskKind::Review => OrchTaskKind::Review,
        TaskKind::Synthesis => OrchTaskKind::Synthesis,
    }
}

/// Builds the wire `CompanyTask` from its metadata row and orchestration
/// task row (timestamps/attempt come from the company metadata so migrated
/// and new rows project identically to the legacy table).
#[must_use]
pub fn company_task_from(meta: &CompanyTaskMeta, _orch_task: &OrchTask) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::new(meta.company_task_id.clone()),
        project_id: meta.project_id.as_deref().map(ProjectId::new),
        goal_id: GoalId::new(meta.goal_id.clone()),
        parent_id: meta
            .parent_company_task_id
            .as_deref()
            .map(CompanyTaskId::new),
        kind: meta.kind,
        title: meta.title.clone(),
        brief: meta.brief.clone(),
        acceptance: meta.acceptance.clone(),
        assignee: meta.assignee.as_deref().map(EmployeeId::new),
        department_id: meta.department_id.as_deref().map(DepartmentId::new),
        state: meta.state(),
        depends_on: meta
            .company_deps
            .iter()
            .map(|id| CompanyTaskId::new(id.clone()))
            .collect(),
        checkout: meta.checkout.clone(),
        review_of: meta
            .review_of_company_task_id
            .as_deref()
            .map(CompanyTaskId::new),
        worktree_id: meta.worktree_id.clone(),
        changeset_id: meta
            .changeset_id
            .as_deref()
            .map(windagent_types::ChangeSetId::new),
        review: meta.review.clone(),
        attempt: SafeU64::new(meta.attempt),
        created_ms: SafeU64::saturating(u64::try_from(meta.created_ms.max(0)).unwrap_or(0)),
        updated_ms: SafeU64::saturating(u64::try_from(meta.updated_ms.max(0)).unwrap_or(0)),
    }
}

/// Builds a minimal `CompanyTask` view used by the shared context-pack and
/// prompt builders for a live orchestration task.
#[must_use]
pub fn company_task_view(meta: &CompanyTaskMeta) -> CompanyTask {
    CompanyTask {
        id: CompanyTaskId::new(meta.company_task_id.clone()),
        project_id: meta.project_id.as_deref().map(ProjectId::new),
        goal_id: GoalId::new(meta.goal_id.clone()),
        parent_id: meta
            .parent_company_task_id
            .as_deref()
            .map(CompanyTaskId::new),
        kind: meta.kind,
        title: meta.title.clone(),
        brief: meta.brief.clone(),
        acceptance: meta.acceptance.clone(),
        assignee: meta.assignee.as_deref().map(EmployeeId::new),
        department_id: meta.department_id.as_deref().map(DepartmentId::new),
        state: meta.state(),
        depends_on: meta
            .company_deps
            .iter()
            .map(|id| CompanyTaskId::new(id.clone()))
            .collect(),
        checkout: meta.checkout.clone(),
        review_of: meta
            .review_of_company_task_id
            .as_deref()
            .map(CompanyTaskId::new),
        worktree_id: meta.worktree_id.clone(),
        changeset_id: meta
            .changeset_id
            .as_deref()
            .map(windagent_types::ChangeSetId::new),
        review: meta.review.clone(),
        attempt: SafeU64::new(meta.attempt),
        created_ms: SafeU64::saturating(u64::try_from(meta.created_ms.max(0)).unwrap_or(0)),
        updated_ms: SafeU64::saturating(u64::try_from(meta.updated_ms.max(0)).unwrap_or(0)),
    }
}
