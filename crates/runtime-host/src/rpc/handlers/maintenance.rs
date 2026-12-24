//! PH21 maintenance RPCs: `look_around/*` (capability `orch`) and
//! `memory/upkeep/*` (capability `memory`).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    LOOK_AROUND_DISMISS, LOOK_AROUND_LIST, LOOK_AROUND_RUN_NOW, LookAroundDismissParams,
    LookAroundDismissResult, LookAroundListParams, LookAroundListResult, LookAroundRunNowParams,
    LookAroundRunNowResult, MEMORY_UPKEEP_LIST, MEMORY_UPKEEP_RUN, MemoryUpkeepListParams,
    MemoryUpkeepListResult, MemoryUpkeepRunParams, MemoryUpkeepRunResult, WorkspaceId,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;
use crate::state::HostState;

pub(crate) fn register(router: &mut Router) {
    router.register(LOOK_AROUND_LIST, "orch", |ctx, params| {
        Box::pin(look_around_list(ctx, params))
    });
    router.register(LOOK_AROUND_RUN_NOW, "orch", |ctx, params| {
        Box::pin(look_around_run_now(ctx, params))
    });
    router.register(LOOK_AROUND_DISMISS, "orch", |ctx, params| {
        Box::pin(look_around_dismiss(ctx, params))
    });
    router.register(MEMORY_UPKEEP_RUN, "memory", |ctx, params| {
        Box::pin(memory_upkeep_run(ctx, params))
    });
    router.register(MEMORY_UPKEEP_LIST, "memory", |ctx, params| {
        Box::pin(memory_upkeep_list(ctx, params))
    });
}

async fn look_around_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: LookAroundListParams = parse(params)?;
    let state: &Arc<HostState> = ctx.state();
    let reports = crate::look_around::list_reports(state, 20)?;
    to_value(LookAroundListResult { reports })
}

async fn look_around_run_now(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: LookAroundRunNowParams = parse(params)?;
    let state: &Arc<HostState> = ctx.state();
    let report = crate::look_around::run_now(state, &state.maintenance).await?;
    to_value(LookAroundRunNowResult { report })
}

async fn look_around_dismiss(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: LookAroundDismissParams = parse(params)?;
    let state: &Arc<HostState> = ctx.state();
    let dismissed_ms = crate::look_around::dismiss(state, &params.report_id).await?;
    to_value(LookAroundDismissResult {
        report_id: params.report_id,
        dismissed_ms,
    })
}

async fn memory_upkeep_run(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: MemoryUpkeepRunParams = parse(params)?;
    let state: &Arc<HostState> = ctx.state();
    let workspace_id: Option<&WorkspaceId> = params.workspace_id.as_ref();
    let report =
        crate::memory_upkeep::run_manual(state, &state.maintenance, params.scope, workspace_id)
            .await?;
    to_value(MemoryUpkeepRunResult { report })
}

async fn memory_upkeep_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: MemoryUpkeepListParams = parse(params)?;
    let state: &Arc<HostState> = ctx.state();
    let reports = crate::memory_upkeep::list_reports(
        state,
        params.scope,
        params.workspace_id.as_ref(),
        params.limit.map(|value| value.get()),
    )?;
    to_value(MemoryUpkeepListResult { reports })
}
