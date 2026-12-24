//! `session/*` and `permission/respond` handlers (API-G3-004/005).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ErrorCode, PERMISSION_RESPOND, PLAN_EXECUTE, PermissionRespondParams, PermissionRespondResult,
    PlanExecuteParams, RpcError, SESSION_CANCEL, SESSION_COMPACT, SESSION_DELETE, SESSION_LIST,
    SESSION_LOAD, SESSION_NEW, SESSION_PROMPT, SESSION_RENAME, SESSION_RESUME, SESSION_SET_MODE,
    SESSION_SET_MODEL, SPEC_GET, SPEC_UPDATE_TASK, SessionCancelParams, SessionCancelResult,
    SessionCompactParams, SessionCompactResult, SessionDeleteParams, SessionDeleteResult,
    SessionListParams, SessionListResult, SessionLoadParams, SessionLoadResult, SessionNewParams,
    SessionNewResult, SessionPromptParams, SessionPromptResult, SessionRenameParams,
    SessionRenameResult, SessionResumeParams, SessionResumeResult, SessionSetModeParams,
    SessionSetModeResult, SessionSetModelParams, SessionSetModelResult, SessionSteerParams,
    SessionSteerResult, SessionSummary, SpecGetParams, SpecGetResult, SpecUpdateTaskParams,
    SpecUpdateTaskResult, TurnState,
};
use windagent_session_store::index::IndexReader;
use windagent_types::Failure;

use super::{HandlerResult, HostContext, parse, require_session, safe, to_value};
use crate::conversation::{self, plan, turn};
use crate::{rpc::Router, sessions::SessionActor};

