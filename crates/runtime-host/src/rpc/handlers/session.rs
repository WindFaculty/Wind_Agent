//! `session/*` and `permission/respond` handlers (API-G3-004/005).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, PERMISSION_RESPOND, PLAN_EXECUTE, PermissionDecision, PermissionRespondParams,
    PermissionRespondResult, PlanExecuteParams, SESSION_CANCEL, SESSION_COMPACT, SESSION_DELETE,
    SESSION_LIST, SESSION_LOAD, SESSION_NEW, SESSION_PROMPT, SESSION_RENAME, SESSION_RESUME,
    SESSION_SET_MODE, SESSION_SET_MODEL, SPEC_GET, SPEC_UPDATE_TASK, SessionCancelParams,
    SessionCancelResult, SessionCompactParams, SessionCompactResult, SessionDeleteParams,
    SessionDeleteResult, SessionListParams, SessionListResult, SessionLoadParams,
    SessionLoadResult, SessionNewParams, SessionNewResult, SessionPromptParams,
    SessionPromptResult, SessionRenameParams, SessionRenameResult, SessionResumeParams,
    SessionResumeResult, SessionSetModeParams, SessionSetModelParams, SessionSetModelResult,
    SessionSummary, SpecGetParams, SpecUpdateTaskParams, TurnState,
};
use windagent_store::index::IndexReader;

use super::{
    HandlerResult, HostContext, parse, require_session, require_workspace, safe, to_value,
    validate_model,
};
use crate::{actors::SessionActor, rpc::Router, state::context_window_of};

pub(crate) fn register(router: &mut Router) {
    router.register(SESSION_NEW, "session", |ctx, params| {
        Box::pin(new_session(ctx, params))
    });
    router.register(SESSION_LIST, "session", |ctx, params| {
        Box::pin(list(ctx, params))
    });
    router.register(SESSION_LOAD, "session", |ctx, params| {
        Box::pin(load(ctx, params))
    });
    router.register(SESSION_PROMPT, "session", |ctx, params| {
        Box::pin(prompt(ctx, params))
    });
    router.register(SESSION_CANCEL, "session", |ctx, params| {
        Box::pin(cancel(ctx, params))
    });
    router.register(SESSION_SET_MODEL, "session", |ctx, params| {
        Box::pin(set_model(ctx, params))
    });
    router.register(SESSION_RESUME, "session", |ctx, params| {
        Box::pin(resume(ctx, params))
    });
    router.register(SESSION_COMPACT, "session", |ctx, params| {
        Box::pin(compact(ctx, params))
    });
    router.register(SESSION_DELETE, "session", |ctx, params| {
        Box::pin(delete(ctx, params))
    });
    router.register(SESSION_RENAME, "session", |ctx, params| {
        Box::pin(rename(ctx, params))
    });
    router.register(SESSION_SET_MODE, "session", |ctx, params| {
        Box::pin(set_mode(ctx, params))
    });
    router.register(PLAN_EXECUTE, "session", |ctx, params| {
        Box::pin(plan_execute(ctx, params))
    });
    router.register(SPEC_GET, "session", |ctx, params| {
        Box::pin(spec_get(ctx, params))
    });
    router.register(SPEC_UPDATE_TASK, "session", |ctx, params| {
        Box::pin(spec_update_task(ctx, params))
    });
}

pub(crate) fn register_permission(router: &mut Router) {
    router.register(PERMISSION_RESPOND, "permission", |ctx, params| {
        Box::pin(respond(ctx, params))
    });
}

fn spawn_turn(
    state: Arc<crate::state::HostState>,
    actor: Arc<SessionActor>,
    turn_id: windagent_protocol::v3::TurnId,
) {
    let session = Arc::clone(&actor.session);
    let workspace = state.workspace(&actor.workspace_id);
    tokio::spawn(async move {
        let _ = session.run_turn(&turn_id, Arc::clone(&state.gateway)).await;
        let _ = session.flush().await;
        actor.index_now().await;
        if let Some(workspace) = workspace {
            workspace.end_turn(&turn_id).await;
        }
    });
}

