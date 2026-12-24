//! Hai đường thoát của worker: task công ty và exit thường không `orch_done`.

use std::sync::Arc;

use serde_json::json;
use windagent_orchestration_api::{OrchIsolation, OrchOutcome};
use windagent_session_api::TurnState;
use windagent_workspace::ChangeSetMeta;
use windagent_workspace_api::ChangeSource;

use crate::orchestration::Orchestrator;

use super::run_state::{WorkerRun, WorkerStep, require};
use super::{
    WorkerCleanup, WorkerExecutor, complete_worker_dispatch_with_display, exit_reason,
    failure_display, finish_worker, flush_orch_updates, merge_worktree_slot,
    notify_completion_messages, now_safe,
};
use crate::orchestration::approvals;
use crate::orchestration::lifecycle::CompleteDispatchRequest;
use crate::orchestration::limits;
use windagent_orchestration::worker::{self, worker_done_draft};

/// Bước `ExitCompany`: task công ty kết thúc theo turn cuối, không gộp
/// worktree ở đây (review gate của công ty lo phần gộp).
pub(super) async fn exit_company(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let task = require(&run.task, "task")?.clone();
    let orch_run = require(&run.run, "run")?.clone();
    let actor = require(&run.actor, "actor")?.clone();
    let session_id = require(&run.session_id, "session_id")?.clone();
    let turn = require(&run.turn, "turn")?.clone();
    let outcome = require(&run.outcome, "outcome")?;
    let store = &state.work;
    let now = now_safe();
    let cancel_reason = if matches!(
        run.forced_failure.as_ref(),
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
    let turn_completed = matches!(outcome, Ok(turn) if turn.state == TurnState::Completed);
    let succeeded =
        run.forced_failure.is_none() && run.wake_prompt_error.is_none() && turn_completed;
    let dispatch_outcome = if succeeded {
        OrchOutcome::Succeeded
    } else {
        OrchOutcome::Failed
    };
    let summary = if succeeded {
        format!("turn completed: {}", exit_reason(outcome, &actor))
    } else {
        match (&run.forced_failure, &run.wake_prompt_error) {
            (Some(failure), _) => failure.summary(),
            (None, Some(error)) => error.clone(),
            (None, None) => format!("worker ended: {}", exit_reason(outcome, &actor)),
        }
    };
    let request = CompleteDispatchRequest {
        method: "orch_worker_exit".to_string(),
        request_id: format!("{}:{}", dispatch.id, turn),
        dispatch_id: dispatch.id.clone(),
        outcome: dispatch_outcome,
        summary: Some(summary.clone()),
        files_modified: Vec::new(),
        changeset_id: None,
    };
    let draft = worker_done_draft(
        &orch_run.id,
        &dispatch,
        &task.id,
        executor.parent_dispatch_id.as_ref(),
        if succeeded {
            format!("agent:{}", dispatch.worker.agent)
        } else {
            "system".to_string()
        },
        dispatch_outcome,
        &summary,
        None,
        &[],
    );
    let display = if succeeded {
        None
    } else {
        Some(failure_display(&run.forced_failure, &run.wake_prompt_error))
    };
    match complete_worker_dispatch_with_display(
        store,
        &request,
        &draft,
        threshold,
        now,
        display.as_deref(),
    ) {
        Ok(completion) => {
            if !succeeded {
                let _ = worker::record_error(store, &dispatch.id, &summary);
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
    let final_text = actor
        .session
        .final_assistant_message()
        .ok()
        .flatten()
        .map(|(_, text)| text);
    state
        .company_dispatch_ended(
            &dispatch,
            dispatch_outcome,
            Some(executor),
            final_text.as_deref(),
        )
        .await;
    flush_orch_updates(state).await;
    let cleanup_actor = cleanup.actor.take();
    cleanup.session_id = None;
    cleanup.finalized = true;
    finish_worker(state, executor, cleanup_actor, Some(&session_id)).await;
    Ok(WorkerStep::Finish)
}

/// Bước `ExitLegacy`: exit không `orch_done` — gộp worktree nếu có, fail
/// dispatch kèm `worker_done` hệ thống trong một giao dịch receipt.
pub(super) async fn exit_legacy(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let task = require(&run.task, "task")?.clone();
    let orch_run = require(&run.run, "run")?.clone();
    let actor = require(&run.actor, "actor")?.clone();
    let session_id = require(&run.session_id, "session_id")?.clone();
    let turn = require(&run.turn, "turn")?.clone();
    let outcome = require(&run.outcome, "outcome")?;
    let store = &state.work;
    let now = now_safe();
    let cancel_reason = if matches!(
        run.forced_failure.as_ref(),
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
    let merged = if dispatch.worker.isolation == OrchIsolation::Worktree {
        let meta = ChangeSetMeta {
            source: ChangeSource::Subagent,
            session_id: Some(session_id.clone()),
            turn_id: Some(turn.clone()),
            tool_call_id: None,
        };
        merge_worktree_slot(state, &orch_run, &dispatch.id, executor, meta, now).await
    } else {
        super::WorkerMerge::default()
    };
    let (files_modified, changeset_id) = if merged.failed {
        (Vec::new(), None)
    } else {
        (merged.paths.clone(), merged.changeset_id.clone())
    };
    let mut summary = match (&run.forced_failure, &run.wake_prompt_error) {
        (Some(failure), _) => failure.summary(),
        (None, Some(error)) => error.clone(),
        (None, None) => format!(
            "worker ended turn without orch_done: {}",
            exit_reason(outcome, &actor)
        ),
    };
    if merged.failed || merged.reverted {
        summary.push_str(&merged.suffix);
    }
    let request = CompleteDispatchRequest {
        method: "orch_worker_exit".to_string(),
        request_id: format!("{}:{}", dispatch.id, turn),
        dispatch_id: dispatch.id.clone(),
        outcome: OrchOutcome::Failed,
        summary: Some(summary.clone()),
        files_modified: files_modified.clone(),
        changeset_id: changeset_id.clone(),
    };
    let draft = worker_done_draft(
        &orch_run.id,
        &dispatch,
        &task.id,
        executor.parent_dispatch_id.as_ref(),
        "system".to_string(),
        OrchOutcome::Failed,
        &summary,
        changeset_id.as_ref(),
        &files_modified,
    );
    let display = failure_display(&run.forced_failure, &run.wake_prompt_error);
    match complete_worker_dispatch_with_display(
        store,
        &request,
        &draft,
        threshold,
        now,
        Some(&display),
    ) {
        Ok(outcome) => {
            let _ = worker::record_error(store, &dispatch.id, &summary);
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
    let cleanup_actor = cleanup.actor.take();
    cleanup.session_id = None;
    cleanup.finalized = true;
    finish_worker(state, executor, cleanup_actor, Some(&session_id)).await;
    Ok(WorkerStep::Finish)
}
