//! `code.*`: the workspace code graph, runtime traces and language servers.

use std::sync::Arc;

use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::code::{
    GraphControlFrame, GraphEdge, GraphFile, GraphFileLink, GraphFlow, GraphFlowParams,
    GraphFlowResult, GraphFlowStep, GraphImpact, GraphImpactItem, GraphImpactParams,
    GraphImpactResult, GraphInspect, GraphInspectParams, GraphInspectResult, GraphLanguageStats,
    GraphMap, GraphMapParams, GraphMapResult, GraphNeighbors, GraphNeighborsParams,
    GraphNeighborsResult, GraphNodeRef, GraphRefresh, GraphRefreshResult, GraphSearch,
    GraphSearchHit, GraphSearchParams, GraphSearchResult, GraphSkippedFile, GraphStatus,
    GraphStatusResult, GraphSymbol, GraphWorkspaceParams, LspArtifact, LspInstall,
    LspInstallParams, LspInstallResult, TraceControl, TraceControlParams, TraceControlResult,
    TraceGet, TraceGetParams, TraceGetResult, TraceList, TraceListResult, TraceSpan, TraceSummary,
};
use windagent_api_v4::value::{JobAccepted, TraceId};
use windagent_code_api::QueryError;
use windagent_platform::trace;
use windagent_rpc::{Call, Router};

use super::{Bridge, Result, convert, error};
use windagent_host_sessions::code::{record_traces, traces};
use windagent_host_sessions::sessions::WorkspaceActor;
use windagent_host_sessions::workspace::graph;

pub fn register(router: &mut Router<Bridge>) {
    router
        .handle::<GraphStatus, _, _>(|bridge, params| async move { status(&bridge, params).await });
    router.handle::<GraphMap, _, _>(|bridge, params| async move { map(&bridge, params).await });
    router
        .handle::<GraphSearch, _, _>(|bridge, params| async move { search(&bridge, params).await });
    router.handle::<GraphInspect, _, _>(
        |bridge, params| async move { inspect(&bridge, params).await },
    );
    router.handle::<GraphNeighbors, _, _>(|bridge, params| async move {
        neighbors(&bridge, params).await
    });
    router.handle::<GraphFlow, _, _>(|bridge, params| async move { flow(&bridge, params).await });
    router
        .handle::<GraphImpact, _, _>(|bridge, params| async move { impact(&bridge, params).await });
    router.handle::<GraphRefresh, _, _>(
        |bridge, params| async move { refresh(&bridge, params).await },
    );
    router.handle::<TraceControl, _, _>(|_, params| async move { Ok(trace_control(&params)) });
    router.handle::<TraceList, _, _>(|_, _| async move { Ok(trace_list()) });
    router
        .handle::<TraceGet, _, _>(|bridge, params| async move { trace_get(&bridge, params).await });
    router.handle::<LspInstall, _, _>(|bridge, params| async move {
        lsp_install(&bridge, params).await
    });
}

/// Records each call as the root of a trace. The code map's own polling would
/// bury everything else.
pub fn traced(method: &'static str, call: Call) -> Call {
    if method == "code.graph.status" || method.starts_with("code.trace.") {
        return call;
    }
    Box::pin(async move {
        let span = trace::span(method, "rpc");
        let reply = span.scope(call).await;
        span.finish(reply.is_ok());
        reply
    })
}

fn workspace_id(id: &windagent_api_v4::value::WorkspaceId) -> windagent_types::WorkspaceId {
    windagent_types::WorkspaceId::from(id.0.clone())
}

fn domain_limit(value: Option<u32>) -> Option<windagent_types::SafeU64> {
    value.map(|value| windagent_types::SafeU64::saturating(u64::from(value)))
}

fn u32_of(value: windagent_types::SafeU64) -> u32 {
    u32::try_from(value.get()).unwrap_or(u32::MAX)
}

async fn owner(bridge: &Bridge, id: &windagent_types::WorkspaceId) -> Result<Arc<WorkspaceActor>> {
    bridge
        .state
        .open_workspace(id)
        .await
        .map_err(error::from_code)
}

