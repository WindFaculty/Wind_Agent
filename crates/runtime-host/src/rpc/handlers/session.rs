//! `session/*` and `permission/respond` handlers (API-G3-004/005).

use std::sync::Arc;

use serde_json::Value;
use windagent_protocol::v3::{
    ContentBlock, ErrorCode, ModeSource, PERMISSION_RESPOND, PLAN_EXECUTE, PermissionDecision,
    PermissionRespondParams, PermissionRespondResult, PlanExecuteParams, PlanExecutePlace,
    PlanExecuteResult, PlanNotExecutableReason, PlanTargetKind, SESSION_CANCEL, SESSION_COMPACT,
    SESSION_DELETE, SESSION_LIST, SESSION_LOAD, SESSION_NEW, SESSION_PROMPT, SESSION_RENAME,
    SESSION_RESUME, SESSION_SET_MODE, SESSION_SET_MODEL, SPEC_GET, SPEC_UPDATE_TASK,
    SessionCancelParams, SessionCancelResult, SessionCompactParams, SessionCompactResult,
    SessionDeleteParams, SessionDeleteResult, SessionListParams, SessionListResult,
    SessionLoadParams, SessionLoadResult, SessionMode, SessionNewParams, SessionNewResult,
    SessionPromptParams, SessionPromptResult, SessionRenameParams, SessionRenameResult,
    SessionResumeParams, SessionResumeResult, SessionSetModeParams, SessionSetModeResult,
    SessionSetModelParams, SessionSetModelResult, SessionSteerParams, SessionSteerResult,
    SessionSummary, SpecGetParams, SpecGetResult, SpecTaskStatus, SpecUpdateTaskParams,
    SpecUpdateTaskResult, TurnState,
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
    router.register(
        windagent_protocol::v3::SESSION_STEER,
        "session",
        |ctx, params| Box::pin(steer(ctx, params)),
    );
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

pub(crate) fn spawn_turn(
    state: Arc<crate::state::HostState>,
    actor: Arc<SessionActor>,
    turn_id: windagent_protocol::v3::TurnId,
) {
    state.memory_extractor.cancel_pending(actor.session.id());
    let session = Arc::clone(&actor.session);
    let workspace = state.workspace(&actor.workspace_id);
    tokio::spawn(async move {
        // G6: đồng bộ workspace → VM đầu lượt (chỉ khi phiên có máy ảo).
        state.vm.sync_turn_start(&state, &actor).await;
        let _ = session.run_turn(&turn_id, Arc::clone(&state.gateway)).await;
        let _ = session.flush().await;
        // G6: đồng bộ ngược guest → work\ cuối lượt để có diff mới nhất.
        state.vm.sync_turn_end(&state, &actor).await;
        actor.index_now().await;
        if let Some(workspace) = workspace {
            workspace.end_turn(&turn_id).await;
        }
        state
            .memory_extractor
            .schedule_after_turn(Arc::clone(&state), actor);
    });
}

async fn new_session(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionNewParams = parse(params)?;
    let state = ctx.state();
    let workspace = require_workspace(state, &params.workspace_id).await?;
    validate_model(state, &params.model_ref).await?;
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
    // G7 P5 / G6: phiên chạy trong máy ảo. Mặc định dùng máy ảo dùng chung +
    // guest-runtime (`agent_vm.shared_sessions = true`); đặt `false` để quay lại
    // đường mỗi phiên một VM cũ (`vm.rs`).
    if params.execution == Some(windagent_protocol::v3::SessionExecution::Vm) {
        let use_shared = crate::vm_session::VmSessionManager::shared_sessions_enabled(
            &state.settings_snapshot(),
        );
        let attach_res = if use_shared {
            state
                .vm_sessions
                .create_session(state, &actor, &model_ref)
                .await
                .map(|_| ())
        } else {
            state
                .vm
                .attach_session(state, &actor, params.vm.as_ref(), &model_ref)
                .await
        };
        if let Err(code) = attach_res {
            state.unregister_session(&session_id);
            return Err(code);
        }
    }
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
        let is_shared_vm =
            crate::vm_session::has_proxy_metadata(std::path::Path::new(&row.log_path));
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
    let is_shared_vm = crate::vm_session::has_proxy_metadata(actor.session.log_path());
    to_value(SessionLoadResult {
        items: page.items,
        next_after_seq: page.next_after_seq.map(safe),
        has_more_before: page.has_more_before,
        shared_vm: is_shared_vm.then_some(true),
    })
}

async fn prompt(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionPromptParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(turn_id) = actor.remembered_turn(params.client_request_id.as_str()) {
        return to_value(SessionPromptResult { turn_id });
    }
    state.memory_extractor.cancel_pending(actor.session.id());
    if let Some(model) = &params.model_ref {
        validate_model(state, model).await?;
    }
    if let Some(proxy) = state.vm_sessions.get(&params.session_id).await {
        if let Some(model) = &params.model_ref {
            state
                .vm_sessions
                .set_model(state, &params.session_id, model)
                .await?;
        }
        let (prompt_text, attachments) = crate::vm_session::split_prompt_content(params.content);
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
        if let Some(protocol) = crate::state::protocol_of(state, model) {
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
    spawn_turn(Arc::clone(state), Arc::clone(&actor), turn_id.clone());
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
    if let Some(proxy) = state.vm_sessions.get(&params.session_id).await {
        if let Some(accepted) = actor.remembered_steer(client_request_id.as_str()) {
            return to_value(SessionSteerResult { accepted });
        }
        let (text, _) = crate::vm_session::split_prompt_content(content);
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
    if let Some(proxy) = state.vm_sessions.get(&params.session_id).await {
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

async fn set_model(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionSetModelParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    validate_model(state, &params.model_ref).await?;
    if state.vm_sessions.is_loaded(&params.session_id).await {
        state
            .vm_sessions
            .set_model(state, &params.session_id, &params.model_ref)
            .await?;
        if let Some(protocol) = crate::state::protocol_of(state, &params.model_ref) {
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
    if let Some(protocol) = crate::state::protocol_of(state, &params.model_ref) {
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
    state.memory_extractor.cancel_pending(actor.session.id());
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
    state.memory_extractor.cancel_pending(actor.session.id());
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
    state.memory_extractor.cancel_pending(actor.session.id());
    actor.cancel_running().await;
    let session_id = actor.session.id().clone();
    state.unregister_session(&session_id);
    if state.vm_sessions.is_loaded(&session_id).await
        || crate::vm_session::has_proxy_metadata(actor.session.log_path())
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

async fn set_mode(ctx: Arc<HostContext>, params: Value) -> HandlerResult {
    let params: SessionSetModeParams = parse(params)?;
    let state = ctx.state();
    let actor = require_session(state, &params.session_id).await?;
    if let Some(proxy) = state.vm_sessions.get(&params.session_id).await {
        let mode = proxy.set_mode(params.mode).await.map_err(|error| {
            eprintln!(
                "windagent-runtime-host: session/set_mode trên máy ảo dùng chung {} lỗi: {error}",
                params.session_id
            );
            ErrorCode::Internal
        })?;
        actor.index_now().await;
        return to_value(SessionSetModeResult { mode });
    }
    let mode = actor
        .session
        .set_mode(params.mode, ModeSource::User)
        .await
        .map_err(|error| error.code())?;
    actor.index_now().await;
    to_value(SessionSetModeResult { mode })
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
            let plan_text = windagent_agent::plan::resolve_plan_target(
                &workspace.workspace,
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
            let spec = windagent_agent::plan::load_spec(&workspace.workspace, &spec_id).map_err(
                |code| match code {
                    ErrorCode::NotFound => ErrorCode::PlanNotExecutable {
                        reason: PlanNotExecutableReason::NotFound,
                    },
                    other => other,
                },
            )?;
            if let Some(task_id) = params.task_id.clone() {
                let Some(task) = spec.tasks.iter().find(|entry| entry.id == task_id) else {
                    return Err(ErrorCode::NotFound);
                };
                let unmet = windagent_agent::plan::unmet_dependencies(&spec.tasks, task);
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
                let updated = windagent_agent::plan::mark_spec_task_running(
                    &workspace.workspace,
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
                let updated = windagent_agent::plan::mark_spec_task_running(
                    &workspace.workspace,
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
    spec: &windagent_agent::plan::SpecRecord,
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
    let record = windagent_agent::plan::load_spec(&workspace.workspace, &params.spec_id)?;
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
    let record = windagent_agent::plan::update_spec_task(
        &workspace.workspace,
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
