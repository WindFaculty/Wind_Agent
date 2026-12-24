//! What the user does with a session: create it, talk in it, change how it
//! works, carry out its plans, delete it.

mod create;
pub mod plan;
pub mod turn;

use std::sync::Arc;

use windagent_policy_api::PermissionDecision;
use windagent_session_api::{ModeSource, SessionMode};
use windagent_types::{ErrorCode, Failure, ModelRef, RequestId, SessionId};

pub use create::{NewSession, create};

use crate::state::HostState;
use windagent_host_base::models::{context_window_of, protocol_of, validate_model};
use windagent_host_machines::vm::Machines;
use windagent_host_machines::vm::session::{VmSessionProxy, has_proxy_metadata};
use windagent_host_orchestration::orchestration::service::HostOrchestrationService;
use windagent_host_sessions::sessions::SessionActor;

const ORCHESTRATION_OFF: &str = "Chế độ Điều phối đang tắt (orchestration.enabled=false).";

fn refused(message: &str) -> Failure {
    Failure::new(ErrorCode::InvalidParams, message)
}

/// Logs what the shared machine answered; the caller only learns that it failed.
fn in_machine(method: &str, session_id: &SessionId, error: &dyn std::fmt::Display) -> Failure {
    eprintln!("windagent-runtime-host: {method} trên máy ảo dùng chung {session_id} lỗi: {error}");
    ErrorCode::Internal.into()
}

/// Nối lại với máy ảo dùng chung nếu phiên chạy ở đó, bật máy khi nó đang tắt.
async fn shared_machine(
    state: &Machines,
    actor: &Arc<SessionActor>,
) -> Result<Option<Arc<VmSessionProxy>>, Failure> {
    state
        .vm_sessions
        .connected(state, actor)
        .await
        .map_err(|error| {
            Failure::new(
                ErrorCode::Internal,
                format!("Không nối lại được với máy ảo dùng chung: {error}"),
            )
        })
}

pub async fn set_model(
    state: &Arc<HostState>,
    session_id: &SessionId,
    model: &ModelRef,
) -> Result<(), Failure> {
    let actor = state.open_session(session_id).await?;
    validate_model(state, model).await?;
    let shared = shared_machine(state, &actor).await?.is_some();
    if shared {
        state
            .vm_sessions
            .set_model(state, session_id, model)
            .await?;
    } else {
        actor
            .session
            .set_model(model.clone())
            .await
            .map_err(|error| error.code())?;
    }
    if let Some(protocol) = protocol_of(state, model) {
        let _ = actor.session.set_protocol(protocol);
    }
    actor
        .session
        .set_context_window(context_window_of(state, model));
    if !shared {
        let _ = actor
            .session
            .set_context_settings(state.settings_snapshot().context);
    }
    Ok(())
}

/// The mode the session is in now.
pub async fn set_mode(
    state: &Arc<HostState>,
    session_id: &SessionId,
    mode: SessionMode,
) -> Result<SessionMode, Failure> {
    let actor = state.open_session(session_id).await?;
    if mode == SessionMode::Orchestrate {
        if !state.settings_snapshot().effective_orchestration_enabled() {
            return Err(refused(ORCHESTRATION_OFF));
        }
        let in_shared = state.vm_sessions.get(session_id).await.is_some();
        let in_own = matches!(state.vm.manager().record(session_id.as_str()), Ok(Some(_)));
        if in_shared || in_own {
            return Err(refused(
                "Chế độ Điều phối chỉ chạy trên host: không hỗ trợ phiên trong máy ảo.",
            ));
        }
    }
    let mode = if let Some(proxy) = shared_machine(state, &actor).await? {
        proxy
            .set_mode(mode)
            .await
            .map_err(|error| in_machine("session/set_mode", session_id, &error))?
    } else {
        let mode = actor
            .session
            .set_mode(mode, ModeSource::User)
            .await
            .map_err(|error| error.code())?;
        if mode == SessionMode::Orchestrate
            && state.settings_snapshot().effective_orchestration_enabled()
            && matches!(actor.session.orchestration_service(), Ok(None))
        {
            let service = HostOrchestrationService::new(state);
            let _ = actor.session.set_orchestration_service(service);
        }
        mode
    };
    actor.index_now().await;
    Ok(mode)
}

pub async fn rename(
    state: &Arc<HostState>,
    session_id: &SessionId,
    title: &str,
) -> Result<(), Failure> {
    let actor = state.open_session(session_id).await?;
    actor
        .session
        .rename(title)
        .await
        .map_err(|error| error.code())?;
    actor.index_now().await;
    Ok(())
}

pub async fn compact(state: &Arc<HostState>, session_id: &SessionId) -> Result<(), Failure> {
    let actor = state.open_session(session_id).await?;
    state.memory.session_busy(session_id);
    actor
        .session
        .compact_now(Arc::clone(&state.gateway))
        .await
        .map_err(|error| error.code())?;
    actor.index_now().await;
    Ok(())
}

/// Stops what runs, gives back the machine and forgets the session.
pub async fn delete(state: &Arc<HostState>, session_id: &SessionId) -> Result<(), Failure> {
    let actor = state.open_session(session_id).await?;
    state.memory.session_busy(session_id);
    actor.cancel_running().await;
    state.unregister_session(session_id);
    if state.vm_sessions.is_loaded(session_id).await || has_proxy_metadata(actor.session.log_path())
    {
        // The directory in the machine stays for the cleanup of finished ones.
        state.vm_sessions.close_session(session_id, true).await;
    } else {
        // The machine of the session goes with it; a failure is only logged.
        state.vm.delete_session_vm(session_id.as_str()).await;
    }
    actor.close().await;
    let access = state.index.access().await?;
    windagent_session_store::retention::delete_session(&access.writer, session_id)
        .map_err(|_| ErrorCode::Internal)?;
    state
        .work
        .with_conn(|conn| {
            Ok(windagent_host_base::session_config::delete(
                conn, session_id,
            )?)
        })
        .map_err(|_| ErrorCode::Internal)?;
    Ok(())
}

/// Answers a question a turn is waiting on.
pub fn answer_permission(
    state: &HostState,
    request_id: &RequestId,
    token: &str,
    decision: PermissionDecision,
    remember: bool,
) -> Result<(), Failure> {
    let open: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    let asking = open
        .iter()
        .map(|actor| actor.session.permissions())
        .find(|permissions| permissions.has_pending(request_id))
        .ok_or(ErrorCode::ApprovalInvalid)?;
    Ok(asking.respond_with(request_id, decision, token, remember)?)
}
