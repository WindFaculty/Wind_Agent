//! Company tier handlers (`company/*`): start a goal, read the demo
//! org and tasks, pause all company schedules/runs.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    COMPANY_ORG_GET, COMPANY_PAUSE, COMPANY_START, COMPANY_TASK_LIST, CompanyOrgGetParams,
    CompanyOrgGetResult, CompanyPauseParams, CompanyPauseResult, CompanyStartParams,
    CompanyStartResult, CompanyTaskListParams, CompanyTaskListResult, ErrorCode, SafeU64,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::scheduler::SchedulerError;

fn scheduler_error(error: SchedulerError) -> ErrorCode {
    match error {
        SchedulerError::NotFound => ErrorCode::NotFound,
        SchedulerError::InvalidParams(_) => ErrorCode::InvalidParams,
        SchedulerError::Conflict { run_id, state } => ErrorCode::RunStateConflict { run_id, state },
        SchedulerError::ClaimLost { .. } | SchedulerError::Internal(_) => ErrorCode::Internal,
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
}

async fn company_start(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyStartParams = parse(params)?;
    let state = ctx.state();
    // Phase 1 schedules need a workspace; the params carry none, so the
    // first registered workspace hosts the demo org schedules.
    let Some(record) = state.records().into_iter().next() else {
        return Err(ErrorCode::InvalidParams);
    };
    let budgets = state.settings_snapshot().budgets;
    let goal_id = state
        .scheduler
        .company_start(&record.workspace_id, &params, &budgets)
        .map_err(scheduler_error)?;
    state.drive_scheduler_tick();
    to_value(CompanyStartResult { goal_id })
}

async fn company_org_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyOrgGetParams = parse(params)?;
    let (departments, employees, goals) = ctx
        .state()
        .scheduler
        .company_org()
        .map_err(scheduler_error)?;
    to_value(CompanyOrgGetResult {
        departments,
        employees,
        goals,
    })
}

async fn company_task_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CompanyTaskListParams = parse(params)?;
    let tasks = ctx
        .state()
        .scheduler
        .company_tasks(params.goal_id.as_ref(), params.state)
        .map_err(scheduler_error)?;
    to_value(CompanyTaskListResult { tasks })
}

async fn company_pause(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CompanyPauseParams = parse(params)?;
    let state = ctx.state();
    let cancelled_runs = state.scheduler.company_pause().map_err(scheduler_error)?;
    state.drive_scheduler_tick();
    to_value(CompanyPauseResult {
        cancelled_runs: SafeU64::saturating(cancelled_runs),
    })
}
