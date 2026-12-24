//! What the user may do to a running worker: pause it, let it go on, or give
//! its task to another one.
//!
//! A paused worker keeps its dispatch and stays `ready`; the column
//! `paused_ms` marks it. A task given away gets a new dispatch in the same
//! worktree, and the old one stays readable.

use rusqlite::{Transaction, params};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchOutcome, OrchTask, OrchTaskState, OrchWorkerState,
};
use windagent_types::{ModelRef, OrchDispatchId, SafeU64, SessionId};

use crate::commands::{self, WorkerSpec};
use crate::lifecycle::LifecycleError;
use crate::outcome::REASSIGN_SUMMARY;
use crate::store::{
    bare, clear_worker_paused, fetch_orch_dispatch, fetch_orch_task, orch_dispatch_parent,
    set_worker_activity, set_worker_paused, to_i64, touch_orch_run_row, worker_is_paused,
};
use crate::tokens::{self, WorkerToken};
use crate::worker_log::append_worker_log_tx;
use crate::{OrchStore, StoreResult};

/// Activity of a worker that still finishes its current step.
pub const PAUSING_ACTIVITY: &str = "Đang dừng sau bước đang làm";
pub const PAUSED_ACTIVITY: &str = "Tạm dừng theo yêu cầu của bạn";
/// Activity right after a worker goes on, before its next turn starts.
pub const RESUMED_ACTIVITY: &str = "Tiếp tục công việc";
/// Activity of a worker that waits for a free slot.
pub const QUEUED_ACTIVITY: &str = "Chờ tới lượt";
const REASSIGN_ACTIVITY: &str = "Đã giao lại cho worker khác";

/// Marks a running worker as paused; its runner finishes the step in flight.
pub fn pause(
    store: &OrchStore,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    in_transaction(store, |tx| pause_tx(tx, worker_id, now))
}

/// Clears the pause; returns the session to continue.
pub fn resume(
    store: &OrchStore,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<(OrchDispatch, SessionId), LifecycleError> {
    in_transaction(store, |tx| resume_tx(tx, worker_id, now))
}

/// Settles `old` when it is still open and starts the dispatch that takes its
/// task over.
pub fn replace(
    store: &OrchStore,
    old: &OrchDispatch,
    next: NextWorker,
    now: SafeU64,
) -> Result<Replacement, LifecycleError> {
    let takeover = match (old.state, old.worker.state) {
        (OrchDispatchState::Failed, _) => Takeover::AlreadySettled,
        (OrchDispatchState::Dispatched, OrchWorkerState::Starting | OrchWorkerState::Ready) => {
            Takeover::Paused
        }
        (OrchDispatchState::Pending, OrchWorkerState::Starting) => Takeover::Pending,
        (state, worker) => {
            return Err(LifecycleError::lifecycle_conflict(format!(
                "worker {} is {state:?}/{worker:?} and cannot be reassigned",
                old.id
            )));
        }
    };
    in_transaction(store, |tx| {
        finish_reassignment_tx(tx, &old.id, takeover, next, now)
    })
}

/// Commits only what succeeded.
fn in_transaction<T>(
    store: &OrchStore,
    change: impl FnOnce(&Transaction<'_>) -> Result<T, LifecycleError>,
) -> Result<T, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = change(&tx);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn pause_tx(
    tx: &Transaction<'_>,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, worker_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {worker_id} not found")))?;
    if dispatch.state != OrchDispatchState::Dispatched
        || !matches!(
            dispatch.worker.state,
            OrchWorkerState::Starting | OrchWorkerState::Ready
        )
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is {:?}/{:?} and cannot be paused",
            dispatch.state, dispatch.worker.state
        )));
    }
    if !set_worker_paused(tx, worker_id, now)? {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is already paused"
        )));
    }
    set_worker_activity(tx, worker_id, PAUSING_ACTIVITY)?;
    append_worker_log_tx(tx, worker_id, &dispatch.run_id, "Bạn tạm dừng", now)?;
    touch_orch_run_row(tx, &dispatch.run_id, now)?;
    dispatch.updated_ms = now;
    Ok(dispatch)
}

