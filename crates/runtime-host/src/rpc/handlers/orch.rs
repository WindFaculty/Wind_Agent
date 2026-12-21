//! `orch/*` RPC handlers (DOC-AUTO-004 · TASK-ORCH-002/007).
//!
//! PH07 implements the read-only RPCs (`orch/run.list`, `orch/run.get`,
//! `orch/task.list`, `orch/message.list`). The action RPCs stay stubs until
//! PH05/PH09/PH14/PH15.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, ORCH_GATE_RESOLVE, ORCH_MESSAGE_LIST, ORCH_MESSAGE_REPLY, ORCH_RUN_GET,
    ORCH_RUN_LIST, ORCH_TASK_LIST, ORCH_WORKER_ABANDON, ORCH_WORKER_RETRY, ORCH_WORKER_STOP,
    OrchMessageListParams, OrchMessageListResult, OrchRunGetParams, OrchRunGetResult,
    OrchRunListParams, OrchRunListResult, OrchTaskListParams, OrchTaskListResult, RpcError,
};

use super::{HandlerResult, HostContext, parse, to_value};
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
    // TODO(PH05/PH09/PH14/PH15): action RPCs stay stubs for now.
    router.register_detailed(ORCH_WORKER_STOP, "orch", not_implemented);
    router.register_detailed(ORCH_WORKER_ABANDON, "orch", not_implemented);
    router.register_detailed(ORCH_WORKER_RETRY, "orch", not_implemented);
    router.register_detailed(ORCH_GATE_RESOLVE, "orch", not_implemented);
    router.register_detailed(ORCH_MESSAGE_REPLY, "orch", not_implemented);
}

fn not_implemented(_ctx: Arc<HostContext>, _params: Value) -> DetailedFuture {
    Box::pin(async {
        Err(RpcError {
            code: ErrorCode::Internal.rpc_code(),
            message: "Not implemented: orchestration action RPCs land in a later phase."
                .to_string(),
            data: ErrorCode::Internal,
        })
    })
}

async fn run_list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: OrchRunListParams = parse(params)?;
    let state = ctx.state();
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
        .list_orch_messages_fifo(&params.run_id, params.unread_only.unwrap_or(false))
        .map_err(|_| ErrorCode::Internal)?;
    to_value(OrchMessageListResult { messages })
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
        assert_eq!(registered.len(), 9);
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
        ] {
            assert!(registered.contains(&method), "{method} missing");
        }
    }
}
