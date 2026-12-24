//! Bước chạy một lượt của worker, khóa workspace dùng chung và xử lý dừng.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use windagent_agent::turn::{STOP_REASON_PAUSED, TurnOutcome};
use windagent_agent_api::error::SessionError;
use windagent_orchestration_api::{OrchDispatch, OrchIsolation, OrchRun};
use windagent_session_api::{ContentBlock, TurnState};
use windagent_types::{SessionId, TurnId};

use crate::orchestration::Orchestrator;
use crate::orchestration::worker_log::record_worker_activity;
use windagent_host_sessions::sessions::SessionActor;

use super::run_state::{WaitingKind, WorkerRun, WorkerStep, missing, require};
use super::run_vm;
use super::{
    ExecutorPhase, SharedLockOutcome, WorkerCleanup, WorkerExecutor, acquire_shared_write_lock,
    finalize_stopped, finish_worker, flush_orch_updates, mark_worker_stop_unknown, now_safe,
    stop_worker_between_turns, try_pause_worker_now,
};
use crate::orchestration::approvals;
use crate::orchestration::limits;
use windagent_orchestration::worker;

enum LockTurn {
    Proceed,
    Finish,
    Exit,
}

pub(super) struct TurnRun {
    pub(super) outcome: Result<TurnOutcome, String>,
    pub(super) cancelled_by_stop: bool,
    pub(super) stop_unconfirmed: bool,
    pub(super) timed_out: bool,
}

/// Mở lượt mới của worker, ở nơi worker đang chạy.
pub(super) async fn start(
    state: &Arc<Orchestrator>,
    run: &mut WorkerRun,
    actor: &Arc<SessionActor>,
    text: String,
) -> Result<TurnId, SessionError> {
    if run.vm_name.is_some() {
        return run_vm::start_turn(state, run, text)
            .await
            .map_err(SessionError::Internal);
    }
    actor
        .session
        .prompt_with_parent(vec![ContentBlock::Text { text }], None, None)
        .await
}

/// Bước `RunTurn`: pause trước vòng, shared lock, chạy lượt với hủy/deadline,
/// xử lý stop/done/pause/lỗi giới hạn rồi chọn vào chờ hoặc thoát.
pub(super) async fn run_turn(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    run.waiting = None;
    let dispatch = require(&run.dispatch, "dispatch")?.clone();
    let orch_run = require(&run.run, "run")?.clone();
    let actor = require(&run.actor, "actor")?.clone();
    let session_id = require(&run.session_id, "session_id")?.clone();
    let turn = require(&run.turn, "turn")?.clone();
    let deadline = *require(&run.deadline, "deadline")?;
    let store = &state.work;
    if executor.pause_requested()
        && try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await
    {
        return Ok(WorkerStep::Finish);
    }
    match lock_shared_workspace(
        state,
        executor,
        cleanup,
        run,
        &dispatch,
        &orch_run,
        &session_id,
        &turn,
    )
    .await?
    {
        LockTurn::Proceed => {}
        LockTurn::Finish => return Ok(WorkerStep::Finish),
        LockTurn::Exit => return Ok(run.exit_step()),
    }
    executor.set_phase(ExecutorPhase::Running);
    if record_worker_activity(store, &dispatch.id, worker::WORKING_ACTIVITY, now_safe()) {
        flush_orch_updates(state).await;
    }
    let turn_run = if let Some(guest) = &run.guest {
        let turn_run = run_vm::execute_turn(state, executor, guest, &turn, deadline).await;
        run_vm::keep_changes(state, guest, &actor, &turn).await;
        turn_run
    } else {
        execute_turn(state, executor, &actor, &session_id, &turn, deadline).await
    };
    run.outcome = Some(turn_run.outcome);
    let _ = actor.session.flush().await;
    actor.index_now().await;
    let pending_approval = actor.session.take_background_pending();

    let stop_requested = turn_run.cancelled_by_stop
        || executor.cancel.is_cancelled()
        || executor.phase() == ExecutorPhase::Stopping;
    if stop_requested || turn_run.stop_unconfirmed {
        if turn_run.stop_unconfirmed {
            handle_stop_unconfirmed(state, executor, cleanup, &dispatch, &session_id).await;
            return Ok(WorkerStep::Finish);
        }
        let cleanup_actor = cleanup
            .actor
            .take()
            .ok_or_else(|| missing("actor for stopped worker"))?;
        cleanup.session_id = None;
        finalize_stopped(
            state,
            executor,
            cleanup_actor,
            &session_id,
            &orch_run.id,
            &dispatch,
            Some(&turn),
            "stopped by coordinator",
        )
        .await;
        cleanup.finalized = true;
        return Ok(WorkerStep::Finish);
    }

    if actor.session.worker_done_called() {
        let cleanup_actor = cleanup.actor.take();
        cleanup.session_id = None;
        cleanup.finalized = true;
        finish_worker(state, executor, cleanup_actor, Some(&session_id)).await;
        return Ok(WorkerStep::Finish);
    }

    if executor.pause_requested()
        && try_pause_worker_now(state, executor, cleanup, &session_id, &dispatch).await
    {
        return Ok(WorkerStep::Finish);
    }

    let outcome = run.outcome.as_ref().ok_or_else(|| missing("outcome"))?;
    if let Some(reason) = limits::classify_worker_failure(
        outcome,
        turn_run.timed_out,
        run.cap_turns,
        run.cap_tokens,
        run.cap_timeout_secs,
    ) {
        run.forced_failure = Some(reason);
        return Ok(run.exit_step());
    }

    let turn_completed = matches!(outcome, Ok(turn) if turn.state == TurnState::Completed);
    let waiting_kind = if let Some(pending) = pending_approval {
        Some(WaitingKind::Approval {
            action_key: pending.action_key,
            category: pending.category,
        })
    } else if turn_completed && actor.session.worker_waiting() {
        Some(WaitingKind::Answer)
    } else if matches!(outcome, Ok(turn) if turn.stop_reason == STOP_REASON_PAUSED) {
        return continue_after_pause(state, run, &actor, &dispatch).await;
    } else if turn_completed
        && state
            .orchestration_workers
            .has_active_children(&dispatch.id)
    {
        Some(WaitingKind::Helpers)
    } else {
        None
    };
    let Some(kind) = waiting_kind else {
        return Ok(run.exit_step());
    };
    run.waiting = Some(kind);
    Ok(WorkerStep::WaitReady)
}

