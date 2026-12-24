//! Bước tạo/khôi phục phiên worker, cấu hình dịch vụ/công cụ/guard và prompt.

use std::sync::Arc;
use std::time::Duration;

use windagent_agent::orchestration::{OrchestrationWorkerContext, OrchestrationWorkerService};
use windagent_agent::worker_kind::WorkerKind;
use windagent_agent::{BackgroundOptions, ModelCallOptions};
use windagent_protocol::v3::{ContentBlock, SessionMode};

use crate::orchestration::worker_log::record_worker_activity;
use crate::sessions::SessionActor;
use crate::state::HostState;

use super::run_state::{WorkerRun, WorkerStep, require};
use super::{
    PreambleTools, WorkerCleanup, WorkerExecutor, WorkerPreambleInput, browser_enabled,
    flush_orch_updates, lifecycle_msg, load_resumed_worker_session, mark_worker_started, now_safe,
    report_only, store_msg, truncate_chars, worker_preamble, worker_tools,
};
use crate::orchestration::approvals;
use crate::orchestration::limits;

/// Bước `Session`: chọn parent/model/title/mode, tạo hoặc load actor, đăng ký
/// binding, dịch vụ review công ty và nhánh worker ngoài (ACP).
pub(super) async fn create_session(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let task = require(&run.task, "task")?.clone();
    let orch_run = require(&run.run, "run")?.clone();
    let coordinator = require(&run.coordinator, "coordinator")?.clone();
    let main_workspace_id = require(&run.main_workspace_id, "main_workspace_id")?.clone();
    let worker_workspace = require(&run.worker_workspace, "worker_workspace")?.clone();
    let store = &state.work;
    // Parent session: coordinator for top-level workers, the parent worker's
    // session for helpers.
    let parent_session_id = match &executor.parent_dispatch_id {
        Some(parent_dispatch) => {
            let from_pool = state
                .orchestration_workers
                .lookup_dispatch(parent_dispatch)
                .and_then(|parent| parent.session_id());
            match from_pool {
                Some(session_id) => session_id,
                None => store
                    .get_orch_worker(parent_dispatch)
                    .map_err(store_msg)?
                    .and_then(|worker| worker.session_id)
                    .ok_or_else(|| {
                        format!("parent worker session for {parent_dispatch} not found")
                    })?,
            }
        }
        None => coordinator.session.id().clone(),
    };
    let model = dispatch
        .worker
        .model_ref
        .clone()
        .or_else(|| coordinator.session.model_ref().ok())
        .ok_or_else(|| "worker model is not set".to_string())?;
    let title = format!(
        "Worker {}: {}",
        dispatch.id,
        truncate_chars(&task.title, 60)
    );
    let session_mode = match &run.company_meta {
        Some(meta)
            if matches!(
                meta.kind,
                windagent_protocol::v3::TaskKind::Synthesis
                    | windagent_protocol::v3::TaskKind::Review
            ) =>
        {
            SessionMode::Plan
        }
        _ => SessionMode::Normal,
    };
    let actor = if let Some(previous_session) = &run.resumed_session {
        load_resumed_worker_session(
            state,
            &worker_workspace,
            &main_workspace_id,
            previous_session,
            &orch_run.coordinator_session_id,
            cleanup,
        )
        .await?
    } else {
        SessionActor::create_child(
            Arc::clone(state),
            Arc::clone(&worker_workspace),
            model.clone(),
            Some(title),
            parent_session_id,
            run.log_dir.clone(),
            Some(main_workspace_id.clone()),
            Some(session_mode),
            run.company_context.clone().or_else(|| {
                coordinator
                    .session
                    .company_context()
                    .map(|context| context.as_ref().clone())
            }),
        )
        .await
        .map_err(|code| format!("worker session create failed: {}", code.as_str()))?
    };
    cleanup.actor = Some(Arc::clone(&actor));
    let session_id = actor.session.id().clone();
    cleanup.session_id = Some(session_id.clone());
    state.register_session(Arc::clone(&actor));
    state
        .orchestration_workers
        .bind_session(session_id.clone(), dispatch.id.clone());
    executor.set_session(session_id.clone());
    // PH22: bind the typed submit_review callback on company Review tasks.
    if let Some(meta) = &run.company_meta
        && meta.kind == windagent_protocol::v3::TaskKind::Review
    {
        let service = Arc::new(
            crate::scheduler::company_orch::flow::CoreCompanyReviewService {
                state: Arc::downgrade(state),
                company_task_id: windagent_protocol::v3::CompanyTaskId::new(
                    meta.company_task_id.clone(),
                ),
                reviewer: windagent_protocol::v3::EmployeeId::new(
                    meta.assignee.clone().unwrap_or_default(),
                ),
                claim_token: meta
                    .checkout
                    .as_ref()
                    .map(|checkout| checkout.claim_token.clone())
                    .unwrap_or_default(),
                reviewer_model: (!model.is_auto()).then(|| model.clone()),
                session_id: Some(session_id.clone()),
            },
        );
        let _ = actor.session.set_company_review_service(service);
    }
    if dispatch.worker.agent.trim() != "internal" {
        let args = super::acp::ExternalWorkerArgs {
            dispatch,
            task,
            run: orch_run,
            coordinator,
            workspace: worker_workspace,
            actor: Arc::clone(&actor),
            session_id: session_id.clone(),
            main_workspace_id: main_workspace_id.clone(),
            base_behind: run.base_behind.clone(),
            deadline: *require(&run.deadline, "deadline")?,
            cap_turns: run.cap_turns,
            cap_tokens: run.cap_tokens,
            cap_timeout_secs: run.cap_timeout_secs,
            max_depth: run.max_depth,
        };
        super::acp::run_external_worker(state, executor, cleanup, args).await?;
        return Ok(WorkerStep::Finish);
    }
    run.session_mode = Some(session_mode);
    run.actor = Some(actor);
    run.session_id = Some(session_id);
    Ok(WorkerStep::Configure)
}

