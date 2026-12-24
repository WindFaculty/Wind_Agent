//! Company tier handlers (`company/*`): start a goal, read the org
//! and tasks, upsert departments/employees/projects with validation,
//! toggle employee enablement, pause all company schedules/runs.

use std::{path::PathBuf, sync::Arc};

use serde_json::Value;
use windagent_protocol::v3::{
    COMPANY_CONNECTOR_LIST, COMPANY_CONNECTOR_UPSERT, COMPANY_EMPLOYEE_DOC_GET,
    COMPANY_EMPLOYEE_DOC_UPDATE, COMPANY_EMPLOYEE_SET_ENABLED, COMPANY_EMPLOYEE_UPSERT,
    COMPANY_EVAL_GET, COMPANY_EVAL_RUN, COMPANY_EVAL_SUITE_UPSERT,
    COMPANY_ORCHESTRATION_CORE_ROLLBACK, COMPANY_ORG_GET, COMPANY_ORG_UPSERT, COMPANY_PAUSE,
    COMPANY_PROJECT_LIST, COMPANY_PROJECT_UPSERT, COMPANY_START, COMPANY_SUMMARY,
    COMPANY_TASK_LIST, COMPANY_TEAM_INSTALL, COMPANY_TEAM_LIST, COMPANY_TEAM_UNINSTALL,
    CompanyConnectorListParams, CompanyConnectorListResult, CompanyConnectorUpsertParams,
    CompanyConnectorUpsertResult, CompanyEmployeeDocGetParams, CompanyEmployeeDocGetResult,
    CompanyEmployeeDocUpdateParams, CompanyEmployeeDocUpdateResult,
    CompanyEmployeeSetEnabledParams, CompanyEmployeeSetEnabledResult, CompanyEmployeeUpsertParams,
    CompanyEmployeeUpsertResult, CompanyEvalGetParams, CompanyEvalGetResult, CompanyEvalRunParams,
    CompanyEvalRunResult, CompanyEvalSuiteUpsertParams, CompanyEvalSuiteUpsertResult,
    CompanyOrchestrationCoreRollbackParams, CompanyOrchestrationCoreRollbackResult,
    CompanyOrgGetParams, CompanyOrgGetResult, CompanyOrgUpsertParams, CompanyOrgUpsertResult,
    CompanyPauseParams, CompanyPauseResult, CompanyProjectListParams, CompanyProjectListResult,
    CompanyProjectUpsertParams, CompanyProjectUpsertResult, CompanyStartParams, CompanyStartResult,
    CompanySummaryParams, CompanySummaryResult, CompanyTaskListParams, CompanyTaskListResult,
    CompanyTeamInstallParams, CompanyTeamInstallResult, CompanyTeamListParams,
    CompanyTeamListResult, CompanyTeamUninstallParams, CompanyTeamUninstallResult, ErrorCode,
    SafeU64,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::scheduler::SchedulerError;
use crate::state::HostState;

fn scheduler_error(error: SchedulerError) -> ErrorCode {
    match error {
        SchedulerError::NotFound => ErrorCode::NotFound,
        SchedulerError::InvalidParams(_) => ErrorCode::InvalidParams,
        SchedulerError::Conflict { run_id, state } => ErrorCode::RunStateConflict { run_id, state },
        SchedulerError::ClaimLost { .. } | SchedulerError::Internal(_) => ErrorCode::Internal,
    }
}

/// PH22: refuses legacy company mutations/reads once the one-way migration
/// marker exists (the owner must restore the backup before using the old
/// path again).
fn ensure_legacy_company_allowed(state: &HostState) -> Result<(), ErrorCode> {
    if state.company_core_enabled() {
        return Ok(());
    }
    if state.company_migration_applied() {
        state.log.log(
            "company_legacy_path_blocked",
            serde_json::json!({ "reason": "migration_applied" }),
        );
        return Err(ErrorCode::PolicyDenied);
    }
    Ok(())
}

fn company_core_error(message: String) -> ErrorCode {
    if message.starts_with("not_found:") {
        ErrorCode::NotFound
    } else if message.starts_with("invalid_params:") {
        ErrorCode::InvalidParams
    } else if message.starts_with("lifecycle_conflict:") {
        ErrorCode::LifecycleConflict
    } else {
        ErrorCode::Internal
    }
}

pub(crate) fn register(router: &mut Router) {
    router.register(COMPANY_START, "runs", |ctx, params| {
        Box::pin(company_start(ctx, params))
    });
    router.register(COMPANY_ORG_GET, "runs", |ctx, params| {
        Box::pin(company_org_get(ctx, params))
    });
    router.register(COMPANY_TASK_LIST, "runs", |ctx, params| {
        Box::pin(company_task_list(ctx, params))
    });
    router.register(COMPANY_PAUSE, "runs", |ctx, params| {
        Box::pin(company_pause(ctx, params))
    });
    router.register(COMPANY_ORG_UPSERT, "runs", |ctx, params| {
        Box::pin(company_org_upsert(ctx, params))
    });
    router.register(COMPANY_EMPLOYEE_UPSERT, "runs", |ctx, params| {
        Box::pin(company_employee_upsert(ctx, params))
    });
    router.register(COMPANY_EMPLOYEE_SET_ENABLED, "runs", |ctx, params| {
        Box::pin(company_employee_set_enabled(ctx, params))
    });
    router.register(COMPANY_EMPLOYEE_DOC_GET, "runs", |ctx, params| {
        Box::pin(company_employee_doc_get(ctx, params))
    });
    router.register(COMPANY_EMPLOYEE_DOC_UPDATE, "runs", |ctx, params| {
        Box::pin(company_employee_doc_update(ctx, params))
    });
    router.register(COMPANY_PROJECT_UPSERT, "runs", |ctx, params| {
        Box::pin(company_project_upsert(ctx, params))
    });
    router.register(COMPANY_PROJECT_LIST, "runs", |ctx, params| {
        Box::pin(company_project_list(ctx, params))
    });
    router.register(COMPANY_EVAL_SUITE_UPSERT, "runs", |ctx, params| {
        Box::pin(company_eval_suite_upsert(ctx, params))
    });
    router.register(COMPANY_EVAL_RUN, "runs", |ctx, params| {
        Box::pin(company_eval_run(ctx, params))
    });
    router.register(COMPANY_EVAL_GET, "runs", |ctx, params| {
        Box::pin(company_eval_get(ctx, params))
    });
    router.register(COMPANY_TEAM_LIST, "runs", |ctx, params| {
        Box::pin(company_team_list(ctx, params))
    });
    router.register(COMPANY_TEAM_INSTALL, "runs", |ctx, params| {
        Box::pin(company_team_install(ctx, params))
    });
    router.register(COMPANY_TEAM_UNINSTALL, "runs", |ctx, params| {
        Box::pin(company_team_uninstall(ctx, params))
    });
    router.register(COMPANY_CONNECTOR_UPSERT, "runs", |ctx, params| {
        Box::pin(company_connector_upsert(ctx, params))
    });
    router.register(COMPANY_CONNECTOR_LIST, "runs", |ctx, params| {
        Box::pin(company_connector_list(ctx, params))
    });
    router.register(COMPANY_SUMMARY, "runs", |ctx, params| {
        Box::pin(company_summary(ctx, params))
    });
    router.register(
        COMPANY_ORCHESTRATION_CORE_ROLLBACK,
        "runs",
        |ctx, params| Box::pin(company_orchestration_core_rollback(ctx, params)),
    );
}

/// Known catalog ids an employee profile may reference: discovered
/// skill names (first registered workspace + profile store, mirroring
/// `company/start`'s workspace), configured MCP server ids, and ACP
/// agent ids (settings configs by id/name plus the cached registry).
fn known_catalogs(state: &HostState) -> (Vec<String>, Vec<String>, Vec<String>) {
    let settings = state.settings_snapshot();
    let first_workspace = state.records().into_iter().next();
    let (root, workspace_id) = match &first_workspace {
        Some(record) => (
            Some(std::path::PathBuf::from(&record.root)),
            Some(record.workspace_id.clone()),
        ),
        None => (None, None),
    };
    let discovery = windagent_agent::skills::discover_skills(
        root.as_deref(),
        workspace_id.as_ref(),
        &state.profile_root,
        settings.skills.as_ref(),
    );
    let known_skills = discovery
        .entries
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let known_mcp = settings
        .mcp_servers
        .as_deref()
        .unwrap_or_default()
        .iter()
        .map(|server| server.id.clone())
        .collect();
    let mut known_acp: Vec<String> = Vec::new();
    for agent in &settings.acp_agents {
        if let Some(id) = &agent.id {
            known_acp.push(id.clone());
        }
        known_acp.push(agent.name.clone());
    }
    for agent in state.acp.cached_registry_agents() {
        known_acp.push(agent.id);
    }
    known_acp.sort();
    known_acp.dedup();
    (known_skills, known_mcp, known_acp)
}

async fn company_start(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyStartParams = parse(params)?;
    let state = ctx.state();
    // Phase 1 schedules need a workspace; the params carry none, so the
    // first registered workspace hosts the demo org schedules.
    let Some(record) = state.records().into_iter().next() else {
        return Err(ErrorCode::InvalidParams);
    };
    let settings = state.settings_snapshot();
    if state.company_core_enabled() {
        let goal_id = crate::scheduler::company_orch::company_start_core(
            state,
            &record.workspace_id,
            &params,
            &settings.budgets,
            settings.company.as_ref(),
        )
        .await
        .map_err(company_core_error)?;
        state.drive_scheduler_tick();
        return to_value(CompanyStartResult { goal_id });
    }
    ensure_legacy_company_allowed(state)?;
    let goal_id = state
        .scheduler
        .company_start(
            &record.workspace_id,
            &params,
            &settings.budgets,
            settings.company.as_ref(),
        )
        .map_err(scheduler_error)?;
    // PH21: create default SOUL.md / MEMORY.md for every seeded employee.
    if let Ok(employees) = state.scheduler.store().list_employees() {
        for employee in &employees {
            let _ = crate::employee_docs::ensure_docs(&state.profile_root, employee);
        }
    }
    state.drive_scheduler_tick();
    to_value(CompanyStartResult { goal_id })
}

async fn company_org_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyOrgGetParams = parse(params)?;
    let (departments, employees, goals, projects) = ctx
        .state()
        .scheduler
        .company_org()
        .map_err(scheduler_error)?;
    to_value(CompanyOrgGetResult {
        departments,
        employees,
        goals,
        projects,
    })
}