/// The pause was withdrawn after it had already stopped the turn: the worker
/// goes on in a new one.
async fn continue_after_pause(
    state: &Arc<Orchestrator>,
    run: &mut WorkerRun,
    actor: &Arc<SessionActor>,
    dispatch: &OrchDispatch,
) -> Result<WorkerStep, String> {
    let task = require(&run.task, "task")?;
    let prompt = super::worker_resume_prompt(&task.id, &dispatch.id, &task.spec);
    actor.session.reset_worker_turn_flags();
    let turn = start(state, run, actor, prompt)
        .await
        .map_err(|error| format!("worker prompt after pause failed: {error}"))?;
    actor.index_now().await;
    run.turn = Some(turn);
    Ok(WorkerStep::RunTurn)
}

/// How long a cancelled turn may take to end.
pub(super) const CANCEL_GRACE: Duration = Duration::from_secs(5);

#[allow(clippy::too_many_arguments)]
async fn lock_shared_workspace(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    run: &mut WorkerRun,
    dispatch: &OrchDispatch,
    orch_run: &OrchRun,
    session_id: &SessionId,
    turn: &TurnId,
) -> Result<LockTurn, String> {
    if dispatch.worker.isolation != OrchIsolation::Shared || executor.has_write_guard() {
        return Ok(LockTurn::Proceed);
    }
    let main_workspace_id = require(&run.main_workspace_id, "main_workspace_id")?.clone();
    let deadline = *require(&run.deadline, "deadline")?;
    let workspace_actor = state
        .workspace(&main_workspace_id)
        .ok_or_else(|| format!("workspace {main_workspace_id} is not open"))?;
    // PH10 waiting rule: a shared worker holds the workspace write lock
    // only while it is actively running a turn. It releases the lock on
    // entering a waiting phase and re-acquires it here (waiting for the
    // coordinator turn to finish) while keeping the exclusive holder and
    // slot for the whole lifetime.
    loop {
        match acquire_shared_write_lock(executor, &workspace_actor, deadline).await {
            SharedLockOutcome::Acquired(guard) => {
                executor.set_write_guard(guard);
                if !executor.has_exclusive_holder()
                    && workspace_actor.exclusive_holder_owner().is_none()
                {
                    let holder =
                        workspace_actor.acquire_exclusive_holder(format!("worker:{}", dispatch.id));
                    executor.set_exclusive_holder(holder);
                }
                return Ok(LockTurn::Proceed);
            }
            SharedLockOutcome::Stopped => {
                stop_worker_between_turns(
                    state,
                    executor,
                    cleanup,
                    session_id,
                    &orch_run.id,
                    dispatch,
                    Some(turn),
                    "stopped by coordinator while waiting for workspace lock",
                )
                .await;
                return Ok(LockTurn::Finish);
            }
            // A pause that was withdrawn meanwhile: wait for the lock again.
            SharedLockOutcome::Paused => {
                if try_pause_worker_now(state, executor, cleanup, session_id, dispatch).await {
                    return Ok(LockTurn::Finish);
                }
            }
            SharedLockOutcome::TimedOut => {
                run.forced_failure = Some(limits::WorkerFailure::Timeout(run.cap_timeout_secs));
                return Ok(LockTurn::Exit);
            }
        }
    }
}