/// The graph words its errors for models, in English; users read Vietnamese.
fn readable(error: QueryError) -> ApiError {
    let message = match error {
        QueryError::UnknownTarget {
            target,
            suggestions,
        } => {
            let mut text = format!("Không tìm thấy đối tượng trong đồ thị mã `{target}`");
            if !suggestions.is_empty() {
                text.push_str(". Có phải ý bạn: ");
                text.push_str(&suggestions.join(", "));
            }
            return ApiError::new(ErrorCode::InvalidParams, text);
        }
        QueryError::InvalidParams(message) => message,
        QueryError::Unavailable(reason) => return error::service_unavailable("code", &reason),
    };
    match message.as_str() {
        "query is empty" => {
            return error::invalid("query", "Chuỗi tìm kiếm không được để trống.");
        }
        "entry must be a symbol id" => {
            return error::invalid("entry", "entry phải là mã ký hiệu trong đồ thị mã.");
        }
        "limit must be at least 1" => {
            return error::invalid("limit", "limit phải ít nhất là 1.");
        }
        _ => {}
    }
    for field in ["depth", "limit"] {
        let prefix = format!("{field} must be between 1 and ");
        if let Some(rest) = message.strip_prefix(&prefix) {
            let end = rest.trim_end_matches('.');
            return error::invalid(field, &format!("{field} phải từ 1 đến {end}."));
        }
    }
    ApiError::new(ErrorCode::InvalidParams, message)
}

fn node_ref(node: windagent_code_api::graph::GraphNodeRef) -> GraphNodeRef {
    GraphNodeRef {
        file: node.file,
        symbol_id: node.symbol_id,
        name: node.name,
        line: convert::num(node.line),
    }
}

fn edge(edge: windagent_code_api::graph::GraphEdge) -> GraphEdge {
    GraphEdge {
        from: node_ref(edge.from),
        to: node_ref(edge.to),
        kind: convert::graph_edge_kind(edge.kind),
        status: convert::graph_edge_status(edge.status),
        basis: convert::graph_edge_basis(edge.basis),
        line: convert::num(edge.line),
        snippet: edge.snippet,
        observed: edge.observed,
    }
}

fn symbol(symbol: windagent_code_api::graph::GraphSymbol) -> GraphSymbol {
    GraphSymbol {
        id: symbol.id,
        name: symbol.name,
        owner: symbol.owner,
        kind: convert::graph_symbol_kind(symbol.kind),
        start_line: convert::num(symbol.start_line),
        end_line: convert::num(symbol.end_line),
        signature: symbol.signature,
        exported: symbol.exported,
        is_test: symbol.is_test,
    }
}

fn file(file: windagent_code_api::graph::GraphFile) -> GraphFile {
    GraphFile {
        path: file.path,
        language: convert::graph_language(file.language),
        boundary: convert::graph_boundary(file.boundary),
        lines: convert::num(file.lines),
        symbols: convert::num(file.symbols),
        partial: file.partial,
    }
}

fn language_stats(stats: windagent_code_api::graph::GraphLanguageStats) -> GraphLanguageStats {
    GraphLanguageStats {
        language: convert::graph_language(stats.language),
        files: convert::num(stats.files),
        symbols: convert::num(stats.symbols),
        calls: convert::num(stats.calls),
        resolved: convert::num(stats.resolved),
        ambiguous: convert::num(stats.ambiguous),
        external: convert::num(stats.external),
    }
}

async fn status(bridge: &Bridge, params: GraphWorkspaceParams) -> Result<GraphStatusResult> {
    let owner = owner(bridge, &workspace_id(&params.workspace_id)).await?;
    let result = bridge
        .state
        .code
        .status(&owner.workspace)
        .await
        .map_err(readable)?;
    Ok(GraphStatusResult {
        state: convert::graph_state(result.state),
        snapshot: convert::num(result.snapshot),
        languages: result.languages.into_iter().map(language_stats).collect(),
        edges: convert::num(result.edges),
        skipped: result
            .skipped
            .into_iter()
            .map(|skipped| GraphSkippedFile {
                path: skipped.path,
                reason: skipped.reason,
            })
            .collect(),
        skipped_total: convert::num(result.skipped_total),
        last_index_ms: convert::num(result.last_index_ms),
        semantic: convert::graph_semantic_state(result.semantic),
        semantic_files: convert::num(result.semantic_files),
        trace_enabled: result.trace_enabled,
        message: result.message,
    })
}

async fn map(bridge: &Bridge, params: GraphMapParams) -> Result<GraphMapResult> {
    let request = windagent_code_api::graph::CodegraphMapParams {
        workspace_id: workspace_id(&params.workspace_id),
        path: params.path,
        include_tests: params.include_tests.unwrap_or(false),
    };
    let owner = owner(bridge, &request.workspace_id).await?;
    let result = bridge
        .state
        .code
        .map(&owner.workspace, request)
        .await
        .map_err(readable)?;
    Ok(GraphMapResult {
        snapshot: convert::num(result.snapshot),
        files: result.files.into_iter().map(file).collect(),
        links: result
            .links
            .into_iter()
            .map(|link| GraphFileLink {
                from: convert::num(link.from),
                to: convert::num(link.to),
                kind: convert::graph_edge_kind(link.kind),
                resolved: convert::num(link.resolved),
                ambiguous: convert::num(link.ambiguous),
            })
            .collect(),
        truncated: result.truncated,
        files_total: convert::num(result.files_total),
    })
}

