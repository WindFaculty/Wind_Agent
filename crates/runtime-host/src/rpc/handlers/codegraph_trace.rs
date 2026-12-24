//! `codegraph/trace_*`: the recorder behind the code map's runtime view.

use std::sync::Arc;

use serde_json::Value;
use windagent_platform::trace::{GLOBAL, TraceSpan, TraceSummary};
use windagent_protocol::v3::{
    CODEGRAPH_TRACE_CONTROL, CODEGRAPH_TRACE_GET, CODEGRAPH_TRACE_LIST,
    CodegraphTraceControlParams, CodegraphTraceControlResult, CodegraphTraceGetParams,
    CodegraphTraceGetResult, CodegraphTraceListParams, CodegraphTraceListResult, ErrorCode,
    GraphTraceSpan, GraphTraceSummary,
};

use super::{HandlerResult, HostContext, parse, require_workspace, to_value};
use crate::codegraph::handler_node;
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

fn trace_summary(summary: TraceSummary) -> GraphTraceSummary {
    GraphTraceSummary {
        trace_id: summary.trace_id,
        name: summary.name,
        started_ms: summary.started_ms,
        duration_us: summary.duration_us,
        spans: summary.spans,
        dropped_spans: summary.dropped_spans,
        error: summary.error,
    }
}

fn trace_span(span: TraceSpan) -> GraphTraceSpan {
    GraphTraceSpan {
        span_id: span.span_id,
        parent_id: span.parent_id,
        name: span.name,
        category: span.category,
        start_us: span.start_us,
        duration_us: span.duration_us,
        error: span.error,
        node: None,
    }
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
        traces: GLOBAL.summaries().into_iter().map(trace_summary).collect(),
    })
}

async fn get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphTraceGetParams = parse(params)?;
    let (summary, spans) = GLOBAL.trace(&params.trace_id).ok_or(ErrorCode::NotFound)?;
    let summary = trace_summary(summary);
    let mut spans: Vec<GraphTraceSpan> = spans.into_iter().map(trace_span).collect();
    if let Some(workspace_id) = &params.workspace_id {
        let actor = require_workspace(ctx.state(), workspace_id).await?;
        let view = ctx.state().codegraph.index(&actor).sync().await;
        for span in spans.iter_mut().filter(|span| span.category == "rpc") {
            span.node = handler_node(&view.graph, &span.name);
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
