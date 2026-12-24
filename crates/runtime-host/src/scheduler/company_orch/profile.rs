//! Employee → orchestration worker profile mapping and company context-pack
//! building for PH22 workers.

use std::path::Path;
use std::sync::Arc;

use windagent_agent::CompanyContext;
use windagent_protocol::v3::{
    EmployeeHarness, EmployeeId, EmployeeProfile, HostSettings, ModelRef, OrchIsolation, TaskKind,
};

use super::projection::company_task_view;
use crate::scheduler::company;
use crate::state::HostState;
use crate::work::WorkStore;
use crate::work::company_runs::CompanyTaskMeta;

/// Host-side worker profile derived from a company employee.
#[derive(Debug, Clone)]
pub struct CompanyWorkerProfile {
    pub employee: EmployeeProfile,
    /// `internal`, `codex`, `claude_code` or `acp:<agent_id>`.
    pub agent: String,
    pub model_ref: Option<ModelRef>,
    pub isolation: OrchIsolation,
    pub mcp_servers: Vec<String>,
    pub acp_agents: Vec<String>,
    pub max_parallel_runs: u64,
}

/// Maps `EmployeeHarness` to an orchestration worker `agent` string.
#[must_use]
pub fn agent_for_employee(employee: &EmployeeProfile) -> String {
    match &employee.harness {
        EmployeeHarness::Native => "internal".to_string(),
        EmployeeHarness::Acp { agent_id } => {
            let trimmed = agent_id.trim();
            if trimmed == "codex" || trimmed == "claude_code" || trimmed.starts_with("acp:") {
                trimmed.to_string()
            } else {
                format!("acp:{trimmed}")
            }
        }
    }
}

/// Builds the worker profile from an already-loaded employee (safe to call
/// while the store connection lock is held).
#[must_use]
pub(crate) fn profile_from_employee(
    employee: &EmployeeProfile,
    settings: &HostSettings,
    kind: TaskKind,
    schedule_model: Option<&ModelRef>,
) -> CompanyWorkerProfile {
    let model_ref = company::pick_model(&employee.model_policy, kind, schedule_model);
    let mcp_servers = company::effective_company_mcp_servers(&employee.mcp_servers, settings);
    CompanyWorkerProfile {
        agent: agent_for_employee(employee),
        model_ref,
        isolation: OrchIsolation::Worktree,
        mcp_servers,
        acp_agents: employee.acp_agents.clone(),
        max_parallel_runs: employee.max_parallel_runs.get().max(1),
        employee: employee.clone(),
    }
}

/// Builds the worker profile for one company task kind. `schedule_model` is
/// the heartbeat schedule's pinned model (usually `None`).
pub(crate) fn worker_profile_for(
    store: &WorkStore,
    settings: &HostSettings,
    employee_id: &EmployeeId,
    kind: TaskKind,
    schedule_model: Option<&ModelRef>,
) -> Result<CompanyWorkerProfile, String> {
    let employee = store
        .get_employee(employee_id)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("not_found: employee {} not found", employee_id.as_str()))?;
    Ok(profile_from_employee(
        &employee,
        settings,
        kind,
        schedule_model,
    ))
}

fn dependency_artifacts(
    store: &WorkStore,
    meta: &CompanyTaskMeta,
) -> Vec<company::DependencyArtifact> {
    let mut out = Vec::new();
    for dep_id in &meta.company_deps {
        let Ok(Some(dep_meta)) = store.with_conn(|conn| {
            crate::work::company_runs::get_current_meta_by_company_id(conn, dep_id)
        }) else {
            continue;
        };
        let mut body = dep_meta.brief.clone();
        if let Some(worktree_id) = &dep_meta.worktree_id
            && let Ok(Some(row)) = store.get_worktree(worktree_id)
        {
            let report = Path::new(&row.path)
                .join(".windagent/out")
                .join(format!("{dep_id}.md"));
            if let Ok(text) = std::fs::read_to_string(&report) {
                body = text;
            }
        }
        out.push(company::DependencyArtifact {
            title: dep_meta.title.clone(),
            body,
        });
    }
    out
}

