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

use serde_json::{Value, json};
use windagent_protocol::v3::{
    ErrorCode, ORCH_ATTENTION_DISMISS, ORCH_ATTENTION_LIST, ORCH_GATE_RESOLVE, ORCH_MESSAGE_LIST,
    ORCH_MESSAGE_REPLY, ORCH_RUN_GET, ORCH_RUN_LIST, ORCH_TASK_LIST, ORCH_TRIGGER_LIST,
    ORCH_TRIGGER_POLL, ORCH_TRIGGER_REMOVE, ORCH_TRIGGER_UPSERT, ORCH_WORKER_ABANDON,
    ORCH_WORKER_RETRY, ORCH_WORKER_STOP, OrchAttentionDismissParams, OrchAttentionDismissResult,
    OrchAttentionListParams, OrchAttentionListResult, OrchGateResolveParams, OrchGateResolveResult,
    OrchMessageListParams, OrchMessageListResult, OrchMessageReplyParams, OrchMessageReplyResult,
    OrchRunGetParams, OrchRunGetResult, OrchRunListParams, OrchRunListResult, OrchTaskListParams,
    OrchTaskListResult, OrchTriggerListParams, OrchTriggerPollParams, OrchTriggerRemoveParams,
    OrchTriggerUpsertParams, OrchWorkerAbandonParams, OrchWorkerAbandonResult,
    OrchWorkerRetryParams, OrchWorkerRetryResult, OrchWorkerStopParams, OrchWorkerStopResult,
    RpcError, SafeU64,
};
use windagent_store::eventlog::now_ms;

use super::{HandlerResult, HostContext, parse, to_value};
use crate::orchestration::commands;
use crate::orchestration::events::flush_orch_updates;
use crate::orchestration::lifecycle::{
    self, AbandonDispatchRequest, LifecycleError, RetryDispatchRequest, with_receipt,
};
use crate::orchestration::mailbox::run_mailbox;
use crate::rpc::{DetailedFuture, Router};
use crate::work::orchestration::touch_orch_run_row;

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

/// `orch/message.reply { message_id, body, request_id, decision? }`: the
/// desktop client answers as the human (`approver = human`, `from = human`).
/// Approval mails require a structured `decision`; question mails refuse it.
fn message_reply(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchMessageReplyParams = parse(params).map_err(|code| {
            let message = format!("invalid params: {code:?}");
            detailed_error(code, message)
        })?;
        let request_id = params.request_id.clone();
        let now = SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0));
        let state = ctx.state();
        let answer =
            crate::orchestration::approvals::human_reply_rpc(state, &request_id, params, now)
                .await
                .map_err(|error| detailed_error(*error.code, error.message))?;
        flush_orch_updates(state).await;
        to_value(OrchMessageReplyResult { message: answer })
            .map_err(|_| detailed_error(ErrorCode::Internal, "encode reply result"))
    })
}

fn detailed_error(code: ErrorCode, message: impl Into<String>) -> RpcError {
    RpcError {
        code: code.rpc_code(),
        message: message.into(),
        data: code,
    }
}

fn lifecycle_error(error: LifecycleError) -> RpcError {
    let LifecycleError { code, message } = error;
    RpcError {
        code: code.rpc_code(),
        message,
        data: *code,
    }
}

fn worker_stop(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchWorkerStopParams = parse(params).map_err(|code| {
            let message = format!("invalid params: {code:?}");
            detailed_error(code, message)
        })?;
        if params.request_id.trim().is_empty() {
            return Err(detailed_error(
                ErrorCode::InvalidParams,
                "request_id must not be empty",
            ));
        }
        let state = ctx.state();
        let result = crate::orchestration::workers::stop_dispatch_rpc(
            state,
            &params.dispatch_id,
            &params.request_id,
        )
        .await;
        if result.is_ok() {
            state.orchestration_tokens.remove(&params.dispatch_id);
        }
        flush_orch_updates(state).await;
        match result {
            Ok(dispatch) => {
                state
                    .orchestration_wake
                    .notify_mailbox(&run_mailbox(&dispatch.run_id));
                to_value(OrchWorkerStopResult { dispatch }).map_err(|code| {
                    let message = code.as_str().to_string();
                    detailed_error(code, message)
                })
            }
            Err(error) => Err(RpcError {
                code: error.code().rpc_code(),
                message: error.message,
                data: *error.code,
            }),
        }
    })
}

fn worker_retry(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(worker_retry_inner(ctx, params))
}

fn worker_abandon(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(worker_abandon_inner(ctx, params))
}

