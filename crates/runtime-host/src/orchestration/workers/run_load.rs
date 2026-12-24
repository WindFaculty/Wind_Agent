//! Bước nạp dispatch/task/run/coordinator và chuẩn bị worktree cho worker.

use std::sync::Arc;

use serde_json::json;
use windagent_protocol::v3::{
    OrchDispatch, OrchDispatchState, OrchIsolation, OrchWorkerState, WorkspaceId, WorktreeState,
};
use windagent_workspace::registry::Workspace;

use crate::scheduler::executor::discard_worktree_by_id;
use crate::state::HostState;
use crate::subagents::{Worktree, create_worktree_from_head};
use crate::work::WorkStore;
use crate::work::worktrees::WorktreeRow;

use super::run_state::{WorkerRun, WorkerStep, require};
use super::{WorkerCleanup, WorkerExecutor, WorkerWorktree};
use super::{ignore_scratch, save_worker_worktree_baseline, set_worker_worktree_id, store_msg};

/// Bước `Load`: kiểm tra dispatch/resume, nạp task/company/run/coordinator,
/// cửa sổ cấu hình background và deadline.
pub(super) async fn load(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let store = &state.work;
    let dispatch_id = executor.dispatch_id.clone();
    let resumed_session = run.resumed_session.clone();
    let Some(dispatch) = store.get_orch_dispatch(&dispatch_id).map_err(store_msg)? else {
        return Ok(WorkerStep::Finish);
    };
    if let Some(session_id) = &resumed_session {
        let paused = store
            .with_conn(|conn| crate::work::orchestration::worker_is_paused(conn, &dispatch_id))
            .map_err(store_msg)?;
        if dispatch.state != OrchDispatchState::Dispatched
            || dispatch.worker.state != OrchWorkerState::Ready
            || dispatch.worker.session_id.as_ref() != Some(session_id)
            || paused
        {
            // Paused again or replaced before the resumed runner got scheduled.
            return Ok(WorkerStep::Finish);
        }
        if dispatch.worker.agent.trim() != "internal" {
            return Err("only internal workers can continue after pause".to_string());
        }
    } else if dispatch.state != OrchDispatchState::Pending
        || dispatch.worker.state != OrchWorkerState::Starting
    {
        // Stopped before the runner got scheduled.
        return Ok(WorkerStep::Finish);
    }
    let task = store
        .get_orch_task(&dispatch.task_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("task {} not found", dispatch.task_id))?;
    // PH22: company tasks carry metadata in orch_company_task_meta; their
    // workers use the employee profile, company context and company prompts.
    let company_meta = store
        .with_conn(|conn| crate::work::company_runs::get_meta(conn, task.id.as_str()))
        .map_err(store_msg)?
        .filter(|meta| meta.is_current);
    if resumed_session.is_some() && company_meta.is_some() {
        return Err(format!(
            "worker {} belongs to a company task and cannot continue after pause",
            dispatch.id
        ));
    }
    let company_profile = match &company_meta {
        Some(meta) => {
            let runtime_settings = state.settings_snapshot();
            let employee_id =
                windagent_protocol::v3::EmployeeId::new(meta.assignee.clone().unwrap_or_default());
            Some(crate::scheduler::company_orch::profile::worker_profile_for(
                store,
                &runtime_settings,
                &employee_id,
                meta.kind,
                dispatch.worker.model_ref.as_ref(),
            )?)
        }
        None => None,
    };
    let company_context = company_meta.as_ref().and_then(|meta| {
        let runtime_settings = state.settings_snapshot();
        crate::scheduler::company_orch::profile::company_context_for_task(
            state,
            meta,
            &runtime_settings,
        )
    });
    let company_before_task_id: Option<String> = company_meta.as_ref().map(|meta| {
        if meta.kind == windagent_protocol::v3::TaskKind::Review {
            meta.review_of_company_task_id
                .clone()
                .unwrap_or_else(|| meta.company_task_id.clone())
        } else {
            meta.company_task_id.clone()
        }
    });
    let orch_run = store
        .get_orch_run(&dispatch.run_id)
        .map_err(store_msg)?
        .ok_or_else(|| format!("run {} not found", dispatch.run_id))?;
    let coordinator = state
        .session(&orch_run.coordinator_session_id)
        .ok_or_else(|| {
            format!(
                "coordinator session {} is not open",
                orch_run.coordinator_session_id
            )
        })?;
    let main_workspace = Arc::clone(coordinator.session.workspace());
    let main_workspace_id = main_workspace.id().clone();
    let log_dir = state
        .workspace(&main_workspace_id)
        .and_then(|actor| actor.session_log_dir().ok().flatten());
    let max_depth = state
        .settings_snapshot()
        .effective_orchestration_max_depth();
    let depth = u32::try_from(dispatch.depth.get()).unwrap_or(u32::MAX);
    let background_settings = state
        .settings_snapshot()
        .background
        .clone()
        .unwrap_or_default();
    let cap_turns = background_settings.per_run_max_turns.get();
    let cap_tokens = background_settings.per_run_max_tokens.get();
    let cap_timeout_secs = background_settings.per_run_timeout_secs.get();
    // PH10: wall-clock budget from launch (the slot was granted before this
    // task started; queue time in `pending` does not count).
    let deadline =
        tokio::time::Instant::now() + std::time::Duration::from_secs(cap_timeout_secs.max(1));
    run.dispatch = Some(dispatch);
    run.task = Some(task);
    run.run = Some(orch_run);
    run.coordinator = Some(coordinator);
    run.main_workspace = Some(main_workspace);
    run.main_workspace_id = Some(main_workspace_id);
    run.log_dir = log_dir;
    run.depth = depth;
    run.max_depth = max_depth;
    run.cap_turns = cap_turns;
    run.cap_tokens = cap_tokens;
    run.cap_timeout_secs = cap_timeout_secs;
    run.deadline = Some(deadline);
    run.company_meta = company_meta;
    run.company_profile = company_profile;
    run.company_context = company_context;
    run.company_before_task_id = company_before_task_id;
    Ok(WorkerStep::Worktree)
}

