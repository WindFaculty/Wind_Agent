//! `codegraph/*`: the read-only code graph of a workspace.

// `register_detailed` fixes `RpcError` as the error type.
#![allow(clippy::result_large_err)]

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;
use windagent_codegraph::query::{self, QueryError};
use windagent_protocol::v3::{
    CODEGRAPH_FLOW, CODEGRAPH_IMPACT, CODEGRAPH_INSPECT, CODEGRAPH_MAP, CODEGRAPH_NEIGHBORS,
    CODEGRAPH_SEARCH, CODEGRAPH_SEMANTIC_REFRESH, CODEGRAPH_STATUS, CodegraphFlowParams,
    CodegraphImpactParams, CodegraphInspectParams, CodegraphMapParams, CodegraphNeighborsParams,
    CodegraphSearchParams, CodegraphSemanticRefreshParams, CodegraphSemanticRefreshResult,
    CodegraphStatusParams, CodegraphStatusResult, ErrorCode, RpcError, WorkspaceId,
};

use super::{HandlerResult, HostContext, parse, require_workspace, safe, to_value};
use crate::codegraph::{View, observed};
use crate::rpc::Router;
use crate::state::HostState;

type QueryResult = Result<Value, RpcError>;

pub(crate) fn register(router: &mut Router) {
    router.register(CODEGRAPH_STATUS, "codegraph", |ctx, params| {
        Box::pin(status(ctx, params))
    });
    router.register_detailed(CODEGRAPH_MAP, "codegraph", |ctx, params| {
        Box::pin(map(ctx, params))
    });
    router.register_detailed(CODEGRAPH_SEARCH, "codegraph", |ctx, params| {
        Box::pin(search(ctx, params))
    });
    router.register_detailed(CODEGRAPH_INSPECT, "codegraph", |ctx, params| {
        Box::pin(inspect(ctx, params))
    });
    router.register_detailed(CODEGRAPH_NEIGHBORS, "codegraph", |ctx, params| {
        Box::pin(neighbors(ctx, params))
    });
    router.register_detailed(CODEGRAPH_FLOW, "codegraph", |ctx, params| {
        Box::pin(flow(ctx, params))
    });
    router.register_detailed(CODEGRAPH_IMPACT, "codegraph", |ctx, params| {
        Box::pin(impact(ctx, params))
    });
    router.register(CODEGRAPH_SEMANTIC_REFRESH, "codegraph", |ctx, params| {
        Box::pin(semantic_refresh(ctx, params))
    });
}

/// Never waits for indexing: progress arrives as `codegraph_changed`.
async fn status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphStatusParams = parse(params)?;
    let actor = require_workspace(ctx.state(), &params.workspace_id).await?;
    let view = ctx.state().codegraph.index(&actor).view();
    to_value(CodegraphStatusResult {
        state: view.state,
        snapshot: safe(view.snapshot),
        languages: view.graph.stats.clone(),
        edges: safe(view.graph.edges.len() as u64),
        skipped: view.skipped.as_ref().clone(),
        skipped_total: safe(view.skipped_total),
        last_index_ms: safe(view.last_index_ms),
        semantic: view.semantic,
        semantic_files: safe(view.semantic_files),
        trace_enabled: windagent_platform::trace::GLOBAL.enabled(),
        message: view.message,
    })
}

async fn semantic_refresh(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphSemanticRefreshParams = parse(params)?;
    let actor = require_workspace(ctx.state(), &params.workspace_id).await?;
    let semantic = ctx.state().codegraph.refresh_semantic(&actor).await;
    to_value(CodegraphSemanticRefreshResult { semantic })
}

fn parse_query<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    parse(params).map_err(RpcError::from_code)
}

/// The graph a query runs on, up to date with the changes before it.
async fn current(ctx: &HostContext, id: &WorkspaceId) -> Result<View, RpcError> {
    let actor = require_workspace(ctx.state(), id)
        .await
        .map_err(RpcError::from_code)?;
    Ok(ctx.state().codegraph.index(&actor).sync().await)
}