async fn search(bridge: &Bridge, params: GraphSearchParams) -> Result<GraphSearchResult> {
    let request = windagent_code_api::graph::CodegraphSearchParams {
        workspace_id: workspace_id(&params.workspace_id),
        query: params.query,
        limit: domain_limit(params.limit),
    };
    let owner = owner(bridge, &request.workspace_id).await?;
    let result = bridge
        .state
        .code
        .search(&owner.workspace, request)
        .await
        .map_err(readable)?;
    Ok(GraphSearchResult {
        snapshot: convert::num(result.snapshot),
        hits: result
            .hits
            .into_iter()
            .map(|hit| GraphSearchHit {
                node: node_ref(hit.node),
                kind: hit.kind.map(convert::graph_symbol_kind),
                boundary: convert::graph_boundary(hit.boundary),
                score: convert::num(hit.score),
                reason: hit.reason,
            })
            .collect(),
        total: convert::num(result.total),
    })
}

async fn inspect(bridge: &Bridge, params: GraphInspectParams) -> Result<GraphInspectResult> {
    let request = windagent_code_api::graph::CodegraphInspectParams {
        workspace_id: workspace_id(&params.workspace_id),
        target: params.target,
    };
    let owner = owner(bridge, &request.workspace_id).await?;
    let result = bridge
        .state
        .code
        .inspect(&owner.workspace, request)
        .await
        .map_err(readable)?;
    Ok(GraphInspectResult {
        snapshot: convert::num(result.snapshot),
        file: file(result.file),
        symbols: result.symbols.into_iter().map(symbol).collect(),
        incoming: result.incoming.into_iter().map(edge).collect(),
        outgoing: result.outgoing.into_iter().map(edge).collect(),
        incoming_total: convert::num(result.incoming_total),
        outgoing_total: convert::num(result.outgoing_total),
    })
}

async fn neighbors(bridge: &Bridge, params: GraphNeighborsParams) -> Result<GraphNeighborsResult> {
    let kinds = params
        .kinds
        .unwrap_or_default()
        .into_iter()
        .map(convert::domain_graph_edge_kind)
        .collect();
    let request = windagent_code_api::graph::CodegraphNeighborsParams {
        workspace_id: workspace_id(&params.workspace_id),
        target: params.target,
        direction: convert::domain_graph_direction(params.direction),
        kinds,
        depth: domain_limit(params.depth),
        limit: domain_limit(params.limit),
        offset: domain_limit(params.offset),
    };
    let owner = owner(bridge, &request.workspace_id).await?;
    let result = bridge
        .state
        .code
        .neighbors(&owner.workspace, request)
        .await
        .map_err(readable)?;
    Ok(GraphNeighborsResult {
        snapshot: convert::num(result.snapshot),
        edges: result.edges.into_iter().map(edge).collect(),
        total: convert::num(result.total),
        next_offset: result.next_offset.map(u32_of),
    })
}

async fn flow(bridge: &Bridge, params: GraphFlowParams) -> Result<GraphFlowResult> {
    let request = windagent_code_api::graph::CodegraphFlowParams {
        workspace_id: workspace_id(&params.workspace_id),
        entry: params.entry,
        goal: params.goal,
        depth: domain_limit(params.depth),
        limit: domain_limit(params.limit),
        include_external: params.include_external.unwrap_or(false),
    };
    let owner = owner(bridge, &request.workspace_id).await?;
    let result = bridge
        .state
        .code
        .flow(&owner.workspace, request)
        .await
        .map_err(readable)?;
    Ok(GraphFlowResult {
        snapshot: convert::num(result.snapshot),
        entry: node_ref(result.entry),
        entry_params: result.entry_params,
        steps: result
            .steps
            .into_iter()
            .map(|step| GraphFlowStep {
                index: u32_of(step.index),
                parent: step.parent.map(u32_of),
                depth: u32_of(step.depth),
                node: node_ref(step.node),
                call_file: step.call_file,
                call_line: convert::num(step.call_line),
                kind: convert::graph_edge_kind(step.kind),
                status: convert::graph_edge_status(step.status),
                control: step
                    .control
                    .into_iter()
                    .map(|frame| GraphControlFrame {
                        kind: convert::graph_control_kind(frame.kind),
                        label: frame.label,
                        line: convert::num(frame.line),
                    })
                    .collect(),
                awaited: step.awaited,
                args: step.args,
                bound_to: step.bound_to,
                stop: step.stop.map(convert::graph_flow_stop),
                observed: step.observed,
            })
            .collect(),
        truncated: result.truncated,
    })
}

