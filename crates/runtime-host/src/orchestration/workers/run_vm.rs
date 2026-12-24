//! Worker chạy trong máy ảo dùng chung. Vòng lặp agent, lệnh và tệp nằm trong
//! máy ảo; host giữ worktree, sổ điều phối và quyết định khi nào worker dừng.

use std::sync::Arc;

use windagent_agent::TurnOutcome;
use windagent_agent_api::guest_worker::GuestWorkerBindParams;
use windagent_types::{SafeU64, TurnId};

use crate::orchestration::Orchestrator;
use crate::orchestration::worker_log::record_worker_activity;
use crate::sessions::SessionActor;
use crate::vm::session::VmSessionProxy;

use super::run_state::{WorkerRun, WorkerStep, require};
use super::run_turn::{CANCEL_GRACE, TurnRun};
use super::{WORKER_STREAM_RETRIES, WorkerExecutor, flush_orch_updates, now_safe};

const ACTIVITY_PREPARING: &str = "Đang chuẩn bị máy ảo";

/// Bật máy nếu cần, chép worktree vào và gắn nhiệm vụ cho phiên guest.
pub(super) async fn configure(
    state: &Arc<Orchestrator>,
    executor: &Arc<WorkerExecutor>,
    run: &mut WorkerRun,
) -> Result<WorkerStep, String> {
    let dispatch_id = require(&run.dispatch, "dispatch")?.id.clone();
    if record_worker_activity(&state.work, &dispatch_id, ACTIVITY_PREPARING, now_safe()) {
        flush_orch_updates(state).await;
    }
    if run.resumed_session.is_some() {
        // Ai đó có thể đã mở phiên này để xem lúc worker tạm dừng.
        let session_id = require(&run.session_id, "session_id")?;
        state.vm_sessions.park_session(session_id).await;
    }
    connect(state, run).await?;
    if executor.cancel.is_cancelled() {
        return Ok(WorkerStep::Finish);
    }
    Ok(WorkerStep::Prompt)
}

async fn connect(state: &Arc<Orchestrator>, run: &mut WorkerRun) -> Result<(), String> {
    let actor = require(&run.actor, "actor")?.clone();
    let dispatch = require(&run.dispatch, "dispatch")?;
    let task = require(&run.task, "task")?;
    let guest = match state.vm_sessions.connected(state, &actor).await? {
        Some(guest) => guest,
        None => {
            let model = actor
                .session
                .model_ref()
                .map_err(|error| format!("worker model is not set: {error}"))?;
            state
                .vm_sessions
                .create_worker_session(state, &actor, &model)
                .await?
        }
    };
    guest
        .bind_worker(&GuestWorkerBindParams {
            run_id: dispatch.run_id.clone(),
            task_id: task.id.clone(),
            task_title: task.title.clone(),
            dispatch_id: dispatch.id.clone(),
            depth: run.depth,
            kind: dispatch.worker.kind.clone(),
            effort: dispatch.worker.effort.clone(),
            stream_retries: WORKER_STREAM_RETRIES,
            step_limit: SafeU64::saturating(run.cap_turns),
            token_limit: SafeU64::saturating(run.cap_tokens),
        })
        .await?;
    run.guest = Some(guest);
    Ok(())
}

/// Bắt đầu lượt kế tiếp trong máy ảo; máy đã tắt lúc worker chờ thì nối lại.
pub(super) async fn start_turn(
    state: &Arc<Orchestrator>,
    run: &mut WorkerRun,
    text: String,
) -> Result<TurnId, String> {
    let gone = match &run.guest {
        Some(guest) => guest.is_gone().await,
        None => true,
    };
    if gone {
        connect(state, run).await?;
    }
    require(&run.guest, "guest")?
        .turn_start(text, Vec::new())
        .await
}

/// Chờ lượt trong máy ảo xong, dừng nó khi người dùng dừng hoặc hết giờ.
pub(super) async fn execute_turn(
    state: &Orchestrator,
    executor: &WorkerExecutor,
    guest: &VmSessionProxy,
    turn: &TurnId,
    deadline: tokio::time::Instant,
) -> TurnRun {
    let mut cancelled_by_stop = false;
    let mut timed_out = false;
    let ended = tokio::select! {
        biased;
        () = executor.cancel.cancelled() => {
            cancelled_by_stop = true;
            None
        }
        () = tokio::time::sleep_until(deadline) => {
            timed_out = true;
            None
        }
        outcome = guest.turn_ended(turn) => Some(outcome),
        never = executor.follow_pause(|on| guest.turn_pause(turn, on)) => match never {},
    };
    let outcome = match ended {
        Some(outcome) => outcome,
        None => cancel_turn(state, guest, turn).await,
    };
    TurnRun {
        outcome,
        cancelled_by_stop,
        stop_unconfirmed: false,
        timed_out,
    }
}

/// Hủy lượt trong máy ảo và chờ nó dừng; quá hạn thì tắt cả tiến trình guest.
async fn cancel_turn(
    state: &Orchestrator,
    guest: &VmSessionProxy,
    turn: &TurnId,
) -> Result<TurnOutcome, String> {
    if let Err(error) = guest.turn_cancel(turn).await {
        eprintln!("windagent-runtime-host: hủy lượt của worker trong máy ảo lỗi: {error}");
    }
    if let Ok(outcome) = tokio::time::timeout(CANCEL_GRACE, guest.turn_ended(turn)).await {
        return outcome;
    }
    state
        .vm_sessions
        .close_session(guest.session_id(), false)
        .await;
    Ok(TurnOutcome::cancelled(turn.clone()))
}

/// Đưa kết quả của lượt về worktree, trừ khi `orch_done` đã làm và gộp xong.
pub(super) async fn keep_changes(
    state: &Orchestrator,
    guest: &VmSessionProxy,
    actor: &SessionActor,
    turn: &TurnId,
) {
    if actor.session.worker_done_called() {
        return;
    }
    let left_behind = match guest.bring_changes_back(Some(turn.clone())).await {
        Ok(paths) if paths.is_empty() => return,
        Ok(paths) => paths.join(", "),
        Err(error) => error,
    };
    state.log.log(
        "orch_worker_vm_changes_left_behind",
        serde_json::json!({
            "session_id": guest.session_id().as_str(),
            "detail": left_behind,
        }),
    );
}
