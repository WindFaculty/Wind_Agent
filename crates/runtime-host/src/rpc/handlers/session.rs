//! `session/*` and `permission/respond` handlers (API-G3-004/005).

use crate::models::validate_model;
use crate::state::spawn_turn;
use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::RpcCode;
use windagent_protocol::v3::{
    ContentBlock, ErrorCode, ModeSource, PERMISSION_RESPOND, PLAN_EXECUTE, PermissionDecision,
    PermissionRespondParams, PermissionRespondResult, PlanExecuteParams, PlanExecutePlace,
    PlanExecuteResult, PlanNotExecutableReason, PlanTargetKind, RpcError, SESSION_CANCEL,
    SESSION_COMPACT, SESSION_DELETE, SESSION_LIST, SESSION_LOAD, SESSION_NEW, SESSION_PROMPT,
    SESSION_RENAME, SESSION_RESUME, SESSION_SET_MODE, SESSION_SET_MODEL, SPEC_GET,
    SPEC_UPDATE_TASK, SessionCancelParams, SessionCancelResult, SessionCompactParams,
    SessionCompactResult, SessionDeleteParams, SessionDeleteResult, SessionListParams,
    SessionListResult, SessionLoadParams, SessionLoadResult, SessionMode, SessionNewParams,
    SessionNewResult, SessionPromptParams, SessionPromptResult, SessionRenameParams,
    SessionRenameResult, SessionResumeParams, SessionResumeResult, SessionSetModeParams,
    SessionSetModeResult, SessionSetModelParams, SessionSetModelResult, SessionSteerParams,
    SessionSteerResult, SessionSummary, SpecGetParams, SpecGetResult, SpecTaskStatus,
    SpecUpdateTaskParams, SpecUpdateTaskResult, TurnState,
};
use windagent_session_store::index::IndexReader;

use super::{
    HandlerResult, HostContext, parse, require_session, require_workspace, safe, to_value,
};
use crate::{
    models::context_window_of, rpc::Router, session_config::SessionConfig, sessions::SessionActor,
    state::HostState, vm::session::VmSessionProxy,
};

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

fn detailed_error(code: ErrorCode, message: String) -> RpcError {
    RpcError {
        code: code.rpc_code(),
        message,
        data: code,
    }
}

