//! What a client asks the graph. Every question but the state first waits for
//! the changes made before it.

use std::collections::HashSet;
use std::sync::Arc;

use windagent_code_api::{
    CodegraphFlowParams, CodegraphFlowResult, CodegraphImpactParams, CodegraphImpactResult,
    CodegraphInspectParams, CodegraphInspectResult, CodegraphMapParams, CodegraphMapResult,
    CodegraphNeighborsParams, CodegraphNeighborsResult, CodegraphSearchParams,
    CodegraphSearchResult, CodegraphStatusResult, CodegraphTraceGetResult, GraphTraceSpan,
    GraphTraceSummary,
};
use windagent_codegraph::query::{self, QueryError};
use windagent_platform::trace::{GLOBAL, TraceSpan, TraceSummary};
use windagent_types::SafeU64;

use super::{CodegraphService, GraphOwner, handler_node, observed};

fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

impl CodegraphService {
    /// Never waits for indexing: progress is published as it happens.
    pub fn status(&self, owner: &Arc<impl GraphOwner>) -> CodegraphStatusResult {
        let view = self.index(owner).view();
        CodegraphStatusResult {
            state: view.state,
            snapshot: safe(view.snapshot),
            languages: view.graph.stats.clone(),
            edges: safe(view.graph.edges.len() as u64),
            skipped: view.skipped.as_ref().clone(),
            skipped_total: safe(view.skipped_total),
            last_index_ms: safe(view.last_index_ms),
            semantic: view.semantic,
            semantic_files: safe(view.semantic_files),
            trace_enabled: GLOBAL.enabled(),
            message: view.message,
        }
    }

    pub async fn map(
        &self,
        owner: &Arc<impl GraphOwner>,
        params: &CodegraphMapParams,
    ) -> Result<CodegraphMapResult, QueryError> {
        let view = self.index(owner).sync().await;
        query::map(&view.graph, safe(view.snapshot), params)
    }

    pub async fn search(
        &self,
        owner: &Arc<impl GraphOwner>,
        params: &CodegraphSearchParams,
    ) -> Result<CodegraphSearchResult, QueryError> {
        let view = self.index(owner).sync().await;
        query::search(&view.graph, safe(view.snapshot), params)
    }

    pub async fn inspect(
        &self,
        owner: &Arc<impl GraphOwner>,
        params: &CodegraphInspectParams,
    ) -> Result<CodegraphInspectResult, QueryError> {
        let view = self.index(owner).sync().await;
        let observed = observed(&view.graph);
        query::inspect(&view.graph, safe(view.snapshot), params, &observed)
    }

    pub async fn neighbors(
        &self,
        owner: &Arc<impl GraphOwner>,
        params: &CodegraphNeighborsParams,
    ) -> Result<CodegraphNeighborsResult, QueryError> {
        let view = self.index(owner).sync().await;
        let observed = observed(&view.graph);
        query::neighbors(&view.graph, safe(view.snapshot), params, &observed)
    }

    pub async fn flow(
        &self,
        owner: &Arc<impl GraphOwner>,
        params: &CodegraphFlowParams,
    ) -> Result<CodegraphFlowResult, QueryError> {
        let view = self.index(owner).sync().await;
        let observed = observed(&view.graph);
        query::flow(&view.graph, safe(view.snapshot), params, &observed)
    }

    pub async fn impact(
        &self,
        owner: &Arc<impl GraphOwner>,
        params: &CodegraphImpactParams,
    ) -> Result<CodegraphImpactResult, QueryError> {
        let view = self.index(owner).sync().await;
        query::impact(&view.graph, safe(view.snapshot), params)
    }

    /// The impact of `changed`, less the files the graph does not know.
    pub async fn impact_of_changes(
        &self,
        owner: &Arc<impl GraphOwner>,
        mut params: CodegraphImpactParams,
        changed: Vec<String>,
    ) -> Result<CodegraphImpactResult, QueryError> {
        let view = self.index(owner).sync().await;
        let indexed: HashSet<&str> = view.graph.files.iter().map(|f| f.path.as_str()).collect();
        params.targets = changed
            .into_iter()
            .filter(|path| indexed.contains(path.as_str()))
            .collect();
        query::impact(&view.graph, safe(view.snapshot), &params)
    }

    /// One recorded trace. With a workspace, its request spans name the code
    /// that answered them.
    pub async fn trace(
        &self,
        owner: Option<&Arc<impl GraphOwner>>,
        trace_id: &str,
        build: String,
    ) -> Option<CodegraphTraceGetResult> {
        let (summary, spans) = GLOBAL.trace(trace_id)?;
        let mut spans: Vec<GraphTraceSpan> = spans.into_iter().map(trace_span).collect();
        if let Some(owner) = owner {
            let view = self.index(owner).sync().await;
            for span in spans.iter_mut().filter(|span| span.category == "rpc") {
                span.node = handler_node(&view.graph, &span.name);
            }
        }
        Some(CodegraphTraceGetResult {
            summary: trace_summary(summary),
            build,
            spans,
        })
    }
}

#[must_use]
pub fn traces() -> Vec<GraphTraceSummary> {
    GLOBAL.summaries().into_iter().map(trace_summary).collect()
}

/// Turns the recorder on or off and answers whether it is on.
pub fn record_traces(enabled: bool) -> bool {
    GLOBAL.set_enabled(enabled);
    GLOBAL.enabled()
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