async fn execute_turn(
    state: &windagent_host_machines::vm::Machines,
    executor: &Arc<WorkerExecutor>,
    actor: &Arc<SessionActor>,
    session_id: &SessionId,
    turn: &TurnId,
    deadline: tokio::time::Instant,
) -> TurnRun {
    let mut stop_unconfirmed = false;
    let mut cancelled_by_stop = false;
    let mut timed_out = false;
    let outcome = if executor.cancel.is_cancelled() {
        cancelled_by_stop = true;
        Ok(TurnOutcome::cancelled(turn.clone()))
    } else {
        let drive = actor.session.run_turn(turn, Arc::clone(&state.gateway));
        tokio::pin!(drive);
        let deadline_sleep = tokio::time::sleep_until(deadline);
        tokio::pin!(deadline_sleep);
        tokio::select! {
            biased;
            () = executor.cancel.cancelled() => {
                cancelled_by_stop = true;
                match actor.session.cancel_driven(turn, drive, CANCEL_GRACE).await {
                    Some(result) => result.map_err(|error| error.to_string()),
                    None => {
                        state.supervisor.stop_session(session_id.as_str());
                        stop_unconfirmed = true;
                        Ok(TurnOutcome::cancelled(turn.clone()))
                    }
                }
            }
            () = &mut deadline_sleep => {
                timed_out = true;
                match actor.session.cancel_driven(turn, drive, CANCEL_GRACE).await {
                    Some(result) => result.map_err(|error| error.to_string()),
                    None => {
                        state.supervisor.stop_session(session_id.as_str());
                        Ok(TurnOutcome::cancelled(turn.clone()))
                    }
                }
            }
            result = &mut drive => result.map_err(|error| error.to_string()),
            never = executor.follow_pause(|on| {
                let told = actor.session.pause_turn(turn, on);
                std::future::ready(told.map_err(|error| error.to_string()))
            }) => match never {},
        }
    };
    TurnRun {
        outcome,
        cancelled_by_stop,
        stop_unconfirmed,
        timed_out,
    }
}

async fn handle_stop_unconfirmed(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    cleanup: &mut WorkerCleanup,
    dispatch: &OrchDispatch,
    session_id: &SessionId,
) {
    let store = &state.work;
    if let Ok((_, Some(message))) = mark_worker_stop_unknown(
        store,
        &dispatch.id,
        "stop not confirmed; worker may still be running",
        now_safe(),
    ) {
        state.orchestration_wake.notify_message(&message);
    }
    approvals::cancel_pending_for_dispatch(state, &dispatch.id, "worker state unknown", now_safe())
        .await;
    state.log.log(
        "orch_worker_stop_unknown",
        json!({ "dispatch_id": dispatch.id.as_str() }),
    );
    flush_orch_updates(state).await;
    let actor = cleanup.actor.take();
    cleanup.finalized = true;
    finish_worker(state, executor, actor, Some(session_id)).await;
    cleanup.session_id = None;
}
