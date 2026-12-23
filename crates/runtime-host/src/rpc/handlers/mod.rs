//! Protocol v3 handler registration and lifecycle methods (API-G3-001).
//!
//! Every capability group is registered when it is implemented. Later phases
//! extend [`router`] with their own handlers.

mod agent_vm;
mod assistant;
mod changeset;
mod codegraph;
pub(crate) use codegraph::uncommitted_files;
mod codegraph_trace;
mod company;
pub(crate) mod files;
mod gateway;
mod git;
pub(crate) mod m3a;
pub(crate) use m3a::resolve_scope_dir;
mod m3b;
mod maintenance;
mod misc;
pub(crate) use misc::encode_base64;
pub(crate) use misc::{KEY_ONLY_CREDENTIALS, apply_settings, check_settings};
mod orch;
mod review;
pub(crate) mod session;
pub(crate) mod skills;
mod vm;
mod vm_display;
mod vm_live;
pub(crate) use vm_live::decode_base64;
mod vm_ops;
mod vm_sync;
mod workspace;

use std::sync::Arc;

use serde::{Serialize, de::DeserializeOwned};
use serde_json::Value;
use windagent_agent::wire::WireCode as _;
use windagent_protocol::v3::{
    CAPABILITIES, DEFAULT_MAX_FRAME_BYTES, ErrorCode, HEALTH, HOST_STATUS, HealthParams,
    HealthResult, HostInfo, HostStatusParams, HostStatusResult, IMPLICIT_CAPABILITY, INITIALIZE,
    IndexState, InitializeParams, InitializeResult, PROTOCOL_VERSION_V3, RecoveryProgress,
    SHUTDOWN, SafeU64, ShutdownParams,
};

use super::{HostContext, Router};
use crate::models::Models;
use crate::state::HostState;

pub(crate) type HandlerResult = Result<Value, ErrorCode>;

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

    register_group(&mut router, workspace::register);
    register_group(&mut router, git::register);
    register_group(&mut router, files::register);
    register_group(&mut router, session::register);
    register_group(&mut router, session::register_permission);
    register_group(&mut router, changeset::register);
    register_group(&mut router, codegraph_trace::register);
    register_group(&mut router, review::register);
    register_group(&mut router, misc::register_models);
    register_group(&mut router, gateway::register);
    register_group(&mut router, misc::register_credentials);
    register_group(&mut router, misc::register_usage);
    register_group(&mut router, misc::register_browser);
    register_group(&mut router, misc::register_settings);
    register_group(&mut router, misc::register_agents);
    register_group(&mut router, misc::register_blob);
    register_group(&mut router, skills::register);
    register_group(&mut router, m3a::register_mcp);
    register_group(&mut router, m3a::register_hooks);
    register_group(&mut router, m3a::register_memory);
    register_group(&mut router, m3a::register_checkpoint);
    register_group(&mut router, m3a::register_lsp);
    register_group(&mut router, m3b::register_schedules);
    register_group(&mut router, m3b::register_runs);
    register_group(&mut router, m3b::register_acp);
    register_group(&mut router, vm::register);
    register_group(&mut router, vm_display::register);
    register_group(&mut router, vm_ops::register);
    register_group(&mut router, vm_live::register);
    register_group(&mut router, vm_sync::register);
    register_group(&mut router, company::register);
    register_group(&mut router, maintenance::register);
    register_group(&mut router, orch::register);
    register_group(&mut router, agent_vm::register);
    register_group(&mut router, assistant::register);
    register_group(&mut router, codegraph::register);

    #[cfg(feature = "g2-test-directives")]
    router.register(
        "debug/emit_host_updates",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(emit_host_updates(ctx, params)),
    );
    #[cfg(debug_assertions)]
    router.register(
        "debug/set_test_credential",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(set_test_credential(ctx, params)),
    );
    #[cfg(debug_assertions)]
    router.register(
        "debug/set_test_free_disk_bytes",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(set_test_free_disk_bytes(ctx, params)),
    );
    #[cfg(debug_assertions)]
    router.register(
        "debug/set_test_safety_verdict",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(set_test_safety_verdict(ctx, params)),
    );
    #[cfg(debug_assertions)]
    router.register_detailed(
        "debug/orch_worker_token",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(debug_orch_worker_token(ctx, params)),
    );
    #[cfg(debug_assertions)]
    router.register(
        "debug/expire_worker_timeout",
        IMPLICIT_CAPABILITY,
        |ctx, params| Box::pin(expire_worker_timeout(ctx, params)),
    );

    let capabilities = router.available_capabilities();
    debug_assert!(
        capabilities
            .iter()
            .all(|capability| CAPABILITIES.contains(&capability.as_str()))
    );
    (router, capabilities)
}