async fn new_session(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionNewParams = serde_json::from_value(params)
        .map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
    let state = ctx.state();
    let settings = state.settings_snapshot();
    let requested_execution = params
        .execution
        .unwrap_or_else(|| settings.effective_default_execution());
    if params.mode == Some(SessionMode::Orchestrate) && !settings.effective_orchestration_enabled()
    {
        return Err(detailed_error(
            ErrorCode::InvalidParams,
            "Chế độ Điều phối đang tắt (orchestration.enabled=false).".to_string(),
        ));
    }
    if params.mode == Some(SessionMode::Orchestrate)
        && requested_execution == windagent_protocol::v3::SessionExecution::Vm
    {
        return Err(detailed_error(
            ErrorCode::InvalidParams,
            "Chế độ Điều phối chỉ chạy trên host: tạo phiên với execution=\"host\" (không hỗ trợ máy ảo)."
                .to_string(),
        ));
    }
    let result = create_session_for_request(state, params)
        .await
        .map_err(RpcError::from_code)?;
    serde_json::to_value(result).map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

fn permission_only(mode: windagent_protocol::v3::HostPermissionMode) -> SessionConfig {
    SessionConfig {
        permission: Some(mode.into()),
        ..SessionConfig::default()
    }
}

async fn create_session_for_request(
    state: &Arc<crate::state::HostState>,
    params: SessionNewParams,
) -> Result<SessionNewResult, ErrorCode> {
    let workspace = require_workspace(state, &params.workspace_id).await?;
    validate_model(state, &params.model_ref).await?;
    let settings = state.settings_snapshot();
    let requested_execution = params
        .execution
        .unwrap_or_else(|| settings.effective_default_execution());
    let model_ref = params.model_ref.clone();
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

    let mut effective_execution = requested_execution;
    let mut fallback_reason: Option<String> = None;

    if requested_execution == windagent_protocol::v3::SessionExecution::Host {
        if let Some(mode) = params.host_permission_mode {
            actor.configure(permission_only(mode))?;
        }
    } else {
        // G7 P7a (REQ-G7-012): kiểm tra WHP + gói nvx trước khi khởi tạo phiên máy ảo.
        // Nếu máy không có WHP hoặc AgentVm không khởi động được thì rơi về phiên host auto
        // và trả thông báo tiếng Việt rõ ràng qua `SessionNewResult.fallback_reason`.
        let vm_error = match state.vm.probe() {
            windagent_vm::runtime::ProbeResult::Unavailable(reason) => Some(reason),
            windagent_vm::runtime::ProbeResult::Available => {
                let use_shared =
                    crate::vm::session::VmSessionManager::shared_sessions_enabled(&settings);
                if use_shared {
                    state
                        .vm_sessions
                        .create_session(state, &actor, &model_ref, params.vm.as_ref())
                        .await
                        .err()
                } else {
                    state
                        .attach_own_machine(&actor, params.vm.as_ref(), &model_ref)
                        .await
                        .err()
                        .map(|code| {
                            format!("Không khởi tạo được máy ảo của phiên (mã lỗi {code:?}).")
                        })
                }
            }
        };

        if let Some(reason) = vm_error {
            effective_execution = windagent_protocol::v3::SessionExecution::Host;
            actor.configure(permission_only(
                windagent_protocol::v3::HostPermissionMode::Auto,
            ))?;
            let message = format!(
                "Không thể tạo phiên trong máy ảo ({reason}). Phiên đã chuyển sang chế độ Host tự động."
            );
            state.log.log(
                "session_vm_fallback",
                serde_json::json!({
                    "session_id": session_id.as_str(),
                    "reason": reason,
                }),
            );
            fallback_reason = Some(message);
        }
    }

    Ok(SessionNewResult {
        session_id,
        execution: Some(effective_execution),
        fallback_reason,
    })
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

/// Nối lại với máy ảo dùng chung nếu phiên chạy ở đó, bật máy khi nó đang tắt.
async fn shared_machine(
    state: &crate::vm::Machines,
    actor: &Arc<SessionActor>,
) -> Result<Option<Arc<VmSessionProxy>>, RpcError> {
    state
        .vm_sessions
        .connected(state, actor)
        .await
        .map_err(|error| {
            detailed_error(
                ErrorCode::Internal,
                format!("Không nối lại được với máy ảo dùng chung: {error}"),
            )
        })
}

async fn prompt(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionPromptParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    let shared = shared_machine(state, &actor).await?;
    start_turn(state, &actor, shared, params)
        .await
        .map_err(RpcError::from_code)
}

async fn start_turn(
    state: &Arc<HostState>,
    actor: &Arc<SessionActor>,
    shared: Option<Arc<VmSessionProxy>>,
    params: SessionPromptParams,
) -> HandlerResult {
    if let Some(turn_id) = actor.remembered_turn(params.client_request_id.as_str()) {
        return to_value(SessionPromptResult { turn_id });
    }
    state.memory.session_busy(actor.session.id());
    if let Some(model) = &params.model_ref {
        validate_model(state, model).await?;
    }
    actor.name_after(&params.content).await?;
    if let Some(proxy) = shared {
        if let Some(model) = &params.model_ref {
            state
                .vm_sessions
                .set_model(state, &params.session_id, model)
                .await?;
        }
        let (prompt_text, attachments) = crate::vm::session::split_prompt_content(params.content);
        let turn_id = proxy
            .turn_start(prompt_text, attachments)
            .await
            .map_err(|error| {
                eprintln!(
                    "windagent-runtime-host: turn/start trên máy ảo dùng chung {} lỗi: {error}",
                    params.session_id
                );
                ErrorCode::Internal
            })?;
        if let Some(workspace) = state.workspace(&actor.workspace_id) {
            workspace.begin_turn(&turn_id).await;
        }
        actor.remember_prompt(params.client_request_id.as_str(), &turn_id);
        return to_value(SessionPromptResult { turn_id });
    }
    let turn_id = actor
        .session
        .prompt(params.content, params.model_ref.clone())
        .await
        .map_err(|error| error.code())?;
    if let Some(model) = &params.model_ref {
        if let Some(protocol) = crate::models::protocol_of(state, model) {
            let _ = actor.session.set_protocol(protocol);
        }
        actor
            .session
            .set_context_window(context_window_of(state, model));
        let _ = actor
            .session
            .set_context_settings(state.settings_snapshot().context);
    }
    if let Some(workspace) = state.workspace(&actor.workspace_id) {
        workspace.begin_turn(&turn_id).await;
    }
    actor.remember_prompt(params.client_request_id.as_str(), &turn_id);
    actor.index_now().await;
    spawn_turn(Arc::clone(state), Arc::clone(actor), turn_id.clone());
    to_value(SessionPromptResult { turn_id })
}

/// `session/steer` (G6 V6-B): gửi thêm chỉ dẫn cho lượt đang chạy. Lặp lại cùng
/// `client_request_id` trả kết quả đầu tiên và không xếp hàng lần nữa.
async fn steer(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionSteerParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    let SessionSteerParams {
        turn_id,
        client_request_id,
        content,
        ..
    } = params;
    if let Some(proxy) = state.vm_sessions.live(&params.session_id).await {
        if let Some(accepted) = actor.remembered_steer(client_request_id.as_str()) {
            return to_value(SessionSteerResult { accepted });
        }
        let (text, _) = crate::vm::session::split_prompt_content(content);
        let accepted = proxy.turn_steer(&turn_id, text).await.map_err(|error| {
            eprintln!(
                "windagent-runtime-host: turn/steer trên máy ảo dùng chung {} lỗi: {error}",
                params.session_id
            );
            ErrorCode::Internal
        })?;
        actor.remember_steer(client_request_id.as_str(), accepted);
        return to_value(SessionSteerResult { accepted });
    }
    let accepted = actor
        .steer_once(client_request_id.as_str(), || {
            actor.session.steer(&turn_id, content)
        })
        .map_err(|error| error.code())?;
    if accepted {
        actor.index_now().await;
    }
    to_value(SessionSteerResult { accepted })
}

async fn cancel(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionCancelParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(proxy) = state.vm_sessions.live(&params.session_id).await {
        proxy.turn_cancel(&params.turn_id).await.map_err(|error| {
            eprintln!(
                "windagent-runtime-host: turn/cancel trên máy ảo dùng chung {} lỗi: {error}",
                params.session_id
            );
            ErrorCode::Internal
        })?;
        return to_value(SessionCancelResult {});
    }
    actor
        .session
        .cancel(Some(&params.turn_id))
        .await
        .map_err(|error| error.code())?;
    to_value(SessionCancelResult {})
}

async fn set_model(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionSetModelParams = parse(params).map_err(RpcError::from_code)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    validate_model(state, &params.model_ref)
        .await
        .map_err(RpcError::from_code)?;
    let in_shared_vm = shared_machine(state, &actor).await?.is_some();
    change_model(state, &actor, in_shared_vm, params)
        .await
        .map_err(RpcError::from_code)
}

async fn change_model(
    state: &Arc<HostState>,
    actor: &Arc<SessionActor>,
    in_shared_vm: bool,
    params: SessionSetModelParams,
) -> HandlerResult {
    if in_shared_vm {
        state
            .vm_sessions
            .set_model(state, &params.session_id, &params.model_ref)
            .await?;
        if let Some(protocol) = crate::models::protocol_of(state, &params.model_ref) {
            let _ = actor.session.set_protocol(protocol);
        }
        actor
            .session
            .set_context_window(context_window_of(state, &params.model_ref));
        return to_value(SessionSetModelResult {});
    }
    actor
        .session
        .set_model(params.model_ref.clone())
        .await
        .map_err(|error| error.code())?;
    if let Some(protocol) = crate::models::protocol_of(state, &params.model_ref) {
        let _ = actor.session.set_protocol(protocol);
    }
    actor
        .session
        .set_context_window(context_window_of(state, &params.model_ref));
    let _ = actor
        .session
        .set_context_settings(state.settings_snapshot().context);
    to_value(SessionSetModelResult {})
}

async fn resume(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionResumeParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    state.memory.session_busy(actor.session.id());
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
    state.memory.session_busy(actor.session.id());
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
    state.memory.session_busy(actor.session.id());
    actor.cancel_running().await;
    let session_id = actor.session.id().clone();
    state.unregister_session(&session_id);
    if state.vm_sessions.is_loaded(&session_id).await
        || crate::vm::session::has_proxy_metadata(actor.session.log_path())
    {
        // G7 P5: shutdown{graceful} -> detach_session (giữ thư mục để cleanup_finished
        // dọn sau theo Q-G7-18) -> thu hồi lease.
        state.vm_sessions.close_session(&session_id, true).await;
    } else {
        // G6: thu hồi token gateway + dừng quota watcher, đồng thời xóa hẳn máy
        // ảo của phiên (kill tiến trình OpenVMM + gỡ thư mục phiên gồm scratch)
        // — trước đây chỉ dọn tài nguyên trên host nên VM rò rỉ chạy mãi và thư
        // mục VM nằm lại trên đĩa. Lỗi dọn VM chỉ ghi log, không làm hỏng xóa phiên.
        state.vm.delete_session_vm(session_id.as_str()).await;
    }
    actor.close().await;
    let access = state.index.access().await?;
    windagent_session_store::retention::delete_session(&access.writer, &session_id)
        .map_err(|_| ErrorCode::Internal)?;
    state
        .work
        .with_conn(|conn| Ok(crate::session_config::delete(conn, &session_id)?))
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

async fn set_mode(ctx: Arc<HostContext>, params: Value) -> Result<Value, RpcError> {
    let params: SessionSetModeParams = serde_json::from_value(params)
        .map_err(|_| RpcError::from_code(ErrorCode::InvalidParams))?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id)
        .await
        .map_err(RpcError::from_code)?;
    if params.mode == SessionMode::Orchestrate
        && !state.settings_snapshot().effective_orchestration_enabled()
    {
        return Err(detailed_error(
            ErrorCode::InvalidParams,
            "Chế độ Điều phối đang tắt (orchestration.enabled=false).".to_string(),
        ));
    }
    if params.mode == SessionMode::Orchestrate {
        let on_shared_vm = state.vm_sessions.get(&params.session_id).await.is_some();
        let on_session_vm = state
            .vm
            .manager()
            .record(params.session_id.as_str())
            .ok()
            .flatten()
            .is_some();
        if on_shared_vm || on_session_vm {
            return Err(detailed_error(
                ErrorCode::InvalidParams,
                "Chế độ Điều phối chỉ chạy trên host: không hỗ trợ phiên trong máy ảo.".to_string(),
            ));
        }
    }
    if let Some(proxy) = shared_machine(state, &actor).await? {
        let mode = proxy.set_mode(params.mode).await.map_err(|error| {
            eprintln!(
                "windagent-runtime-host: session/set_mode trên máy ảo dùng chung {} lỗi: {error}",
                params.session_id
            );
            RpcError::from_code(ErrorCode::Internal)
        })?;
        actor.index_now().await;
        return serde_json::to_value(SessionSetModeResult { mode })
            .map_err(|_| RpcError::from_code(ErrorCode::Internal));
    }
    let mode = actor
        .session
        .set_mode(params.mode, ModeSource::User)
        .await
        .map_err(|error| RpcError::from_code(error.code()))?;
    if mode == SessionMode::Orchestrate
        && state.settings_snapshot().effective_orchestration_enabled()
        && matches!(actor.session.orchestration_service(), Ok(None))
    {
        let _ = actor.session.set_orchestration_service(
            crate::orchestration::service::HostOrchestrationService::new(state),
        );
    }
    actor.index_now().await;
    serde_json::to_value(SessionSetModeResult { mode })
        .map_err(|_| RpcError::from_code(ErrorCode::Internal))
}

async fn plan_execute(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: PlanExecuteParams = parse(params)?;
    let state = ctx.state();
    let origin = require_session(state, &params.session_id).await?;
    let workspace = require_workspace(state, &origin.workspace_id).await?;

    if params.place == PlanExecutePlace::Here
        && let Ok(Some(turn_id)) = origin.session.active_turn()
    {
        let terminal = origin
            .session
            .turn(&turn_id)
            .ok()
            .flatten()
            .map(|turn| turn.is_terminal())
            .unwrap_or(true);
        if !terminal {
            return Err(ErrorCode::WorkspaceBusy { turn_id });
        }
    }

    let (execution_key, seed_prompt, target_title, spec_task) = match params.target.kind {
        PlanTargetKind::Plan => {
            if params.task_id.is_some() {
                return Err(ErrorCode::NotFound);
            }
            let plan_id = params.target.id.clone();
            if origin
                .session
                .is_plan_executed(&plan_id)
                .map_err(|error| error.code())?
            {
                return Err(ErrorCode::PlanNotExecutable {
                    reason: PlanNotExecutableReason::AlreadyExecuted,
                });
            }
            let proposed = origin
                .session
                .proposed_plans()
                .map_err(|error| error.code())?;
            let Some(plan) = proposed.iter().find(|entry| entry.plan_id == plan_id) else {
                return Err(ErrorCode::PlanNotExecutable {
                    reason: PlanNotExecutableReason::NotFound,
                });
            };
            let is_latest = proposed
                .last()
                .is_some_and(|latest| latest.plan_id == plan_id);
            if !is_latest {
                return Err(ErrorCode::PlanNotExecutable {
                    reason: PlanNotExecutableReason::Superseded,
                });
            }
            // Prefer the file on disk in case the user edited the plan in the editor.
            let plan_text = windagent_agent_context::plan::resolve_plan_target(
                &*workspace.workspace,
                &format!("{plan_id}.md"),
            )
            .ok()
            .and_then(|(abs, _)| std::fs::read_to_string(abs).ok())
            .unwrap_or_else(|| plan.text.clone());
            let prompt =
                format!("Thực hiện kế hoạch đã được người dùng duyệt sau đây:\n\n{plan_text}");
            (plan_id, prompt, plan.title.clone(), None)
        }
        PlanTargetKind::Spec => {
            let spec_id = params.target.id.clone();
            let spec = windagent_agent_context::plan::load_spec(&*workspace.workspace, &spec_id)
                .map_err(|code| match code {
                    ErrorCode::NotFound => ErrorCode::PlanNotExecutable {
                        reason: PlanNotExecutableReason::NotFound,
                    },
                    other => other,
                })?;
            if let Some(task_id) = params.task_id.clone() {
                let Some(task) = spec.tasks.iter().find(|entry| entry.id == task_id) else {
                    return Err(ErrorCode::NotFound);
                };
                let unmet = windagent_agent_context::plan::unmet_dependencies(&spec.tasks, task);
                if !unmet.is_empty() {
                    return Err(ErrorCode::DependencyUnmet { task_ids: unmet });
                }
                if matches!(task.status, SpecTaskStatus::Done | SpecTaskStatus::Running) {
                    return Err(ErrorCode::PlanNotExecutable {
                        reason: PlanNotExecutableReason::AlreadyExecuted,
                    });
                }
                let prompt = format_spec_execution_prompt(&spec, Some((&task.id, &task.title)));
                let title = Some(format!("Spec {}: {}", spec.spec_id, task.id));
                let key = format!("{spec_id}:{task_id}");
                (key, prompt, title, Some((spec_id, task_id)))
            } else {
                if origin
                    .session
                    .is_plan_executed(&spec_id)
                    .map_err(|error| error.code())?
                {
                    return Err(ErrorCode::PlanNotExecutable {
                        reason: PlanNotExecutableReason::AlreadyExecuted,
                    });
                }
                let prompt = format_spec_execution_prompt(&spec, None);
                let title = Some(format!("Spec {}", spec.spec_id));
                (spec_id, prompt, title, None)
            }
        }
    };

    let seed_content = vec![ContentBlock::Text { text: seed_prompt }];

    match params.place {
        PlanExecutePlace::Here => {
            let target_session_id = origin.session.id().clone();
            origin
                .session
                .record_plan_executed(
                    execution_key,
                    PlanExecutePlace::Here,
                    target_session_id.clone(),
                )
                .await
                .map_err(|error| error.code())?;
            origin
                .session
                .set_mode(SessionMode::Normal, ModeSource::Execute)
                .await
                .map_err(|error| error.code())?;
            if let Some((ref spec_id, ref task_id)) = spec_task {
                let updated = windagent_agent_context::plan::mark_spec_task_running(
                    &*workspace.workspace,
                    spec_id,
                    task_id,
                )?;
                let _ = origin.session.emit_spec_updated(&updated, None).await;
            }
            let turn_id = origin
                .session
                .prompt(seed_content, None)
                .await
                .map_err(|error| error.code())?;
            if let Some((spec_id, task_id)) = spec_task {
                origin
                    .session
                    .set_active_spec_task(turn_id.clone(), spec_id, task_id);
            }
            workspace.begin_turn(&turn_id).await;
            origin.index_now().await;
            spawn_turn(Arc::clone(state), Arc::clone(&origin), turn_id.clone());
            to_value(PlanExecuteResult {
                session_id: target_session_id,
                turn_id,
                mode: SessionMode::Normal,
            })
        }
        PlanExecutePlace::NewSession => {
            let model_ref = origin.session.model_ref().map_err(|error| error.code())?;
            let target = SessionActor::create(
                Arc::clone(state),
                Arc::clone(&workspace),
                model_ref,
                target_title,
                Some(SessionMode::Normal),
            )
            .await?;
            let target_session_id = target.session.id().clone();
            state.register_session(Arc::clone(&target));
            origin
                .session
                .record_plan_executed(
                    execution_key,
                    PlanExecutePlace::NewSession,
                    target_session_id.clone(),
                )
                .await
                .map_err(|error| error.code())?;
            if let Some((ref spec_id, ref task_id)) = spec_task {
                let updated = windagent_agent_context::plan::mark_spec_task_running(
                    &*workspace.workspace,
                    spec_id,
                    task_id,
                )?;
                let _ = origin.session.emit_spec_updated(&updated, None).await;
                let _ = target.session.emit_spec_updated(&updated, None).await;
            }
            origin.index_now().await;
            let turn_id = target
                .session
                .prompt(seed_content, None)
                .await
                .map_err(|error| error.code())?;
            if let Some((spec_id, task_id)) = spec_task {
                target
                    .session
                    .set_active_spec_task(turn_id.clone(), spec_id, task_id);
            }
            workspace.begin_turn(&turn_id).await;
            target.index_now().await;
            spawn_turn(Arc::clone(state), Arc::clone(&target), turn_id.clone());
            to_value(PlanExecuteResult {
                session_id: target_session_id,
                turn_id,
                mode: SessionMode::Normal,
            })
        }
    }
}

fn format_spec_execution_prompt(
    spec: &windagent_agent_api::plan::SpecRecord,
    selected_task: Option<(&str, &str)>,
) -> String {
    let mut prompt = String::new();
    match selected_task {
        Some((task_id, task_title)) => {
            prompt.push_str(&format!(
                "Thực hiện task `{task_id}` ({task_title}) của spec `{}`.\n\
                 Sau khi hoàn thành, cập nhật `tasks.md` đánh dấu `[x]` cho `{task_id}` bằng `write_plan` trước khi kết thúc.\n",
                spec.spec_id
            ));
        }
        None => {
            prompt.push_str(&format!(
                "Thực hiện spec `{}` theo thứ tự phụ thuộc trong `tasks.md`.\n",
                spec.spec_id
            ));
        }
    }
    if let Some(req) = &spec.requirements {
        prompt.push_str(&format!("\n## {}\n\n{req}\n", spec.requirements_path));
    }
    if let Some(design) = &spec.design {
        prompt.push_str(&format!("\n## {}\n\n{design}\n", spec.design_path));
    }
    if let Some(tasks_md) = &spec.tasks_markdown {
        prompt.push_str(&format!("\n## {}\n\n{tasks_md}\n", spec.tasks_path));
    }
    prompt
}

async fn spec_get(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SpecGetParams = parse(params)?;
    let state = ctx.state();
    let workspace = require_workspace(state, &params.workspace_id).await?;
    let record = windagent_agent_context::plan::load_spec(&*workspace.workspace, &params.spec_id)?;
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
    let state = ctx.state();
    let workspace = require_workspace(state, &params.workspace_id).await?;
    let record = windagent_agent_context::plan::update_spec_task(
        &*workspace.workspace,
        &params.spec_id,
        &params.task_id,
        params.status,
    )?;
    let actors: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| {
            sessions
                .values()
                .filter(|actor| actor.workspace_id == params.workspace_id)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for actor in actors {
        let _ = actor.session.emit_spec_updated(&record, None).await;
        actor.index_now().await;
    }
    to_value(SpecUpdateTaskResult {
        tasks: record.tasks,
    })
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
    for actor in actors {
        if !actor.session.permissions().has_pending(&params.request_id) {
            continue;
        }
        return actor
            .session
            .permissions()
            .respond_with(
                &params.request_id,
                decision,
                &params.approval_token,
                params.remember.unwrap_or(false),
            )
            .and_then(|()| to_value(PermissionRespondResult {}));
    }
    Err(ErrorCode::ApprovalInvalid)
}

fn parse_turn_state(value: &str) -> Option<TurnState> {
    serde_json::from_value(Value::String(value.to_string())).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use futures_util::future::BoxFuture;
    use tokio::sync::mpsc;
    use windagent_protocol::v3::guest_runtime::GuestInitializeResult;
    use windagent_protocol::v3::{
        HostPermissionMode, ModelRef, SessionExecution, StorageMode, WorkspaceId,
    };
    use windagent_types::Profile;

    use crate::memory::HostPaths;
    use crate::sessions::WorkspaceActor;
    use crate::state::HostState;
    use crate::vm::session::{
        GuestConnection, GuestRuntimeTransport, GuestStreamWriter, TransportEvent,
    };

    fn unique_temp_dir(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "wa-p7a-{label}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    async fn setup_test_host(label: &str) -> (std::path::PathBuf, Arc<HostState>, WorkspaceId) {
        let root = unique_temp_dir(label);
        let profile_dir = root.join("profile");
        let ws_dir = root.join("workspace");
        std::fs::create_dir_all(&ws_dir).expect("create workspace");
        let paths = HostPaths::from_root(Profile::Dev, &profile_dir).expect("HostPaths");
        let state = HostState::new(paths).expect("HostState::new");
        let opened = state.registry.open(&ws_dir).expect("open workspace");
        let ws_id = opened.id().clone();
        let ws_actor = WorkspaceActor::open(Arc::clone(&state), opened, StorageMode::AppData)
            .await
            .expect("WorkspaceActor");
        state
            .workspaces
            .write()
            .expect("workspaces write")
            .insert(ws_id.clone(), ws_actor);
        (root, state, ws_id)
    }

    struct FakeInitializeWriter {
        tx: mpsc::Sender<TransportEvent>,
        init_calls: Arc<AtomicUsize>,
    }

    impl GuestStreamWriter for FakeInitializeWriter {
        fn write<'a>(&'a self, data: &'a [u8], _close: bool) -> BoxFuture<'a, Result<(), String>> {
            let text = String::from_utf8_lossy(data).into_owned();
            Box::pin(async move {
                for line in text.lines() {
                    let Ok(msg) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let id = msg.get("id").cloned().unwrap_or(Value::from(1));
                    let result = match msg.get("method").and_then(Value::as_str) {
                        Some("initialize") => {
                            self.init_calls.fetch_add(1, Ordering::SeqCst);
                            serde_json::to_value(GuestInitializeResult {
                                guest_version: "0.1.0-test".to_string(),
                                seq_head: windagent_protocol::v3::SafeU64::new(0),
                            })
                            .expect("encode initialize result")
                        }
                        // `close_session` waits for this reply; answer like the
                        // real guest runtime instead of waiting for the timeout.
                        Some("shutdown") => serde_json::json!({ "ok": true }),
                        _ => continue,
                    };
                    let reply = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": result,
                    });
                    let mut line_bytes = serde_json::to_vec(&reply).expect("encode reply");
                    line_bytes.push(b'\n');
                    let _ = self.tx.send(TransportEvent::Stdout(line_bytes)).await;
                }
                Ok(())
            })
        }
    }

    struct FakeGuestTransport {
        spawn_calls: Arc<AtomicUsize>,
        init_calls: Arc<AtomicUsize>,
    }

    impl GuestRuntimeTransport for FakeGuestTransport {
        fn try_reattach<'a>(
            &'a self,
            _session_id: &'a str,
            _saved_exec_id: Option<&'a str>,
        ) -> BoxFuture<'a, Result<Option<GuestConnection>, String>> {
            Box::pin(async { Ok(None) })
        }

        fn spawn_serve<'a>(
            &'a self,
            session_id: &'a str,
        ) -> BoxFuture<'a, Result<GuestConnection, String>> {
            let sid = session_id.to_string();
            Box::pin(async move {
                self.spawn_calls.fetch_add(1, Ordering::SeqCst);
                let (tx, rx) = mpsc::channel(32);
                Ok(GuestConnection {
                    exec_id: format!("fake-exec-{sid}"),
                    existing: false,
                    writer: Arc::new(FakeInitializeWriter {
                        tx,
                        init_calls: Arc::clone(&self.init_calls),
                    }),
                    events: rx,
                    released: None,
                })
            })
        }

        fn detach_session<'a>(
            &'a self,
            _session_id: &'a str,
            _remove_data: bool,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
    }

    /// TC-G7-013 (runtime-host): mặc định không truyền `execution` mà máy không có WHP
    /// → tự rơi về phiên host auto (kể cả khi cấu hình chung đang là `ask`) và trả `fallback_reason` tiếng Việt.
    #[tokio::test]
    async fn session_new_falls_back_to_host_auto_when_whp_unavailable() {
        let (root, state, ws_id) = setup_test_host("no-whp").await;
        // Cài đặt chung là `ask`, để xác minh fallback vẫn ép phiên sang `host_permission_mode = auto`.
        {
            let mut settings = state.settings.write().expect("settings write");
            settings.host_permission_mode = Some(HostPermissionMode::Ask);
            settings.default_execution = None; // mặc định là vm
        }
        state.vm.set_probe_override(Some(Arc::new(|_| {
            windagent_vm::runtime::ProbeResult::Unavailable(
                "Hypervisor Platform (WHP) không khả dụng trên máy này".to_string(),
            )
        })));

        let result = create_session_for_request(
            &state,
            SessionNewParams {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: Some("Phiên mặc định".to_string()),
                mode: None,
                execution: None,
                host_permission_mode: None,
                vm: None,
            },
        )
        .await
        .expect("session/new must succeed via host auto fallback");

        assert_eq!(result.execution, Some(SessionExecution::Host));
        let reason = result
            .fallback_reason
            .as_deref()
            .expect("must return Vietnamese fallback_reason");
        assert!(reason.contains("Host tự động"), "reason: {reason}");
        assert!(reason.contains("WHP"), "reason: {reason}");
        assert!(
            !state.vm_sessions.is_loaded(&result.session_id).await,
            "fallback session must not be registered in vm_sessions"
        );
        let actor = state
            .session(&result.session_id)
            .expect("session registered");
        assert_eq!(
            actor.effective_permission(),
            crate::session_config::SessionPermission::Auto
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    /// TC-G7-013 (runtime-host): có WHP → `session/new` mặc định (execution = None)
    /// gọi proxy P5 (`VmSessionProxy`) qua transport giả, không có `fallback_reason`.
    #[tokio::test]
    async fn session_new_uses_p5_proxy_when_whp_available() {
        let (root, state, ws_id) = setup_test_host("with-whp").await;
        let spawn_calls = Arc::new(AtomicUsize::new(0));
        let init_calls = Arc::new(AtomicUsize::new(0));
        state.vm.set_probe_override(Some(Arc::new(|_| {
            windagent_vm::runtime::ProbeResult::Available
        })));
        let spawn_ref = Arc::clone(&spawn_calls);
        let init_ref = Arc::clone(&init_calls);
        state
            .vm_sessions
            .set_test_transport(Some(Arc::new(move |_sid, _vm| {
                Ok(Arc::new(FakeGuestTransport {
                    spawn_calls: Arc::clone(&spawn_ref),
                    init_calls: Arc::clone(&init_ref),
                }) as Arc<dyn GuestRuntimeTransport>)
            })));

        let result = create_session_for_request(
            &state,
            SessionNewParams {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: Some("Phiên máy ảo mặc định".to_string()),
                mode: None,
                execution: None,
                host_permission_mode: None,
                vm: None,
            },
        )
        .await
        .expect("session/new with WHP must succeed");

        assert_eq!(result.execution, Some(SessionExecution::Vm));
        assert_eq!(result.fallback_reason, None);
        assert_eq!(spawn_calls.load(Ordering::SeqCst), 1);
        assert_eq!(init_calls.load(Ordering::SeqCst), 1);
        assert!(state.vm_sessions.is_loaded(&result.session_id).await);

        state
            .vm_sessions
            .close_session(&result.session_id, false)
            .await;
        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Khi có WHP nhưng AgentVm không khởi động được → cũng rơi về host auto có thông báo.
    #[tokio::test]
    async fn session_new_falls_back_when_agent_vm_startup_fails() {
        let (root, state, ws_id) = setup_test_host("vm-fail").await;
        state.vm.set_probe_override(Some(Arc::new(|_| {
            windagent_vm::runtime::ProbeResult::Available
        })));
        state
            .vm_sessions
            .set_test_transport(Some(Arc::new(|_sid, _vm| {
                Err("Không khởi động được AgentVm default".to_string())
            })));

        let result = create_session_for_request(
            &state,
            SessionNewParams {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: None,
                mode: None,
                execution: Some(SessionExecution::Vm),
                host_permission_mode: None,
                vm: None,
            },
        )
        .await
        .expect("must fall back instead of failing");

        assert_eq!(result.execution, Some(SessionExecution::Host));
        let reason = result.fallback_reason.expect("fallback_reason");
        assert!(reason.contains("AgentVm"), "reason: {reason}");
        assert!(!state.vm_sessions.is_loaded(&result.session_id).await);

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }

    /// Chọn tường minh "Host tự động" (`execution = host`, `host_permission_mode = auto`)
    /// không probe VM và không có `fallback_reason`.
    #[tokio::test]
    async fn session_new_explicit_host_auto_skips_vm_and_sets_auto_mode() {
        let (root, state, ws_id) = setup_test_host("explicit-host").await;
        {
            let mut settings = state.settings.write().expect("settings write");
            settings.host_permission_mode = Some(HostPermissionMode::Ask);
        }
        let probe_calls = Arc::new(AtomicUsize::new(0));
        let probe_ref = Arc::clone(&probe_calls);
        state.vm.set_probe_override(Some(Arc::new(move |_| {
            probe_ref.fetch_add(1, Ordering::SeqCst);
            windagent_vm::runtime::ProbeResult::Available
        })));

        let result = create_session_for_request(
            &state,
            SessionNewParams {
                workspace_id: ws_id,
                model_ref: ModelRef::auto(),
                title: Some("Host auto".to_string()),
                mode: None,
                execution: Some(SessionExecution::Host),
                host_permission_mode: Some(HostPermissionMode::Auto),
                vm: None,
            },
        )
        .await
        .expect("explicit host session");

        assert_eq!(result.execution, Some(SessionExecution::Host));
        assert_eq!(result.fallback_reason, None);
        assert_eq!(probe_calls.load(Ordering::SeqCst), 0);
        let actor = state.session(&result.session_id).expect("actor");
        assert_eq!(
            actor.effective_permission(),
            crate::session_config::SessionPermission::Auto
        );

        state.shutdown.cancel();
        let _ = std::fs::remove_dir_all(root);
    }
}
