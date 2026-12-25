//! M3b capability group handlers (`schedule/*`, `run/*`,
//! `approvals/*`, `background/set_enabled`, `manager/summary`, `acp/*`).
//!
//! Phase H1 implements `schedule/*` and `run/*` at store level on the
//! scheduler; phase H2 executes runs through the background executor and
//! owns `approvals/list|decide` and `manager/summary`. `acp/*` keeps its
//! H0 stub defaults until phase H3. `background/set_enabled` flips only
//! `HostSettings.background.enabled`.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ACP_AGENTS_LIST, ACP_AGENTS_PROBE, ACP_REGISTRY, APPROVALS_DECIDE, APPROVALS_LIST,
    AcpAgentsListParams, AcpAgentsListResult, AcpAgentsProbeParams, AcpAgentsProbeResult,
    AcpRegistryParams, AcpRegistryResult, ApprovalsDecideParams, ApprovalsDecideResult,
    ApprovalsListParams, ApprovalsListResult, BACKGROUND_SET_ENABLED, BackgroundSetEnabledParams,
    BackgroundSetEnabledResult, ErrorCode, MANAGER_SUMMARY, ManagerSummaryParams,
    ManagerSummaryResult, RUN_CANCEL, RUN_GET, RUN_LIST, RUN_RETRY, RpcError, RunCancelParams,
    RunCancelResult, RunGetParams, RunGetResult, RunListParams, RunListResult, RunRetryParams,
    RunRetryResult, RunState, SCHEDULE_LIST, SCHEDULE_PAUSE, SCHEDULE_REMOVE, SCHEDULE_RUN_NOW,
    SCHEDULE_UPSERT, ScheduleListParams, ScheduleListResult, SchedulePauseParams,
    SchedulePauseResult, ScheduleRemoveParams, ScheduleRemoveResult, ScheduleRunNowParams,
    ScheduleRunNowResult, ScheduleUpsertParams, ScheduleUpsertResult, WORKTREE_CLEANUP_APPLY,
    WORKTREE_CLEANUP_PREVIEW, WORKTREE_LIST, WorktreeCleanupApplyParams,
    WorktreeCleanupPreviewParams, WorktreeListParams,
};

use windagent_types::Failure;

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::scheduler::{SchedulerError, ops};

fn scheduler_error(error: impl Into<SchedulerError>) -> ErrorCode {
    code(error.into().into())
}

fn code(error: Failure) -> ErrorCode {
    error.code
}

pub(crate) fn register_schedules(router: &mut Router) {
    router.register(SCHEDULE_LIST, "schedules", |ctx, params| {
        Box::pin(schedule_list(ctx, params))
    });
    router.register(SCHEDULE_UPSERT, "schedules", |ctx, params| {
        Box::pin(schedule_upsert(ctx, params))
    });
    router.register(SCHEDULE_REMOVE, "schedules", |ctx, params| {
        Box::pin(schedule_remove(ctx, params))
    });
    router.register(SCHEDULE_RUN_NOW, "schedules", |ctx, params| {
        Box::pin(schedule_run_now(ctx, params))
    });
    router.register(SCHEDULE_PAUSE, "schedules", |ctx, params| {
        Box::pin(schedule_pause(ctx, params))
    });
}

