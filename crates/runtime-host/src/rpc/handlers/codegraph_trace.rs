//! `codegraph/trace_*`: the recorder behind the code map's runtime view.

use std::sync::Arc;

use serde_json::Value;
use windagent_host_sessions::code::{record_traces, traces};
use windagent_protocol::v3::{
    CODEGRAPH_TRACE_CONTROL, CODEGRAPH_TRACE_GET, CODEGRAPH_TRACE_LIST,
    CodegraphTraceControlParams, CodegraphTraceControlResult, CodegraphTraceGetParams,
    CodegraphTraceListParams, CodegraphTraceListResult,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::rpc::Router;

pub(crate) fn register(router: &mut Router) {
    router.register(CODEGRAPH_TRACE_CONTROL, "codegraph", |ctx, params| {
        Box::pin(control(ctx, params))
    });
    router.register(CODEGRAPH_TRACE_LIST, "codegraph", |ctx, params| {
        Box::pin(list(ctx, params))
    });
    router.register(CODEGRAPH_TRACE_GET, "codegraph", |ctx, params| {
        Box::pin(get(ctx, params))
    });
}

async fn control(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphTraceControlParams = parse(params)?;
    to_value(CodegraphTraceControlResult {
        enabled: record_traces(params.enabled),
    })
}

async fn list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CodegraphTraceListParams = parse(params)?;
    to_value(CodegraphTraceListResult { traces: traces() })
}

async fn get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphTraceGetParams = parse(params)?;
    to_value(
        crate::workspace::graph::trace(ctx.state(), &params.trace_id, params.workspace_id.as_ref())
            .await?,
    )
}