async fn company_task_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTaskListParams = parse(params)?;
    let state = ctx.state();
    if state.company_core_enabled() {
        let tasks = crate::scheduler::company_orch::list_company_tasks(
            state.scheduler.store(),
            params.goal_id.as_ref(),
            params.state,
        )
        .map_err(|_| ErrorCode::Internal)?;
        return to_value(CompanyTaskListResult { tasks });
    }
    ensure_legacy_company_allowed(state)?;
    let tasks = state
        .scheduler
        .company_tasks(params.goal_id.as_ref(), params.state)
        .map_err(scheduler_error)?;
    to_value(CompanyTaskListResult { tasks })
}

async fn company_pause(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyPauseParams = parse(params)?;
    let state = ctx.state();
    if state.company_core_enabled() {
        let cancelled_runs = crate::scheduler::company_orch::pause_company(state)
            .await
            .map_err(|_| ErrorCode::Internal)?;
        state.drive_scheduler_tick();
        return to_value(CompanyPauseResult {
            cancelled_runs: SafeU64::saturating(cancelled_runs),
        });
    }
    ensure_legacy_company_allowed(state)?;
    let cancelled_runs = state.scheduler.company_pause().map_err(scheduler_error)?;
    state.drive_scheduler_tick();
    to_value(CompanyPauseResult {
        cancelled_runs: SafeU64::saturating(cancelled_runs),
    })
}

