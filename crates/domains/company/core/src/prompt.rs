//! What each role is told to do.

use windagent_company_api::{Department, EmployeeProfile, TaskKind};

use crate::store::tasks::CompanyTaskMeta;

pub fn ceo_prompt(goal_id: &str, departments: &[Department]) -> String {
    let department_ids: Vec<&str> = departments.iter().map(|dept| dept.id.as_str()).collect();
    format!(
        "You are the CEO agent of a one-owner company. You do not write code and you do not run commands.\n\
Decompose the goal into at most 6 independent deliverables. Write your plan to\n\
.windagent/out/ceo-plan.md containing exactly one fenced ```json block:\n\
{{\"goal_id\":\"{goal_id}\",\"tasks\":[{{\"key\":\"t1\",\"title\":\"...\",\"department\":\"<dept id>\",\"brief\":\"...\",\"acceptance\":[\"...\"],\"depends_on\":[]}}]}}\n\
Rules: every task names exactly one existing department ({}) and has at least one\n\
verifiable acceptance criterion. Keys are unique lowercase; depends_on may reference only\n\
earlier keys. Do not assign employees; the Manager assigns.\n\
Use the write_plan tool to save the plan; its body must contain the fenced JSON block above.",
        department_ids.join(", ")
    )
}

pub fn reviewer_prompt(reviewer_name: &str, task_id: &str) -> String {
    format!(
        "You are {reviewer_name}, the independent reviewer for task {task_id}. You did not do this work.\n\
Read .windagent/review/{task_id}.diff and the acceptance criteria. For every criterion decide\n\
met / not met / unverified from the artifact alone. When ready, call the submit_review tool with:\n\
verdict = \"approved\" | \"changes_requested\" | \"escalated\",\n\
criteria = [{{\"criterion\":\"...\",\"met\":true,\"evidence\":\"file:line or test output\"}}],\n\
blocking = [\"...\"], non_blocking = [\"...\"].\n\
Rules: you may not edit the work, run commands, or approve anything else. If you cannot decide\n\
from the artifact, verdict is changes_requested or escalated, never approved. Approve only when\n\
every acceptance criterion is met."
    )
}

pub fn work_prompt(task_id: &str) -> String {
    format!(
        "Do the task in your company context. Write your report to .windagent/out/{task_id}.md."
    )
}

/// What a worker is asked to do with this task.
#[must_use]
pub fn for_task(
    task: &CompanyTaskMeta,
    employee: &EmployeeProfile,
    departments: &[Department],
) -> String {
    match task.kind {
        TaskKind::Synthesis => ceo_prompt(&task.goal_id, departments),
        TaskKind::Review => {
            let work = task.review_of_company_task_id.as_ref();
            reviewer_prompt(&employee.name, work.unwrap_or(&task.company_task_id))
        }
        TaskKind::Work => work_prompt(&task.company_task_id),
    }
}

/// What an employee without a task is told when their schedule wakes them.
pub fn heartbeat_prompt(employee: &EmployeeProfile) -> String {
    format!(
        "You are {} ({}). If no task is attached, reply exactly HEARTBEAT_OK and stop. Never create work for yourself.",
        employee.name, employee.title
    )
}
