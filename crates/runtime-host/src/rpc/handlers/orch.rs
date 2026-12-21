//! `orch/*` RPC handlers (DOC-AUTO-004 · TASK-ORCH-002 / rev 2).
//!
//! PH02 registers the `orch` capability group with `not implemented` stubs so
//! the host router still covers every advertised capability; the real handlers
//! land with the store and lifecycle in later phases.

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, ORCH_GATE_RESOLVE, ORCH_MESSAGE_LIST, ORCH_MESSAGE_REPLY, ORCH_RUN_GET,
    ORCH_RUN_LIST, ORCH_TASK_LIST, ORCH_WORKER_ABANDON, ORCH_WORKER_RETRY, ORCH_WORKER_STOP,
    RpcError,
};

use super::HostContext;
use crate::rpc::{DetailedFuture, Router};

pub(crate) fn register(router: &mut Router) {
    // TODO(PH04): hiện thực orch/run.list.
    router.register_detailed(ORCH_RUN_LIST, "orch", not_implemented);
    // TODO(PH05): hiện thực orch/run.get.
    router.register_detailed(ORCH_RUN_GET, "orch", not_implemented);
    // TODO(PH04): hiện thực orch/task.list.
    router.register_detailed(ORCH_TASK_LIST, "orch", not_implemented);
    // TODO(PH05): hiện thực orch/worker.stop.
    router.register_detailed(ORCH_WORKER_STOP, "orch", not_implemented);
    // TODO(PH05): hiện thực orch/worker.abandon.
    router.register_detailed(ORCH_WORKER_ABANDON, "orch", not_implemented);
    // TODO(PH05): hiện thực orch/worker.retry.
    router.register_detailed(ORCH_WORKER_RETRY, "orch", not_implemented);
    // TODO(PH05): hiện thực orch/gate.resolve.
    router.register_detailed(ORCH_GATE_RESOLVE, "orch", not_implemented);
    // TODO(PH06): hiện thực orch/message.reply.
    router.register_detailed(ORCH_MESSAGE_REPLY, "orch", not_implemented);
    // TODO(PH06): hiện thực orch/message.list.
    router.register_detailed(ORCH_MESSAGE_LIST, "orch", not_implemented);
}

fn not_implemented(_ctx: Arc<HostContext>, _params: Value) -> DetailedFuture {
    Box::pin(async {
        Err(RpcError {
            code: ErrorCode::Internal.rpc_code(),
            message: "Not implemented: orchestration handlers land in a later phase.".to_string(),
            data: ErrorCode::Internal,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orch_group_registers_all_methods_as_stubs() {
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
