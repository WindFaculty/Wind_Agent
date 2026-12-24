//! PH13 external ACP workers (`codex`, `claude_code`, `acp:<name>`): launch
//! an ACP session inside the worker worktree, attach the `windagent-orch` MCP
//! server with the dispatch token, deliver the worker preamble + spec and
//! settle the dispatch on `done` (MCP), exit, stop or timeout.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use windagent_agent::BackgroundOptions;
use windagent_agent::external::{
    ACP_PROTOCOL_VERSION, AcpBackground, AcpMcpServer, AcpPromptOutcome, AcpRunOptions, AcpSession,
    AgentVersion, ExternalContext, pin_matches, resolve_acp_command_current,
    unpinned_package_spec_error,
};
use windagent_protocol::v3::{
    AcpAgentConfig, ChangeSource, ContentBlock, HostSettings, OrchDispatch, OrchDispatchId,
    OrchIsolation, OrchOutcome, OrchRun, OrchTask, SessionId, TurnId, TurnState, WorkspaceId,
    WorktreeState,
};
use windagent_workspace::ChangeSetMeta;
use windagent_workspace::registry::Workspace;

use super::{
    ExecutorPhase, PreambleTools, WorkerCleanup, WorkerExecutor, WorkerMerge, WorkerPreambleInput,
    complete_worker_dispatch, complete_worker_dispatch_with_display, finish_worker,
    flush_orch_updates, lifecycle_msg, mark_worker_started, merge_worktree_slot,
    notify_completion_messages, now_safe, stop_worker_between_turns, store_msg, truncate_chars,
    worker_done_draft, worker_preamble,
};
use crate::actors::SessionActor;
use crate::orchestration::{approvals, bridge, limits, mailbox};
use crate::state::HostState;

pub(super) struct ExternalWorkerArgs {
    pub dispatch: OrchDispatch,
    pub task: OrchTask,
    pub run: OrchRun,
    pub coordinator: Arc<SessionActor>,
    pub workspace: Arc<Workspace>,
    pub actor: Arc<SessionActor>,
    pub session_id: SessionId,
    pub main_workspace_id: WorkspaceId,
    pub base_behind: Option<crate::worktree::BaseBehind>,
    pub deadline: tokio::time::Instant,
    pub cap_turns: u64,
    pub cap_tokens: u64,
    pub cap_timeout_secs: u64,
    pub max_depth: u32,
}

enum PromptStep {
    Done(Result<AcpPromptOutcome, String>),
    Cancelled,
    TimedOut,
    Terminal,
}

enum WaitStep {
    Item(Option<super::WorkerWakeItem>),
    Cancelled,
    TimedOut,
    Terminal,
}

/// Waits until the executor reports that MCP `done` completed the dispatch.
async fn terminal_changed(rx: &mut tokio::sync::watch::Receiver<bool>) {
    while !*rx.borrow() {
        if rx.changed().await.is_err() {
            break;
        }
    }
}

fn summarize_text(text: &str) -> String {
    truncate_chars(text.trim(), 500)
}

/// Resolves `codex` / `claude_code` / `acp:<name>` to an existing ACP config
/// (user config > preset > cached registry, via `AcpService`).
fn resolve_acp_config(
    state: &HostState,
    settings: &HostSettings,
    agent: &str,
) -> Result<AcpAgentConfig, String> {
    let registry_agents = state.acp.cached_registry_agents();
    let candidates: Vec<String> = match agent {
        "codex" => vec!["codex-acp".to_string(), "codex".to_string()],
        "claude_code" => vec![
            "claude-agent-acp".to_string(),
            "claude-acp".to_string(),
            "claude_code".to_string(),
            "claude".to_string(),
        ],
        other => {
            let Some(name) = other.strip_prefix("acp:") else {
                return Err(format!(
                    "invalid_params: agent không hỗ trợ: {other}; dùng internal, codex, claude_code hoặc acp:<name>"
                ));
            };
            let name = name.trim();
            if name.is_empty() {
                return Err("invalid_params: acp:<name> thiếu tên agent".to_string());
            }
            vec![name.to_string()]
        }
    };
    for candidate in &candidates {
        if let Some(config) = state
            .acp
            .find_agent_config(candidate, settings, &registry_agents)
        {
            return Ok(config);
        }
    }
    Err(format!(
        "Agent `{agent}` chưa được cấu hình hoặc chưa có trong registry ACP; hãy cài/khai báo agent ACP rồi chạy acp/agents/probe."
    ))
}