/// Bước `Worktree`: reuse worktree còn sẵn sàng (retry/resume) hoặc tạo mới
/// từ HEAD, đăng ký registry trước khi worker chạy.
pub(super) async fn prepare_worktree(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let resumed_session = run.resumed_session.clone();
    let main_workspace = require(&run.main_workspace, "main_workspace")?.clone();
    let main_workspace_id = require(&run.main_workspace_id, "main_workspace_id")?.clone();
    let company_before_task_id = run.company_before_task_id.clone();
    let mut base_behind = None;
    let worker_workspace = if dispatch.worker.isolation == OrchIsolation::Worktree {
        let accept_leftover = resumed_session.is_some() || dispatch.retry_of.is_some();
        let (worktree_id, worktree, created_new) = match super::existing_worktree_to_reuse(
            state,
            dispatch.worker.worktree_id.as_deref(),
            company_before_task_id.as_deref(),
            accept_leftover,
        )
        .await
        {
            Some((worktree_id, worktree)) => (worktree_id, worktree, false),
            None if resumed_session.is_some() => {
                return Err(format!(
                    "worktree {} of worker {} is not available to continue",
                    dispatch.worker.worktree_id.as_deref().unwrap_or("(none)"),
                    dispatch.id
                ));
            }
            None => {
                create_new_worktree(
                    state,
                    executor,
                    cleanup,
                    &dispatch,
                    &main_workspace,
                    &main_workspace_id,
                )
                .await?
            }
        };
        let worktree_workspace = Arc::clone(&worktree.workspace);
        let worktree_path = worktree.path.clone();
        ignore_scratch(&worktree_path);
        *executor.worktree.lock().await = Some(WorkerWorktree {
            worktree_id: worktree_id.clone(),
            worktree,
        });
        if created_new {
            cleanup.new_worktree_id = Some(worktree_id);
        }
        if executor.cancel.is_cancelled() {
            return Ok(WorkerStep::Finish);
        }
        base_behind = crate::worktree::worktree_base_behind_configured(
            main_workspace.display_root(),
            &worktree_path,
            &executor.cancel,
        )
        .await;
        worktree_workspace
    } else {
        Arc::clone(&main_workspace)
    };
    if executor.cancel.is_cancelled() {
        return Ok(WorkerStep::Finish);
    }
    run.base_behind = base_behind;
    run.worker_workspace = Some(worker_workspace);
    Ok(WorkerStep::Session)
}

async fn create_new_worktree(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    dispatch: &OrchDispatch,
    main_workspace: &Arc<Workspace>,
    main_workspace_id: &WorkspaceId,
) -> Result<(String, Worktree, bool), String> {
    let store: &WorkStore = &state.work;
    let worktree_id = uuid::Uuid::new_v4().to_string();
    let worktree_path = state
        .profile_root
        .root()
        .join("worktrees")
        .join(&worktree_id);
    state
        .scheduler
        .insert_worktree(&WorktreeRow {
            worktree_id: worktree_id.clone(),
            run_id: None,
            workspace_id: Some(main_workspace_id.clone()),
            path: worktree_path.to_string_lossy().into_owned(),
            base_head_sha: String::new(),
            state: WorktreeState::Creating,
            changeset_id: None,
            created_at_ms: windagent_store::eventlog::now_ms(),
            finished_at_ms: None,
        })
        .map_err(|error| format!("worktree registry failed: {error}"))?;
    match create_worktree_from_head(state, main_workspace, &worktree_id, &executor.cancel).await {
        Ok(created) => {
            cleanup.new_worktree_id = Some(worktree_id.clone());
            let _ = state
                .scheduler
                .set_worktree_base_sha(&worktree_id, &created.base_head_sha);
            let _ = state.scheduler.update_worktree_state(
                &worktree_id,
                WorktreeState::Ready,
                None,
                None,
            );
            state.log.log(
                "worktree_ready",
                json!({
                    "worktree_id": worktree_id,
                    "dispatch_id": dispatch.id.as_str(),
                    "setup_state": created.setup_state,
                    "setup_log_tail": created.setup_log_tail,
                    "warnings": created.config_warnings.len(),
                }),
            );
            set_worker_worktree_id(store, &dispatch.id, &worktree_id)
                .map_err(super::lifecycle_msg)?;
            save_worker_worktree_baseline(state, &worktree_id, &created.before);
            Ok((worktree_id, created, true))
        }
        Err(error) => {
            if matches!(worktree_path.try_exists(), Ok(false)) {
                let _ = state.scheduler.delete_worktree(&worktree_id);
            } else {
                let _ = discard_worktree_by_id(state, &worktree_id).await;
            }
            Err(format!("worktree create failed: {error}"))
        }
    }
}
