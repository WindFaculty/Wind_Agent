//! Event → Run pipeline shared by GitHub polling, local webhooks and the
//! PH19 `git/ci_fix_task` RPC (PH20 · TASK-ORCH-020).

use std::sync::Arc;

use windagent_protocol::redaction::register_secret;
use windagent_protocol::v3::{
    ErrorCode, OrchDispatch, OrchDispatchId, OrchIsolation, OrchRun, OrchRunId, OrchTask,
    OrchTaskId, SafeU64, SessionId, SessionMode, TriggerId, TriggerKind, WorkspaceId,
};
use windagent_store::eventlog::now_ms;

use super::store::{self, TriggerEventRow};
use super::template::{self, RawEvent};
use crate::actors::SessionActor;
use crate::git::ai::{git_guard_paths, resolve_git_ai_model};
use crate::git::git_timeout_s;
use crate::orchestration::commands::{self, WorkerSpec};
use crate::orchestration::events::flush_orch_updates;
use crate::orchestration::lifecycle::{self, NewOrchTask};
use crate::orchestration::store::{insert_orch_run_row, new_orch_run_id, to_i64 as to_i64_safe};
use crate::orchestration::tokens::WorkerToken;
use crate::orchestration::workers;
use crate::scheduler::store::SchedulerStore;
use crate::state::HostState;

pub(crate) const MANUAL_CI_FIX_TRIGGER_ID: &str = "manual:git_ci_fix";

fn now_i64() -> i64 {
    now_ms().max(0)
}

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

/// Outcome of claiming one trigger event for processing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimOutcome {
    Claimed,
    Duplicate,
    Denied,
    RateLimited,
}

/// Claims `(trigger_id, event_id)` after checking duplicates, allowlist and
/// per-trigger rate/cooldown limits. Denied/rate-limited events are recorded
/// (without a Run and without `dedup_key`) so repeated deliveries do not spam
/// logs; duplicate deliveries are ignored silently.
pub(crate) fn claim_event(
    state: &Arc<HostState>,
    trigger: &windagent_protocol::v3::OrchTrigger,
    raw: &RawEvent,
) -> Result<ClaimOutcome, String> {
    let store_ref = state.scheduler.store();
    let now = now_i64();
    let actor = raw.actor.trim().to_ascii_lowercase();
    let kind = match trigger.kind {
        TriggerKind::GithubPoll => "github_poll",
        TriggerKind::Webhook => "webhook",
    };
    let detail = template::sanitize_line(&raw.title, 200);
    let event_type = raw.event_type.clone();
    let event_id = raw.event_id.clone();
    let dedup_key = raw.dedup_key.clone();
    let allowed = trigger
        .allowed_actors
        .iter()
        .any(|allowed| allowed == &actor);

    let outcome = store_ref
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            if store::find_event(&tx, &trigger.id, &event_id)?.is_some() {
                return Ok(ClaimOutcome::Duplicate);
            }
            if let Some(dedup_key) = &dedup_key
                && store::find_event_by_dedup(&tx, dedup_key)?.is_some()
            {
                return Ok(ClaimOutcome::Duplicate);
            }
            if !allowed {
                let row = TriggerEventRow {
                    trigger_id: trigger.id.clone(),
                    event_id: event_id.clone(),
                    kind: kind.to_string(),
                    event_type: event_type.clone(),
                    actor: Some(actor.clone()),
                    status: "denied".to_string(),
                    dedup_key: None,
                    run_id: None,
                    task_id: None,
                    dispatch_id: None,
                    session_id: None,
                    detail: Some(detail.clone()),
                    created_ms: now,
                };
                store::insert_event(&tx, &row)?;
                tx.commit()?;
                return Ok(ClaimOutcome::Denied);
            }
            let created_last_hour =
                store::count_created_since(&tx, &trigger.id, now.saturating_sub(3_600_000))?;
            let max_runs = trigger.template.max_runs_per_hour.get();
            let cooldown_ms =
                i64::try_from(trigger.template.cooldown_secs.get().saturating_mul(1000))
                    .unwrap_or(i64::MAX);
            let last_created = store::last_created_ms(&tx, &trigger.id)?;
            let rate_limited = (max_runs > 0
                && u64::try_from(created_last_hour.max(0)).unwrap_or(0) >= max_runs)
                || (cooldown_ms > 0
                    && last_created.is_some_and(|last| now.saturating_sub(last) < cooldown_ms));
            if rate_limited {
                let row = TriggerEventRow {
                    trigger_id: trigger.id.clone(),
                    event_id: event_id.clone(),
                    kind: kind.to_string(),
                    event_type: event_type.clone(),
                    actor: Some(actor.clone()),
                    status: "rate_limited".to_string(),
                    dedup_key: None,
                    run_id: None,
                    task_id: None,
                    dispatch_id: None,
                    session_id: None,
                    detail: Some(detail.clone()),
                    created_ms: now,
                };
                store::insert_event(&tx, &row)?;
                tx.commit()?;
                return Ok(ClaimOutcome::RateLimited);
            }
            let row = TriggerEventRow {
                trigger_id: trigger.id.clone(),
                event_id: event_id.clone(),
                kind: kind.to_string(),
                event_type: event_type.clone(),
                actor: Some(actor.clone()),
                status: "claimed".to_string(),
                dedup_key: dedup_key.clone(),
                run_id: None,
                task_id: None,
                dispatch_id: None,
                session_id: None,
                detail: Some(detail.clone()),
                created_ms: now,
            };
            store::insert_event(&tx, &row)?;
            tx.commit()?;
            Ok(ClaimOutcome::Claimed)
        })
        .map_err(|error| format!("internal: {error}"))?;

    match outcome {
        ClaimOutcome::Denied => state.log.log(
            "trigger_actor_denied",
            serde_json::json!({
                "trigger_id": trigger.id.as_str(),
                "event_id": event_id,
                "actor": actor,
            }),
        ),
        ClaimOutcome::RateLimited => state.log.log(
            "trigger_rate_limited",
            serde_json::json!({
                "trigger_id": trigger.id.as_str(),
                "event_id": event_id,
            }),
        ),
        _ => {}
    }
    Ok(outcome)
}

