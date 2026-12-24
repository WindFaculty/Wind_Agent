//! What an operator does with the company: start, pause, staff, evaluate.

use std::path::Path;
use std::sync::Arc;

use windagent_company::{Known, docs};
use windagent_company_api::{CompanyStartParams, EmployeeDocKind, EmployeeProfile, EvalRun};
use windagent_types::{EmployeeId, ErrorCode, Failure, GoalId, SafeU64};

use super::flow;
use crate::orchestration::Orchestrator;
use crate::scheduler::Schedules;

/// A document of an employee and when it was last written.
pub(crate) struct EmployeeDoc {
    pub content: String,
    pub updated_ms: SafeU64,
    pub max_bytes: SafeU64,
}

/// The skills, MCP servers and ACP agents an employee may be given.
fn known(state: &Orchestrator) -> Known {
    let settings = state.settings_snapshot();
    let first_workspace = state.records().into_iter().next();
    let discovery = windagent_skill::discover_skills(
        first_workspace
            .as_ref()
            .map(|record| Path::new(&record.root)),
        first_workspace.as_ref().map(|record| &record.workspace_id),
        &state.profile_root,
        settings.skills.as_ref(),
    );
    let configured = settings
        .acp_agents
        .iter()
        .flat_map(|agent| agent.id.iter().chain([&agent.name]).cloned());
    let registered = state.acp.cached_registry_agents();
    let mut acp_agents: Vec<String> = configured
        .chain(registered.into_iter().map(|agent| agent.id))
        .collect();
    acp_agents.sort();
    acp_agents.dedup();
    Known {
        skills: discovery
            .entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect(),
        mcp_servers: settings
            .mcp_servers
            .as_deref()
            .unwrap_or_default()
            .iter()
            .map(|server| server.id.clone())
            .collect(),
        acp_agents,
    }
}

/// The company works in the first registered workspace: a goal names none.
pub(crate) async fn start(
    state: &Arc<Schedules>,
    params: &CompanyStartParams,
) -> Result<GoalId, Failure> {
    let Some(record) = state.records().into_iter().next() else {
        return Err(ErrorCode::InvalidParams.into());
    };
    let settings = state.settings_snapshot();
    let goal_id = flow::company_start(
        state,
        &record.workspace_id,
        params,
        &settings.budgets,
        settings.company.as_ref(),
    )
    .await?;
    state.drive_scheduler_tick();
    Ok(goal_id)
}

/// How many runs were cancelled.
pub(crate) async fn pause(state: &Arc<Schedules>) -> Result<u64, Failure> {
    let cancelled = flow::pause_company(state)
        .await
        .map_err(|_| ErrorCode::Internal)?;
    state.drive_scheduler_tick();
    Ok(cancelled)
}

pub(crate) fn upsert_employee(
    state: &Schedules,
    input: &EmployeeProfile,
) -> Result<EmployeeProfile, Failure> {
    let employee = state
        .scheduler
        .company
        .upsert_employee(input, &known(state))?;
    let _ = docs::ensure_docs(&state.profile_root, &employee);
    Ok(employee)
}

pub(crate) fn enable_employee(
    state: &Arc<Schedules>,
    id: &EmployeeId,
    enabled: bool,
) -> Result<EmployeeProfile, Failure> {
    let employee = state.scheduler.company.set_employee_enabled(id, enabled)?;
    state.drive_scheduler_tick();
    Ok(employee)
}

fn employee(state: &Schedules, id: &EmployeeId) -> Result<EmployeeProfile, Failure> {
    let found = state.scheduler.company.employee(id)?;
    found.ok_or_else(|| ErrorCode::NotFound.into())
}

fn document(kind: EmployeeDocKind, (content, updated_ms): (String, SafeU64)) -> EmployeeDoc {
    let max_bytes = u64::try_from(docs::max_bytes(kind)).unwrap_or(u64::MAX);
    EmployeeDoc {
        content,
        updated_ms,
        max_bytes: SafeU64::saturating(max_bytes),
    }
}

pub(crate) fn read_doc(
    state: &Schedules,
    id: &EmployeeId,
    kind: EmployeeDocKind,
) -> Result<EmployeeDoc, Failure> {
    let read = docs::read_doc(&state.profile_root, &employee(state, id)?, kind)?;
    Ok(document(kind, read))
}

pub(crate) fn update_doc(
    state: &Schedules,
    id: &EmployeeId,
    kind: EmployeeDocKind,
    content: &str,
    expected_updated_ms: Option<SafeU64>,
) -> Result<EmployeeDoc, Failure> {
    let written = docs::update_doc(
        &state.profile_root,
        &employee(state, id)?,
        kind,
        content,
        expected_updated_ms,
    )?;
    Ok(document(kind, written))
}

/// The run goes on in the background.
pub(crate) fn run_eval(
    state: &Arc<Schedules>,
    suite_id: &str,
    employee: &EmployeeId,
    skill_version: Option<String>,
) -> Result<EvalRun, Failure> {
    let company = &state.scheduler.company;
    let suite = company.suite(suite_id)?.ok_or(ErrorCode::NotFound)?;
    if state.record(&suite.workspace_id).is_none() {
        return Err(ErrorCode::NotFound.into());
    }
    let run = company.start_eval(&suite, employee, skill_version)?;
    let (runner, run_id) = (Arc::clone(state), run.id.clone());
    tokio::spawn(async move {
        crate::scheduler::eval::execute_eval(runner, run_id).await;
    });
    Ok(run)
}

/// How many employees and departments the team brought.
pub(crate) fn install_team(
    state: &Arc<Schedules>,
    key: &str,
    version: &str,
) -> Result<(u64, u64), Failure> {
    let installed = state.scheduler.company.install_team(
        &state.profile_root.catalog_dir(),
        key,
        version,
        &known(state),
    )?;
    state.drive_scheduler_tick();
    Ok(installed)
}

pub(crate) fn uninstall_team(state: &Arc<Schedules>, key: &str) -> Result<(), Failure> {
    state.scheduler.company.uninstall_team(key)?;
    state.drive_scheduler_tick();
    Ok(())
}
