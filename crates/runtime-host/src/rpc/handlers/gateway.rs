//! Gateway diagnostics RPC: routing snapshot and provider quarantine clear.

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use windagent_protocol::v3::{ErrorCode, ProviderId};

use super::{HandlerResult, HostContext, parse};
use crate::rpc::Router;

pub(crate) const GATEWAY_DIAGNOSTICS: &str = "gateway/diagnostics";
pub(crate) const GATEWAY_CLEAR_QUARANTINE: &str = "gateway/clear_quarantine";

pub(crate) fn register(router: &mut Router) {
    router.register(GATEWAY_DIAGNOSTICS, "models", |ctx, params| {
        Box::pin(diagnostics(ctx, params))
    });
    router.register(GATEWAY_CLEAR_QUARANTINE, "models", |ctx, params| {
        Box::pin(clear_quarantine(ctx, params))
    });
}

async fn diagnostics(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct DiagnosticsParams {}

    let _: DiagnosticsParams = parse(params)?;
    let state = ctx.state();
    serde_json::to_value(
        state
            .gateway
            .service
            .diagnostics()
            .await
            .map_err(|error| error.code)?,
    )
    .map_err(|_| ErrorCode::Internal)
}

async fn clear_quarantine(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ClearQuarantineParams {
        provider_id: ProviderId,
    }

    let params: ClearQuarantineParams = parse(params)?;
    let state = ctx.state();
    state
        .gateway
        .clear_provider_quarantine(&params.provider_id)
        .await
        .map_err(|error| error.code)?;
    Ok(json!({ "cleared": true }))
}