async fn impact(bridge: &Bridge, params: GraphImpactParams) -> Result<GraphImpactResult> {
    let request = windagent_code_api::graph::CodegraphImpactParams {
        workspace_id: workspace_id(&params.workspace_id),
        targets: params.targets.unwrap_or_default(),
        depth: domain_limit(params.depth),
        limit: domain_limit(params.limit),
    };
    let owner = owner(bridge, &request.workspace_id).await?;
    let result = bridge
        .state
        .code
        .impact(&owner.workspace, request)
        .await
        .map_err(readable)?;
    Ok(GraphImpactResult {
        snapshot: convert::num(result.snapshot),
        changed: result.changed.into_iter().map(node_ref).collect(),
        items: result
            .items
            .into_iter()
            .map(|item| GraphImpactItem {
                node: node_ref(item.node),
                level: convert::graph_impact_level(item.level),
                is_test: item.is_test,
                certain: item.certain,
                path: item.path.into_iter().map(node_ref).collect(),
            })
            .collect(),
        total: convert::num(result.total),
        truncated: result.truncated,
    })
}

async fn refresh(bridge: &Arc<Bridge>, params: GraphWorkspaceParams) -> Result<JobAccepted> {
    // A workspace that is not open is refused now, not by the job.
    let owner = owner(bridge, &workspace_id(&params.workspace_id)).await?;
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(jobs.start::<GraphRefresh, _, _>(
        "Phân tích kiểu cho đồ thị mã",
        move |_handle| async move {
            let semantic = worker
                .state
                .code
                .refresh_semantic(&owner.workspace)
                .await
                .map_err(readable)?;
            Ok(GraphRefreshResult {
                semantic: convert::graph_semantic_state(semantic),
            })
        },
    ))
}

fn trace_control(params: &TraceControlParams) -> TraceControlResult {
    TraceControlResult {
        enabled: record_traces(params.enabled),
    }
}

fn trace_summary(summary: windagent_code_api::graph::GraphTraceSummary) -> TraceSummary {
    TraceSummary {
        trace_id: TraceId::from(summary.trace_id),
        name: summary.name,
        started_ms: convert::num(summary.started_ms),
        duration_us: convert::num(summary.duration_us),
        spans: u32_of(summary.spans),
        dropped_spans: u32_of(summary.dropped_spans),
        error: summary.error,
    }
}

fn trace_list() -> TraceListResult {
    TraceListResult {
        items: traces().into_iter().map(trace_summary).collect(),
    }
}

async fn trace_get(bridge: &Bridge, params: TraceGetParams) -> Result<TraceGetResult> {
    let result = graph::trace(
        &bridge.state,
        &params.trace_id.0,
        params.workspace_id.as_ref().map(workspace_id).as_ref(),
    )
    .await
    .map_err(error::from_code)?;
    Ok(TraceGetResult {
        summary: trace_summary(result.summary),
        build: result.build,
        spans: result
            .spans
            .into_iter()
            .map(|span| TraceSpan {
                span_id: u32_of(span.span_id),
                parent_id: span.parent_id.map(u32_of),
                name: span.name,
                category: span.category,
                start_us: convert::num(span.start_us),
                duration_us: span.duration_us.map(convert::num),
                error: span.error,
                node: span.node.map(node_ref),
            })
            .collect(),
    })
}

async fn lsp_install(bridge: &Arc<Bridge>, params: LspInstallParams) -> Result<JobAccepted> {
    let language = params.language;
    let worker = Arc::clone(bridge);
    let jobs = Arc::clone(&bridge.jobs);
    Ok(
        jobs.start::<LspInstall, _, _>("Cài máy chủ ngôn ngữ", move |_handle| async move {
            let result = windagent_host_sessions::code::install_server(
                &worker.state,
                &worker.state.code,
                convert::domain_lsp_language(language),
            )
            .await
            .map_err(error::from_failure)?;
            Ok(LspInstallResult {
                language: convert::lsp_language(result.language),
                path: result.path,
                version: result.version,
                downloaded: result.downloaded,
                artifacts: result
                    .artifacts
                    .into_iter()
                    .map(|artifact| LspArtifact {
                        name: artifact.name,
                        version: artifact.version,
                        sha256: artifact.sha256,
                    })
                    .collect(),
            })
        }),
    )
}