async fn new_session(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionNewParams = parse(params)?;
    let state = ctx.state();
    let workspace = require_workspace(state, &params.workspace_id).await?;
    validate_model(state, &params.model_ref).await?;
    let actor = SessionActor::create(
        Arc::clone(state),
        workspace,
        params.model_ref,
        params.title,
        params.mode,
    )
    .await?;
    let session_id = actor.session.id().clone();
    state.register_session(Arc::clone(&actor));
    to_value(SessionNewResult { session_id })
}

async fn list(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionListParams = parse(params)?;
    let state = ctx.state();
    state.wait_journals().await;
    // Make the projection current for sessions loaded in this host; the
    // indexer runs asynchronously and a list request may arrive right after a
    // turn completed.
    let loaded: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    for actor in loaded {
        if actor.workspace_id == params.workspace_id {
            actor.index_now().await;
        }
    }
    let limit = params
        .limit
        .map(|value| value.get())
        .unwrap_or(50)
        .clamp(1, 200);
    let offset: usize = params
        .cursor
        .as_deref()
        .and_then(|cursor| cursor.parse().ok())
        .unwrap_or(0);
    let workspace_id = params.workspace_id.clone();
    let query = params.query.clone();
    let rows = state
        .index
        .reader(move |reader: &IndexReader| match query {
            Some(query) if !query.trim().is_empty() => {
                reader.sessions_matching(&workspace_id, &query, 10_000)
            }
            _ => reader.sessions(&workspace_id),
        })
        .await?;
    let total = rows.len();
    let mut sessions = Vec::new();
    for row in rows.into_iter().skip(offset).take(limit as usize + 1) {
        let turns = state
            .index
            .reader({
                let id = row.id.clone();
                move |reader: &IndexReader| reader.turns(&id)
            })
            .await?;
        let last_turn_state = turns
            .last()
            .map(|turn| parse_turn_state(&turn.state))
            .unwrap_or(None);
        sessions.push(SessionSummary {
            session_id: row.id,
            workspace_id: row.workspace_id,
            title: (!row.title.is_empty()).then_some(row.title),
            updated_ms: safe(row.updated.max(0) as u64),
            last_turn_state,
        });
    }
    let next_cursor = if sessions.len() > limit as usize {
        sessions.truncate(limit as usize);
        Some((offset + limit as usize).to_string())
    } else if offset + sessions.len() < total {
        Some((offset + sessions.len()).to_string())
    } else {
        None
    };
    to_value(SessionListResult {
        sessions,
        next_cursor,
    })
}

async fn load(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionLoadParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let _ = actor.session.flush().await;
    let limit = params
        .limit
        .map(|value| value.get())
        .unwrap_or(500)
        .min(500) as usize;
    let after = params.after_seq.map(|value| value.get());
    let before = params.before_seq.map(|value| value.get());
    let page = actor
        .session
        .snapshot_page(after, before, limit)
        .map_err(|error| error.code())?;
    to_value(SessionLoadResult {
        items: page.items,
        next_after_seq: page.next_after_seq.map(safe),
        has_more_before: page.has_more_before,
    })
}

async fn prompt(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionPromptParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(turn_id) = actor.remembered_turn(params.client_request_id.as_str()) {
        return to_value(SessionPromptResult { turn_id });
    }
    if let Some(model) = &params.model_ref {
        validate_model(state, model).await?;
    }
    let turn_id = actor
        .session
        .prompt(params.content, params.model_ref.clone())
        .await
        .map_err(|error| error.code())?;
    if let Some(model) = &params.model_ref {
        if let Some(protocol) = crate::state::protocol_of(state, model) {
            let _ = actor.session.set_protocol(protocol);
        }
        actor
            .session
            .set_context_window(context_window_of(state, model));
    }
    if let Some(workspace) = state.workspace(&actor.workspace_id) {
        workspace.begin_turn(&turn_id).await;
    }
    actor.remember_prompt(params.client_request_id.as_str(), &turn_id);
    actor.index_now().await;
    spawn_turn(Arc::clone(state), Arc::clone(&actor), turn_id.clone());
    to_value(SessionPromptResult { turn_id })
}

