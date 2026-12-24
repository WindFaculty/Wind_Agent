//! Sessions and runs that fix a Git problem with AI: a failed commit hook,
//! a conflict, a failed CI run.

use std::sync::Arc;

use windagent_orchestration_api::OrchIsolation;
use windagent_policy::GitGuard;
use windagent_session_api::{ContentBlock, SessionMode};
use windagent_trigger::template::sanitize_line;
use windagent_trigger::{CiFixClaim, MANUAL_CI_FIX_TRIGGER_ID};
use windagent_types::{ErrorCode, Failure, ModelRef, SessionId, TriggerId, TurnId, WorkspaceId};

use crate::conversation::turn;
use crate::state::HostState;
use windagent_host_base::ports::scm::{
    git_timeout_s, require_git_ai_enabled, resolve_git_ai_model,
};
use windagent_host_schedules::scheduler::trigger::create_run_with_spec;
use windagent_host_sessions::sessions::{SessionActor, WorkspaceActor};
use windagent_scm::ai::git_guard_paths;
use windagent_scm::ci::{ci_log, require_run_id};
use windagent_scm::prompt::{
    ConflictLine, FixCommitFailureInput, ResolveConflictsInput, StagedFileLine,
    build_ci_fix_task_spec, build_fix_commit_failure_prompt, build_resolve_conflicts_prompt,
};
use windagent_scm::types::{AiSession, CiFixTask};
use windagent_scm::{conflict_kind_key, current_branch, operation_key, status};

async fn open_ai_git_session(
    state: &Arc<HostState>,
    workspace: &Arc<WorkspaceActor>,
    model: ModelRef,
    title: String,
    prompt: String,
    guard: GitGuard,
) -> Result<(SessionId, TurnId), Failure> {
    let actor = SessionActor::create(
        Arc::clone(state),
        Arc::clone(workspace),
        model,
        Some(title),
        Some(SessionMode::Normal),
    )
    .await
    .map_err(|code| Failure::new(code, "Không tạo được phiên AI cho Git."))?;
    let mut rules = actor
        .session
        .rules()
        .map_err(|error| Failure::new(error.code(), error.to_string()))?;
    rules.git_guard = guard;
    rules.git_guard_paths =
        git_guard_paths(workspace.workspace.display_root(), git_timeout_s(state)).await;
    actor
        .session
        .set_rules(rules)
        .map_err(|error| Failure::new(error.code(), error.to_string()))?;
    if let Ok(registry) = actor.session.tool_registry() {
        let restricted = registry.without("spawn_agent");
        let _ = actor.session.set_tools(restricted);
    }
    state.register_session(Arc::clone(&actor));
    let turn_id = actor
        .session
        .prompt_with_parent(vec![ContentBlock::Text { text: prompt }], None, None)
        .await
        .map_err(|error| Failure::new(error.code(), error.to_string()))?;
    if let Some(workspace_actor) = state.workspace(&actor.workspace_id) {
        workspace_actor.begin_turn(&turn_id).await;
    }
    actor.index_now().await;
    turn::run(Arc::clone(state), Arc::clone(&actor), turn_id.clone());
    let session_id = actor.session.id().clone();
    Ok((session_id, turn_id))
}

/// Opens a new hook-fix session with the cached failure context and starts its
/// first turn; the session carries `GitGuard::HookFix`.
pub async fn open_hook_fix_session(
    state: &Arc<HostState>,
    workspace: &Arc<WorkspaceActor>,
    model_ref: Option<&ModelRef>,
) -> Result<AiSession, Failure> {
    let settings = state.settings_snapshot();
    require_git_ai_enabled(&settings)?;
    let root = workspace.workspace.display_root().to_path_buf();
    let Some(failure) = state.git.cached_failure(&root) else {
        return Err(Failure::new(
            ErrorCode::InvalidParams,
            "Chưa có lỗi commit gần đây để sửa. Hãy thử commit lại.",
        ));
    };
    let model = resolve_git_ai_model(state, &settings, model_ref).await?;
    let staged_files: Vec<StagedFileLine> = failure
        .staged_files
        .iter()
        .map(|entry| StagedFileLine {
            status: entry.status.clone(),
            path: entry.path.clone(),
        })
        .collect();
    let prompt = build_fix_commit_failure_prompt(&FixCommitFailureInput {
        root: &root.to_string_lossy(),
        message: &failure.message,
        staged_files: &staged_files,
        hook_output: &failure.output,
    });
    let (session_id, turn_id) = open_ai_git_session(
        state,
        workspace,
        model.clone(),
        "Sửa lỗi commit hook".to_string(),
        prompt.clone(),
        GitGuard::HookFix,
    )
    .await?;
    Ok(AiSession {
        session_id,
        turn_id,
        prompt,
        model_ref: model,
        warnings: Vec::new(),
    })
}