/// Fetches the failed CI log for `run_id` with `gh run view --log-failed`.
/// Never fails the event: on error the caller puts `CI log unavailable: …`
/// into the untrusted details (chốt Q3).
pub(crate) async fn fetch_ci_log(
    state: &Arc<HostState>,
    workspace_id: &WorkspaceId,
    run_id: &str,
) -> String {
    if !template::valid_run_id(run_id) {
        return format!("CI log unavailable: invalid run id {run_id:?}");
    }
    let root = workspace_root(state, workspace_id);
    let timeout_s = git_timeout_s(state);
    match crate::git::exec::run_gh(&root, &["run", "view", run_id, "--log-failed"], timeout_s).await
    {
        Ok(output) if output.ok => output.output,
        Ok(output) => format!(
            "CI log unavailable: gh run view {run_id} --log-failed failed: {}",
            template::sanitize_line(&output.output, 500)
        ),
        Err(error) => format!(
            "CI log unavailable: {}",
            template::sanitize_line(&error, 500)
        ),
    }
}

fn workspace_root(state: &HostState, workspace_id: &WorkspaceId) -> std::path::PathBuf {
    state
        .record(workspace_id)
        .map(|record| std::path::PathBuf::from(record.root))
        .unwrap_or_else(|| state.profile_root.root().to_path_buf())
}