async fn cancel(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionCancelParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    actor
        .session
        .cancel(Some(&params.turn_id))
        .await
        .map_err(|error| error.code())?;
    to_value(SessionCancelResult {})
}

async fn set_model(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionSetModelParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    validate_model(state, &params.model_ref).await?;
    actor
        .session
        .set_model(params.model_ref.clone())
        .await
        .map_err(|error| error.code())?;
    if let Some(protocol) = crate::state::protocol_of(state, &params.model_ref) {
        let _ = actor.session.set_protocol(protocol);
    }
    actor
        .session
        .set_context_window(context_window_of(state, &params.model_ref));
    to_value(SessionSetModelResult {})
}

async fn resume(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionResumeParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let parent = actor
        .session
        .turn(&params.interrupted_turn_id)
        .map_err(|error| error.code())?
        .ok_or(ErrorCode::NotFound)?;
    if !matches!(parent.state, TurnState::Interrupted | TurnState::Failed) {
        return Err(ErrorCode::InvalidParams);
    }
    let turn_id = actor
        .session
        .resume_from(params.interrupted_turn_id)
        .await
        .map_err(|error| error.code())?;
    if let Some(workspace) = state.workspace(&actor.workspace_id) {
        workspace.begin_turn(&turn_id).await;
    }
    actor.index_now().await;
    spawn_turn(Arc::clone(state), Arc::clone(&actor), turn_id.clone());
    to_value(SessionResumeResult { turn_id })
}

async fn compact(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionCompactParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    actor
        .session
        .compact_now(Arc::clone(&state.gateway))
        .await
        .map_err(|error| error.code())?;
    actor.index_now().await;
    to_value(SessionCompactResult {})
}

async fn delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionDeleteParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    actor.cancel_running().await;
    let session_id = actor.session.id().clone();
    state.unregister_session(&session_id);
    actor.close().await;
    let access = state.index.access().await?;
    windagent_store::retention::delete_session(&access.writer, &session_id)
        .map_err(|_| ErrorCode::Internal)?;
    to_value(SessionDeleteResult {})
}

async fn rename(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionRenameParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    actor
        .session
        .rename(&params.title)
        .await
        .map_err(|error| error.code())?;
    actor.index_now().await;
    to_value(SessionRenameResult {})
}

async fn set_mode(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SessionSetModeParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn plan_execute(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: PlanExecuteParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn spec_get(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SpecGetParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn spec_update_task(_ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let _: SpecUpdateTaskParams = parse(params)?;
    Err(ErrorCode::NotFound)
}

async fn respond(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: PermissionRespondParams = parse(params)?;
    let state = ctx.state();
    let actors: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| sessions.values().cloned().collect())
        .unwrap_or_default();
    let decision: PermissionDecision = params.decision;
    let mut outcome = Err(ErrorCode::ApprovalInvalid);
    for actor in actors {
        match actor.session.permissions().respond(
            &params.request_id,
            decision,
            &params.approval_token,
        ) {
            Ok(()) => return to_value(PermissionRespondResult {}),
            Err(code) => {
                if code != ErrorCode::ApprovalInvalid {
                    outcome = Err(code);
                }
            }
        }
    }
    outcome.and_then(|()| to_value(PermissionRespondResult {}))
}

fn parse_turn_state(value: &str) -> Option<TurnState> {
    serde_json::from_value(Value::String(value.to_string())).ok()
}