async fn company_org_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyOrgUpsertParams = parse(params)?;
    let department = ctx
        .state()
        .scheduler
        .company_upsert_department(&params.department)
        .map_err(scheduler_error)?;
    to_value(CompanyOrgUpsertResult { department })
}

async fn company_employee_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeUpsertParams = parse(params)?;
    let state = ctx.state();
    let (known_skills, known_mcp, known_acp) = known_catalogs(state);
    let employee = state
        .scheduler
        .company_upsert_employee(&params.employee, &known_skills, &known_mcp, &known_acp)
        .map_err(scheduler_error)?;
    let _ = crate::employee_docs::ensure_docs(&state.profile_root, &employee);
    to_value(CompanyEmployeeUpsertResult { employee })
}

async fn company_employee_doc_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeDocGetParams = parse(params)?;
    let state = ctx.state();
    let employee = state
        .scheduler
        .store()
        .get_employee(&params.employee_id)
        .map_err(|_| ErrorCode::Internal)?
        .ok_or(ErrorCode::NotFound)?;
    let (content, updated_ms) =
        crate::employee_docs::read_doc(&state.profile_root, &employee, params.kind)?;
    to_value(CompanyEmployeeDocGetResult {
        employee_id: params.employee_id,
        kind: params.kind,
        content,
        updated_ms,
        max_bytes: SafeU64::saturating(
            u64::try_from(crate::employee_docs::max_bytes(params.kind)).unwrap_or(u64::MAX),
        ),
    })
}