pub(crate) fn register(router: &mut Router) {
    router.register_detailed(SESSION_NEW, "session", |ctx, params| {
        Box::pin(new_session(ctx, params))
    });
    router.register(SESSION_LIST, "session", |ctx, params| {
        Box::pin(list(ctx, params))
    });
    router.register(SESSION_LOAD, "session", |ctx, params| {
        Box::pin(load(ctx, params))
    });
    router.register_detailed(SESSION_PROMPT, "session", |ctx, params| {
        Box::pin(prompt(ctx, params))
    });
    router.register(SESSION_CANCEL, "session", |ctx, params| {
        Box::pin(cancel(ctx, params))
    });
    router.register(
        windagent_protocol::v3::SESSION_STEER,
        "session",
        |ctx, params| Box::pin(steer(ctx, params)),
    );
    router.register_detailed(SESSION_SET_MODEL, "session", |ctx, params| {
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
    router.register_detailed(SESSION_SET_MODE, "session", |ctx, params| {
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

async fn new_session(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionNewParams = parse(params).map_err(RpcError::from_code)?;
    let new = conversation::NewSession {
        workspace_id: params.workspace_id,
        model_ref: params.model_ref,
        title: params.title,
        mode: params.mode,
        execution: params.execution,
        host_permission_mode: params.host_permission_mode,
        vm: params.vm,
    };
    let created = conversation::create(ctx.state(), new).await?;
    to_value(SessionNewResult {
        session_id: created.session_id,
        execution: Some(created.execution),
        fallback_reason: created.fallback_reason,
    })
    .map_err(RpcError::from_code)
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
        let is_shared_vm =
            crate::vm::session::has_proxy_metadata(std::path::Path::new(&row.log_path));
        sessions.push(SessionSummary {
            session_id: row.id,
            workspace_id: row.workspace_id,
            title: (!row.title.is_empty()).then_some(row.title),
            updated_ms: safe(row.updated.max(0) as u64),
            last_turn_state,
            execution: is_shared_vm.then_some(windagent_protocol::v3::SessionExecution::Vm),
            shared_vm: is_shared_vm.then_some(true),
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
    let is_shared_vm = crate::vm::session::has_proxy_metadata(actor.session.log_path());
    to_value(SessionLoadResult {
        items: page.items,
        next_after_seq: page.next_after_seq.map(safe),
        has_more_before: page.has_more_before,
        shared_vm: is_shared_vm.then_some(true),
    })
}

async fn prompt(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionPromptParams = parse(params).map_err(RpcError::from_code)?;
    let turn_id = turn::start(
        ctx.state(),
        &params.session_id,
        params.client_request_id.as_str(),
        params.content,
        params.model_ref,
    )
    .await?;
    to_value(SessionPromptResult { turn_id }).map_err(RpcError::from_code)
}

async fn steer(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionSteerParams = parse(params)?;
    let accepted = turn::steer(
        ctx.state(),
        &params.session_id,
        &params.turn_id,
        params.client_request_id.as_str(),
        params.content,
    )
    .await
    .map_err(code)?;
    to_value(SessionSteerResult { accepted })
}

async fn cancel(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionCancelParams = parse(params)?;
    turn::cancel(ctx.state(), &params.session_id, &params.turn_id)
        .await
        .map_err(code)?;
    to_value(SessionCancelResult {})
}

async fn set_model(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionSetModelParams = parse(params).map_err(RpcError::from_code)?;
    conversation::set_model(ctx.state(), &params.session_id, &params.model_ref).await?;
    to_value(SessionSetModelResult {}).map_err(RpcError::from_code)
}

async fn resume(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionResumeParams = parse(params)?;
    let turn_id = turn::resume(ctx.state(), &params.session_id, params.interrupted_turn_id)
        .await
        .map_err(code)?;
    to_value(SessionResumeResult { turn_id })
}

async fn compact(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionCompactParams = parse(params)?;
    conversation::compact(ctx.state(), &params.session_id)
        .await
        .map_err(code)?;
    to_value(SessionCompactResult {})
}

async fn delete(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionDeleteParams = parse(params)?;
    conversation::delete(ctx.state(), &params.session_id)
        .await
        .map_err(code)?;
    to_value(SessionDeleteResult {})
}

async fn rename(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionRenameParams = parse(params)?;
    conversation::rename(ctx.state(), &params.session_id, &params.title)
        .await
        .map_err(code)?;
    to_value(SessionRenameResult {})
}

async fn set_mode(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionSetModeParams = parse(params).map_err(RpcError::from_code)?;
    let mode = conversation::set_mode(ctx.state(), &params.session_id, params.mode).await?;
    to_value(SessionSetModeResult { mode }).map_err(RpcError::from_code)
}

async fn plan_execute(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: PlanExecuteParams = parse(params)?;
    let started = plan::execute(ctx.state(), params).await.map_err(code)?;
    to_value(started)
}

async fn spec_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SpecGetParams = parse(params)?;
    let record = plan::spec(ctx.state(), &params.workspace_id, &params.spec_id)
        .await
        .map_err(code)?;
    to_value(SpecGetResult {
        spec_id: record.spec_id,
        requirements_path: record.requirements_path,
        design_path: record.design_path,
        tasks_path: record.tasks_path,
        tasks: record.tasks,
    })
}

async fn spec_update_task(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SpecUpdateTaskParams = parse(params)?;
    let record = plan::update_task(
        ctx.state(),
        &params.workspace_id,
        &params.spec_id,
        &params.task_id,
        params.status,
    )
    .await
    .map_err(code)?;
    to_value(SpecUpdateTaskResult {
        tasks: record.tasks,
    })
}

async fn respond(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: PermissionRespondParams = parse(params)?;
    conversation::answer_permission(
        ctx.state(),
        &params.request_id,
        &params.approval_token,
        params.decision,
        params.remember.unwrap_or(false),
    )
    .map_err(code)?;
    to_value(PermissionRespondResult {})
}

fn code(error: Failure) -> ErrorCode {
    error.code
}

fn parse_turn_state(value: &str) -> Option<TurnState> {
    serde_json::from_value(Value::String(value.to_string())).ok()
}
