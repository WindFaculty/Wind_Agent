//! The schedule that wakes an employee to look for work.

use windagent_company_api::{EmployeeProfile, TaskKind};
use windagent_run_api::RunIsolation;
use windagent_schedule_api::{Schedule, ScheduleTrigger, SessionReuse};
use windagent_session_api::SessionMode;
use windagent_types::{SafeU64, WorkspaceId};

use crate::prompt;

/// The CEO plans once, now; everyone else looks for a ready task each minute.
#[must_use]
pub fn schedule(employee: &EmployeeProfile, workspace: &WorkspaceId, now: SafeU64) -> Schedule {
    let is_ceo = employee.id.as_str() == "ceo";
    let trigger = if is_ceo {
        ScheduleTrigger::At { at_ms: now }
    } else {
        ScheduleTrigger::Every {
            every_seconds: SafeU64::new(60),
        }
    };
    let prompt = if is_ceo {
        "Plan the goal in your company context.".to_string()
    } else {
        prompt::heartbeat_prompt(employee)
    };
    let mode = if is_ceo || employee.role_template == "reviewer" {
        SessionMode::Plan
    } else {
        SessionMode::Normal
    };
    let zero = SafeU64::new(0);
    Schedule {
        id: None,
        name: format!("Company: {}", employee.id),
        enabled: true,
        paused: false,
        trigger,
        workspace_id: workspace.clone(),
        prompt,
        model_ref: None,
        mode,
        isolation: RunIsolation::Worktree,
        delegate_agents: Vec::new(),
        mcp_servers: Vec::new(),
        per_run_max_turns: None,
        per_run_max_tokens: None,
        per_run_timeout_secs: None,
        next_run_at_ms: None,
        last_run_at_ms: None,
        last_outcome: None,
        run_count: zero,
        skipped_count: zero,
        created_at_ms: zero,
        updated_at_ms: zero,
        warnings: Vec::new(),
        employee_id: Some(employee.id.clone()),
        task_kinds: task_kinds(employee),
        policy: Default::default(),
        session_reuse: SessionReuse::Fresh,
    }
}

fn task_kinds(employee: &EmployeeProfile) -> Vec<TaskKind> {
    let is_ceo = employee.id.as_str() == "ceo" || employee.role_template == "ceo";
    vec![match employee.role_template.as_str() {
        _ if is_ceo => TaskKind::Synthesis,
        "reviewer" => TaskKind::Review,
        _ => TaskKind::Work,
    }]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_role_wakes_for_its_own_kind_of_task() {
        let workspace = WorkspaceId::from("ws-1");
        let now = SafeU64::new(42);
        for employee in crate::demo::demo_employees(0) {
            let schedule = schedule(&employee, &workspace, now);
            let (kind, mode) = match employee.role_template.as_str() {
                _ if employee.id.as_str() == "ceo" => (TaskKind::Synthesis, SessionMode::Plan),
                "reviewer" => (TaskKind::Review, SessionMode::Plan),
                _ => (TaskKind::Work, SessionMode::Normal),
            };
            assert_eq!(schedule.task_kinds, [kind]);
            assert_eq!(schedule.mode, mode);
            assert_eq!(schedule.employee_id, Some(employee.id));
            assert_eq!(
                schedule.trigger == ScheduleTrigger::At { at_ms: now },
                kind == TaskKind::Synthesis
            );
        }
    }
}
