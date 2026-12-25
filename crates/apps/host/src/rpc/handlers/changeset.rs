//! `changeset/*` handlers (API-G3-006).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    CHANGESET_GET, CHANGESET_LIST, CHANGESET_REVIEW, ChangesetGetParams, ChangesetGetResult,
    ChangesetListParams, ChangesetListResult, ChangesetReviewParams,
};

use super::{HandlerResult, HostContext, parse, to_value};
use crate::changeset::ops;
use crate::rpc::Router;

pub(crate) fn register(router: &mut Router) {
    router.register(CHANGESET_LIST, "changeset", |ctx, params| {
        Box::pin(list(ctx, params))
    });
    router.register(CHANGESET_GET, "changeset", |ctx, params| {
        Box::pin(get(ctx, params))
    });
    router.register(CHANGESET_REVIEW, "changeset", |ctx, params| {
        Box::pin(review(ctx, params))
    });
}

async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ChangesetListParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let query = ops::ListQuery {
        workspace_id: params.workspace_id,
        session_id: params.session_id,
        turn_id: params.turn_id,
        review_state: params.review_state,
        status: params.status,
    };
    let changesets = ops::list(state, &query).await?;
    to_value(ChangesetListResult { changesets })
}

async fn get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ChangesetGetParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let detail = ops::get(state, &params.changeset_id, params.path.as_deref()).await?;
    to_value(ChangesetGetResult {
        changeset_id: detail.changeset_id,
        workspace_id: detail.workspace_id,
        session_id: detail.session_id,
        turn_id: detail.turn_id,
        tool_call_id: detail.tool_call_id,
        source: detail.source,
        status: detail.status,
        review_state: detail.review_state,
        created_ms: detail.created_ms,
        model_ref: detail.model_ref,
        files: detail.files,
    })
}

async fn review(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: ChangesetReviewParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    let input = ops::ReviewInput {
        changeset_id: params.changeset_id,
        turn_id: params.turn_id,
        scope: params.scope,
        targets: params.targets,
        action: params.action,
    };
    let result = ops::review(state, input).await?;
    to_value(result)
}
