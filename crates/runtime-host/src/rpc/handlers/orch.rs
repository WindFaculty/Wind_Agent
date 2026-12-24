//! `orch/*` RPC handlers (DOC-AUTO-004 · TASK-ORCH-002/007/014).
//!
//! PH07 implements the read-only RPCs (`orch/run.list`, `orch/run.get`,
//! `orch/task.list`, `orch/message.list`). PH08 adds `orch/worker.stop`;
//! PH14 adds the `orch/worker.retry` action (receipted retry of a failed
//! dispatch) and flushes pending `orch/update` notifications before every read
//! so the desktop snapshot and the live stream stay ordered. PH15 adds
//! `orch/gate.resolve` (receipted resolution of a decision gate).
//! `orch/worker.abandon` lands with PH09; `orch/message.reply` with PH11.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    ErrorCode, ORCH_ATTENTION_DISMISS, ORCH_ATTENTION_LIST, ORCH_GATE_RESOLVE, ORCH_MESSAGE_LIST,
    ORCH_MESSAGE_REPLY, ORCH_RUN_GET, ORCH_RUN_LIST, ORCH_TASK_LIST, ORCH_TRIGGER_LIST,
    ORCH_TRIGGER_POLL, ORCH_TRIGGER_REMOVE, ORCH_TRIGGER_UPSERT, ORCH_WORKER_ABANDON,
    ORCH_WORKER_RETRY, ORCH_WORKER_STOP, OrchAttentionDismissParams, OrchAttentionDismissResult,
    OrchAttentionListParams, OrchAttentionListResult, OrchGateResolveParams, OrchGateResolveResult,
    OrchMessageListParams, OrchMessageListResult, OrchMessageReplyParams, OrchMessageReplyResult,
    OrchRunGetParams, OrchRunListParams, OrchRunListResult, OrchTaskListParams, OrchTaskListResult,
    OrchTriggerListParams, OrchTriggerPollParams, OrchTriggerRemoveParams, OrchTriggerUpsertParams,
    OrchWorkerAbandonParams, OrchWorkerAbandonResult, OrchWorkerRetryParams, OrchWorkerRetryResult,
    OrchWorkerStopParams, OrchWorkerStopResult, RpcError,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::orchestration::events::flush_orch_updates;
use crate::orchestration::ops;
use crate::rpc::{DetailedFuture, Router};

pub(crate) fn register(router: &mut Router) {
    router.register(ORCH_RUN_LIST, "orch", |ctx, params| {
        Box::pin(run_list(ctx, params))
    });
    router.register(ORCH_RUN_GET, "orch", |ctx, params| {
        Box::pin(run_get(ctx, params))
    });
    router.register(ORCH_TASK_LIST, "orch", |ctx, params| {
        Box::pin(task_list(ctx, params))
    });
    router.register(ORCH_MESSAGE_LIST, "orch", |ctx, params| {
        Box::pin(message_list(ctx, params))
    });
    router.register_detailed(ORCH_WORKER_RETRY, "orch", worker_retry);
    router.register_detailed(ORCH_WORKER_STOP, "orch", worker_stop);
    router.register_detailed(ORCH_GATE_RESOLVE, "orch", gate_resolve);
    router.register_detailed(ORCH_WORKER_ABANDON, "orch", worker_abandon);
    router.register_detailed(ORCH_MESSAGE_REPLY, "orch", message_reply);
    router.register_detailed(ORCH_TRIGGER_LIST, "orch", trigger_list);
    router.register_detailed(ORCH_TRIGGER_UPSERT, "orch", trigger_upsert);
    router.register_detailed(ORCH_TRIGGER_REMOVE, "orch", trigger_remove);
    router.register_detailed(ORCH_TRIGGER_POLL, "orch", trigger_poll);
    router.register_detailed(ORCH_ATTENTION_LIST, "orch", attention_list);
    router.register_detailed(ORCH_ATTENTION_DISMISS, "orch", attention_dismiss);
}

fn message_reply(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchMessageReplyParams = parse(params).map_err(RpcError::from_code)?;
        let message = ops::reply(ctx.state(), params).await?;
        to_value(OrchMessageReplyResult { message }).map_err(RpcError::from_code)
    })
}

fn detailed_error(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.rpc_code(),
        message: message.into(),
        data: code,
    }
}

fn worker_stop(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchWorkerStopParams = parse(params).map_err(RpcError::from_code)?;
        let dispatch =
            ops::stop_worker(ctx.state(), &params.dispatch_id, &params.request_id).await?;
        to_value(OrchWorkerStopResult { dispatch }).map_err(RpcError::from_code)
    })
}

fn worker_retry(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchWorkerRetryParams = parse(params).map_err(RpcError::from_code)?;
        let dispatch =
            ops::retry_worker(ctx.state(), &params.dispatch_id, &params.request_id).await?;
        to_value(OrchWorkerRetryResult { dispatch }).map_err(RpcError::from_code)
    })
}

fn worker_abandon(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchWorkerAbandonParams = parse(params).map_err(RpcError::from_code)?;
        let dispatch =
            ops::abandon_worker(ctx.state(), &params.dispatch_id, &params.request_id).await?;
        to_value(OrchWorkerAbandonResult { dispatch }).map_err(RpcError::from_code)
    })
}