/// `orch/worker.abandon { dispatch_id, request_id }`: fences a worker left in
/// `start_unknown`/`stop_unknown` after a host restart (DES-ORCH-008) through
/// the receipted `lifecycle::abandon_dispatch` path.
async fn worker_abandon_inner(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: OrchWorkerAbandonParams = serde_json::from_value(params)
        .map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
    if params.request_id.trim().is_empty() {
        return Err(detailed_error(
            ErrorCode::InvalidParams,
            "request_id must not be empty",
        ));
    }
    let state = ctx.state();
    if !state.settings_snapshot().effective_orchestration_enabled() {
        return Err(detailed_error(
            ErrorCode::PolicyDenied,
            "orchestration đang tắt (orchestration.enabled=false)".to_string(),
        ));
    }
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    let now = SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0));
    let request = AbandonDispatchRequest {
        method: "orch/worker.abandon".to_string(),
        request_id: params.request_id.clone(),
        dispatch_id: params.dispatch_id.clone(),
    };
    let outcome = lifecycle::abandon_dispatch(state.scheduler.store(), &request, threshold, now)
        .map_err(lifecycle_error)?;
    crate::orchestration::limits::cleanup_worker_target(
        state.as_ref(),
        params.dispatch_id.as_str(),
    );
    state.orchestration_tokens.remove(&params.dispatch_id);
    crate::orchestration::approvals::cancel_pending_for_dispatch(
        state,
        &outcome.result.dispatch.id,
        "worker abandoned",
        now,
    )
    .await;
    state
        .orchestration_wake
        .notify_message(&outcome.result.status);
    if let Some(message) = &outcome.result.escalation {
        state.orchestration_wake.notify_message(message);
    }
    if let Some(message) = &outcome.result.stuck {
        state.orchestration_wake.notify_message(message);
    }
    flush_orch_updates(state).await;
    to_value(OrchWorkerAbandonResult {
        dispatch: outcome.result.dispatch,
    })
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

/// `orch/worker.retry { dispatch_id, request_id }`: retries a `failed`
/// dispatch whose task is `ready` through the PH05 `retry_dispatch` receipt
/// path (method `orch/worker.retry`, keyed by the client `request_id`).
async fn worker_retry_inner(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: OrchWorkerRetryParams = serde_json::from_value(params)
        .map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
    let state = ctx.state();
    if !state.settings_snapshot().effective_orchestration_enabled() {
        return Err(detailed_error(
            ErrorCode::PolicyDenied,
            "orchestration đang tắt (orchestration.enabled=false)".to_string(),
        ));
    }
    let store = state.scheduler.store();
    let now = SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0));
    let request = RetryDispatchRequest {
        method: "orch/worker.retry".to_string(),
        request_id: params.request_id.clone(),
        dispatch_id: params.dispatch_id.clone(),
        worktree_id: None,
        isolation: None,
    };
    let (outcome, token) =
        lifecycle::retry_dispatch_issued(store, &request, now).map_err(lifecycle_error)?;
    if let Some(token) = token {
        state
            .orchestration_tokens
            .store(outcome.result.dispatch.id.clone(), token);
    }
    // A replayed receipt changed nothing; skip the run touch and worker launch
    // so no extra `orch/update` is emitted for an idempotent retry.
    if !outcome.replayed {
        let _ =
            store.with_conn(|conn| touch_orch_run_row(conn, &outcome.result.dispatch.run_id, now));
        let parent = outcome
            .result
            .dispatch
            .retry_of
            .as_ref()
            .and_then(|previous| state.orchestration_workers.parent_of(previous));
        crate::orchestration::workers::enqueue(state, outcome.result.dispatch.id.clone(), parent);
        state
            .orchestration_wake
            .notify_mailbox(&run_mailbox(&outcome.result.dispatch.run_id));
    }
    flush_orch_updates(state).await;
    to_value(OrchWorkerRetryResult {
        dispatch: outcome.result.dispatch,
    })
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

fn gate_resolve(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(gate_resolve_inner(ctx, params))
}