fn answer<T: serde::Serialize>(result: Result<T, QueryError>) -> QueryResult {
    let message = match result {
        Ok(value) => return to_value(value).map_err(RpcError::from_code),
        Err(QueryError::UnknownTarget {
            target,
            suggestions,
        }) if suggestions.is_empty() => format!("unknown target `{target}`"),
        Err(QueryError::UnknownTarget {
            target,
            suggestions,
        }) => format!(
            "unknown target `{target}`; did you mean: {}",
            suggestions.join(", ")
        ),
        Err(QueryError::InvalidParams(message)) => message,
    };
    let mut error = RpcError::from_code(ErrorCode::InvalidParams);
    error.message = message;
    Err(error)
}

async fn map(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphMapParams = parse_query(params)?;
    let view = current(&ctx, &params.workspace_id).await?;
    answer(query::map(&view.graph, safe(view.snapshot), &params))
}

async fn search(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphSearchParams = parse_query(params)?;
    let view = current(&ctx, &params.workspace_id).await?;
    answer(query::search(&view.graph, safe(view.snapshot), &params))
}

async fn inspect(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphInspectParams = parse_query(params)?;
    let view = current(&ctx, &params.workspace_id).await?;
    let observed = observed(&view.graph);
    answer(query::inspect(
        &view.graph,
        safe(view.snapshot),
        &params,
        &observed,
    ))
}

async fn neighbors(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphNeighborsParams = parse_query(params)?;
    let view = current(&ctx, &params.workspace_id).await?;
    let observed = observed(&view.graph);
    answer(query::neighbors(
        &view.graph,
        safe(view.snapshot),
        &params,
        &observed,
    ))
}

async fn flow(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphFlowParams = parse_query(params)?;
    let view = current(&ctx, &params.workspace_id).await?;
    let observed = observed(&view.graph);
    answer(query::flow(
        &view.graph,
        safe(view.snapshot),
        &params,
        &observed,
    ))
}

async fn impact(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let mut params: CodegraphImpactParams = parse_query(params)?;
    let view = current(&ctx, &params.workspace_id).await?;
    if params.targets.is_empty() {
        let actor = require_workspace(ctx.state(), &params.workspace_id)
            .await
            .map_err(RpcError::from_code)?;
        let changed = uncommitted_files(ctx.state(), actor.workspace.display_root()).await;
        let indexed: HashSet<&str> = view.graph.files.iter().map(|f| f.path.as_str()).collect();
        params.targets = changed
            .into_iter()
            .filter(|path| indexed.contains(path.as_str()))
            .collect();
    }
    answer(query::impact(&view.graph, safe(view.snapshot), &params))
}

/// Files Git reports as changed or new, relative to the workspace root, which
/// may be a folder of the repository. Empty outside a repository.
pub(crate) async fn uncommitted_files(state: &HostState, root: &Path) -> Vec<String> {
    let timeout_s = crate::git::git_timeout_s(state);
    // Only names are needed, so not the full status with its branch queries.
    let list = |args: &'static [&'static str]| async move {
        crate::git::exec::run_git(root, args, timeout_s)
            .await
            .ok()
            .filter(|output| output.ok)
            .map(|output| output.output)
    };
    let (changed, new) = tokio::join!(
        list(&["diff", "--name-only", "--relative", "-z", "HEAD"]),
        list(&["ls-files", "--others", "--exclude-standard", "-z"]),
    );
    // Before the first commit there is no HEAD to compare with.
    let changed = match changed {
        Some(changed) => Some(changed),
        None => list(&["diff", "--name-only", "--relative", "-z", "--cached"]).await,
    };
    // Warnings on stderr end up after the last name and match no file.
    let mut files: Vec<String> = [changed, new]
        .into_iter()
        .flatten()
        .flat_map(|names| {
            names
                .split('\0')
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect();
    files.sort();
    files.dedup();
    files
}