/// Builds the `CompanyContext` for a company orchestration worker. Returns
/// `None` when the goal row is gone (the pack would be meaningless).
///
/// PH21: `SOUL.md`/`MEMORY.md` are read through `employee_docs::prompt_docs`
/// and passed to `build_context_pack` (SOUL trusted, MEMORY untrusted).
pub(crate) fn company_context_for_task(
    state: &Arc<HostState>,
    meta: &CompanyTaskMeta,
    settings: &HostSettings,
) -> Option<CompanyContext> {
    let store = state.scheduler.store();
    let goal = store
        .get_goal(&windagent_protocol::v3::GoalId::new(meta.goal_id.clone()))
        .ok()
        .flatten()?;
    let task_view = company_task_view(meta);
    let employee = meta
        .assignee
        .as_deref()
        .and_then(|id| store.get_employee(&EmployeeId::new(id)).ok().flatten());
    let departments = store.list_departments().unwrap_or_default();
    let department_id = meta.department_id.clone().or_else(|| {
        employee
            .as_ref()
            .map(|e| e.department_id.as_str().to_string())
    });
    let department_name = department_id
        .as_deref()
        .and_then(|id| {
            departments
                .iter()
                .find(|dept| dept.id.as_str() == id)
                .map(|dept| dept.name.clone())
        })
        .unwrap_or_default();
    let manager_name = employee
        .as_ref()
        .and_then(|employee| employee.reports_to.as_ref())
        .and_then(|id| store.get_employee(id).ok().flatten())
        .map(|manager| manager.name);
    let project = meta.project_id.as_deref().and_then(|id| {
        store
            .get_project(&windagent_protocol::v3::ProjectId::new(id))
            .ok()
            .flatten()
    });
    let dependencies = dependency_artifacts(store, meta);
    // A missing employee cannot build a meaningful context; fall back to the
    // synthetic profile with the task's own department so the pack still
    // renders for diagnostics.
    let fallback_employee;
    let employee_ref: &EmployeeProfile = match &employee {
        Some(employee) => employee,
        None => {
            fallback_employee = synthetic_employee(meta);
            &fallback_employee
        }
    };
    let (soul, employee_memory) =
        crate::employee_docs::prompt_docs(&state.profile_root, employee_ref);
    let text = company::build_context_pack(&company::ContextPackInput {
        goal: &goal,
        project: project.as_ref(),
        task: &task_view,
        employee: employee_ref,
        department_name: &department_name,
        manager_name: manager_name.as_deref(),
        dependencies,
        budget_line: company::background_budget_line(&settings.budgets),
        soul: soul.as_deref(),
        employee_memory: employee_memory.as_deref(),
    });
    Some(CompanyContext {
        text,
        department_id,
        project_id: meta.project_id.clone(),
        employee_id: meta.assignee.clone(),
        task_id: Some(meta.company_task_id.clone()),
        goal_id: Some(meta.goal_id.clone()),
        mcp_servers: employee_ref.mcp_servers.clone(),
        acp_agents: employee_ref.acp_agents.clone(),
    })
}

fn synthetic_employee(meta: &CompanyTaskMeta) -> EmployeeProfile {
    company::demo_employees(0)
        .into_iter()
        .next()
        .map(|mut employee| {
            employee.id = EmployeeId::new(
                meta.assignee
                    .clone()
                    .unwrap_or_else(|| "unknown".to_string()),
            );
            if let Some(department) = &meta.department_id {
                employee.department_id =
                    windagent_protocol::v3::DepartmentId::new(department.clone());
            }
            employee
        })
        .expect("demo org has at least one employee")
}

/// Company prompt for one task (same templates as the legacy executor).
pub(crate) fn prompt_for_task(
    meta: &CompanyTaskMeta,
    employee: &EmployeeProfile,
    departments: &[windagent_protocol::v3::Department],
    schedule_prompt: &str,
) -> String {
    match meta.kind {
        TaskKind::Synthesis => company::ceo_prompt(meta.goal_id.as_str(), departments),
        TaskKind::Review => {
            let work_id = meta
                .review_of_company_task_id
                .clone()
                .unwrap_or_else(|| meta.company_task_id.clone());
            company::reviewer_prompt(&employee.name, &work_id)
        }
        TaskKind::Work => company::work_prompt(&meta.company_task_id, schedule_prompt),
    }
}