pub(crate) fn register_runs(router: &mut Router) {
    router.register(RUN_LIST, "runs", |ctx, params| {
        Box::pin(run_list(ctx, params))
    });
    router.register(RUN_GET, "runs", |ctx, params| {
        Box::pin(run_get(ctx, params))
    });
    router.register(RUN_CANCEL, "runs", |ctx, params| {
        Box::pin(run_cancel(ctx, params))
    });
    router.register(RUN_RETRY, "runs", |ctx, params| {
        Box::pin(run_retry(ctx, params))
    });
    router.register(APPROVALS_LIST, "runs", |ctx, params| {
        Box::pin(approvals_list(ctx, params))
    });
    router.register_detailed(APPROVALS_DECIDE, "runs", |ctx, params| {
        Box::pin(approvals_decide(ctx, params))
    });
    router.register(BACKGROUND_SET_ENABLED, "runs", |ctx, params| {
        Box::pin(background_set_enabled(ctx, params))
    });
    router.register(MANAGER_SUMMARY, "runs", |ctx, params| {
        Box::pin(manager_summary(ctx, params))
    });
    router.register(WORKTREE_LIST, "runs", |ctx, params| {
        Box::pin(worktree_list(ctx, params))
    });
    router.register(WORKTREE_CLEANUP_PREVIEW, "runs", |ctx, params| {
        Box::pin(worktree_cleanup_preview(ctx, params))
    });
    router.register(WORKTREE_CLEANUP_APPLY, "runs", |ctx, params| {
        Box::pin(worktree_cleanup_apply(ctx, params))
    });
}

async fn worktree_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorktreeListParams = parse(params)?;
    let result = crate::runs::cleanup::list_worktrees(ctx.state(), params).await?;
    to_value(result)
}

async fn worktree_cleanup_preview(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorktreeCleanupPreviewParams = parse(params)?;
    let result = crate::runs::cleanup::preview_cleanup(ctx.state(), params).await?;
    to_value(result)
}

async fn worktree_cleanup_apply(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: WorktreeCleanupApplyParams = parse(params)?;
    let result = crate::runs::cleanup::apply_cleanup(ctx.state(), params).await?;
    to_value(result)
}

pub(crate) fn register_acp(router: &mut Router) {
    router.register(ACP_REGISTRY, "acp", |ctx, params| {
        Box::pin(acp_registry(ctx, params))
    });
    router.register(ACP_AGENTS_LIST, "acp", |ctx, params| {
        Box::pin(acp_agents_list(ctx, params))
    });
    router.register(ACP_AGENTS_PROBE, "acp", |ctx, params| {
        Box::pin(acp_agents_probe(ctx, params))
    });
}

async fn schedule_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleListParams = parse(params)?;
    let schedules = ctx
        .state()
        .scheduler
        .schedules
        .list(params.workspace_id.as_ref())
        .map_err(scheduler_error)?;
    to_value(ScheduleListResult { schedules })
}

async fn schedule_upsert(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleUpsertParams = parse(params)?;
    let schedule = ops::put_schedule(ctx.state(), params.schedule)
        .await
        .map_err(code)?;
    to_value(ScheduleUpsertResult { schedule })
}

async fn schedule_remove(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleRemoveParams = parse(params)?;
    ops::remove_schedule(ctx.state(), &params.schedule_id)
        .await
        .map_err(code)?;
    to_value(ScheduleRemoveResult {
        schedule_id: params.schedule_id,
    })
}

async fn schedule_run_now(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleRunNowParams = parse(params)?;
    let run_id = ops::run_schedule_now(ctx.state(), &params.schedule_id).map_err(code)?;
    to_value(ScheduleRunNowResult {
        run_id,
        state: RunState::Queued,
    })
}

async fn schedule_pause(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SchedulePauseParams = parse(params)?;
    ctx.state()
        .scheduler
        .schedules
        .set_paused(&params.schedule_id, params.paused)
        .map_err(scheduler_error)?;
    to_value(SchedulePauseResult {
        schedule_id: params.schedule_id,
        paused: params.paused,
    })
}

async fn run_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunListParams = parse(params)?;
    // Same default/clamp as session/list; state filtering is validated by
    // DTO parsing (unknown state values are invalid_params).
    let limit = params
        .limit
        .map(|value| value.get())
        .unwrap_or(50)
        .clamp(1, 200) as usize;
    let runs = ctx
        .state()
        .scheduler
        .list_runs(
            params.schedule_id.as_ref(),
            params.workspace_id.as_ref(),
            params.state,
            limit,
        )
        .map_err(scheduler_error)?
        .iter()
        .map(windagent_run::RunRow::to_summary)
        .collect();
    to_value(RunListResult { runs })
}