/// Notes that the runner of a paused worker is gone. The change it makes is what
/// tells clients that the worker went from `pausing` to `paused`.
pub fn record_parked(store: &OrchStore, dispatch: &OrchDispatch, now: SafeU64) -> StoreResult<()> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        // A reassign may already have taken the task over.
        if worker_is_paused(&tx, &dispatch.id)? {
            set_worker_activity(&tx, &dispatch.id, PAUSED_ACTIVITY)?;
            append_worker_log_tx(&tx, &dispatch.id, &dispatch.run_id, "Đã tạm dừng", now)?;
        }
        tx.commit()?;
        Ok(())
    })
}

fn resume_tx(
    tx: &Transaction<'_>,
    worker_id: &OrchDispatchId,
    now: SafeU64,
) -> Result<(OrchDispatch, SessionId), LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, worker_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {worker_id} not found")))?;
    if dispatch.worker.agent.trim() != "internal" {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} runs {}; only internal workers can continue",
            dispatch.worker.agent
        )));
    }
    if dispatch.state != OrchDispatchState::Dispatched
        || dispatch.worker.state != OrchWorkerState::Ready
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is {:?}/{:?} and cannot continue",
            dispatch.state, dispatch.worker.state
        )));
    }
    if !clear_worker_paused(tx, worker_id)? {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} is not paused"
        )));
    }
    let Some(session_id) = dispatch.worker.session_id.clone() else {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {worker_id} has no session to continue"
        )));
    };
    set_worker_activity(tx, worker_id, RESUMED_ACTIVITY)?;
    append_worker_log_tx(tx, worker_id, &dispatch.run_id, "Bạn cho tiếp tục", now)?;
    touch_orch_run_row(tx, &dispatch.run_id, now)?;
    dispatch.updated_ms = now;
    Ok((dispatch, session_id))
}

/// Who takes the task over, and where they run.
pub struct NextWorker {
    pub agent: String,
    pub model_ref: Option<ModelRef>,
    pub vm_name: Option<String>,
}

/// What the old worker was doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takeover {
    /// It had already failed.
    AlreadySettled,
    Paused,
    /// It was still waiting for a slot.
    Pending,
}

pub struct Replacement {
    pub dispatch: OrchDispatch,
    pub task: OrchTask,
    pub token: WorkerToken,
    pub parent: Option<OrchDispatchId>,
    pub takeover: Takeover,
}

