//! Company tier handlers (`company/*`): start a goal, read the org
//! and tasks, upsert departments/employees/projects with validation,
//! toggle employee enablement, pause all company schedules/runs.

use std::{path::PathBuf, sync::Arc};

use serde_json::Value;
use windagent_company::Org;
use windagent_protocol::v3::{
    COMPANY_CONNECTOR_LIST, COMPANY_CONNECTOR_UPSERT, COMPANY_EMPLOYEE_DOC_GET,
    COMPANY_EMPLOYEE_DOC_UPDATE, COMPANY_EMPLOYEE_SET_ENABLED, COMPANY_EMPLOYEE_UPSERT,
    COMPANY_EVAL_GET, COMPANY_EVAL_RUN, COMPANY_EVAL_SUITE_UPSERT, COMPANY_ORG_GET,
    COMPANY_ORG_UPSERT, COMPANY_PAUSE, COMPANY_PROJECT_LIST, COMPANY_PROJECT_UPSERT, COMPANY_START,
    COMPANY_SUMMARY, COMPANY_TASK_LIST, COMPANY_TEAM_INSTALL, COMPANY_TEAM_LIST,
    COMPANY_TEAM_UNINSTALL, CompanyConnectorListParams, CompanyConnectorListResult,
    CompanyConnectorUpsertParams, CompanyConnectorUpsertResult, CompanyEmployeeDocGetParams,
    CompanyEmployeeDocGetResult, CompanyEmployeeDocUpdateParams, CompanyEmployeeDocUpdateResult,
    CompanyEmployeeSetEnabledParams, CompanyEmployeeSetEnabledResult, CompanyEmployeeUpsertParams,
    CompanyEmployeeUpsertResult, CompanyEvalGetParams, CompanyEvalGetResult, CompanyEvalRunParams,
    CompanyEvalRunResult, CompanyEvalSuiteUpsertParams, CompanyEvalSuiteUpsertResult,
    CompanyOrgGetParams, CompanyOrgGetResult, CompanyOrgUpsertParams, CompanyOrgUpsertResult,
    CompanyPauseParams, CompanyPauseResult, CompanyProjectListParams, CompanyProjectListResult,
    CompanyProjectUpsertParams, CompanyProjectUpsertResult, CompanyStartParams, CompanyStartResult,
    CompanySummaryParams, CompanySummaryResult, CompanyTaskListParams, CompanyTaskListResult,
    CompanyTeamInstallParams, CompanyTeamInstallResult, CompanyTeamListParams,
    CompanyTeamListResult, CompanyTeamUninstallParams, CompanyTeamUninstallResult, ErrorCode,
    SafeU64,
};

use windagent_types::Failure;

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::scheduler::company_orch::ops;

fn code(error: Failure) -> ErrorCode {
    error.code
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
}

async fn company_start(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyStartParams = parse(params)?;
    let goal_id = ops::start(ctx.state(), &params).await.map_err(code)?;
    to_value(CompanyStartResult { goal_id })
}

async fn company_org_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyOrgGetParams = parse(params)?;
    let Org {
        departments,
        employees,
        goals,
        projects,
    } = ctx.state().scheduler.company.org().map_err(code)?;
    to_value(CompanyOrgGetResult {
        departments,
        employees,
        goals,
        projects,
    })
}

async fn company_task_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTaskListParams = parse(params)?;
    let tasks = crate::scheduler::company_orch::list_company_tasks(
        &ctx.state().work,
        params.goal_id.as_ref(),
        params.state,
    )
    .map_err(|_| ErrorCode::Internal)?;
    to_value(CompanyTaskListResult { tasks })
}

async fn company_pause(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyPauseParams = parse(params)?;
    let cancelled_runs = ops::pause(ctx.state()).await.map_err(code)?;
    to_value(CompanyPauseResult {
        cancelled_runs: SafeU64::saturating(cancelled_runs),
    })
}

async fn company_org_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyOrgUpsertParams = parse(params)?;
    let department = ctx
        .state()
        .scheduler
        .company
        .upsert_department(&params.department)
        .map_err(code)?;
    to_value(CompanyOrgUpsertResult { department })
}