fn external_agent_enabled(settings: &HostSettings, config: &AcpAgentConfig, agent: &str) -> bool {
    let id = config
        .id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| config.name.clone());
    let acp_name = format!("acp:{}", config.name);
    settings
        .external_agents
        .iter()
        .find(|entry| {
            entry.agent == agent
                || entry.agent == id
                || entry.agent == config.name
                || entry.agent == acp_name
        })
        .is_none_or(|entry| entry.enabled)
}

/// Launch preflight for an external worker: flag, enabled, config exists,
/// pinned package, installed command, declaration pin and durable probe gate
/// (same SEC-G5-106 rule as background schedules).
async fn worker_gate(state: &Arc<HostState>, agent: &str) -> Result<AcpAgentConfig, String> {
    let settings = state.settings_snapshot();
    if !state.orchestration_runtime_enabled() {
        return Err("policy_denied: orchestration is disabled".to_string());
    }
    if !settings.effective_orchestration_external_workers_enabled() {
        return Err(
            "policy_denied: external workers are disabled (orchestration.external_workers_enabled=false)"
                .to_string(),
        );
    }
    let config = resolve_acp_config(state, &settings, agent)?;
    if !external_agent_enabled(&settings, &config, agent) {
        return Err(format!("Agent `{agent}` đang bị tắt trong cài đặt."));
    }
    if let Some(reason) = unpinned_package_spec_error(&config) {
        return Err(reason);
    }
    let config_for_block = config.clone();
    let agent_for_block = agent.to_string();
    let profile_root = state.profile_root.root().to_path_buf();
    tokio::task::spawn_blocking(move || -> Result<(), String> {
        let launch = resolve_acp_command_current(&config_for_block, &profile_root)
            .map_err(|error| format!("Agent `{agent_for_block}` chưa được cài đặt: {}", error.0))?;
        if let Some(pin) = &config_for_block.declaration_pin
            && !pin_matches(pin, &launch)
        {
            return Err(
                "Lệnh ACP đã phân giải không còn khớp ghim khai báo: từ chối chạy \
                 cho tới khi người dùng xác nhận lại ghim."
                    .to_string(),
            );
        }
        Ok(())
    })
    .await
    .map_err(|error| format!("internal: {error}"))??;
    let probe_id = config
        .id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| config.name.clone());
    state
        .acp
        .delegate_gate(&settings, std::slice::from_ref(&probe_id))
        .map_err(|code| {
            format!(
                "Agent `{agent}` chưa được probe cho bản cài hiện tại ({}); chạy acp/agents/probe trước.",
                code.as_str()
            )
        })?;
    Ok(config)
}

fn describe_open_error(agent: &str, error: &str) -> String {
    let lower = error.to_ascii_lowercase();
    let auth = lower.contains("auth")
        || lower.contains("login")
        || lower.contains("unauthorized")
        || lower.contains("credential")
        || lower.contains("401")
        || lower.contains("403");
    if auth {
        format!("Agent `{agent}` chưa đăng nhập hoặc chưa cấu hình provider: {error}")
    } else {
        format!("Không khởi động được agent `{agent}`: {error}")
    }
}

async fn finish_worker_turn(
    actor: &Arc<SessionActor>,
    turn: &TurnId,
    state: TurnState,
    text: &str,
    stop_reason: &str,
) {
    let _ = actor
        .session
        .finish_turn(
            turn,
            state,
            stop_reason,
            (state == TurnState::Failed).then(|| text.to_string()),
        )
        .await;
    let _ = actor.session.flush().await;
    actor.index_now().await;
}

/// After the ACP process is gone, retry the worktree discard when the bridge
/// merged it successfully but Windows refused to remove the directory while
/// the agent's cwd was still inside it (registry row `leftover`). A merge
/// conflict keeps its `leftover` worktree for inspection.
async fn retry_terminal_worktree_discard(state: &Arc<HostState>, dispatch_id: &OrchDispatchId) {
    let store = state.scheduler.store();
    let Ok(Some(dispatch)) = store.get_orch_dispatch(dispatch_id) else {
        return;
    };
    let merge_failed = dispatch
        .summary
        .as_deref()
        .is_some_and(|summary| summary.contains("[merge failed:"));
    if merge_failed {
        return;
    }
    let Ok(Some(worker)) = store.get_orch_worker(dispatch_id) else {
        return;
    };
    let Some(worktree_id) = worker.worktree_id else {
        return;
    };
    let Ok(Some(row)) = store.get_worktree(&worktree_id) else {
        return;
    };
    if row.state == WorktreeState::Leftover {
        let _ = crate::scheduler::executor::discard_worktree_by_id(state, &worktree_id).await;
    }
}

