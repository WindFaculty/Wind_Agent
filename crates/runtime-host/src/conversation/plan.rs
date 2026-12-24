//! Carrying out a plan or a spec the user agreed to.

use std::sync::Arc;

use windagent_agent_api::plan::SpecRecord;
use windagent_agent_context::plan;
use windagent_protocol::v3::{PlanExecuteParams, PlanExecuteResult};
use windagent_session_api::{
    ContentBlock, ModeSource, PlanExecutePlace, PlanTargetKind, SessionMode, SpecTaskStatus,
};
use windagent_types::{ErrorCode, Failure, PlanNotExecutableReason, WorkspaceId};

use super::turn;
use crate::sessions::{SessionActor, WorkspaceActor};
use crate::state::HostState;

/// What a session is asked to do, and the key that keeps it from being done
/// twice.
struct Work {
    key: String,
    prompt: String,
    title: Option<String>,
    /// Spec and task, when only one task is carried out.
    task: Option<(String, String)>,
}

fn not_executable(reason: PlanNotExecutableReason) -> Failure {
    ErrorCode::PlanNotExecutable { reason }.into()
}

pub(crate) async fn execute(
    state: &Arc<HostState>,
    params: PlanExecuteParams,
) -> Result<PlanExecuteResult, Failure> {
    let origin = state.open_session(&params.session_id).await?;
    let workspace = state.open_workspace(&origin.workspace_id).await?;
    let here = params.place == PlanExecutePlace::Here;
    if here {
        refuse_while_busy(&origin)?;
    }
    let work = match params.target.kind {
        PlanTargetKind::Plan if params.task_id.is_some() => return Err(ErrorCode::NotFound.into()),
        PlanTargetKind::Plan => plan_work(&origin, &workspace, params.target.id)?,
        PlanTargetKind::Spec => spec_work(&origin, &workspace, params.target.id, params.task_id)?,
    };
    let target = if here {
        Arc::clone(&origin)
    } else {
        let model_ref = origin.session.model_ref().map_err(|error| error.code())?;
        let target = SessionActor::create(
            Arc::clone(state),
            Arc::clone(&workspace),
            model_ref,
            work.title,
            Some(SessionMode::Normal),
        )
        .await?;
        state.register_session(Arc::clone(&target));
        target
    };
    let session_id = target.session.id().clone();
    origin
        .session
        .record_plan_executed(work.key, params.place, session_id.clone())
        .await
        .map_err(|error| error.code())?;
    if here {
        origin
            .session
            .set_mode(SessionMode::Normal, ModeSource::Execute)
            .await
            .map_err(|error| error.code())?;
    }
    if let Some((spec_id, task_id)) = &work.task {
        let updated = plan::mark_spec_task_running(&*workspace.workspace, spec_id, task_id)?;
        let _ = origin.session.emit_spec_updated(&updated, None).await;
        if !here {
            let _ = target.session.emit_spec_updated(&updated, None).await;
        }
    }
    if !here {
        origin.index_now().await;
    }
    let content = vec![ContentBlock::Text { text: work.prompt }];
    let turn_id = target
        .session
        .prompt(content, None)
        .await
        .map_err(|error| error.code())?;
    if let Some((spec_id, task_id)) = work.task {
        target
            .session
            .set_active_spec_task(turn_id.clone(), spec_id, task_id);
    }
    workspace.begin_turn(&turn_id).await;
    target.index_now().await;
    turn::run(Arc::clone(state), target, turn_id.clone());
    Ok(PlanExecuteResult {
        session_id,
        turn_id,
        mode: SessionMode::Normal,
    })
}

fn refuse_while_busy(origin: &SessionActor) -> Result<(), Failure> {
    let Ok(Some(turn_id)) = origin.session.active_turn() else {
        return Ok(());
    };
    let running = origin
        .session
        .turn(&turn_id)
        .ok()
        .flatten()
        .is_some_and(|turn| !turn.is_terminal());
    if running {
        return Err(ErrorCode::WorkspaceBusy { turn_id }.into());
    }
    Ok(())
}