async fn company_employee_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeUpsertParams = parse(params)?;
    let employee = ops::upsert_employee(ctx.state(), &params.employee).map_err(code)?;
    to_value(CompanyEmployeeUpsertResult { employee })
}

async fn company_employee_doc_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeDocGetParams = parse(params)?;
    let doc = ops::read_doc(ctx.state(), &params.employee_id, params.kind).map_err(code)?;
    to_value(CompanyEmployeeDocGetResult {
        employee_id: params.employee_id,
        kind: params.kind,
        content: doc.content,
        updated_ms: doc.updated_ms,
        max_bytes: doc.max_bytes,
    })
}

async fn company_employee_doc_update(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeDocUpdateParams = parse(params)?;
    let doc = ops::update_doc(
        ctx.state(),
        &params.employee_id,
        params.kind,
        &params.content,
        params.expected_updated_ms,
    )
    .map_err(code)?;
    to_value(CompanyEmployeeDocUpdateResult {
        employee_id: params.employee_id,
        kind: params.kind,
        content: doc.content,
        updated_ms: doc.updated_ms,
        max_bytes: doc.max_bytes,
    })
}

async fn company_project_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyProjectUpsertParams = parse(params)?;
    let project = ctx
        .state()
        .scheduler
        .company
        .upsert_project(&params.project)
        .map_err(code)?;
    to_value(CompanyProjectUpsertResult { project })
}

async fn company_project_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyProjectListParams = parse(params)?;
    let projects = ctx
        .state()
        .scheduler
        .company
        .projects(params.goal_id.as_ref())
        .map_err(code)?;
    to_value(CompanyProjectListResult { projects })
}

async fn company_employee_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEmployeeSetEnabledParams = parse(params)?;
    let employee =
        ops::enable_employee(ctx.state(), &params.employee_id, params.enabled).map_err(code)?;
    to_value(CompanyEmployeeSetEnabledResult { employee })
}

async fn company_eval_suite_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEvalSuiteUpsertParams = parse(params)?;
    let suite = ctx
        .state()
        .scheduler
        .company
        .upsert_suite(&params.suite)
        .map_err(code)?;
    to_value(CompanyEvalSuiteUpsertResult { suite })
}

async fn company_eval_run(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEvalRunParams = parse(params)?;
    let run = ops::run_eval(
        ctx.state(),
        &params.suite_id,
        &params.employee_id,
        params.skill_version,
    )
    .map_err(code)?;
    to_value(CompanyEvalRunResult { run })
}

async fn company_eval_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyEvalGetParams = parse(params)?;
    let run = ctx
        .state()
        .scheduler
        .company
        .eval_run(&params.run_id)
        .map_err(code)?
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
    let teams = state.scheduler.company.teams(&catalog_dir);
    to_value(CompanyTeamListResult { teams })
}

async fn company_team_install(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTeamInstallParams = parse(params)?;
    let (installed_employees, departments) =
        ops::install_team(ctx.state(), &params.key, &params.version).map_err(code)?;
    to_value(CompanyTeamInstallResult {
        installed_employees: SafeU64::saturating(installed_employees),
        departments: SafeU64::saturating(departments),
    })
}

async fn company_team_uninstall(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTeamUninstallParams = parse(params)?;
    ops::uninstall_team(ctx.state(), &params.key).map_err(code)?;
    to_value(CompanyTeamUninstallResult {})
}

async fn company_connector_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyConnectorUpsertParams = parse(params)?;
    let account = ctx
        .state()
        .scheduler
        .company
        .upsert_connector(&params.account)
        .map_err(code)?;
    to_value(CompanyConnectorUpsertResult { account })
}

async fn company_connector_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyConnectorListParams = parse(params)?;
    let accounts = ctx.state().scheduler.company.connectors().map_err(code)?;
    to_value(CompanyConnectorListResult { accounts })
}

async fn company_summary(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanySummaryParams = parse(params)?;
    let state = ctx.state();
    let summary = state
        .scheduler
        .company
        .summary(
            state
                .gateway
                .budget_status()
                .await
                .map_err(|error| error.code)?,
        )
        .map_err(code)?;
    to_value(CompanySummaryResult { summary })
}
