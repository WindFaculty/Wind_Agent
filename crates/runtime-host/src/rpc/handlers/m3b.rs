//! M3b capability group stub handlers (`schedule/*`, `run/*`,
//! `approvals/*`, `background/set_enabled`, `manager/summary`, `acp/*`).
//!
//! Phase H0 registers every M3b RPC with strict DTO validation and safe
//! defaults: list/summary methods return empty results, lookup/mutating
//! methods return [`ErrorCode::NotFound`] until their owning phase
//! implements behaviour, and `acp/agents/probe` reports the agent as
//! unreachable. `background/set_enabled` is the one narrow write the tray
//! needs, so it flips only `HostSettings.background.enabled` for real.

use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ACP_AGENTS_LIST, ACP_AGENTS_PROBE, ACP_REGISTRY, APPROVALS_DECIDE, APPROVALS_LIST,
    AcpAgentsListParams, AcpAgentsListResult, AcpAgentsProbeParams, AcpAgentsProbeResult,
    AcpRegistryParams, AcpRegistryResult, ApprovalsDecideParams, ApprovalsListParams,
    ApprovalsListResult, BACKGROUND_SET_ENABLED, BackgroundSetEnabledParams,
    BackgroundSetEnabledResult, ErrorCode, MANAGER_SUMMARY, ManagerSummaryParams,
    ManagerSummaryResult, RUN_CANCEL, RUN_GET, RUN_LIST, RUN_RETRY, RunCancelParams, RunGetParams,
    RunListParams, RunListResult, RunRetryParams, SCHEDULE_LIST, SCHEDULE_PAUSE, SCHEDULE_REMOVE,
    SCHEDULE_RUN_NOW, SCHEDULE_UPSERT, ScheduleListParams, ScheduleListResult, SchedulePauseParams,
    ScheduleRemoveParams, ScheduleRunNowParams, ScheduleTrigger, ScheduleUpsertParams,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;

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
    router.register(APPROVALS_DECIDE, "runs", |ctx, params| {
        Box::pin(approvals_decide(ctx, params))
    });
    router.register(BACKGROUND_SET_ENABLED, "runs", |ctx, params| {
        Box::pin(background_set_enabled(ctx, params))
    });
    router.register(MANAGER_SUMMARY, "runs", |ctx, params| {
        Box::pin(manager_summary(ctx, params))
    });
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

async fn schedule_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ScheduleListParams = parse(params)?;
    to_value(ScheduleListResult {
        schedules: Vec::new(),
    })
}

async fn schedule_upsert(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ScheduleUpsertParams = parse(params)?;
    let schedule = &params.schedule;
    // Pure DTO checks the owning phase (H1) also performs; fuller trigger
    // and catalog validation lands with the scheduler store there.
    match &schedule.trigger {
        ScheduleTrigger::Every { every_seconds } if every_seconds.get() < 60 => {
            return Err(ErrorCode::InvalidParams);
        }
        ScheduleTrigger::Cron { expr, .. } if expr.trim().is_empty() => {
            return Err(ErrorCode::InvalidParams);
        }
        _ => {}
    }
    for ceiling in [
        schedule.per_run_max_turns,
        schedule.per_run_max_tokens,
        schedule.per_run_timeout_secs,
    ]
    .into_iter()
    .flatten()
    {
        if ceiling.get() == 0 {
            return Err(ErrorCode::InvalidParams);
        }
    }
    Err(ErrorCode::NotFound)
}

async fn schedule_remove(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ScheduleRemoveParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn schedule_run_now(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ScheduleRunNowParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn schedule_pause(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SchedulePauseParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn run_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: RunListParams = parse(params)?;
    to_value(RunListResult { runs: Vec::new() })
}

async fn run_get(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: RunGetParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn run_cancel(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: RunCancelParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn run_retry(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: RunRetryParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn approvals_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ApprovalsListParams = parse(params)?;
    to_value(ApprovalsListResult {
        approvals: Vec::new(),
    })
}

async fn approvals_decide(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ApprovalsDecideParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

/// Narrow global background switch: flips only `background.enabled` so the
/// tray never rewrites the whole `HostSettings` blob (DES-G5-313/316).
async fn background_set_enabled(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: BackgroundSetEnabledParams = parse(params)?;
    let state = ctx.state();
    let _guard = state.settings_lock.lock().await;
    let mut next_settings = state.settings_snapshot();
    next_settings
        .background
        .get_or_insert_with(Default::default)
        .enabled = params.enabled;
    crate::state::validate_settings(&next_settings).map_err(|_| ErrorCode::InvalidParams)?;
    crate::state::save_settings(&state.profile_root, &next_settings)
        .map_err(|_| ErrorCode::Internal)?;
    if let Ok(mut slot) = state.settings.write() {
        *slot = next_settings;
    }
    to_value(BackgroundSetEnabledResult {
        enabled: params.enabled,
    })
}

async fn manager_summary(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ManagerSummaryParams = parse(params)?;
    to_value(ManagerSummaryResult {
        counts_by_state: BTreeMap::new(),
        background_budget: None,
        next_due_at_ms: None,
    })
}

async fn acp_registry(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AcpRegistryParams = parse(params)?;
    to_value(AcpRegistryResult {
        agents: Vec::new(),
        fetched_at_ms: None,
        stale: false,
    })
}

async fn acp_agents_list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: AcpAgentsListParams = parse(params)?;
    to_value(AcpAgentsListResult { agents: Vec::new() })
}

async fn acp_agents_probe(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: AcpAgentsProbeParams = parse(params)?;
    to_value(AcpAgentsProbeResult {
        agent_id: params.agent_id,
        reachable: false,
        protocol_version: None,
        capabilities: Vec::new(),
        error: Some("Chưa probe được agent trong bản dựng này.".to_string()),
    })
}
