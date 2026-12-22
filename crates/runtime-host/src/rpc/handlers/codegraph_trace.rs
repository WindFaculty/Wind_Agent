//! `codegraph/trace_*`: the recorder behind the code map's runtime view.

use std::sync::Arc;

use serde_json::Value;
use windagent_platform::trace::GLOBAL;
use windagent_protocol::v3::{
    CODEGRAPH_TRACE_CONTROL, CODEGRAPH_TRACE_GET, CODEGRAPH_TRACE_LIST,
    CodegraphTraceControlParams, CodegraphTraceControlResult, CodegraphTraceGetParams,
    CodegraphTraceGetResult, CodegraphTraceListParams, CodegraphTraceListResult, ErrorCode,
    GraphNodeRef, WorkspaceId,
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
    GLOBAL.set_enabled(params.enabled);
    to_value(CodegraphTraceControlResult {
        enabled: GLOBAL.enabled(),
    })
}

async fn list(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: CodegraphTraceListParams = parse(params)?;
    to_value(CodegraphTraceListResult {
        traces: GLOBAL.summaries(),
    })
}

async fn get(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphTraceGetParams = parse(params)?;
    let (summary, mut spans) = GLOBAL.trace(&params.trace_id).ok_or(ErrorCode::NotFound)?;
    if let Some(workspace_id) = &params.workspace_id {
        for span in spans.iter_mut().filter(|span| span.category == "rpc") {
            span.node = resolve_node(&span.name, workspace_id);
        }
    }
    let build = match option_env!("WINDAGENT_BUILD_COMMIT") {
        Some(commit) => format!("{}+{commit}", env!("CARGO_PKG_VERSION")),
        None => env!("CARGO_PKG_VERSION").to_string(),
    };
    to_value(CodegraphTraceGetResult {
        summary,
        build,
        spans,
    })
}

/// The handler symbol of an RPC method, once the code graph is merged here.
fn resolve_node(_method: &str, _workspace_id: &WorkspaceId) -> Option<GraphNodeRef> {
    None
}
