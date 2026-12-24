//! Bước vào trạng thái chờ của worker và đánh thức worker giữa các turn.

use std::sync::Arc;

use serde_json::json;
use tokio::sync::mpsc::UnboundedReceiver;
use windagent_agent::SessionError;
use windagent_orchestration_api::OrchDispatch;
use windagent_session_api::ContentBlock;

use crate::orchestration::Orchestrator;
use crate::orchestration::worker_log::record_worker_activity;
use crate::sessions::SessionActor;

use super::run_state::{WaitingKind, WorkerRun, WorkerStep, missing, require};
use super::{
    ACTIVITY_WAITING_ANSWER, ACTIVITY_WAITING_APPROVAL, ACTIVITY_WAITING_HELPERS, ExecutorPhase,
    WorkerCleanup, WorkerExecutor, WorkerWakeItem, dispatch_mailbox, flush_orch_updates, mailbox,
    now_safe, stop_worker_between_turns, try_pause_worker_now,
};
use crate::orchestration::limits;

enum WaitEvent {
    Continue,
    TimedOut,
    Wake(Option<WorkerWakeItem>),
}

/// Bước `WaitReady`: ghi phase/activity/log của trạng thái chờ, nhả write lock
/// và đánh thức mailbox để câu trả lời/mail đã đến được giao.
pub(super) async fn wait_ready(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let session_id = require(&run.session_id, "session_id")?.clone();
    let waiting = run
        .waiting
        .clone()
        .ok_or_else(|| missing("waiting kind for WaitReady"))?;
    let store = &state.work;
    match &waiting {
        WaitingKind::Answer => {
            executor.set_phase(ExecutorPhase::WaitingAnswer);
            if record_worker_activity(store, &dispatch.id, ACTIVITY_WAITING_ANSWER, now_safe()) {
                flush_orch_updates(state).await;
            }
        }
        WaitingKind::Helpers => {
            executor.set_phase(ExecutorPhase::WaitingHelpers);
            if record_worker_activity(store, &dispatch.id, ACTIVITY_WAITING_HELPERS, now_safe()) {
                flush_orch_updates(state).await;
            }
        }
        WaitingKind::Approval {
            action_key,
            category,
        } => {
            executor.set_phase(ExecutorPhase::WaitingApproval);
            if record_worker_activity(store, &dispatch.id, ACTIVITY_WAITING_APPROVAL, now_safe()) {
                flush_orch_updates(state).await;
            }
            state.log.log(
                "orch_worker_waiting_approval",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "action_key": action_key,
                    "category": category,
                }),
            );
        }
    }
    // PH10 waiting rule: yield the workspace write lock while keeping the
    // exclusive holder and slot, so the coordinator can be woken and run a
    // turn (read lock) to answer this worker without deadlocking. PH11:
    // WaitingApproval is one of the waiting phases that release the lock;
    // the next loop iteration re-acquires it before running the next turn.
    executor.release_write_guard();
    if matches!(waiting, WaitingKind::Approval { .. }) {
        // The worker is paused on an approval request: mail (the answer)
        // may have arrived before we entered Waiting.
        state
            .orchestration_wake
            .notify_mailbox(&dispatch_mailbox(&dispatch.id));
    } else {
        // Turn ended and the worker is idle between turns: re-check the
        // dispatch mailbox (mail that arrived before we entered Waiting).
        state.orchestration_wake.on_turn_finished(&session_id);
    }
    Ok(WorkerStep::AwaitWake)
}

