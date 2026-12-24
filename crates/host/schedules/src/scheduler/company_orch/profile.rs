//! How an employee works on a task: the worker that plays them and what it
//! is told.

use std::path::Path;

use windagent_agent::session::CompanyContext;
use windagent_company::store::tasks::CompanyTaskMeta;
use windagent_company::{context, employee};
use windagent_company_api::{EmployeeProfile, TaskKind};
use windagent_orchestration_api::OrchIsolation;
use windagent_setting_api::HostSettings;
use windagent_types::ModelRef;

use windagent_host_base::work::WorkStore;
use windagent_host_orchestration::orchestration::company::CompanyWorkerProfile;
use windagent_host_sessions::sessions::Sessions;

/// `pinned` is the model of the schedule or of this one dispatch.
pub fn worker_profile(
    employee: &EmployeeProfile,
    settings: &HostSettings,
    kind: TaskKind,
    pinned: Option<&ModelRef>,
) -> CompanyWorkerProfile {
    CompanyWorkerProfile {
        agent: employee::agent_name(&employee.harness),
        model_ref: employee::pick_model(&employee.model_policy, kind, pinned),
        isolation: OrchIsolation::Worktree,
        mcp_servers: employee::effective_mcp_servers(
            &employee.mcp_servers,
            settings.mcp_servers.as_deref(),
        ),
        acp_agents: employee.acp_agents.clone(),
        max_parallel_runs: employee.max_parallel_runs.get().max(1),
        employee: employee.clone(),
    }
}

/// The report a finished task left in its worktree, while that still exists.
fn report(store: &WorkStore, task: &CompanyTaskMeta) -> Option<String> {
    let row = store
        .runs()
        .get_worktree(task.worktree_id.as_deref()?)
        .ok()??;
    let name = format!("{}.md", task.company_task_id);
    std::fs::read_to_string(Path::new(&row.path).join(".windagent/out").join(name)).ok()
}

pub fn company_context(state: &Sessions, task: &CompanyTaskMeta) -> Option<CompanyContext> {
    let store = &state.work;
    let briefing = context::briefing(
        store.company(),
        &state.profile_root,
        task,
        &state.settings_snapshot().budgets,
        |done| report(store, done),
    )
    .ok()??;
    Some(CompanyContext {
        text: briefing.text,
        department_id: briefing.department_id,
        project_id: task.project_id.clone(),
        employee_id: task.assignee.clone(),
        task_id: Some(task.company_task_id.clone()),
        goal_id: Some(task.goal_id.clone()),
        mcp_servers: briefing.employee.mcp_servers,
        acp_agents: briefing.employee.acp_agents,
    })
}
