//! What triggers ask of the host, and the run that an event starts.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use futures_util::future::BoxFuture;
use windagent_clock::now_ms;
use windagent_orchestration::attention::{self, TriggerOrigin};
use windagent_orchestration::store::{insert_orch_run_row, new_orch_run_id};
use windagent_orchestration_api::{OrchDispatch, OrchIsolation, OrchRun, OrchTask};
use windagent_session_api::SessionMode;
use windagent_trigger::{GhOutput, RunRequest, TriggerConfig, TriggerHost};
use windagent_types::{
    ErrorCode, ModelRef, OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, SessionId, TriggerId,
    WorkspaceId,
};

use crate::scheduler::Schedules;
use windagent_host_base::ports::scm::{apply_git_guard, git_timeout_s, resolve_git_ai_model};
use windagent_host_orchestration::orchestration::commands;
use windagent_host_orchestration::orchestration::commands::WorkerSpec;
use windagent_host_orchestration::orchestration::events::flush_orch_updates;
use windagent_host_orchestration::orchestration::lifecycle;
use windagent_host_orchestration::orchestration::lifecycle::NewOrchTask;
use windagent_host_orchestration::orchestration::tokens::WorkerToken;
use windagent_host_orchestration::orchestration::workers;
use windagent_host_sessions::sessions::SessionActor;

fn now_safe() -> SafeU64 {
    SafeU64::new(u64::try_from(now_ms().max(0)).unwrap_or(0))
}

const HOST_GONE: &str = "host is shutting down";

pub struct TriggerPort(pub Weak<Schedules>);

impl TriggerHost for TriggerPort {
    fn config(&self) -> TriggerConfig {
        self.0
            .upgrade()
            .map_or_else(TriggerConfig::default, |host| {
                let settings = host.settings_snapshot();
                TriggerConfig {
                    enabled: settings.effective_triggers_enabled(),
                    external_workers: settings.effective_orchestration_external_workers_enabled(),
                    settings: settings.effective_trigger_settings(),
                }
            })
    }

    fn workspace_root(&self, workspace: &WorkspaceId) -> Option<PathBuf> {
        let record = self.0.upgrade()?.record(workspace)?;
        Some(PathBuf::from(record.root))
    }

    fn gh<'a>(
        &'a self,
        root: &'a Path,
        args: &'a [String],
    ) -> BoxFuture<'a, Result<GhOutput, String>> {
        Box::pin(async move {
            let timeout_s = git_timeout_s(&*self.0.upgrade().ok_or(HOST_GONE)?);
            let output = windagent_scm::exec::run_program(root, "gh", args, timeout_s).await?;
            Ok(GhOutput {
                ok: output.ok,
                output: output.output,
            })
        })
    }

    fn check_model<'a>(&'a self, model: &'a ModelRef) -> BoxFuture<'a, Result<(), ErrorCode>> {
        Box::pin(async move {
            let host = self.0.upgrade().ok_or(ErrorCode::Internal)?;
            windagent_host_base::models::validate_model(&host, model)
                .await
                .map(|_| ())
        })
    }

    fn start_run<'a>(
        &'a self,
        request: RunRequest<'a>,
    ) -> BoxFuture<'a, Result<OrchRunId, String>> {
        Box::pin(async move {
            let host = self.0.upgrade().ok_or(HOST_GONE)?;
            start_run(&host, request).await
        })
    }

    fn read_secret(&self, target: &str) -> Result<Option<String>, String> {
        let host = self.0.upgrade().ok_or(HOST_GONE)?;
        host.extension.credentials().read(target)
    }

    fn write_secret(&self, target: &str, secret: &str) -> Result<(), String> {
        let host = self.0.upgrade().ok_or(HOST_GONE)?;
        host.extension.credentials().write(target, secret)
    }

    fn delete_secret(&self, target: &str) -> Result<(), String> {
        let host = self.0.upgrade().ok_or(HOST_GONE)?;
        host.extension.credentials().delete(target)
    }
}

async fn start_run(
    state: &Arc<Schedules>,
    RunRequest {
        trigger,
        event,
        text,
    }: RunRequest<'_>,
) -> Result<OrchRunId, String> {
    let agent = trigger.template.agent.trim().to_string();
    let internal = agent == "internal";
    // Other agents read `model_ref` as a model of their own; the coordinator
    // session then takes the model for Git work, which it never calls.
    let own_model = trigger.template.model_ref.as_ref();
    let coordinator_model = resolve_git_ai_model(
        state,
        &state.settings_snapshot(),
        own_model.filter(|_| internal),
    )
    .await
    .map_err(|error| format!("{}: {}", error.code.as_str(), error.message))?;
    let worker_model = if internal {
        Some(coordinator_model.clone())
    } else {
        own_model.cloned()
    };
    let title = windagent_trigger::template::sanitize_line(&event.title, 200);
    let (run_id, _, _, _) = create_run_with_spec(
        state,
        &trigger.workspace_id,
        coordinator_model,
        agent,
        worker_model,
        text.objective.clone(),
        text.task_title.clone(),
        text.task_spec.clone(),
        trigger.template.isolation,
        Some((&trigger.id, &event.event_id)),
        Some(TriggerOrigin {
            trigger,
            event_id: &event.event_id,
            event_type: &event.event_type,
            detail: Some(&title),
        }),
    )
    .await?;
    Ok(run_id)
}

/// Creates a run of one task for a trigger event or for a CI fix asked by
/// hand. The coordinator session only owns the run and carries the Git guard:
/// the mark in `orch_trigger_runs` keeps the wake pump from starting an LLM
/// turn in it. The run, its task, the pending dispatch and the mark on the
/// event land in one transaction; the dispatch then joins the worker queue.
#[allow(clippy::too_many_arguments)]
pub async fn create_run_with_spec(
    state: &Arc<Schedules>,
    workspace_id: &WorkspaceId,
    model: ModelRef,
    agent: String,
    worker_model: Option<ModelRef>,
    objective: String,
    task_title: String,
    task_spec: String,
    isolation: OrchIsolation,
    event: Option<(&TriggerId, &str)>,
    origin: Option<TriggerOrigin<'_>>,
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
    apply_git_guard(
        &coordinator.session,
        &root,
        timeout_s,
        windagent_policy::GitGuard::HookFix,
    )
    .await;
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
        .work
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
                            kind: None,
                            isolation,
                            worktree_id: None,
                            vm_name: None,
                        },
                        1,
                        None,
                        now,
                    )?;
                    if let Some((trigger_id, event_id)) = event {
                        windagent_trigger::store::mark_event_created(
                            &tx,
                            trigger_id,
                            event_id,
                            run.id.as_str(),
                            task.id.as_str(),
                            dispatch.id.as_str(),
                            session_id.as_str(),
                        )?;
                    }
                    if let Some(origin) = &origin {
                        attention::mark_trigger_run(&tx, &run.id, origin, now)?;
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
            Err(error)
        }
    }
}