/// PH22 company settlement for an external worker that ended its turn
/// without MCP `done` (clean turn end = success) or failed: no worktree merge
/// here, `after_dispatch` drives review/escalation, then the worker finishes.
#[allow(clippy::too_many_arguments)]
async fn settle_company_exit(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    dispatch: &OrchDispatch,
    task: &OrchTask,
    actor: &Arc<SessionActor>,
    session_id: &SessionId,
    succeeded: bool,
    final_text: &str,
    failure_reason: Option<&str>,
) {
    let store = state.scheduler.store();
    let now = now_safe();
    let cancel_reason = if failure_reason.is_some_and(|reason| reason.starts_with("timeout:")) {
        "worker timeout"
    } else {
        "worker finished"
    };
    approvals::cancel_pending_for_dispatch(state, &dispatch.id, cancel_reason, now).await;
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    limits::cleanup_worker_target(state, dispatch.id.as_str());
    let outcome = if succeeded {
        OrchOutcome::Succeeded
    } else {
        OrchOutcome::Failed
    };
    let summary = if succeeded {
        format!("turn completed: {}", summarize_text(final_text))
    } else {
        match failure_reason {
            Some(reason) => reason.to_string(),
            None => format!("worker ended without done: {}", summarize_text(final_text)),
        }
    };
    let request = super::CompleteDispatchRequest {
        method: "orch_worker_exit".to_string(),
        request_id: format!("{}:company-exit", dispatch.id),
        dispatch_id: dispatch.id.clone(),
        outcome,
        summary: Some(summary.clone()),
        files_modified: Vec::new(),
        changeset_id: None,
    };
    let draft = worker_done_draft(
        &dispatch.run_id,
        dispatch,
        &task.id,
        executor.parent_dispatch_id.as_ref(),
        if succeeded {
            format!("agent:{}", dispatch.worker.agent)
        } else {
            "system".to_string()
        },
        outcome,
        &summary,
        None,
        &[],
    );
    match complete_worker_dispatch(store, &request, &draft, threshold, now) {
        Ok(completion) => {
            if let Some(reason) = failure_reason {
                let _ = store.with_conn(|conn| {
                    conn.execute(
                        "UPDATE orch_workers SET last_error=?2 WHERE dispatch_id=?1",
                        rusqlite::params![dispatch.id.as_str(), reason],
                    )?;
                    Ok(())
                });
            }
            notify_completion_messages(state, &completion.result);
        }
        Err(error) => {
            state.log.log(
                "orch_worker_exit_failed",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "error": error.to_string(),
                }),
            );
        }
    }
    let text_for_company = if succeeded && !final_text.trim().is_empty() {
        Some(final_text.to_string())
    } else {
        actor
            .session
            .final_assistant_message()
            .ok()
            .flatten()
            .map(|(_, text)| text)
            .or_else(|| (!final_text.trim().is_empty()).then(|| final_text.to_string()))
    };
    crate::scheduler::company_orch::after_dispatch(
        state,
        dispatch,
        task,
        outcome,
        Some(executor),
        text_for_company.as_deref(),
    )
    .await;
    flush_orch_updates(state).await;
    finish_worker(state, executor, cleanup.actor.take(), Some(session_id)).await;
    cleanup.session_id = None;
    cleanup.finalized = true;
}