fn refuse_twice(origin: &SessionActor, key: &str) -> Result<(), Failure> {
    let done = origin
        .session
        .is_plan_executed(key)
        .map_err(|error| error.code())?;
    if done {
        return Err(not_executable(PlanNotExecutableReason::AlreadyExecuted));
    }
    Ok(())
}

/// Only the newest plan of the session can be carried out.
fn plan_work(
    origin: &SessionActor,
    workspace: &WorkspaceActor,
    plan_id: String,
) -> Result<Work, Failure> {
    refuse_twice(origin, &plan_id)?;
    let proposed = origin
        .session
        .proposed_plans()
        .map_err(|error| error.code())?;
    let Some(plan) = proposed.iter().find(|entry| entry.plan_id == plan_id) else {
        return Err(not_executable(PlanNotExecutableReason::NotFound));
    };
    if proposed
        .last()
        .is_none_or(|latest| latest.plan_id != plan_id)
    {
        return Err(not_executable(PlanNotExecutableReason::Superseded));
    }
    // The user may have edited the file since.
    let text = plan::resolve_plan_target(&*workspace.workspace, &format!("{plan_id}.md"))
        .ok()
        .and_then(|(path, _)| std::fs::read_to_string(path).ok())
        .unwrap_or_else(|| plan.text.clone());
    Ok(Work {
        prompt: format!("Thực hiện kế hoạch đã được người dùng duyệt sau đây:\n\n{text}"),
        title: plan.title.clone(),
        key: plan_id,
        task: None,
    })
}

fn spec_work(
    origin: &SessionActor,
    workspace: &WorkspaceActor,
    spec_id: String,
    task_id: Option<String>,
) -> Result<Work, Failure> {
    let spec = plan::load_spec(&*workspace.workspace, &spec_id).map_err(|code| match code {
        ErrorCode::NotFound => not_executable(PlanNotExecutableReason::NotFound),
        other => other.into(),
    })?;
    let Some(task_id) = task_id else {
        refuse_twice(origin, &spec_id)?;
        return Ok(Work {
            prompt: spec_prompt(&spec, None),
            title: Some(format!("Spec {}", spec.spec_id)),
            key: spec_id,
            task: None,
        });
    };
    let Some(task) = spec.tasks.iter().find(|entry| entry.id == task_id) else {
        return Err(ErrorCode::NotFound.into());
    };
    let unmet = plan::unmet_dependencies(&spec.tasks, task);
    if !unmet.is_empty() {
        return Err(ErrorCode::DependencyUnmet { task_ids: unmet }.into());
    }
    if matches!(task.status, SpecTaskStatus::Done | SpecTaskStatus::Running) {
        return Err(not_executable(PlanNotExecutableReason::AlreadyExecuted));
    }
    Ok(Work {
        prompt: spec_prompt(&spec, Some((&task.id, &task.title))),
        title: Some(format!("Spec {}: {}", spec.spec_id, task.id)),
        key: format!("{spec_id}:{task_id}"),
        task: Some((spec_id, task_id)),
    })
}

fn spec_prompt(spec: &SpecRecord, selected_task: Option<(&str, &str)>) -> String {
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

/// Sets the state of one task and tells the open sessions of the workspace.
pub(crate) async fn update_task(
    state: &Arc<HostState>,
    workspace_id: &WorkspaceId,
    spec_id: &str,
    task_id: &str,
    status: SpecTaskStatus,
) -> Result<SpecRecord, Failure> {
    let workspace = state.open_workspace(workspace_id).await?;
    let record = plan::update_spec_task(&*workspace.workspace, spec_id, task_id, status)?;
    let open: Vec<Arc<SessionActor>> = state
        .sessions
        .read()
        .map(|sessions| {
            sessions
                .values()
                .filter(|actor| actor.workspace_id == *workspace_id)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    for actor in open {
        let _ = actor.session.emit_spec_updated(&record, None).await;
        actor.index_now().await;
    }
    Ok(record)
}

pub(crate) async fn spec(
    state: &Arc<HostState>,
    workspace_id: &WorkspaceId,
    spec_id: &str,
) -> Result<SpecRecord, Failure> {
    let workspace = state.open_workspace(workspace_id).await?;
    Ok(plan::load_spec(&*workspace.workspace, spec_id)?)
}