/// Shared Run/task/dispatch creation for trigger events and the PH19
/// `git/ci_fix_task` path. Creates the coordinator session (owner + GitGuard
/// carrier), inserts the Run + one task + one pending worktree dispatch and
/// the event-row update in one SQLite transaction, then enqueues the dispatch
/// through the PH10 global pump.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn create_run_with_spec(
    state: &Arc<HostState>,
    workspace_id: &WorkspaceId,
    model: windagent_protocol::v3::ModelRef,
    agent: String,
    worker_model: Option<windagent_protocol::v3::ModelRef>,
    objective: String,
    task_title: String,
    task_spec: String,
    isolation: OrchIsolation,
    event: Option<(&TriggerId, &str)>,
    suppress_coordinator_wake: bool,
) -> Result<(OrchRunId, SessionId, OrchTaskId, OrchDispatchId), String> {
    let workspace = state.ensure_workspace(workspace_id).await.map_err(|code| {
        format!(
            "{}: cannot open workspace {}",
            code.as_str(),
            workspace_id.as_str()
        )
    })?;
    let root = workspace.workspace.display_root().to_path_buf();
    let timeout_s = git_timeout_s(state);
    let coordinator = SessionActor::create(
        Arc::clone(state),
        Arc::clone(&workspace),
        model.clone(),
        Some(task_title.clone()),
        Some(SessionMode::Normal),
    )
    .await
    .map_err(|code| {
        format!(
            "{}: cannot create coordinator session for run",
            code.as_str()
        )
    })?;
    let guard_paths = git_guard_paths(&root, timeout_s).await;
    if let Ok(mut rules) = coordinator.session.rules() {
        rules.git_guard = windagent_policy::GitGuard::HookFix;
        rules.git_guard_paths = guard_paths;
        for prefix in ["git commit", "git push"] {
            if !rules
                .deny_command_prefixes
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(prefix))
            {
                rules.deny_command_prefixes.push(prefix.to_string());
            }
        }
        let _ = coordinator.session.set_rules(rules);
    }
    let session_id = coordinator.session.id().clone();
    state.register_session(Arc::clone(&coordinator));
    coordinator.index_now().await;

    let now = now_safe();
    let run = OrchRun {
        id: new_orch_run_id(),
        objective,
        coordinator_session_id: session_id.clone(),
        created_ms: now,
        updated_ms: now,
    };
    let result: Result<(OrchRun, OrchTask, OrchDispatch, WorkerToken), String> = state
        .scheduler
        .store()
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            let outcome =
                (|| -> Result<(OrchTask, OrchDispatch, WorkerToken), lifecycle::LifecycleError> {
                    insert_orch_run_row(&tx, &run)?;
                    let tasks = lifecycle::create_orch_tasks_in_tx(
                        &tx,
                        &run.id,
                        &[NewOrchTask {
                            key: "trigger".to_string(),
                            title: task_title.clone(),
                            spec: task_spec.clone(),
                            deps: Vec::new(),
                            parent_key: None,
                        }],
                        now,
                    )?;
                    let Some(task) = tasks.into_iter().next() else {
                        return Err(lifecycle::LifecycleError::not_found(
                            "trigger task was not created",
                        ));
                    };
                    let (dispatch, token) = commands::start_dispatch_tx(
                        &tx,
                        &task.id,
                        WorkerSpec {
                            agent: agent.clone(),
                            model_ref: worker_model.clone(),
                            effort: None,
                            isolation,
                            worktree_id: None,
                        },
                        1,
                        None,
                        now,
                    )?;
                    if let Some((trigger_id, event_id)) = event {
                        store::mark_event_created(
                            &tx,
                            trigger_id,
                            event_id,
                            run.id.as_str(),
                            task.id.as_str(),
                            dispatch.id.as_str(),
                            session_id.as_str(),
                        )?;
                        if suppress_coordinator_wake {
                            store::mark_trigger_run(
                                &tx,
                                run.id.as_str(),
                                trigger_id,
                                event_id,
                                to_i64_safe(now),
                            )?;
                        }
                    }
                    Ok((task, dispatch, token))
                })();
            match outcome {
                Ok((task, dispatch, token)) => {
                    tx.commit()?;
                    Ok(Ok((run.clone(), task, dispatch, token)))
                }
                Err(error) => Ok(Err(format!("{}: {}", error.code().as_str(), error.message))),
            }
        })
        .map_err(|error| format!("internal: {error}"))?;

    match result {
        Ok((run, task, dispatch, token)) => {
            state.orchestration_tokens.store(dispatch.id.clone(), token);
            workers::enqueue(state, dispatch.id.clone(), None);
            flush_orch_updates(state).await;
            Ok((run.id, session_id, task.id, dispatch.id))
        }
        Err(error) => {
            state.unregister_session(&session_id);
            let _ = coordinator.close().await;
            if let Some((trigger_id, event_id)) = event {
                if let Err(store_error) = state
                    .scheduler
                    .store()
                    .with_conn(|conn| store::mark_event_failed(conn, trigger_id, event_id, &error))
                {
                    state.log.log(
                        "trigger_event_fail_update_failed",
                        serde_json::json!({ "error": store_error.to_string() }),
                    );
                }
                state.log.log(
                    "trigger_run_create_failed",
                    serde_json::json!({
                        "trigger_id": trigger_id.as_str(),
                        "event_id": event_id,
                        "error": error,
                    }),
                );
            }
            Err(error)
        }
    }
}