fn gate_resolve(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchGateResolveParams = parse(params).map_err(RpcError::from_code)?;
        let gate = ops::resolve_gate(
            ctx.state(),
            &params.gate_id,
            &params.resolution,
            &params.request_id,
        )
        .await?;
        to_value(OrchGateResolveResult { gate }).map_err(RpcError::from_code)
    })
}

async fn run_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: OrchRunListParams = parse(params)?;
    let state = ctx.state();
    flush_orch_updates(state).await;
    let runs = state
        .work
        .list_orch_runs()
        .map_err(|_| ErrorCode::Internal)?;
    to_value(OrchRunListResult { runs })
}

async fn run_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OrchRunGetParams = parse(params)?;
    let result = ops::run(ctx.state(), &params.run_id)
        .await
        .map_err(|error| error.code)?;
    to_value(result)
}

async fn task_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OrchTaskListParams = parse(params)?;
    let state = ctx.state();
    flush_orch_updates(state).await;
    let store = &state.work;
    if store
        .get_orch_run(&params.run_id)
        .map_err(|_| ErrorCode::Internal)?
        .is_none()
    {
        return Err(ErrorCode::NotFound);
    }
    let tasks = store
        .list_orch_tasks(&params.run_id, params.state)
        .map_err(|_| ErrorCode::Internal)?;
    to_value(OrchTaskListResult { tasks })
}

async fn message_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OrchMessageListParams = parse(params)?;
    let state = ctx.state();
    flush_orch_updates(state).await;
    let store = &state.work;
    if store
        .get_orch_run(&params.run_id)
        .map_err(|_| ErrorCode::Internal)?
        .is_none()
    {
        return Err(ErrorCode::NotFound);
    }
    // FIFO by insertion order (rowid), matching mailbox delivery order.
    let messages = store
        .list_orch_messages(&params.run_id, params.unread_only.unwrap_or(false))
        .map_err(|_| ErrorCode::Internal)?;
    to_value(OrchMessageListResult { messages })
}

fn trigger_list(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let _: OrchTriggerListParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger list params"))?;
        let state = ctx.state();
        let result = state.triggers.list().map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_upsert(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchTriggerUpsertParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger upsert params"))?;
        let state = ctx.state();
        let result = state.triggers.upsert(params).await.map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_remove(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchTriggerRemoveParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger remove params"))?;
        let state = ctx.state();
        let result = state
            .triggers
            .remove(&params.trigger_id)
            .map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_poll(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchTriggerPollParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger poll params"))?;
        let state = ctx.state();
        let result = state
            .triggers
            .poll(&params.trigger_id)
            .await
            .map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_value_error(code: ErrorCode) -> RpcError {
    let message = code.as_str().to_string();
    detailed_error(code, message)
}

/// `orch/attention.list`: persisted trigger/CI-fix result items for the
/// "Cần bạn" inbox (newest first, dismissed rows included with dismissed_ms).
fn attention_list(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let _: OrchAttentionListParams =
            parse(params).map_err(|code| detailed_error(code, "invalid attention list params"))?;
        let state = ctx.state();
        let items = windagent_orchestration::attention::list(
            &state.work,
            windagent_orchestration::attention::MAX_ATTENTION_ITEMS,
        )
        .map_err(|code| {
            let message = format!("attention list failed: {}", code.as_str());
            detailed_error(code, message)
        })?;
        to_value(OrchAttentionListResult { items })
            .map_err(|_| detailed_error(ErrorCode::Internal, "encode attention list"))
    })
}

/// `orch/attention.dismiss { item_id }`: idempotently dismisses one item.
fn attention_dismiss(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchAttentionDismissParams = parse(params)
            .map_err(|code| detailed_error(code, "invalid attention dismiss params"))?;
        let state = ctx.state();
        let dismissed_ms =
            windagent_orchestration::attention::dismiss(&state.work, &params.item_id).map_err(
                |code| {
                    let message = format!("attention dismiss failed: {}", code.as_str());
                    detailed_error(code, message)
                },
            )?;
        to_value(OrchAttentionDismissResult {
            item_id: params.item_id,
            dismissed_ms,
        })
        .map_err(|_| detailed_error(ErrorCode::Internal, "encode attention dismiss"))
    })
}

fn trigger_error(error: windagent_types::Failure) -> RpcError {
    detailed_error(error.code, error.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orch_group_registers_all_methods() {
        let mut router = Router::default();
        register(&mut router);
        let registered: Vec<&str> = router
            .entries
            .iter()
            .filter(|(_, entry)| entry.capability == "orch")
            .map(|(method, _)| *method)
            .collect();
        assert_eq!(registered.len(), 15);
        for method in [
            ORCH_RUN_LIST,
            ORCH_RUN_GET,
            ORCH_TASK_LIST,
            ORCH_WORKER_STOP,
            ORCH_WORKER_ABANDON,
            ORCH_WORKER_RETRY,
            ORCH_GATE_RESOLVE,
            ORCH_MESSAGE_REPLY,
            ORCH_MESSAGE_LIST,
            ORCH_TRIGGER_LIST,
            ORCH_TRIGGER_UPSERT,
            ORCH_TRIGGER_REMOVE,
            ORCH_TRIGGER_POLL,
            ORCH_ATTENTION_LIST,
            ORCH_ATTENTION_DISMISS,
        ] {
            assert!(registered.contains(&method), "{method} missing");
        }
    }
}
