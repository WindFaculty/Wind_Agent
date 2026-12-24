//! The plan of the CEO: reading it, and who gets which task.

use std::collections::{BTreeMap, BTreeSet};

use serde::Deserialize;
use windagent_company_api::{Department, EmployeeProfile};
use windagent_types::{DepartmentId, EmployeeId};

use crate::store::tasks::CompanyTaskMeta;

pub const MAX_PLAN_TASKS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanTask {
    pub key: String,
    pub title: String,
    pub department: String,
    pub brief: String,
    pub acceptance: Vec<String>,
    #[serde(default)]
    pub depends_on: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanDoc {
    pub goal_id: String,
    pub tasks: Vec<PlanTask>,
}

fn extract_fenced_json(text: &str) -> Option<&str> {
    let start = text.find("```json")?;
    let after = &text[start + "```json".len()..];
    let end = after.find("```")?;
    Some(after[..end].trim())
}

/// Validates a CEO plan document (fenced JSON inside the plan text)
/// against the expected goal and the stored departments. Deterministic;
/// error strings are exact enough to carry as a run stop_reason.
pub fn validate_plan(
    text: &str,
    goal_id: &str,
    departments: &[Department],
) -> Result<PlanDoc, String> {
    let json =
        extract_fenced_json(text).ok_or_else(|| "plan has no fenced json block".to_string())?;
    let doc: PlanDoc =
        serde_json::from_str(json).map_err(|error| format!("plan json is malformed: {error}"))?;
    if doc.goal_id != goal_id {
        return Err(format!(
            "plan goal_id {} does not match {goal_id}",
            doc.goal_id
        ));
    }
    if doc.tasks.is_empty() {
        return Err("plan must contain at least one task".to_string());
    }
    if doc.tasks.len() > MAX_PLAN_TASKS {
        return Err(format!("plan has more than {MAX_PLAN_TASKS} tasks"));
    }
    check_keys(&doc.tasks)?;
    for task in &doc.tasks {
        if !departments
            .iter()
            .any(|dept| dept.id.as_str() == task.department && dept.enabled)
        {
            return Err(format!(
                "task {} names unknown or disabled department {}",
                task.key, task.department
            ));
        }
        if task.title.trim().is_empty() {
            return Err(format!("task {} has an empty title", task.key));
        }
        if task.brief.trim().is_empty() {
            return Err(format!("task {} has an empty brief", task.key));
        }
        if task.acceptance.is_empty() || task.acceptance.iter().any(|item| item.trim().is_empty()) {
            return Err(format!(
                "task {} must have at least one non-empty acceptance criterion",
                task.key
            ));
        }
    }
    Ok(doc)
}

/// Keys are unique lowercase words, and a task depends only on earlier ones.
fn check_keys(tasks: &[PlanTask]) -> Result<(), String> {
    let mut all = BTreeSet::new();
    for PlanTask { key, .. } in tasks {
        let word = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
        if key.is_empty() || !key.chars().all(word) {
            return Err(format!("invalid task key: {key}"));
        }
        if !all.insert(key.as_str()) {
            return Err(format!("duplicate task key: {key}"));
        }
    }
    let mut earlier = BTreeSet::new();
    for PlanTask {
        key, depends_on, ..
    } in tasks
    {
        for dependency in depends_on.iter().map(String::as_str) {
            if !all.contains(dependency) {
                return Err(format!("task {key} depends on unknown key {dependency}"));
            }
            if !earlier.contains(dependency) {
                return Err(format!(
                    "task {key} depends on later or self key {dependency}"
                ));
            }
        }
        earlier.insert(key.as_str());
    }
    Ok(())
}

/// One routed planned task: the employee the Manager assigns it to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Assignment {
    pub task_key: String,
    pub employee_id: EmployeeId,
}

/// Routing failure: a planned task's department has no eligible
/// employee. `validate_plan` has already proven the department
/// exists and is enabled, so this means every employee in it is
/// disabled or reviewer-template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RouteError {
    NoEligible {
        task_key: String,
        department: String,
    },
}

impl std::fmt::Display for RouteError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoEligible {
                task_key,
                department,
            } => write!(
                formatter,
                "no eligible employee for task {task_key} in department {department}"
            ),
        }
    }
}

impl std::error::Error for RouteError {}

/// Deterministic CEO routing (Phase 4): for each planned Work task in
/// order, the least-loaded enabled employee in the task's department
/// (reviewer-template employees excluded), tie-break smallest id.
/// Loads start from active `existing_tasks` and grow as this batch
/// assigns, so a batch balances across employees. Any task with no
/// eligible employee fails the whole route (nothing is assigned).
pub fn route_tasks(
    employees: &[EmployeeProfile],
    existing_tasks: &[CompanyTaskMeta],
    planned: &[PlanTask],
) -> Result<Vec<Assignment>, RouteError> {
    let mut loads: BTreeMap<EmployeeId, usize> = BTreeMap::new();
    for task in existing_tasks.iter().filter(|task| task.is_active()) {
        if let Some(assignee) = &task.assignee {
            *loads.entry(EmployeeId::new(assignee.clone())).or_default() += 1;
        }
    }
    let mut assignments = Vec::with_capacity(planned.len());
    for plan_task in planned {
        let department_id = DepartmentId::from(plan_task.department.clone());
        let picked = employees
            .iter()
            .filter(|employee| {
                employee.enabled
                    && employee.department_id == department_id
                    && employee.role_template != "reviewer"
            })
            .min_by_key(|employee| {
                (
                    loads.get(&employee.id).copied().unwrap_or(0),
                    employee.id.as_str().to_string(),
                )
            })
            .map(|employee| employee.id.clone());
        let Some(employee_id) = picked else {
            return Err(RouteError::NoEligible {
                task_key: plan_task.key.clone(),
                department: plan_task.department.clone(),
            });
        };
        *loads.entry(employee_id.clone()).or_default() += 1;
        assignments.push(Assignment {
            task_key: plan_task.key.clone(),
            employee_id,
        });
    }
    Ok(assignments)
}