/// Runs one external (ACP) worker from `mark_worker_started` through the
/// prompt/wake loop and settles it on `done`, exit, stop or timeout.
pub(super) async fn run_external_worker(
    state: &Arc<HostState>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    args: ExternalWorkerArgs,
) -> Result<(), String> {
    let ExternalWorkerArgs {
        dispatch,
        task,
        run,
        coordinator,
        workspace,
        actor,
        session_id,
        main_workspace_id,
        base_behind,
        deadline,
        cap_turns,
        cap_tokens,
        cap_timeout_secs,
        max_depth,
    } = args;
    let store = state.scheduler.store();
    let agent = dispatch.worker.agent.trim().to_string();
    let config = worker_gate(state, &agent).await?;

    // PH22: company tasks carry metadata in orch_company_task_meta; their
    // external workers get the employee profile, company policy and the
    // company context pack (SOUL/MEMORY) in the preamble.
    let company_meta = store
        .with_conn(|conn| crate::scheduler::company_orch::store::get_meta(conn, task.id.as_str()))
        .map_err(store_msg)?
        .filter(|meta| meta.is_current);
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
    if let Some(context) = &company_context {
        actor.session.set_company_context(context.clone());
    }

    // Same permission rules as internal workers (deny lists + GitGuard PH19).
    if let Ok(rules) = coordinator.session.rules()
        && let Ok(mut child_rules) = actor.session.rules()
    {
        child_rules.deny_path_globs = rules.deny_path_globs;
        child_rules.deny_command_prefixes = rules.deny_command_prefixes;
        child_rules.git_guard = rules.git_guard;
        child_rules.git_guard_paths = rules.git_guard_paths.clone();
        let _ = actor.session.set_rules(child_rules);
    }

    // PH10: host-owned per-worker target dir outside worktree/workspace.
    let target_dir = limits::worker_target_dir(state.profile_root.root(), dispatch.id.as_str())
        .ok_or_else(|| format!("invalid dispatch id {}", dispatch.id))?;
    limits::prepare_worker_targets_root(state.profile_root.root())?;
    actor.session.set_command_env(vec![(
        "CARGO_TARGET_DIR".to_string(),
        target_dir.to_string_lossy().into_owned(),
    )]);
    // PH11: worker `Ask` (including ACP permission requests) goes through the
    // orchestration approval guard; caps/budget from PH10 background settings.
    actor.session.clear_safety_guard();
    let guard = approvals::WorkerApprovalGuard::new(
        Arc::downgrade(state),
        dispatch.run_id.clone(),
        task.id.clone(),
        dispatch.id.clone(),
        main_workspace_id,
    );
    let guard = if let Some(profile) = &company_profile {
        guard.with_company_policy(
            profile.mcp_servers.clone(),
            profile.acp_agents.clone(),
            profile.employee.autonomy,
        )
    } else {
        guard
    };
    let guard = Arc::new(guard);
    actor.session.set_background_options(BackgroundOptions {
        guard,
        step_limit: usize::try_from(cap_turns).unwrap_or(usize::MAX),
        token_limit: cap_tokens,
        usage: Arc::default(),
    });

    // PH12 bridge token + MCP launch entry (`windagent-orch` child).
    let (token, endpoint) = bridge::ensure_worker_token(state, &dispatch.id).await?;
    let exe = std::env::current_exe()
        .map_err(|error| format!("internal: current exe unavailable: {error}"))?;
    let launch = bridge::mcp_launch_config(exe, &endpoint, &token);
    let mcp_servers = vec![AcpMcpServer {
        name: launch.name.to_string(),
        command: launch.command.clone(),
        args: launch.args.clone(),
        env: launch.env.clone(),
    }];
    let model = dispatch
        .worker
        .model_ref
        .as_ref()
        .map(|reference| reference.model_id.as_str().to_string());
    let effort = dispatch.worker.effort.clone();
    let external_ctx = ExternalContext {
        agent: agent.clone(),
        version: AgentVersion {
            major: ACP_PROTOCOL_VERSION,
            minor: 0,
            patch: 0,
            raw: format!("acp-{ACP_PROTOCOL_VERSION}"),
        },
        task: String::new(),
        cwd: workspace.display_root().to_path_buf(),
        cancel: executor.cancel.clone(),
        session: Arc::clone(&actor.session),
        turn_id: TurnId::from("unused"),
        workspace: Arc::clone(&workspace),
        acp: Some(config),
        acp_options: AcpRunOptions {
            model,
            effort,
            background: Some(AcpBackground {
                agent_id: agent.clone(),
                declared: true,
            }),
            mcp_servers,
            worker: true,
            extra_env: vec![(
                "CARGO_TARGET_DIR".to_string(),
                target_dir.to_string_lossy().into_owned(),
            )],
            skip_authenticate: true,
        },
        loopback: None,
    };

    let mut session = match AcpSession::open(&external_ctx).await {
        Ok(session) => session,
        Err(error) => return Err(describe_open_error(&agent, &error)),
    };
    for option in &session.unsupported_options {
        state.log.log(
            "orch_worker_option_unsupported",
            json!({ "dispatch_id": dispatch.id.as_str(), "option": option }),
        );
    }
    if executor.cancel.is_cancelled() {
        session.shutdown().await;
        return Ok(());
    }
    mark_worker_started(store, &dispatch.id, &session_id, now_safe()).map_err(lifecycle_msg)?;
    flush_orch_updates(state).await;

    let mut wake_rx = executor
        .take_wake_rx()
        .ok_or_else(|| "worker wake channel missing".to_string())?;
    let mut terminal_rx = executor.terminal_rx();
    let contract = worker_preamble(&WorkerPreambleInput {
        task_id: &task.id,
        dispatch_id: &dispatch.id,
        task_spec: &task.spec,
        // External workers have only ask/note/done via MCP: no helper section.
        depth: max_depth,
        max_depth,
        base_behind: base_behind.as_ref(),
        tools: PreambleTools::ExternalMcp,
        kind: None,
    });
    // PH22: company external workers receive the company context pack
    // (SOUL/MEMORY, goal/task/employee) and the company task prompt inside
    // the initial ACP prompt (there is no WindAgent system prompt for ACP).
    let preamble = match (&company_meta, &company_profile) {
        (Some(meta), Some(profile)) => {
            let departments = store.list_departments().unwrap_or_default();
            let task_prompt = crate::scheduler::company_orch::profile::prompt_for_task(
                meta,
                &profile.employee,
                &departments,
                "",
            );
            let context_text = company_context
                .as_ref()
                .map(|context| context.text.clone())
                .unwrap_or_default();
            format!(
                "{contract}\n\n=== COMPANY CONTEXT ===\n{context_text}\n\n=== COMPANY TASK ===\n{task_prompt}"
            )
        }
        _ => contract,
    };
    let mut next_prompt: Option<String> = Some(preamble);
    let mut pending_turn: Option<TurnId> = None;
    let mut last_turn: Option<TurnId> = None;
    let mut last_final_text = String::new();
    let mut wake_prompt_error: Option<String> = None;
    let mut forced_failure: Option<limits::WorkerFailure> = None;

    'worker: loop {
        let text = match next_prompt.take() {
            Some(text) => text,
            None => break 'worker,
        };
        let turn = match pending_turn.take() {
            Some(turn) => turn,
            None => {
                let turn = actor
                    .session
                    .prompt_with_parent(vec![ContentBlock::Text { text: text.clone() }], None, None)
                    .await
                    .map_err(|error| format!("worker prompt failed: {error}"))?;
                actor.index_now().await;
                turn
            }
        };
        last_turn = Some(turn.clone());
        executor.set_phase(ExecutorPhase::Running);

        let step = {
            let prompt_fut = session.prompt(&external_ctx, &turn, text);
            tokio::pin!(prompt_fut);
            let deadline_sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(deadline_sleep);
            let step = tokio::select! {
                biased;
                () = executor.cancel.cancelled() => PromptStep::Cancelled,
                _ = terminal_changed(&mut terminal_rx) => PromptStep::Terminal,
                () = &mut deadline_sleep => PromptStep::TimedOut,
                result = &mut prompt_fut => PromptStep::Done(result),
            };
            // Chốt #9: after MCP `done`, give the agent up to 2 s to finish
            // its turn before terminating the Job Object.
            if matches!(&step, PromptStep::Terminal) {
                let _ = tokio::time::timeout(Duration::from_secs(2), &mut prompt_fut).await;
            }
            step
        };

        match step {
            PromptStep::Cancelled => {
                let exited = session.shutdown().await;
                if !exited {
                    if let Ok((_, Some(message))) = super::mark_worker_stop_unknown(
                        store,
                        &dispatch.id,
                        "stop not confirmed; worker may still be running",
                        now_safe(),
                    ) {
                        state.orchestration_wake.notify_message(&message);
                    }
                    state.log.log(
                        "orch_worker_stop_unknown",
                        json!({ "dispatch_id": dispatch.id.as_str() }),
                    );
                    flush_orch_updates(state).await;
                    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                    cleanup.session_id = None;
                    cleanup.finalized = true;
                    return Ok(());
                }
                finish_worker_turn(&actor, &turn, TurnState::Cancelled, "", "cancelled").await;
                stop_worker_between_turns(
                    state,
                    executor,
                    cleanup,
                    &session_id,
                    &run.id,
                    &dispatch,
                    Some(&turn),
                    "stopped by coordinator",
                )
                .await;
                return Ok(());
            }
            PromptStep::Terminal => {
                session.shutdown().await;
                retry_terminal_worktree_discard(state, &dispatch.id).await;
                finish_worker_turn(&actor, &turn, TurnState::Cancelled, "", "cancelled").await;
                finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                cleanup.session_id = None;
                cleanup.finalized = true;
                return Ok(());
            }
            PromptStep::TimedOut => {
                session.shutdown().await;
                let reason = format!("timeout: per-run timeout {cap_timeout_secs}s exceeded");
                finish_worker_turn(&actor, &turn, TurnState::Failed, &reason, "error").await;
                forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                break 'worker;
            }
            PromptStep::Done(Ok(AcpPromptOutcome::Ended {
                stop_reason,
                final_text,
            })) => {
                last_final_text = final_text.clone();
                let cancelled = stop_reason == "cancelled";
                let clean_end = stop_reason == "end_turn";
                finish_worker_turn(
                    &actor,
                    &turn,
                    if cancelled {
                        TurnState::Cancelled
                    } else {
                        TurnState::Completed
                    },
                    &final_text,
                    if cancelled { "cancelled" } else { "end_turn" },
                )
                .await;
                if executor.is_terminal() {
                    session.shutdown().await;
                    retry_terminal_worktree_discard(state, &dispatch.id).await;
                    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                    cleanup.session_id = None;
                    cleanup.finalized = true;
                    return Ok(());
                }
                if executor.is_terminal() {
                    // MCP `done` already settled the dispatch (the terminal
                    // notification raced with the ACP end_turn response).
                    session.shutdown().await;
                    retry_terminal_worktree_discard(state, &dispatch.id).await;
                    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                    cleanup.session_id = None;
                    cleanup.finalized = true;
                    return Ok(());
                }
                if !actor.session.worker_waiting() {
                    if company_meta.is_some() {
                        // PH22 company contract: a clean turn end counts as
                        // success; the company review gate owns the worktree.
                        session.shutdown().await;
                        settle_company_exit(
                            state,
                            executor,
                            cleanup,
                            &dispatch,
                            &task,
                            &actor,
                            &session_id,
                            clean_end,
                            &final_text,
                            None,
                        )
                        .await;
                        return Ok(());
                    }
                    // Ended the turn without done/ask: exit without done.
                    session.shutdown().await;
                    break 'worker;
                }
                executor.set_phase(ExecutorPhase::WaitingAnswer);
                state.orchestration_wake.on_turn_finished(&session_id);
            }
            PromptStep::Done(Ok(AcpPromptOutcome::ApprovalPaused { final_text, .. })) => {
                // PH11: the permission ask became an approval request; the
                // prompt was soft-cancelled. Wait for the answer mail, then
                // send a new `session/prompt` so the agent retries the action.
                last_final_text = final_text.clone();
                finish_worker_turn(
                    &actor,
                    &turn,
                    TurnState::Cancelled,
                    &final_text,
                    "cancelled",
                )
                .await;
                if executor.is_terminal() {
                    session.shutdown().await;
                    retry_terminal_worktree_discard(state, &dispatch.id).await;
                    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                    cleanup.session_id = None;
                    cleanup.finalized = true;
                    return Ok(());
                }
                let Some(pending) = actor.session.take_background_pending() else {
                    session.shutdown().await;
                    break 'worker;
                };
                executor.set_phase(ExecutorPhase::WaitingApproval);
                state.log.log(
                    "orch_worker_waiting_approval",
                    json!({
                        "dispatch_id": dispatch.id.as_str(),
                        "action_key": pending.action_key,
                        "category": pending.category,
                    }),
                );
                state
                    .orchestration_wake
                    .notify_mailbox(&mailbox::dispatch_mailbox(&dispatch.id));
            }
            PromptStep::Done(Err(message)) => {
                finish_worker_turn(&actor, &turn, TurnState::Failed, &message, "error").await;
                if executor.is_terminal() {
                    session.shutdown().await;
                    retry_terminal_worktree_discard(state, &dispatch.id).await;
                    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                    cleanup.session_id = None;
                    cleanup.finalized = true;
                    return Ok(());
                }
                wake_prompt_error = Some(format!(
                    "worker process exited without done: {message}; last message: {}",
                    summarize_text(&last_final_text)
                ));
                session.shutdown().await;
                break 'worker;
            }
        }

        // Common wait loop for WaitingAnswer / WaitingApproval (the arms
        // above either return/break or fall through here after setting the
        // waiting phase and notifying the mailbox).
        let stop_summary = if executor.phase() == ExecutorPhase::WaitingApproval {
            "stopped by coordinator while waiting for approval"
        } else {
            "stopped by coordinator while waiting for an answer"
        };
        loop {
            if executor.cancel.is_cancelled() || executor.phase() == ExecutorPhase::Stopping {
                session.shutdown().await;
                stop_worker_between_turns(
                    state,
                    executor,
                    cleanup,
                    &session_id,
                    &run.id,
                    &dispatch,
                    Some(&turn),
                    stop_summary,
                )
                .await;
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                session.shutdown().await;
                forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                break 'worker;
            }
            let deadline_sleep = tokio::time::sleep_until(deadline);
            tokio::pin!(deadline_sleep);
            let wait_step = tokio::select! {
                biased;
                () = executor.cancel.cancelled() => WaitStep::Cancelled,
                _ = terminal_changed(&mut terminal_rx) => WaitStep::Terminal,
                () = &mut deadline_sleep => WaitStep::TimedOut,
                maybe = wake_rx.recv() => WaitStep::Item(maybe),
            };
            match wait_step {
                WaitStep::Cancelled => {
                    session.shutdown().await;
                    stop_worker_between_turns(
                        state,
                        executor,
                        cleanup,
                        &session_id,
                        &run.id,
                        &dispatch,
                        Some(&turn),
                        stop_summary,
                    )
                    .await;
                    return Ok(());
                }
                WaitStep::Terminal => {
                    session.shutdown().await;
                    retry_terminal_worktree_discard(state, &dispatch.id).await;
                    finish_worker_turn(&actor, &turn, TurnState::Cancelled, "", "cancelled").await;
                    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
                    cleanup.session_id = None;
                    cleanup.finalized = true;
                    return Ok(());
                }
                WaitStep::TimedOut => {
                    session.shutdown().await;
                    forced_failure = Some(limits::WorkerFailure::Timeout(cap_timeout_secs));
                    break 'worker;
                }
                WaitStep::Item(None) => {
                    session.shutdown().await;
                    wake_prompt_error = Some("worker wake channel closed".to_string());
                    break 'worker;
                }
                WaitStep::Item(Some(item)) => {
                    actor.session.reset_worker_turn_flags();
                    match actor
                        .session
                        .prompt_with_parent(
                            vec![ContentBlock::Text {
                                text: item.content.clone(),
                            }],
                            None,
                            None,
                        )
                        .await
                    {
                        Ok(next_turn) => {
                            let mailbox_name = mailbox::dispatch_mailbox(&dispatch.id);
                            if let Err(error) =
                                mailbox::ack_batch(store, &mailbox_name, &item.batch_id, now_safe())
                            {
                                state.log.log(
                                    "orch_wake_ack_failed",
                                    json!({
                                        "mailbox": mailbox_name,
                                        "batch_id": item.batch_id,
                                        "error": error.to_string(),
                                    }),
                                );
                            }
                            flush_orch_updates(state).await;
                            actor.index_now().await;
                            pending_turn = Some(next_turn);
                            next_prompt = Some(item.content);
                            break;
                        }
                        Err(windagent_agent::SessionError::Busy(_)) => {
                            state.log.log(
                                "orch_worker_wake_busy",
                                json!({ "dispatch_id": dispatch.id.as_str() }),
                            );
                            continue;
                        }
                        Err(error) => {
                            state.log.log(
                                "orch_worker_wake_prompt_failed",
                                json!({
                                    "dispatch_id": dispatch.id.as_str(),
                                    "error": error.to_string(),
                                }),
                            );
                            wake_prompt_error = Some(format!("worker wake prompt failed: {error}"));
                            session.shutdown().await;
                            break 'worker;
                        }
                    }
                }
            }
        }
    }

    // PH22 company tasks: never merge the worktree here (the company review
    // gate owns the merge); settle the dispatch and let the company flow
    // schedule the review / escalation.
    if company_meta.is_some() {
        let reason: Option<String> = match (&forced_failure, &wake_prompt_error) {
            (Some(failure), _) => Some(failure.summary()),
            (None, Some(error)) => Some(error.clone()),
            (None, None) => None,
        };
        settle_company_exit(
            state,
            executor,
            cleanup,
            &dispatch,
            &task,
            &actor,
            &session_id,
            false,
            &last_final_text,
            reason.as_deref(),
        )
        .await;
        return Ok(());
    }

    // Exit settle: merge the worktree (if any), fail the dispatch and report
    // a host worker_done in one receipted transaction (same as PH10 internal).
    let now = now_safe();
    let cancel_reason = if matches!(
        forced_failure.as_ref(),
        Some(limits::WorkerFailure::Timeout(_))
    ) {
        "worker timeout"
    } else {
        "worker finished"
    };
    approvals::cancel_pending_for_dispatch(state, &dispatch.id, cancel_reason, now).await;
    let threshold = state
        .settings_snapshot()
        .effective_circuit_breaker_failures();
    limits::cleanup_worker_target(state, dispatch.id.as_str());
    let merged =
        if dispatch.worker.isolation == OrchIsolation::Worktree && !executor.keep_worktree() {
            let meta = ChangeSetMeta {
                source: ChangeSource::Subagent,
                session_id: Some(session_id.clone()),
                turn_id: last_turn.clone(),
                tool_call_id: None,
            };
            merge_worktree_slot(state, &run, &dispatch.id, executor, meta, now).await
        } else {
            WorkerMerge::default()
        };
    let (files_modified, changeset_id) = if merged.failed {
        (Vec::new(), None)
    } else {
        (merged.paths, merged.changeset_id)
    };
    let mut summary = match (&forced_failure, &wake_prompt_error) {
        (Some(failure), _) => failure.summary(),
        (None, Some(error)) => error.clone(),
        (None, None) => format!(
            "worker ended turn without done: last message: {}",
            summarize_text(&last_final_text)
        ),
    };
    if merged.failed || merged.reverted {
        summary.push_str(&merged.suffix);
    }
    let turn_key = last_turn
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    let request = super::CompleteDispatchRequest {
        method: "orch_worker_exit".to_string(),
        request_id: format!("{}:{}", dispatch.id, turn_key),
        dispatch_id: dispatch.id.clone(),
        outcome: OrchOutcome::Failed,
        summary: Some(summary.clone()),
        files_modified: files_modified.clone(),
        changeset_id: changeset_id.clone(),
    };
    let draft = worker_done_draft(
        &run.id,
        &dispatch,
        &task.id,
        executor.parent_dispatch_id.as_ref(),
        "system".to_string(),
        OrchOutcome::Failed,
        &summary,
        changeset_id.as_ref(),
        &files_modified,
    );
    let display = match (&forced_failure, &wake_prompt_error) {
        (Some(failure), _) => failure.display(),
        (None, Some(_)) => "Dừng vì lỗi khi đánh thức worker".to_string(),
        (None, None) => "Dừng vì worker kết thúc mà chưa báo kết quả".to_string(),
    };
    match complete_worker_dispatch_with_display(
        store,
        &request,
        &draft,
        threshold,
        now,
        Some(&display),
    ) {
        Ok(outcome) => {
            if let Some(reason) = &forced_failure {
                let _ = store.with_conn(|conn| {
                    let line = reason.summary();
                    conn.execute(
                        "UPDATE orch_workers SET last_error=?2 WHERE dispatch_id=?1",
                        rusqlite::params![dispatch.id.as_str(), line.as_str()],
                    )?;
                    Ok(())
                });
            }
            notify_completion_messages(state, &outcome.result);
        }
        Err(error) => {
            state.log.log(
                "orch_worker_exit_failed",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "error": error.to_string(),
                }),
            );
        }
    }
    flush_orch_updates(state).await;
    finish_worker(state, executor, cleanup.actor.take(), Some(&session_id)).await;
    cleanup.session_id = None;
    cleanup.finalized = true;
    Ok(())
}