/// Creates the coordinator session, Run, task and dispatch for a claimed
/// trigger event, then enqueues the dispatch through the PH10 global pump.
/// The coordinator session is only the owner/rule carrier; the Run is marked
/// in `orch_trigger_runs` so the wake pump does not start a coordinator LLM
/// turn.
pub(crate) async fn create_run_for_claimed(
    state: &Arc<HostState>,
    trigger: &windagent_protocol::v3::OrchTrigger,
    event_id: &str,
    raw: &RawEvent,
    details: String,
) -> Result<OrchRunId, String> {
    let settings = state.settings_snapshot();
    let agent = trigger.template.agent.trim().to_string();
    if agent != "internal" && !settings.effective_orchestration_external_workers_enabled() {
        return Err(
            "policy_denied: external workers are disabled (orchestration.external_workers_enabled=false)"
                .to_string(),
        );
    }
    // External agents interpret model_ref as the agent's own model id (PH13);
    // the coordinator session only needs a catalog placeholder model.
    let coordinator_model = resolve_git_ai_model(
        state,
        &settings,
        if agent == "internal" {
            trigger.template.model_ref.as_ref()
        } else {
            None
        },
    )
    .await
    .map_err(|error| format!("{}: {}", error.code.as_str(), error.message))?;
    let worker_model = if agent == "internal" {
        Some(coordinator_model.clone())
    } else {
        trigger.template.model_ref.clone()
    };
    let mut event = raw.clone();
    event.details = details;
    let rendered = template::render_event(trigger, &event);
    let (run_id, _, _, _) = create_run_with_spec(
        state,
        &trigger.workspace_id,
        coordinator_model,
        agent,
        worker_model,
        rendered.objective,
        rendered.task_title,
        rendered.task_spec,
        trigger.template.isolation,
        Some((&trigger.id, event_id)),
        true,
    )
    .await?;
    Ok(run_id)
}

// ---------------------------------------------------------------------------
// Webhook secret storage (Credential Manager via McpCredentialStore)
// ---------------------------------------------------------------------------

pub(crate) fn trigger_secret_target(
    profile: windagent_protocol::Profile,
    trigger_id: &TriggerId,
) -> Result<String, String> {
    if !template::valid_trigger_id(trigger_id.as_str()) {
        return Err("invalid trigger id".to_string());
    }
    let provider = format!("orch.webhook.{}", trigger_id.as_str());
    if provider.len() > 64 {
        return Err("trigger id too long for credential target".to_string());
    }
    Ok(windagent_platform::cred::target(profile, &provider))
}

pub(crate) fn validate_webhook_secret(secret: &str) -> Result<(), String> {
    if !(16..=256).contains(&secret.len()) || !secret.bytes().all(|byte| byte.is_ascii_graphic()) {
        return Err(
            "invalid_params: webhook_secret phải dài 16..=256 ký tự ASCII in được".to_string(),
        );
    }
    Ok(())
}

pub(crate) fn write_trigger_secret(
    state: &HostState,
    trigger_id: &TriggerId,
    secret: &str,
) -> Result<(), String> {
    validate_webhook_secret(secret)?;
    let target = trigger_secret_target(state.profile, trigger_id)?;
    register_secret(secret);
    state
        .mcp_credentials
        .write(&target, secret)
        .map_err(|error| format!("internal: cannot store webhook secret: {error}"))
}