fn finish_reassignment_tx(
    tx: &Transaction<'_>,
    old_id: &OrchDispatchId,
    takeover: Takeover,
    next: NextWorker,
    now: SafeU64,
) -> Result<Replacement, LifecycleError> {
    let previous = fetch_orch_dispatch(tx, old_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("worker {old_id} not found")))?;
    match takeover {
        Takeover::AlreadySettled => {
            if previous.state != OrchDispatchState::Failed {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} is {:?}; reassign needs a failed worker",
                    previous.state
                )));
            }
        }
        Takeover::Paused => {
            if previous.state != OrchDispatchState::Dispatched
                || previous.worker.state != OrchWorkerState::Ready
                || !worker_is_paused(tx, old_id)?
            {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} is no longer paused"
                )));
            }
            // v3 has no paused state: a paused worker goes straight to
            // stopped, without counting as a failure.
            let changed = tx.execute(
                "UPDATE orch_workers SET state=?2, paused_ms=NULL, last_error=?3, \
                 finished_ms=COALESCE(finished_ms,?4), activity=?5 \
                 WHERE dispatch_id=?1 AND state=?6",
                params![
                    previous.id.as_str(),
                    bare(&OrchWorkerState::Stopped),
                    REASSIGN_SUMMARY,
                    to_i64(now),
                    REASSIGN_ACTIVITY,
                    bare(&OrchWorkerState::Ready),
                ],
            )?;
            if changed != 1 {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} changed while reassigning"
                )));
            }
            settle_open_old_tx(tx, &previous, OrchDispatchState::Dispatched, now)?;
        }
        Takeover::Pending => {
            if previous.state != OrchDispatchState::Pending
                || previous.worker.state != OrchWorkerState::Starting
            {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} is no longer queued"
                )));
            }
            let changed = tx.execute(
                "UPDATE orch_workers SET state=?2, last_error=?3, \
                 finished_ms=COALESCE(finished_ms,?4), activity=?5 \
                 WHERE dispatch_id=?1 AND state=?6",
                params![
                    previous.id.as_str(),
                    bare(&OrchWorkerState::Stopped),
                    REASSIGN_SUMMARY,
                    to_i64(now),
                    REASSIGN_ACTIVITY,
                    bare(&OrchWorkerState::Starting),
                ],
            )?;
            if changed != 1 {
                return Err(LifecycleError::lifecycle_conflict(format!(
                    "worker {old_id} changed while reassigning"
                )));
            }
            settle_open_old_tx(tx, &previous, OrchDispatchState::Pending, now)?;
        }
    }
    let task = fetch_orch_task(tx, &previous.task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", previous.task_id)))?;
    if task.state != OrchTaskState::Ready {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} is {:?}; reassign needs a ready task",
            task.id, task.state
        )));
    }
    let parent = orch_dispatch_parent(tx, &previous.id)?;
    let spec = WorkerSpec {
        agent: next.agent,
        model_ref: next.model_ref,
        effort: previous.worker.effort.clone(),
        kind: previous.worker.kind.clone(),
        isolation: previous.worker.isolation,
        worktree_id: previous.worker.worktree_id.clone(),
        vm_name: next.vm_name,
    };
    let (mut dispatch, token) = commands::start_dispatch_tx(
        tx,
        &task.id,
        spec,
        previous.depth.get(),
        parent.as_ref(),
        now,
    )?;
    tx.execute(
        "UPDATE orch_dispatches SET retry_of=?2 WHERE id=?1",
        params![dispatch.id.as_str(), previous.id.as_str()],
    )?;
    dispatch.retry_of = Some(previous.id.clone());
    set_worker_activity(tx, &dispatch.id, QUEUED_ACTIVITY)?;
    append_worker_log_tx(
        tx,
        &dispatch.id,
        &dispatch.run_id,
        "Nhận việc mới, chờ tới lượt",
        now,
    )?;
    let updated_task = fetch_orch_task(tx, &task.id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {} not found", task.id)))?;
    Ok(Replacement {
        dispatch,
        task: updated_task,
        token,
        parent,
        takeover,
    })
}

/// Closes the open old dispatch as failed with summary `REASSIGN_SUMMARY`,
/// returns its task to `ready`, records the finish clock and one log line.
fn settle_open_old_tx(
    tx: &Transaction<'_>,
    previous: &OrchDispatch,
    from: OrchDispatchState,
    now: SafeU64,
) -> Result<(), LifecycleError> {
    let changed = tx.execute(
        "UPDATE orch_dispatches SET state=?2, outcome=?3, summary=?4, updated_ms=?5 \
         WHERE id=?1 AND state=?6",
        params![
            previous.id.as_str(),
            bare(&OrchDispatchState::Failed),
            bare(&OrchOutcome::Failed),
            REASSIGN_SUMMARY,
            to_i64(now),
            bare(&from),
        ],
    )?;
    if changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {} changed while reassigning",
            previous.id
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&OrchTaskState::Ready),
            to_i64(now),
            previous.task_id.as_str(),
            bare(&OrchTaskState::Dispatched),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while reassigning",
            previous.task_id
        )));
    }
    tokens::revoke_tx(tx, &previous.id, now)?;
    touch_orch_run_row(tx, &previous.run_id, now)?;
    let mut updated = previous.clone();
    updated.state = OrchDispatchState::Failed;
    updated.outcome = Some(OrchOutcome::Failed);
    updated.summary = Some(REASSIGN_SUMMARY.to_string());
    updated.updated_ms = now;
    updated.worker.state = OrchWorkerState::Stopped;
    updated.worker.last_error = Some(REASSIGN_SUMMARY.to_string());
    crate::attention::record_terminal_dispatch_tx(tx, &updated, now)?;
    append_worker_log_tx(tx, &previous.id, &previous.run_id, REASSIGN_SUMMARY, now)?;
    Ok(())
}