/// Opens a new conflict-resolution session for a paused merge/rebase operation
/// with unresolved conflicts; the session carries `GitGuard::ConflictResolve`.
pub async fn open_resolve_conflicts_session(
    state: &Arc<HostState>,
    workspace: &Arc<WorkspaceActor>,
    workspace_id: WorkspaceId,
    model_ref: Option<&ModelRef>,
) -> Result<AiSession, Failure> {
    let settings = state.settings_snapshot();
    require_git_ai_enabled(&settings)?;
    let root = workspace.workspace.display_root().to_path_buf();
    let timeout_s = git_timeout_s(state);
    let current = status(&state.git, workspace_id, &root, timeout_s).await;
    let Some(operation) = current.operation else {
        return Err(Failure::new(
            ErrorCode::InvalidParams,
            "Không có xung đột để giải.",
        ));
    };
    if current.conflicts.is_empty() {
        return Err(Failure::new(
            ErrorCode::InvalidParams,
            "Không có xung đột để giải.",
        ));
    }
    let model = resolve_git_ai_model(state, &settings, model_ref).await?;
    let conflicts: Vec<ConflictLine> = current
        .conflicts
        .iter()
        .map(|entry| ConflictLine {
            path: entry.path.clone(),
            kind: conflict_kind_key(entry.kind).to_string(),
        })
        .collect();
    let prompt = build_resolve_conflicts_prompt(&ResolveConflictsInput {
        root: &root.to_string_lossy(),
        operation: operation_key(operation),
        conflicts: &conflicts,
    });
    let title = format!("Giải xung đột {}", operation_key(operation));
    let (session_id, turn_id) = open_ai_git_session(
        state,
        workspace,
        model.clone(),
        title,
        prompt.clone(),
        GitGuard::ConflictResolve,
    )
    .await?;
    Ok(AiSession {
        session_id,
        turn_id,
        prompt,
        model_ref: model,
        warnings: Vec::new(),
    })
}

/// Creates an orchestration Run + Task + Dispatch and launches an internal
/// worker in a worktree of the branch, with the failed CI log in its spec.
/// Shares the CI-fix dedup key with PH20 triggers: a second call for the same
/// `(workspace_id, run_id)` returns the existing Run result idempotently.
pub async fn create_ci_fix_task(
    state: &Arc<HostState>,
    workspace: &Arc<WorkspaceActor>,
    workspace_id: WorkspaceId,
    run_id: String,
    model_ref: Option<&ModelRef>,
    title: Option<String>,
) -> Result<CiFixTask, Failure> {
    let settings = state.settings_snapshot();
    if !settings.effective_orchestration_enabled() {
        return Err(Failure::new(
            ErrorCode::PolicyDenied,
            "orchestration đang tắt (orchestration.enabled=false)",
        ));
    }
    require_run_id(&run_id)?;
    let root = workspace.workspace.display_root().to_path_buf();
    let timeout_s = git_timeout_s(state);
    let log_text = match ci_log(&root, &run_id, timeout_s).await {
        Ok(log) if log.ok => log.output,
        Ok(log) => format!(
            "CI log unavailable: gh run view {} --log-failed thất bại: {}",
            run_id,
            sanitize_line(&log.output, 500)
        ),
        Err(error) => format!("CI log unavailable: {}", sanitize_line(&error.message, 500)),
    };
    let model = resolve_git_ai_model(state, &settings, model_ref).await?;
    let branch = current_branch(&root, timeout_s)
        .await
        .unwrap_or_else(|| "HEAD".to_string());
    let title = title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| format!("Sửa CI run {run_id}"));
    let spec = build_ci_fix_task_spec(&run_id, &branch, &log_text);
    let claim = state
        .triggers
        .claim_ci_fix(&workspace_id, &run_id)
        .map_err(|error| Failure::new(ErrorCode::Internal, error.to_string()))?;
    match claim {
        CiFixClaim::Existing {
            session_id,
            run_id,
            task_id,
            dispatch_id,
        } => Ok(CiFixTask {
            session_id,
            run_id,
            task_id,
            dispatch_id,
        }),
        CiFixClaim::InProgress => Err(Failure::new(
            ErrorCode::LifecycleConflict,
            "CI fix task cho run này đang được tạo",
        )),
        CiFixClaim::Claimed { event_id } => {
            let trigger_id = TriggerId::from(MANUAL_CI_FIX_TRIGGER_ID);
            match create_run_with_spec(
                state,
                &workspace_id,
                model.clone(),
                "internal".to_string(),
                Some(model),
                format!("Sửa CI lỗi cho run {run_id}"),
                title,
                spec,
                OrchIsolation::Worktree,
                Some((&trigger_id, &event_id)),
                None,
            )
            .await
            {
                Ok((run_id, session_id, task_id, dispatch_id)) => Ok(CiFixTask {
                    session_id,
                    run_id,
                    task_id,
                    dispatch_id,
                }),
                Err(error) => {
                    let _ = state.triggers.fail_ci_fix(&event_id, &error);
                    Err(Failure::new(ErrorCode::Internal, error))
                }
            }
        }
    }
}