/// Bước `Configure`: bind context/dịch vụ/công cụ/effort/rules rồi target
/// dir, biến môi trường, safety/approval guard và background options.
pub(super) async fn configure(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let task = require(&run.task, "task")?.clone();
    let actor = require(&run.actor, "actor")?.clone();
    let coordinator = require(&run.coordinator, "coordinator")?.clone();
    let session_mode = *require(&run.session_mode, "session_mode")?;
    let worker_context = OrchestrationWorkerContext {
        run_id: dispatch.run_id.clone(),
        task_id: task.id.clone(),
        task_title: task.title.clone(),
        dispatch_id: dispatch.id.clone(),
        parent_dispatch_id: executor.parent_dispatch_id.clone(),
        depth: run.depth,
        max_depth: run.max_depth,
        agent: dispatch.worker.agent.clone(),
    };
    actor
        .session
        .set_worker_context(worker_context)
        .map_err(|error| format!("worker context bind failed: {error}"))?;
    let service = crate::orchestration::service::HostOrchestrationService::new(state);
    let worker_service: Arc<dyn OrchestrationWorkerService> = service.clone();
    actor
        .session
        .set_worker_orchestration_service(worker_service)
        .map_err(|error| format!("worker service bind failed: {error}"))?;
    actor
        .session
        .set_orchestration_service(service)
        .map_err(|error| format!("orchestration service bind failed: {error}"))?;
    // Kind was validated at dispatch time; a stored value this build does not
    // know fails the launch instead of silently widening the tool set.
    let kind = dispatch
        .worker
        .kind
        .as_deref()
        .map(WorkerKind::parse)
        .transpose()?;
    run.kind = kind;
    let settings = state.settings_snapshot();
    let desktop_ready =
        session_mode == SessionMode::Normal && settings.effective_worker_desktop_enabled();
    if kind == Some(WorkerKind::Desktop) && !desktop_ready {
        return Err(super::DESKTOP_KIND_DISABLED.to_string());
    }
    // Không khai loại thì giữ hành vi cũ: có desktop khi cài đặt bật.
    let mut desktop: Option<Arc<dyn windagent_agent::tools::desktop::DesktopService>> = None;
    if desktop_ready && matches!(kind, None | Some(WorkerKind::Desktop)) {
        cleanup.desktop = Some(state.worker_desktop.register(
            actor.session.id().clone(),
            dispatch.run_id.as_str().to_string(),
            executor.cancel.clone(),
        ));
        desktop = Some(state.worker_desktop.clone());
    }
    let registry = worker_tools(
        run.depth,
        run.max_depth,
        kind,
        browser_enabled(&settings),
        desktop,
    );
    actor
        .session
        .set_tools(registry)
        .map_err(|error| format!("worker tools bind failed: {error}"))?;
    let reasoning_effort = dispatch.worker.effort.as_deref().and_then(|effort| {
        let parsed = super::reasoning_effort_from(effort);
        if parsed.is_none() {
            state.log.log(
                "worker_effort_ignored",
                serde_json::json!({
                    "level": "warn",
                    "dispatch_id": dispatch.id.as_str(),
                    "effort": effort,
                }),
            );
        }
        parsed
    });
    let max_output_tokens = kind.map(|kind| kind.spec().max_output_tokens);
    if reasoning_effort.is_some() || max_output_tokens.is_some() {
        actor.session.set_model_call_options(ModelCallOptions {
            reasoning_effort,
            max_output_tokens,
            ..ModelCallOptions::default()
        });
    }
    if let Ok(rules) = coordinator.session.rules()
        && let Ok(mut child_rules) = actor.session.rules()
    {
        child_rules.deny_path_globs = rules.deny_path_globs;
        child_rules.deny_command_prefixes = rules.deny_command_prefixes;
        child_rules.git_guard = rules.git_guard;
        child_rules.git_guard_paths = rules.git_guard_paths.clone();
        let _ = actor.session.set_rules(child_rules);
    }
    // PH10: every worker builds into its own host-owned target dir outside the
    // worktree/workspace (chốt #4), and carries background caps/budget.
    let target_dir = limits::worker_target_dir(state.profile_root.root(), dispatch.id.as_str())
        .ok_or_else(|| format!("invalid dispatch id {}", dispatch.id))?;
    limits::prepare_worker_targets_root(state.profile_root.root())?;
    actor.session.set_command_env(vec![(
        "CARGO_TARGET_DIR".to_string(),
        target_dir.to_string_lossy().into_owned(),
    )]);
    // PH11: the single worker guard routes `Ask` (and auto-mode blocked
    // actions) into the coordinator/human approval flow instead of the
    // auto-mode safety judge; caps and budget come from PH10's background
    // settings (`BackgroundOptions`).
    actor.session.clear_safety_guard();
    let main_workspace_id = require(&run.main_workspace_id, "main_workspace_id")?.clone();
    let guard = approvals::WorkerApprovalGuard::new(
        Arc::downgrade(state),
        dispatch.run_id.clone(),
        task.id.clone(),
        dispatch.id.clone(),
        main_workspace_id,
    );
    let guard = if let Some(profile) = &run.company_profile {
        guard.with_company_policy(
            profile.mcp_servers.clone(),
            profile.acp_agents.clone(),
            profile.employee.autonomy,
        )
    } else {
        guard.with_bash_grant(approvals::bash_grant_applies(&dispatch.worker))
    };
    let guard = Arc::new(guard);
    actor.session.set_background_options(BackgroundOptions {
        guard,
        step_limit: usize::try_from(run.cap_turns).unwrap_or(usize::MAX),
        token_limit: run.cap_tokens,
        usage: Arc::default(),
    });
    if executor.cancel.is_cancelled() {
        return Ok(WorkerStep::Finish);
    }
    Ok(WorkerStep::Prompt)
}