/// `orch/gate.resolve { gate_id, resolution, request_id }`: resolves a
/// decision gate from the "Cần bạn" inbox (PH15). The first resolution wins
/// (`resolve_gate_tx`: same answer is idempotent, a different answer is
/// `answer_conflict`), wrapped in a receipt on `(run_id, "orch/gate.resolve",
/// request_id)` so retries return the stored gate without emitting updates.
async fn gate_resolve_inner(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: OrchGateResolveParams = serde_json::from_value(params)
        .map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
    let resolution = params.resolution.trim().to_string();
    if resolution.is_empty() {
        return Err(detailed_error(
            ErrorCode::InvalidParams,
            "resolution must not be empty".to_string(),
        ));
    }
    if params.request_id.trim().is_empty() {
        return Err(detailed_error(
            ErrorCode::InvalidParams,
            "request_id must not be empty".to_string(),
        ));
    }
    let state = ctx.state();
    if !state.settings_snapshot().effective_orchestration_enabled() {
        return Err(detailed_error(
            ErrorCode::PolicyDenied,
            "orchestration đang tắt (orchestration.enabled=false)".to_string(),
        ));
    }
    let store = state.scheduler.store();
    let now = SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0));
    let gate = store
        .get_orch_gate(&params.gate_id)
        .map_err(|error| detailed_error(ErrorCode::Internal, error.to_string()))?
        .ok_or_else(|| {
            detailed_error(
                ErrorCode::NotFound,
                format!("gate {} not found", params.gate_id),
            )
        })?;
    let run_id = gate.run_id;
    let payload = json!({
        "gate_id": params.gate_id.as_str(),
        "resolution": resolution,
    });
    let outcome = store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            match with_receipt(
                &tx,
                "orch/gate.resolve",
                &params.request_id,
                &run_id,
                &payload,
                now,
                |tx| commands::resolve_gate_tx(tx, &params.gate_id, &resolution, now),
            ) {
                Ok(receipt) => {
                    tx.commit()?;
                    Ok(Ok(receipt))
                }
                Err(error) => Ok(Err(error)),
            }
        })
        .map_err(|error| detailed_error(ErrorCode::Internal, error.to_string()))?
        .map_err(lifecycle_error)?;
    if !outcome.replayed {
        let _ = lifecycle::detect_stuck(store, &run_id, now);
    }
    flush_orch_updates(state).await;
    to_value(OrchGateResolveResult {
        gate: outcome.result,
    })
    .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

async fn run_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: OrchRunListParams = parse(params)?;
    let state = ctx.state();
    flush_orch_updates(state).await;
    let runs = state
        .scheduler
        .store()
        .list_orch_runs()
        .map_err(|_| ErrorCode::Internal)?;
    to_value(OrchRunListResult { runs })
}

async fn run_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OrchRunGetParams = parse(params)?;
    let state = ctx.state();
    flush_orch_updates(state).await;
    let store = state.scheduler.store();
    let run = store
        .get_orch_run(&params.run_id)
        .map_err(|_| ErrorCode::Internal)?
        .ok_or(ErrorCode::NotFound)?;
    let tasks = store
        .list_orch_tasks(&params.run_id, None)
        .map_err(|_| ErrorCode::Internal)?;
    let dispatches = store
        .list_orch_dispatches(&params.run_id)
        .map_err(|_| ErrorCode::Internal)?;
    let gates = store
        .list_orch_gates(&params.run_id)
        .map_err(|_| ErrorCode::Internal)?;
    to_value(OrchRunGetResult {
        run,
        tasks,
        dispatches,
        gates,
    })
}

async fn task_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: OrchTaskListParams = parse(params)?;
    let state = ctx.state();
    flush_orch_updates(state).await;
    let store = state.scheduler.store();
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
    let store = state.scheduler.store();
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
        let result = crate::scheduler::trigger::list(state).map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_upsert(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchTriggerUpsertParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger upsert params"))?;
        let state = ctx.state();
        let result = crate::scheduler::trigger::upsert(state, params)
            .await
            .map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_remove(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchTriggerRemoveParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger remove params"))?;
        let state = ctx.state();
        let result =
            crate::scheduler::trigger::remove(state, &params.trigger_id).map_err(trigger_error)?;
        to_value(result).map_err(trigger_value_error)
    })
}

fn trigger_poll(ctx: Arc<HostContext>, params: Value) -> DetailedFuture {
    Box::pin(async move {
        let params: OrchTriggerPollParams =
            parse(params).map_err(|code| detailed_error(code, "invalid trigger poll params"))?;
        let state = ctx.state();
        if !state.settings_snapshot().effective_triggers_enabled() {
            return Err(detailed_error(
                ErrorCode::PolicyDenied,
                "triggers đang tắt (orchestration.triggers.enabled=false)",
            ));
        }
        let result = crate::scheduler::trigger::poll(state, &params.trigger_id)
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
        let items = crate::work::attention::list(
            state.scheduler.store(),
            crate::work::attention::MAX_ATTENTION_ITEMS,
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
            crate::work::attention::dismiss(state.scheduler.store(), &params.item_id).map_err(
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

fn trigger_error(error: String) -> RpcError {
    let (code_name, message) = match error.split_once(": ") {
        Some((code, message)) => (code, message.to_string()),
        None => ("internal", error),
    };
    let code = match code_name {
        "invalid_params" => ErrorCode::InvalidParams,
        "not_found" => ErrorCode::NotFound,
        "policy_denied" => ErrorCode::PolicyDenied,
        "lifecycle_conflict" => ErrorCode::LifecycleConflict,
        "request_conflict" => ErrorCode::RequestConflict,
        "stale_dispatch" => ErrorCode::StaleDispatch,
        _ => ErrorCode::Internal,
    };
    detailed_error(code, message)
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
