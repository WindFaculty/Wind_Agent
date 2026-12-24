//! `codegraph/*`: the read-only code graph of a workspace.

// `register_detailed` fixes `RpcError` as the error type.
#![allow(clippy::result_large_err)]

use std::sync::Arc;

use serde_json::Value;
use windagent_code_api::QueryError;
use windagent_protocol::v3::{
    CODEGRAPH_FLOW, CODEGRAPH_IMPACT, CODEGRAPH_INSPECT, CODEGRAPH_MAP, CODEGRAPH_NEIGHBORS,
    CODEGRAPH_SEARCH, CODEGRAPH_SEMANTIC_REFRESH, CODEGRAPH_STATUS, CodegraphFlowParams,
    CodegraphImpactParams, CodegraphInspectParams, CodegraphMapParams, CodegraphNeighborsParams,
    CodegraphSearchParams, CodegraphSemanticRefreshParams, CodegraphSemanticRefreshResult,
    CodegraphStatusParams, ErrorCode, RpcError, WorkspaceId,
};

use super::{HandlerResult, HostContext, parse, require_workspace, to_value};
use crate::rpc::Router;
use crate::sessions::WorkspaceActor;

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

async fn status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphStatusParams = parse(params)?;
    let actor = require_workspace(ctx.state(), &params.workspace_id).await?;
    let status = ctx.state().code.status(&actor.workspace).await;
    to_value(status.map_err(|_| ErrorCode::Internal)?)
}

async fn semantic_refresh(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: CodegraphSemanticRefreshParams = parse(params)?;
    let actor = require_workspace(ctx.state(), &params.workspace_id).await?;
    let semantic = ctx.state().code.refresh_semantic(&actor.workspace).await;
    let semantic = semantic.map_err(|_| ErrorCode::Internal)?;
    to_value(CodegraphSemanticRefreshResult { semantic })
}

fn parse_query<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    parse(params).map_err(RpcError::from_code)
}

async fn owner(ctx: &HostContext, id: &WorkspaceId) -> Result<Arc<WorkspaceActor>, RpcError> {
    require_workspace(ctx.state(), id)
        .await
        .map_err(RpcError::from_code)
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
        Err(QueryError::Unavailable(message)) => {
            let mut error = RpcError::from_code(ErrorCode::Internal);
            error.message = message;
            return Err(error);
        }
    };
    let mut error = RpcError::from_code(ErrorCode::InvalidParams);
    error.message = message;
    Err(error)
}

async fn map(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphMapParams = parse_query(params)?;
    let owner = owner(&ctx, &params.workspace_id).await?;
    answer(ctx.state().code.map(&owner.workspace, params).await)
}

async fn search(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphSearchParams = parse_query(params)?;
    let owner = owner(&ctx, &params.workspace_id).await?;
    answer(ctx.state().code.search(&owner.workspace, params).await)
}

async fn inspect(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphInspectParams = parse_query(params)?;
    let owner = owner(&ctx, &params.workspace_id).await?;
    answer(ctx.state().code.inspect(&owner.workspace, params).await)
}

async fn neighbors(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphNeighborsParams = parse_query(params)?;
    let owner = owner(&ctx, &params.workspace_id).await?;
    answer(ctx.state().code.neighbors(&owner.workspace, params).await)
}

async fn flow(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphFlowParams = parse_query(params)?;
    let owner = owner(&ctx, &params.workspace_id).await?;
    answer(ctx.state().code.flow(&owner.workspace, params).await)
}

async fn impact(ctx: Arc<HostContext>, params: Value) -> QueryResult {
    let params: CodegraphImpactParams = parse_query(params)?;
    let owner = owner(&ctx, &params.workspace_id).await?;
    answer(ctx.state().code.impact(&owner.workspace, params).await)
}
