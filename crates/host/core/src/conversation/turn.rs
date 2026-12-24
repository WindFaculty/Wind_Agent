//! Turns: a message starts one, a hint joins the running one, an interrupted
//! one can go on.

use std::sync::Arc;

use windagent_session_api::{ContentBlock, TurnState};
use windagent_types::{ErrorCode, Failure, ModelRef, SessionId, TurnId};

use super::{in_machine, shared_machine};
use crate::state::HostState;
use windagent_host_base::models::{context_window_of, protocol_of, validate_model};
use windagent_host_machines::ports::memory::ReadableSession;
use windagent_host_machines::vm::session::split_prompt_content;
use windagent_host_sessions::sessions::SessionActor;

/// The same `request_id` again answers with the turn it started.
pub async fn start(
    state: &Arc<HostState>,
    session_id: &SessionId,
    request_id: &str,
    content: Vec<ContentBlock>,
    model_ref: Option<ModelRef>,
) -> Result<TurnId, Failure> {
    let actor = state.open_session(session_id).await?;
    let shared = shared_machine(state, &actor).await?;
    if let Some(turn_id) = actor.remembered_turn(request_id) {
        return Ok(turn_id);
    }
    state.memory.session_busy(session_id);
    if let Some(model) = &model_ref {
        validate_model(state, model).await?;
    }
    actor.name_after(&content).await?;
    let turn_id = if let Some(proxy) = &shared {
        if let Some(model) = &model_ref {
            state
                .vm_sessions
                .set_model(state, session_id, model)
                .await?;
        }
        let (text, attachments) = split_prompt_content(content);
        proxy
            .turn_start(text, attachments)
            .await
            .map_err(|error| in_machine("turn/start", session_id, &error))?
    } else {
        let turn_id = actor
            .session
            .prompt(content, model_ref.clone())
            .await
            .map_err(|error| error.code())?;
        if let Some(model) = &model_ref {
            if let Some(protocol) = protocol_of(state, model) {
                let _ = actor.session.set_protocol(protocol);
            }
            actor
                .session
                .set_context_window(context_window_of(state, model));
            let _ = actor
                .session
                .set_context_settings(state.settings_snapshot().context);
        }
        turn_id
    };
    if let Some(workspace) = state.workspace(&actor.workspace_id) {
        workspace.begin_turn(&turn_id).await;
    }
    actor.remember_prompt(request_id, &turn_id);
    if shared.is_none() {
        actor.index_now().await;
        run(Arc::clone(state), actor, turn_id.clone());
    }
    Ok(turn_id)
}

/// Whether the running turn takes the hint. The same `request_id` again gives
/// the first answer and queues nothing.
pub async fn steer(
    state: &Arc<HostState>,
    session_id: &SessionId,
    turn_id: &TurnId,
    request_id: &str,
    content: Vec<ContentBlock>,
) -> Result<bool, Failure> {
    let actor = state.open_session(session_id).await?;
    if let Some(proxy) = state.vm_sessions.live(session_id).await {
        if let Some(accepted) = actor.remembered_steer(request_id) {
            return Ok(accepted);
        }
        let (text, _) = split_prompt_content(content);
        let accepted = proxy
            .turn_steer(turn_id, text)
            .await
            .map_err(|error| in_machine("turn/steer", session_id, &error))?;
        actor.remember_steer(request_id, accepted);
        return Ok(accepted);
    }
    let accepted = actor
        .steer_once(request_id, || actor.session.steer(turn_id, content))
        .map_err(|error| error.code())?;
    if accepted {
        actor.index_now().await;
    }
    Ok(accepted)
}

pub async fn cancel(
    state: &Arc<HostState>,
    session_id: &SessionId,
    turn_id: &TurnId,
) -> Result<TurnState, Failure> {
    let actor = state.open_session(session_id).await?;
    if let Some(proxy) = state.vm_sessions.live(session_id).await {
        return proxy
            .turn_cancel(turn_id)
            .await
            .map_err(|error| in_machine("turn/cancel", session_id, &error));
    }
    actor
        .session
        .cancel(Some(turn_id))
        .await
        .map_err(|error| error.code().into())
}

/// Goes on with a turn that was interrupted or failed, as a new turn.
pub async fn resume(
    state: &Arc<HostState>,
    session_id: &SessionId,
    interrupted: TurnId,
) -> Result<TurnId, Failure> {
    let actor = state.open_session(session_id).await?;
    state.memory.session_busy(session_id);
    let parent = actor
        .session
        .turn(&interrupted)
        .map_err(|error| error.code())?
        .ok_or(ErrorCode::NotFound)?;
    if !matches!(parent.state, TurnState::Interrupted | TurnState::Failed) {
        return Err(ErrorCode::InvalidParams.into());
    }
    let turn_id = actor
        .session
        .resume_from(interrupted)
        .await
        .map_err(|error| error.code())?;
    if let Some(workspace) = state.workspace(&actor.workspace_id) {
        workspace.begin_turn(&turn_id).await;
    }
    actor.index_now().await;
    run(Arc::clone(state), actor, turn_id.clone());
    Ok(turn_id)
}

/// Runs a turn that was already recorded, and what follows its end.
pub fn run(state: Arc<HostState>, actor: Arc<SessionActor>, turn_id: TurnId) {
    state.memory.session_busy(actor.session.id());
    let session = Arc::clone(&actor.session);
    let workspace = state.workspace(&actor.workspace_id);
    tokio::spawn(async move {
        // G6: đồng bộ workspace → VM đầu lượt (chỉ khi phiên có máy ảo).
        state.sync_turn_start(&actor).await;
        let _ = session.run_turn(&turn_id, Arc::clone(&state.gateway)).await;
        let _ = session.flush().await;
        // G6: đồng bộ ngược guest → work\ cuối lượt để có diff mới nhất.
        state.sync_turn_end(&actor).await;
        actor.index_now().await;
        if let Some(workspace) = workspace {
            workspace.end_turn(&turn_id).await;
        }
        state
            .memory
            .session_idle(Arc::new(ReadableSession(Arc::clone(&actor))));
        state
            .orchestration_wake
            .on_turn_finished(actor.session.id());
        // Final safety flush: emit any orchestration row changed during the
        // turn that its tool handler did not flush itself.
        windagent_host_orchestration::orchestration::events::flush_orch_updates(&state).await;
        // PH10: an interactive turn ending may free the shared workspace lock
        // for a pending shared worker.
        state.on_parallel_slot_freed();
    });
}