/// Bước `Prompt`: dựng prompt đầu (resume/công ty/preamble), đặt retry và
/// draft watch, gọi `prompt_with_parent`, ghi activity/mark_started rồi lấy
/// kênh wake.
pub(super) async fn prompt(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let task = require(&run.task, "task")?.clone();
    let actor = require(&run.actor, "actor")?.clone();
    let session_id = require(&run.session_id, "session_id")?.clone();
    let deadline = *require(&run.deadline, "deadline")?;
    let store = &state.work;
    let prompt_text = if run.resumed_session.is_some() {
        super::worker_resume_prompt(&task.id, &dispatch.id, &task.spec)
    } else {
        match (&run.company_meta, &run.company_profile) {
            (Some(meta), Some(profile)) => {
                let departments = store.list_departments().unwrap_or_default();
                crate::scheduler::company_orch::profile::prompt_for_task(
                    meta,
                    &profile.employee,
                    &departments,
                    "",
                )
            }
            _ => worker_preamble(&WorkerPreambleInput {
                task_id: &task.id,
                dispatch_id: &dispatch.id,
                task_spec: &task.spec,
                depth: run.depth,
                max_depth: run.max_depth,
                base_behind: run.base_behind.as_ref(),
                tools: PreambleTools::Internal,
                kind: run.kind,
            }),
        }
    };
    actor.session.reset_worker_turn_flags();
    if run.kind == Some(WorkerKind::Code) && !report_only(&task.spec) {
        actor.session.watch_for_draft(
            deadline.into_std(),
            Duration::from_secs(run.cap_timeout_secs.max(1)),
        );
    }
    actor
        .session
        .set_stream_retry_attempts(super::WORKER_STREAM_RETRIES);
    actor
        .session
        .set_stream_retry_backoff(Duration::from_secs(5), Duration::from_secs(20));
    let turn = actor
        .session
        .prompt_with_parent(vec![ContentBlock::Text { text: prompt_text }], None, None)
        .await
        .map_err(|error| format!("worker prompt failed: {error}"))?;
    actor.index_now().await;
    if run.resumed_session.is_some() {
        // Already `ready`; only record that the next turn is running.
        record_worker_activity(store, &dispatch.id, super::ACTIVITY_WORKING, now_safe());
    } else {
        mark_worker_started(store, &dispatch.id, &session_id, now_safe()).map_err(lifecycle_msg)?;
    }
    flush_orch_updates(state).await;
    let wake_rx = executor
        .take_wake_rx()
        .ok_or_else(|| "worker wake channel missing".to_string())?;
    run.wake_rx = Some(wake_rx);
    run.outcome = Some(Ok(windagent_agent::TurnOutcome::cancelled(turn.clone())));
    run.turn = Some(turn);
    Ok(WorkerStep::RunTurn)
}