async fn company_employee_doc_update(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeDocUpdateParams = parse(params)?;
    let state = ctx.state();
    let employee = state
        .scheduler
        .store()
        .get_employee(&params.employee_id)
        .map_err(|_| ErrorCode::Internal)?
        .ok_or(ErrorCode::NotFound)?;
    let (content, updated_ms) = crate::employee_docs::update_doc(
        &state.profile_root,
        &employee,
        params.kind,
        &params.content,
        params.expected_updated_ms,
    )?;
    to_value(CompanyEmployeeDocUpdateResult {
        employee_id: params.employee_id,
        kind: params.kind,
        content,
        updated_ms,
        max_bytes: SafeU64::saturating(
            u64::try_from(crate::employee_docs::max_bytes(params.kind)).unwrap_or(u64::MAX),
        ),
    })
}

async fn company_project_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyProjectUpsertParams = parse(params)?;
    let project = ctx
        .state()
        .scheduler
        .company_upsert_project(&params.project)
        .map_err(scheduler_error)?;
    to_value(CompanyProjectUpsertResult { project })
}

async fn company_project_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyProjectListParams = parse(params)?;
    let projects = ctx
        .state()
        .scheduler
        .company_projects(params.goal_id.as_ref())
        .map_err(scheduler_error)?;
    to_value(CompanyProjectListResult { projects })
}

async fn company_employee_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeSetEnabledParams = parse(params)?;
    let state = ctx.state();
    ensure_legacy_company_allowed(state)?;
    let employee = state
        .scheduler
        .company_set_employee_enabled(&params.employee_id, params.enabled)
        .map_err(scheduler_error)?;
    state.drive_scheduler_tick();
    to_value(CompanyEmployeeSetEnabledResult { employee })
}

async fn company_eval_suite_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEvalSuiteUpsertParams = parse(params)?;
    let suite = ctx
        .state()
        .scheduler
        .eval_upsert_suite(&params.suite)
        .map_err(scheduler_error)?;
    to_value(CompanyEvalSuiteUpsertResult { suite })
}

async fn company_eval_run(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEvalRunParams = parse(params)?;
    let state = ctx.state();
    let suite = state
        .scheduler
        .eval_suite(&params.suite_id)
        .map_err(scheduler_error)?
        .ok_or(ErrorCode::NotFound)?;
    if state.record(&suite.workspace_id).is_none() {
        return Err(ErrorCode::NotFound);
    }
    let run = state
        .scheduler
        .eval_start_run(&suite, &params.employee_id, params.skill_version)
        .map_err(scheduler_error)?;
    let run_id = run.id.clone();
    let runner_state = Arc::clone(state);
    tokio::spawn(async move {
        crate::scheduler::eval::execute_eval(runner_state, run_id).await;
    });
    to_value(CompanyEvalRunResult { run })
}

async fn company_eval_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEvalGetParams = parse(params)?;
    let run = ctx
        .state()
        .scheduler
        .eval_get_run(&params.run_id)
        .map_err(scheduler_error)?
        .ok_or(ErrorCode::NotFound)?;
    to_value(CompanyEvalGetResult { run })
}

async fn company_team_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTeamListParams = parse(params)?;
    let state = ctx.state();
    let catalog_dir = match params.dir {
        Some(dir) if !dir.trim().is_empty() => PathBuf::from(dir),
        Some(_) => return Err(ErrorCode::InvalidParams),
        None => state.profile_root.catalog_dir(),
    };
    let teams = state.scheduler.company_team_list(&catalog_dir);
    to_value(CompanyTeamListResult { teams })
}

