//! Protocol v3 handlers available in this phase. Later phases register their
//! own handlers in [`router`].

use std::sync::Arc;

use serde::Deserialize;
use serde_json::{Value, json};
use windagent_protocol::v3::{
    DEFAULT_MAX_FRAME_BYTES, ErrorCode, HEALTH, HOST_STATUS, HealthParams, HealthResult, HostInfo,
    HostStatusParams, HostStatusResult, IMPLICIT_CAPABILITY, INITIALIZE, IndexState,
    InitializeParams, InitializeResult, PROTOCOL_VERSION_V3, RecoveryProgress, SHUTDOWN, SafeU64,
    ShutdownParams,
};

use super::{HostContext, Router};

pub(crate) fn router() -> (Router, Vec<String>) {
    let mut router = Router::default();
    router.register(INITIALIZE, IMPLICIT_CAPABILITY, |ctx, params| {
        Box::pin(initialize(ctx, params))
    });
    // v2 `health` stays accepted before `initialize` for the probe path.
    router.register(HEALTH, IMPLICIT_CAPABILITY, |ctx, params| {
        Box::pin(health(ctx, params))
    });
    router.register(SHUTDOWN, IMPLICIT_CAPABILITY, |ctx, params| {
        Box::pin(shutdown(ctx, params))
    });
    router.register(HOST_STATUS, IMPLICIT_CAPABILITY, |ctx, params| {
        Box::pin(host_status(ctx, params))
    });
    #[cfg(feature = "g2-test-directives")]
    router.register(
        "debug/emit_host_updates",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(emit_host_updates(ctx, params)),
    );
    let capabilities = router.available_capabilities();
    (router, capabilities)
}

async fn initialize(ctx: Arc<HostContext>, params: Value) -> Result<Value, ErrorCode> {
    let params: InitializeParams =
        serde_json::from_value(params).map_err(|_| ErrorCode::InvalidParams)?;
    if !params.protocol_versions.contains(&PROTOCOL_VERSION_V3) {
        return Err(ErrorCode::VersionMismatch);
    }

    let capabilities = ctx.negotiate(&params.requested_capabilities)?;
    let result = InitializeResult {
        protocol_version: PROTOCOL_VERSION_V3,
        max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        capabilities,
        host_info: HostInfo {
            name: "windagent-runtime-host".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        },
        profile: ctx.profile(),
    };
    serde_json::to_value(result).map_err(|_| ErrorCode::Internal)
}

async fn health(_ctx: Arc<HostContext>, params: Value) -> Result<Value, ErrorCode> {
    let _: HealthParams = serde_json::from_value(params).map_err(|_| ErrorCode::InvalidParams)?;
    serde_json::to_value(HealthResult {}).map_err(|_| ErrorCode::Internal)
}

async fn shutdown(ctx: Arc<HostContext>, params: Value) -> Result<Value, ErrorCode> {
    let _: ShutdownParams = serde_json::from_value(params).map_err(|_| ErrorCode::InvalidParams)?;
    ctx.begin_shutdown().await;
    Ok(json!({}))
}

async fn host_status(ctx: Arc<HostContext>, params: Value) -> Result<Value, ErrorCode> {
    let _: HostStatusParams =
        serde_json::from_value(params).map_err(|_| ErrorCode::InvalidParams)?;
    let result = HostStatusResult {
        recovery: RecoveryProgress {
            phase: "idle".to_string(),
            done: SafeU64::new(0),
            total: SafeU64::new(0),
        },
        index: IndexState {
            state: "unknown".to_string(),
            progress: SafeU64::new(0),
        },
        version: env!("CARGO_PKG_VERSION").to_string(),
        profile: ctx.profile(),
    };
    serde_json::to_value(result).map_err(|_| ErrorCode::Internal)
}

/// Test-only producer used by the v3 integration test to exercise notification
/// ordering. Compiled only for the crate's own tests, never for release builds.
#[cfg(feature = "g2-test-directives")]
async fn emit_host_updates(ctx: Arc<HostContext>, params: Value) -> Result<Value, ErrorCode> {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EmitParams {
        count: u32,
    }

    let params: EmitParams =
        serde_json::from_value(params).map_err(|_| ErrorCode::InvalidParams)?;
    let count = params.count.min(10_000);
    let mut tasks = Vec::with_capacity(count as usize);
    for _ in 0..count {
        let notifier = ctx.notifier().clone();
        tasks.push(tokio::spawn(async move {
            notifier
                .notify_host(windagent_protocol::v3::HostUpdate::CatalogChanged)
                .await;
        }));
    }
    for task in tasks {
        let _ = task.await;
    }
    Ok(json!({}))
}