fn register_group(router: &mut Router, register: fn(&mut Router)) {
    register(router);
}

async fn initialize(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: InitializeParams = parse(params)?;
    if !params.protocol_versions.contains(&PROTOCOL_VERSION_V3) {
        return Err(ErrorCode::VersionMismatch);
    }

    let capabilities = ctx.negotiate(&params.requested_capabilities)?;
    ctx.state().start_recovery();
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
    to_value(result)
}

async fn health(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: HealthParams = parse(params)?;
    to_value(HealthResult {})
}

async fn shutdown(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: ShutdownParams = parse(params)?;
    // Runs the host hook: cancel turns, flush logs and audit, checkpoint WAL.
    ctx.begin_shutdown().await;
    Ok(serde_json::json!({}))
}

async fn host_status(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: HostStatusParams = parse(params)?;
    let state = ctx.state();
    let recovery = state.recovery_view();
    let (index_state, progress) = state.index.state();
    let result = HostStatusResult {
        recovery: RecoveryProgress {
            phase: recovery.phase,
            done: SafeU64::saturating(recovery.done),
            total: SafeU64::saturating(recovery.total),
        },
        index: IndexState {
            state: index_state,
            progress: SafeU64::saturating(progress),
        },
        version: env!("CARGO_PKG_VERSION").to_string(),
        profile: ctx.profile(),
    };
    to_value(result)
}

/// Test-only producer used by the v3 integration test to exercise notification
/// ordering. Compiled only for the crate's own tests, never for release builds.
#[cfg(feature = "g2-test-directives")]
async fn emit_host_updates(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct EmitParams {
        count: u32,
    }

    let params: EmitParams = parse(params)?;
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
    Ok(serde_json::json!({}))
}

/// Debug-only hook used by the end-to-end tests to inject a provider key into
/// the in-process credential source instead of opening the Windows dialog.
/// Functional only when `WINDAGENT_TEST_CREDENTIALS=memory` is set.
#[cfg(debug_assertions)]
async fn set_test_credential(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SetCredentialParams {
        provider_id: windagent_protocol::v3::ProviderId,
        value: String,
    }

    let params: SetCredentialParams = parse(params)?;
    let state = ctx.state();
    let Some(memory) = state.test_credentials.as_ref() else {
        return Err(ErrorCode::NotFound);
    };
    memory.insert(&params.provider_id, &params.value);
    crate::models::register_key(&params.value);
    if let Some(notifier) = state.notifier() {
        notifier
            .notify_host(windagent_protocol::v3::HostUpdate::CredentialChanged {
                provider_id: params.provider_id,
                has_key: true,
            })
            .await;
    }
    Ok(serde_json::json!({}))
}

/// Test seam (debug builds only): overrides the free-disk value probed before
/// granting a worker slot (`bytes: null` restores real probing, PH10).
#[cfg(debug_assertions)]
async fn set_test_free_disk_bytes(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SetFreeDiskParams {
        #[serde(default)]
        bytes: Option<u64>,
    }

    let params: SetFreeDiskParams = parse(params)?;
    crate::orchestration::limits::set_test_free_disk_bytes(params.bytes);
    Ok(serde_json::json!({}))
}

/// Debug-only seam for deterministic timeout tests: fires the simulated
/// wall-clock deadline of a live worker executor (`debug/expire_worker_timeout`).
#[cfg(debug_assertions)]
async fn expire_worker_timeout(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ExpireParams {
        dispatch_id: windagent_protocol::v3::OrchDispatchId,
    }

    let params: ExpireParams = parse(params)?;
    let state = ctx.state();
    if !state
        .orchestration_workers
        .debug_expire_timeout(&params.dispatch_id)
    {
        return Err(ErrorCode::NotFound);
    }
    Ok(serde_json::json!({ "triggered": true }))
}