async fn company_team_install(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTeamInstallParams = parse(params)?;
    let state = ctx.state();
    let (known_skills, known_mcp, known_acp) = known_catalogs(state);
    let (installed_employees, departments) = state
        .scheduler
        .company_team_install(
            &state.profile_root.catalog_dir(),
            &params.key,
            &params.version,
            &known_skills,
            &known_mcp,
            &known_acp,
        )
        .map_err(scheduler_error)?;
    state.drive_scheduler_tick();
    to_value(CompanyTeamInstallResult {
        installed_employees: SafeU64::saturating(installed_employees),
        departments: SafeU64::saturating(departments),
    })
}

async fn company_team_uninstall(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTeamUninstallParams = parse(params)?;
    let state = ctx.state();
    state
        .scheduler
        .company_team_uninstall(&params.key)
        .map_err(scheduler_error)?;
    state.drive_scheduler_tick();
    to_value(CompanyTeamUninstallResult {})
}

async fn company_connector_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyConnectorUpsertParams = parse(params)?;
    let account = ctx
        .state()
        .scheduler
        .company_connector_upsert(&params.account)
        .map_err(scheduler_error)?;
    to_value(CompanyConnectorUpsertResult { account })
}

async fn company_connector_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyConnectorListParams = parse(params)?;
    let accounts = ctx
        .state()
        .scheduler
        .company_connector_list()
        .map_err(scheduler_error)?;
    to_value(CompanyConnectorListResult { accounts })
}

async fn company_summary(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanySummaryParams = parse(params)?;
    let state = ctx.state();
    let budgets = state.gateway.budget_status();
    if state.company_core_enabled() {
        let store = state.scheduler.store();
        let tasks = crate::scheduler::company_orch::tasks_by_state_core(store)
            .map_err(|_| ErrorCode::Internal)?;
        let tasks_by_state = tasks
            .into_iter()
            .map(|(state, count)| (state, SafeU64::saturating(count)))
            .collect();
        let runs_by_state = store
            .count_company_runs_by_state()
            .map_err(|_| ErrorCode::Internal)?
            .into_iter()
            .map(|(state, count)| (state, SafeU64::saturating(count)))
            .collect();
        let (employees_total, employees_enabled) =
            store.count_employees().map_err(|_| ErrorCode::Internal)?;
        let summary = windagent_protocol::v3::CompanySummary {
            tasks_by_state,
            runs_by_state,
            employees_total: SafeU64::saturating(employees_total),
            employees_enabled: SafeU64::saturating(employees_enabled),
            budgets,
        };
        return to_value(CompanySummaryResult { summary });
    }
    ensure_legacy_company_allowed(state)?;
    let summary = state
        .scheduler
        .company_summary(budgets)
        .map_err(scheduler_error)?;
    to_value(CompanySummaryResult { summary })
}

/// PH22 follow-up: schedules a controlled rollback of the one-way company
/// orchestration migration. Refuses while any company run/dispatch is active;
/// the restore itself runs on the next host start before SQLite is opened.
async fn company_orchestration_core_rollback(
    ctx: Arc<HostContext>,
    params: Value,
) -> HandlerResult {
    let params: CompanyOrchestrationCoreRollbackParams = parse(params)?;
    let state = ctx.state();
    let _company_guard = state.company_lock.lock().await;
    if !state.company_migration_applied() {
        return Err(ErrorCode::LifecycleConflict);
    }
    if !state.orchestration_workers.live_executors().is_empty() {
        return Err(ErrorCode::LifecycleConflict);
    }
    let backup_path = crate::scheduler::company_orch::schedule_rollback(
        state.scheduler.store(),
        &state.profile_root,
        params.backup.as_deref(),
    )
    .map_err(company_core_error)?;
    let mut settings = state.settings_snapshot();
    if let Some(company) = settings.company.as_mut() {
        company.orchestration_core = false;
    }
    if crate::base::settings::save_settings(&state.profile_root, &settings).is_err() {
        crate::scheduler::company_orch::clear_pending_restore(&state.profile_root);
        return Err(ErrorCode::Internal);
    }
    if let Ok(mut slot) = state.settings.write() {
        *slot = settings;
    }
    state.set_company_core_active(false);
    state.log.log(
        "company_rollback_scheduled",
        serde_json::json!({ "backup_path": backup_path }),
    );
    to_value(CompanyOrchestrationCoreRollbackResult {
        backup_path,
        restart_required: true,
    })
}