async fn run_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunGetParams = parse(params)?;
    let run = ops::run_detail(ctx.state(), &params.run_id).map_err(code)?;
    to_value(RunGetResult { run })
}

async fn run_cancel(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunCancelParams = parse(params)?;
    let state = ops::cancel_run(ctx.state(), &params.run_id)
        .await
        .map_err(code)?;
    to_value(RunCancelResult {
        run_id: params.run_id,
        state,
    })
}

async fn run_retry(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: RunRetryParams = parse(params)?;
    let state = ops::retry_run(ctx.state(), &params.run_id)
        .await
        .map_err(code)?;
    to_value(RunRetryResult {
        run_id: params.run_id,
        state,
    })
}

async fn approvals_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ApprovalsListParams = parse(params)?;
    let approvals =
        ops::waiting_approvals(ctx.state(), params.workspace_id.as_ref()).map_err(code)?;
    to_value(ApprovalsListResult { approvals })
}

async fn approvals_decide(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: ApprovalsDecideParams = parse(params).map_err(RpcError::from_code)?;
    let state = ops::decide_approval(ctx.state(), &params).await?;
    to_value(ApprovalsDecideResult {
        run_id: params.run_id,
        state,
    })
    .map_err(RpcError::from_code)
}

async fn background_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BackgroundSetEnabledParams = parse(params)?;
    ops::enable_background(ctx.state(), params.enabled)
        .await
        .map_err(code)?;
    to_value(BackgroundSetEnabledResult {
        enabled: params.enabled,
    })
}

async fn manager_summary(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ManagerSummaryParams = parse(params)?;
    let host = ctx.state();
    let counts: BTreeMap<RunState, windagent_protocol::v3::SafeU64> = host
        .scheduler
        .count_runs_by_state()
        .map_err(scheduler_error)?
        .into_iter()
        .map(|(state, count)| (state, windagent_protocol::v3::SafeU64::saturating(count)))
        .collect();
    let background_budget = host
        .gateway
        .budget_status()
        .await
        .map_err(|error| error.code)?
        .into_iter()
        .find(|budget| budget.scope == windagent_protocol::v3::BudgetScope::Background);
    let next_due_at_ms = host
        .scheduler
        .store()
        .schedules()
        .next_due()
        .map_err(scheduler_error)?
        .map(|value| {
            windagent_protocol::v3::SafeU64::saturating(
                u64::try_from(value.max(0)).unwrap_or(u64::MAX),
            )
        });
    to_value(ManagerSummaryResult {
        counts_by_state: counts,
        background_budget,
        next_due_at_ms,
    })
}

async fn acp_registry(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AcpRegistryParams = parse(params)?;
    let state = ctx.state();
    let result =
        crate::acp::ops::registry(state.acp.as_ref(), params.force_refresh.unwrap_or(false))
            .await?;
    to_value(AcpRegistryResult {
        agents: result.agents,
        fetched_at_ms: result
            .fetched_at_ms
            .map(windagent_protocol::v3::SafeU64::new),
        stale: result.stale,
    })
}

async fn acp_agents_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AcpAgentsListParams = parse(params)?;
    let state = ctx.state();
    let agents =
        crate::acp::ops::external_agents(state.acp.as_ref(), state.models().base().as_ref()).await;
    to_value(AcpAgentsListResult { agents })
}

async fn acp_agents_probe(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AcpAgentsProbeParams = parse(params)?;
    let state = ctx.state();
    let result = crate::acp::ops::probe(
        state.acp.as_ref(),
        state.models().base().as_ref(),
        &params.agent_id,
    )
    .await;
    to_value::<AcpAgentsProbeResult>(result)
}