/// Debug-only seam for U12/F12: returns the loopback bridge endpoint and the
/// raw worker token of an active dispatch (`debug/orch_worker_token`).
/// Compiled only in debug builds; production launches get the token through
/// `ensure_worker_token` when starting the external worker (PH13).
#[cfg(debug_assertions)]
async fn debug_orch_worker_token(
    ctx: Arc<HostContext>,
    params: Value,
) -> Result<Value, windagent_protocol::v3::RpcError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct TokenParams {
        dispatch_id: windagent_protocol::v3::OrchDispatchId,
    }

    let params: TokenParams = serde_json::from_value(params)
        .map_err(|_| windagent_protocol::v3::RpcError::from_code(ErrorCode::InvalidParams))?;
    let state = ctx.state();
    let (endpoint, token) =
        crate::orchestration::bridge::debug_worker_token(state, &params.dispatch_id)
            .await
            .map_err(|error| {
                let code = crate::orchestration::bridge::debug_error_code(&error);
                let message = error
                    .split_once(": ")
                    .map(|(_, message)| message.to_string())
                    .unwrap_or(error);
                windagent_protocol::v3::RpcError {
                    code: code.rpc_code(),
                    message,
                    data: code,
                }
            })?;
    Ok(serde_json::json!({ "endpoint": endpoint, "token": token }))
}

/// Debug-only seam for coordinator-approval tests (PH11): overrides the G7
/// safety judge verdict (`null` restores the real judge, `allow` / `block` /
/// `error` force that outcome). Never compiled into release builds.
#[cfg(debug_assertions)]
async fn set_test_safety_verdict(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct SetVerdictParams {
        verdict: Option<String>,
    }

    let params: SetVerdictParams = parse(params)?;
    crate::safety::set_test_safety_verdict(params.verdict.as_deref())
        .map_err(|_| ErrorCode::InvalidParams)?;
    Ok(serde_json::json!({}))
}

// ---------------------------------------------------------------------------
// Shared helpers used by the handler modules.
// ---------------------------------------------------------------------------

pub(crate) fn parse<T: DeserializeOwned>(params: Value) -> Result<T, ErrorCode> {
    serde_json::from_value(params).map_err(|_| ErrorCode::InvalidParams)
}

pub(crate) fn to_value<T: Serialize>(value: T) -> HandlerResult {
    serde_json::to_value(value).map_err(|_| ErrorCode::Internal)
}

pub(crate) fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

/// Returns the open workspace actor, waiting for journal recovery.
pub(crate) async fn require_workspace(
    state: &Arc<HostState>,
    id: &windagent_protocol::v3::WorkspaceId,
) -> Result<Arc<crate::actors::WorkspaceActor>, ErrorCode> {
    state.wait_journals().await;
    state.ensure_workspace(id).await
}

/// Returns the loaded session actor, loading it from the index when needed.
pub(crate) async fn require_session(
    state: &Arc<HostState>,
    id: &windagent_protocol::v3::SessionId,
) -> Result<Arc<crate::actors::SessionActor>, ErrorCode> {
    state.wait_journals().await;
    state.ensure_session(id).await
}

pub(crate) async fn validate_model(
    state: &Models,
    reference: &windagent_protocol::v3::ModelRef,
) -> Result<(), ErrorCode> {
    if reference.is_auto() {
        return Ok(());
    }
    if crate::models::catalog_entry(state, reference).is_some() {
        return Ok(());
    }
    if reference.provider_id.as_str() == windagent_gateway::ollama::OLLAMA_PROVIDER_ID {
        let found = state.gateway.list_async().await.into_iter().any(|entry| {
            entry.provider_id == reference.provider_id && entry.model_id == reference.model_id
        });
        if found {
            return Ok(());
        }
    }
    Err(ErrorCode::NotFound)
}

/// Maps a gateway catalog error to the protocol code.
pub(crate) fn catalog_error(error: windagent_gateway::CatalogError) -> ErrorCode {
    match error {
        windagent_gateway::CatalogError::Provider(error) => error.error_code(),
        windagent_gateway::CatalogError::Invalid(_) => ErrorCode::InvalidParams,
        windagent_gateway::CatalogError::Io(_) => ErrorCode::Internal,
    }
}