pub(crate) fn read_trigger_secret(
    state: &HostState,
    trigger_id: &TriggerId,
) -> Result<Option<String>, String> {
    let target = trigger_secret_target(state.profile, trigger_id)?;
    let secret = state
        .mcp_credentials
        .read(&target)
        .map_err(|error| format!("internal: cannot read webhook secret: {error}"))?;
    if let Some(secret) = &secret {
        register_secret(secret);
    }
    Ok(secret)
}

pub(crate) fn has_trigger_secret(state: &HostState, trigger_id: &TriggerId) -> bool {
    read_trigger_secret(state, trigger_id)
        .ok()
        .flatten()
        .is_some()
}

pub(crate) fn delete_trigger_secret(state: &HostState, trigger_id: &TriggerId) {
    if let Ok(target) = trigger_secret_target(state.profile, trigger_id) {
        let _ = state.mcp_credentials.delete(&target);
    }
}

// ---------------------------------------------------------------------------
// Shared CI-fix dedup with git/ci.rs (PH19)
// ---------------------------------------------------------------------------

pub(crate) fn ci_fix_dedup_key(workspace_id: &WorkspaceId, run_id: &str) -> String {
    format!("ci_fix:{}:{run_id}", workspace_id.as_str())
}

pub(crate) fn ci_fix_event_id(run_id: &str) -> String {
    format!("ci_fix:{run_id}")
}

/// Claim outcome for the manual `git/ci_fix_task` path.
#[derive(Debug, Clone)]
pub(crate) enum CiFixClaim {
    Claimed {
        event_id: String,
    },
    Existing {
        session_id: SessionId,
        run_id: OrchRunId,
        task_id: OrchTaskId,
        dispatch_id: OrchDispatchId,
    },
    InProgress,
}

/// Claims the shared CI-fix dedup key for `git/ci_fix_task`. If a trigger or
/// an earlier manual call already created a Run for the same
/// `(workspace_id, run_id)`, returns `Existing` so the RPC is idempotent.
pub(crate) fn claim_ci_fix(
    store: &SchedulerStore,
    workspace_id: &WorkspaceId,
    run_id: &str,
) -> Result<CiFixClaim, String> {
    let dedup_key = ci_fix_dedup_key(workspace_id, run_id);
    let event_id = ci_fix_event_id(run_id);
    let now = now_i64();
    store
        .with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            if let Some(existing) = store::find_event_by_dedup(&tx, &dedup_key)? {
                if existing.status == "created"
                    && let (Some(session_id), Some(run_id), Some(task_id), Some(dispatch_id)) = (
                        existing.session_id.clone(),
                        existing.run_id.clone(),
                        existing.task_id.clone(),
                        existing.dispatch_id.clone(),
                    )
                {
                    return Ok(CiFixClaim::Existing {
                        session_id: SessionId::from(session_id),
                        run_id: OrchRunId::from(run_id),
                        task_id: OrchTaskId::from(task_id),
                        dispatch_id: OrchDispatchId::from(dispatch_id),
                    });
                }
                return Ok(CiFixClaim::InProgress);
            }
            let row = TriggerEventRow {
                trigger_id: TriggerId::from(MANUAL_CI_FIX_TRIGGER_ID),
                event_id: event_id.clone(),
                kind: "manual".to_string(),
                event_type: "check_failed".to_string(),
                actor: None,
                status: "claimed".to_string(),
                dedup_key: Some(dedup_key.clone()),
                run_id: None,
                task_id: None,
                dispatch_id: None,
                session_id: None,
                detail: Some(format!("manual git/ci_fix_task run {run_id}")),
                created_ms: now,
            };
            store::insert_event(&tx, &row)?;
            tx.commit()?;
            Ok(CiFixClaim::Claimed { event_id })
        })
        .map_err(|error| format!("internal: {error}"))
}

pub(crate) fn fail_ci_fix(
    store: &SchedulerStore,
    event_id: &str,
    error: &str,
) -> Result<(), String> {
    let trigger_id = TriggerId::from(MANUAL_CI_FIX_TRIGGER_ID);
    store
        .with_conn(|conn| store::mark_event_failed(conn, &trigger_id, event_id, error))
        .map_err(|error| format!("internal: {error}"))
}

#[allow(dead_code)]
fn _keep_imports(_: Option<OrchIsolation>, _: ErrorCode) {}