/// Bước `AwaitWake`: kiểm tra dừng/pause/deadline rồi chờ một trong các sự
/// kiện hủy, pause, deadline, debug timeout hoặc mail đến; xử lý mail thức
/// worker theo Ok/Busy/lỗi.
pub(super) async fn await_wake(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let orch_run = require(&run.run, "run")?.clone();
    let actor = require(&run.actor, "actor")?.clone();
    let session_id = require(&run.session_id, "session_id")?.clone();
    let turn = require(&run.turn, "turn")?.clone();
    let waiting = run
        .waiting
        .clone()
        .ok_or_else(|| missing("waiting kind for AwaitWake"))?;
    if executor.cancel.is_cancelled() || executor.phase() == ExecutorPhase::Stopping {
        let summary = match &waiting {
            WaitingKind::Answer => "stopped by coordinator while waiting for an answer",
            WaitingKind::Helpers => "stopped by coordinator while waiting for helper workers",
            WaitingKind::Approval { .. } => "stopped by coordinator while waiting for approval",
        };
        stop_worker_between_turns(
            state,
            executor,
            cleanup,
            &session_id,
            &orch_run.id,
            &dispatch,
            Some(&turn),
            summary,
        )
        .await;
        return Ok(WorkerStep::Finish);
    }
    if executor.pause_requested() {
        if try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await {
            return Ok(WorkerStep::Finish);
        }
        return Ok(WorkerStep::AwaitWake);
    }
    let deadline = *require(&run.deadline, "deadline")?;
    if tokio::time::Instant::now() >= deadline {
        run.forced_failure = Some(limits::WorkerFailure::Timeout(run.cap_timeout_secs));
        return Ok(run.exit_step());
    }
    let wake_rx = run.wake_rx.as_mut().ok_or_else(|| missing("wake_rx"))?;
    let event = wait_event(executor, deadline, wake_rx).await;
    match event {
        WaitEvent::Continue => Ok(WorkerStep::AwaitWake),
        WaitEvent::TimedOut => {
            run.forced_failure = Some(limits::WorkerFailure::Timeout(run.cap_timeout_secs));
            Ok(run.exit_step())
        }
        WaitEvent::Wake(None) => {
            run.wake_prompt_error = Some("worker wake channel closed".to_string());
            Ok(run.exit_step())
        }
        WaitEvent::Wake(Some(item)) => handle_wake_item(state, &actor, &dispatch, item, run).await,
    }
}

async fn wait_event(
    executor: &WorkerExecutor,
    deadline: tokio::time::Instant,
    wake_rx: &mut UnboundedReceiver<WorkerWakeItem>,
) -> WaitEvent {
    let deadline_sleep = tokio::time::sleep_until(deadline);
    tokio::pin!(deadline_sleep);
    #[cfg(debug_assertions)]
    let debug_timeout = executor.debug_timeout.notified();
    #[cfg(not(debug_assertions))]
    let debug_timeout = std::future::pending::<()>();
    tokio::pin!(debug_timeout);
    let pause_wait = executor.pause_notify.notified();
    tokio::pin!(pause_wait);
    tokio::select! {
        biased;
        () = executor.cancel.cancelled() => WaitEvent::Continue,
        () = &mut pause_wait => WaitEvent::Continue,
        () = &mut deadline_sleep => WaitEvent::TimedOut,
        () = &mut debug_timeout => WaitEvent::TimedOut,
        maybe = wake_rx.recv() => WaitEvent::Wake(maybe),
    }
}

async fn handle_wake_item(
    state: &Arc<Orchestrator>,
    actor: &Arc<SessionActor>,
    dispatch: &OrchDispatch,
    item: WorkerWakeItem,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let store = &state.work;
    actor.session.reset_worker_turn_flags();
    match actor
        .session
        .prompt_with_parent(vec![ContentBlock::Text { text: item.content }], None, None)
        .await
    {
        Ok(next_turn) => {
            let mailbox_name = dispatch_mailbox(&dispatch.id);
            if let Err(error) = mailbox::ack_batch(store, &mailbox_name, &item.batch_id, now_safe())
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
            // Acknowledge stamps changed on the batch rows.
            flush_orch_updates(state).await;
            actor.index_now().await;
            run.turn = Some(next_turn);
            Ok(WorkerStep::RunTurn)
        }
        Err(SessionError::Busy(_)) => {
            // Raced with another prompt on the same session: the
            // batch stays open and unacknowledged; when the other
            // turn finishes its hook re-notifies the mailbox.
            state.log.log(
                "orch_worker_wake_busy",
                json!({ "dispatch_id": dispatch.id.as_str() }),
            );
            Ok(WorkerStep::AwaitWake)
        }
        Err(error) => {
            state.log.log(
                "orch_worker_wake_prompt_failed",
                json!({
                    "dispatch_id": dispatch.id.as_str(),
                    "error": error.to_string(),
                }),
            );
            run.wake_prompt_error = Some(format!("worker wake prompt failed: {error}"));
            Ok(run.exit_step())
        }
    }
}
