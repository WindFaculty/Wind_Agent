//! Orchestration commands that span several tables in one transaction
//! (TASK-ORCH-007): start a dispatch, open/resolve a decision gate and stop a
//! dispatch. Kept out of `lifecycle.rs` so parallel phases do not collide.
//!
//! Each `*_tx` function runs on a caller-owned transaction (used by the
//! `orch_*` tool service so the change and its receipt commit together); the
//! standalone wrappers open and commit their own transaction and then run the
//! stuck check.

use rusqlite::{Connection, Transaction, params};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchGate, OrchGateState, OrchIsolation, OrchMessageKind,
    OrchOutcome, OrchTaskState, OrchWorker, OrchWorkerState,
};
use windagent_types::{
    ErrorCode, ModelRef, OrchDispatchId, OrchGateId, OrchRunId, OrchTaskId, SafeU64,
};

use super::lifecycle::{
    LifecycleError, detect_stuck, rearm_stuck_if_runnable, worker_transition_allowed,
};
use super::mailbox::{SendMessage, SendOptions, run_mailbox, send_message_tx};
use super::tokens::{self, WorkerToken};
use crate::OrchStore;
use crate::store::{
    StopCause, bare, fetch_orch_dispatch, fetch_orch_dispatches_for_task, fetch_orch_gate,
    fetch_orch_run, fetch_orch_task, insert_orch_dispatch_row, insert_orch_gate_row,
    new_orch_dispatch_id, new_orch_gate_id, to_i64,
};

fn lerr(code: ErrorCode, message: impl Into<String>) -> LifecycleError {
    LifecycleError {
        code: Box::new(code),
        message: message.into(),
    }
}

/// Runs `apply` in one transaction on `store` and commits only when it
/// returns `Ok`; a failed `apply` rolls back and returns its error unchanged.
fn run_in_tx<T>(
    store: &OrchStore,
    apply: impl FnOnce(&Transaction<'_>) -> Result<T, LifecycleError>,
) -> Result<T, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        match apply(&tx) {
            Ok(value) => {
                tx.commit()?;
                Ok(Ok(value))
            }
            Err(error) => Ok(Err(error)),
        }
    })?
}

fn touch_run_tx(
    tx: &Connection,
    run_id: &OrchRunId,
    now_ms: SafeU64,
) -> Result<(), LifecycleError> {
    tx.execute(
        "UPDATE orch_runs SET updated_ms=?2 WHERE id=?1",
        params![run_id.as_str(), to_i64(now_ms)],
    )?;
    Ok(())
}

/// Worker fields for a new dispatch (the parts chosen by `orch_start`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerSpec {
    pub agent: String,
    pub model_ref: Option<ModelRef>,
    pub effort: Option<String>,
    pub kind: Option<String>,
    pub isolation: OrchIsolation,
    pub worktree_id: Option<String>,
    /// Shared VM to run in; `None` runs on the host.
    pub vm_name: Option<String>,
}

/// Creates a `pending` dispatch + `starting` worker for a `ready` task and
/// moves the task `ready -> dispatched` in one transaction. PH07 does not
/// start a worker process (PH08 consumes the pending dispatch).
pub fn start_dispatch_tx(
    tx: &Transaction<'_>,
    task_id: &OrchTaskId,
    worker: WorkerSpec,
    depth: u64,
    parent_dispatch_id: Option<&OrchDispatchId>,
    now_ms: SafeU64,
) -> Result<(OrchDispatch, WorkerToken), LifecycleError> {
    let task = fetch_orch_task(tx, task_id)?
        .ok_or_else(|| lerr(ErrorCode::NotFound, format!("task {task_id} not found")))?;
    if task.state != OrchTaskState::Ready {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!(
                "task {task_id} is {:?}; orch_start requires a ready task",
                task.state
            ),
        ));
    }
    if fetch_orch_run(tx, &task.run_id)?.is_none() {
        return Err(lerr(
            ErrorCode::NotFound,
            format!("run {} not found", task.run_id),
        ));
    }
    let dispatch = OrchDispatch {
        id: new_orch_dispatch_id(),
        run_id: task.run_id.clone(),
        task_id: task.id.clone(),
        retry_of: None,
        state: OrchDispatchState::Pending,
        worker: OrchWorker {
            agent: worker.agent,
            model_ref: worker.model_ref,
            effort: worker.effort,
            kind: worker.kind,
            isolation: worker.isolation,
            worktree_id: worker.worktree_id,
            session_id: None,
            state: OrchWorkerState::Starting,
            last_error: None,
        },
        depth: SafeU64::new(depth),
        outcome: None,
        summary: None,
        files_modified: Vec::new(),
        changeset_id: None,
        created_ms: now_ms,
        updated_ms: now_ms,
    };
    insert_orch_dispatch_row(tx, &dispatch)?;
    if let Some(vm_name) = &worker.vm_name {
        crate::store::set_worker_vm(tx, &dispatch.id, vm_name)?;
    }
    crate::store::set_orch_dispatch_parent(tx, &dispatch.id, parent_dispatch_id)?;
    // One token per dispatch (PH12): the raw value goes back to the host's
    // in-memory map; only its sha256 is persisted in the same transaction.
    let token = tokens::issue_tx(tx, &dispatch.run_id, &dispatch.id, now_ms)?;
    let changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&OrchTaskState::Dispatched),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&OrchTaskState::Ready),
        ],
    )?;
    if changed != 1 {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!("task {task_id} changed while starting a dispatch"),
        ));
    }
    touch_run_tx(tx, &task.run_id, now_ms)?;
    rearm_stuck_if_runnable(tx, &task.run_id)?;
    Ok((dispatch, token))
}

/// Standalone wrapper around [`start_dispatch_tx`]; drops the raw worker token
/// (callers that keep it in the host's token map use [`start_dispatch_issued`]).
/// PH20's trigger/CI-fix run pipeline builds the dispatch inside its own
/// transaction via [`start_dispatch_tx`], so only tests use this wrapper now.
#[cfg(test)]
pub fn start_dispatch(
    store: &OrchStore,
    task_id: &OrchTaskId,
    worker: WorkerSpec,
    depth: u64,
    parent_dispatch_id: Option<&OrchDispatchId>,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let (dispatch, _token) =
        start_dispatch_issued(store, task_id, worker, depth, parent_dispatch_id, now_ms)?;
    Ok(dispatch)
}

/// Like [`start_dispatch`] but also returns the newly issued raw worker token.
pub fn start_dispatch_issued(
    store: &OrchStore,
    task_id: &OrchTaskId,
    worker: WorkerSpec,
    depth: u64,
    parent_dispatch_id: Option<&OrchDispatchId>,
    now_ms: SafeU64,
) -> Result<(OrchDispatch, WorkerToken), LifecycleError> {
    let (dispatch, token) = run_in_tx(store, |tx| {
        start_dispatch_tx(tx, task_id, worker, depth, parent_dispatch_id, now_ms)
    })?;
    let _ = detect_stuck(store, &dispatch.run_id, now_ms);
    Ok((dispatch, token))
}

/// Opens a decision gate on a `pending`/`ready` task and blocks the task, in
/// one transaction. PH07 does not enqueue a `gate` mail (PH15 reads the gate
/// table for the "Cần bạn" box).
pub fn open_gate_tx(
    tx: &Transaction<'_>,
    task_id: &OrchTaskId,
    question: &str,
    options: &[String],
    now_ms: SafeU64,
) -> Result<OrchGate, LifecycleError> {
    let task = fetch_orch_task(tx, task_id)?
        .ok_or_else(|| lerr(ErrorCode::NotFound, format!("task {task_id} not found")))?;
    if !matches!(task.state, OrchTaskState::Pending | OrchTaskState::Ready) {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!(
                "task {task_id} is {:?}; a gate needs a pending or ready task",
                task.state
            ),
        ));
    }
    if fetch_orch_run(tx, &task.run_id)?.is_none() {
        return Err(lerr(
            ErrorCode::NotFound,
            format!("run {} not found", task.run_id),
        ));
    }
    let gate = OrchGate {
        id: new_orch_gate_id(),
        run_id: task.run_id.clone(),
        task_id: task.id.clone(),
        question: question.to_string(),
        options: options.to_vec(),
        state: OrchGateState::Pending,
        resolution: None,
        created_ms: now_ms,
        resolved_ms: None,
    };
    insert_orch_gate_row(tx, &gate)?;
    let changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 \
         WHERE id=?3 AND state IN (?4, ?5)",
        params![
            bare(&OrchTaskState::Blocked),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&OrchTaskState::Pending),
            bare(&OrchTaskState::Ready),
        ],
    )?;
    if changed != 1 {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!("task {task_id} changed while opening a gate"),
        ));
    }
    touch_run_tx(tx, &task.run_id, now_ms)?;
    rearm_stuck_if_runnable(tx, &task.run_id)?;
    Ok(gate)
}

/// Resolves a pending gate: keeps the first resolution (same answer again is
/// idempotent, a different answer is `answer_conflict`), validates the
/// resolution against `options`, and unblocks the task (`blocked -> ready`)
/// when no other pending gate remains on it.
pub fn resolve_gate_tx(
    tx: &Transaction<'_>,
    gate_id: &OrchGateId,
    resolution: &str,
    now_ms: SafeU64,
) -> Result<OrchGate, LifecycleError> {
    let gate = fetch_orch_gate(tx, gate_id)?
        .ok_or_else(|| lerr(ErrorCode::NotFound, format!("gate {gate_id} not found")))?;
    match gate.state {
        OrchGateState::Resolved => {
            if gate.resolution.as_deref() == Some(resolution) {
                return Ok(gate);
            }
            return Err(lerr(
                ErrorCode::AnswerConflict,
                format!("gate {gate_id} is already resolved with a different answer"),
            ));
        }
        OrchGateState::Timeout => {
            return Err(lerr(
                ErrorCode::LifecycleConflict,
                format!("gate {gate_id} has timed out"),
            ));
        }
        OrchGateState::Pending => {}
    }
    if !gate.options.is_empty() && !gate.options.iter().any(|option| option == resolution) {
        return Err(lerr(
            ErrorCode::InvalidParams,
            "resolution must be one of the gate options",
        ));
    }
    let changed = tx.execute(
        "UPDATE orch_gates SET state=?1, resolution=?2, resolved_ms=?3 \
         WHERE id=?4 AND state=?5",
        params![
            bare(&OrchGateState::Resolved),
            resolution,
            to_i64(now_ms),
            gate.id.as_str(),
            bare(&OrchGateState::Pending),
        ],
    )?;
    if changed != 1 {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!("gate {gate_id} changed while resolving"),
        ));
    }
    let task = fetch_orch_task(tx, &gate.task_id)?;
    if let Some(task) = &task
        && task.state == OrchTaskState::Blocked
    {
        let pending_gates: i64 = tx.query_row(
            "SELECT COUNT(*) FROM orch_gates WHERE task_id=?1 AND state=?2",
            params![task.id.as_str(), bare(&OrchGateState::Pending)],
            |row| row.get(0),
        )?;
        if pending_gates == 0 {
            let unblocked = tx.execute(
                "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
                params![
                    bare(&OrchTaskState::Ready),
                    to_i64(now_ms),
                    task.id.as_str(),
                    bare(&OrchTaskState::Blocked),
                ],
            )?;
            if unblocked != 1 {
                return Err(lerr(
                    ErrorCode::LifecycleConflict,
                    format!("task {} changed while unblocking", task.id),
                ));
            }
        }
    }
    touch_run_tx(tx, &gate.run_id, now_ms)?;
    rearm_stuck_if_runnable(tx, &gate.run_id)?;
    let mut resolved = gate;
    resolved.state = OrchGateState::Resolved;
    resolved.resolution = Some(resolution.to_string());
    resolved.resolved_ms = Some(now_ms);
    Ok(resolved)
}

/// Stops a dispatch (DES-ORCH-004):
/// - terminal dispatch: no-op, returned unchanged;
/// - `dispatched` worker: moves the worker to `stopping` and returns it (the
///   executor confirms the stop and settles in PH08);
/// - `pending` dispatch (not started yet): settles immediately — worker
///   `stopped`, dispatch `failed` (or `circuit_broken` when the circuit
///   breaker threshold trips), task back to `ready` (or `failed` when it
///   trips) and one `escalation` mail to the Run mailbox when it trips.
pub fn stop_dispatch_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    breaker_threshold: u32,
    now_ms: SafeU64,
    cause: StopCause,
) -> Result<OrchDispatch, LifecycleError> {
    let dispatch = fetch_orch_dispatch(tx, dispatch_id)?.ok_or_else(|| {
        lerr(
            ErrorCode::NotFound,
            format!("dispatch {dispatch_id} not found"),
        )
    })?;
    match dispatch.state {
        OrchDispatchState::Completed
        | OrchDispatchState::Failed
        | OrchDispatchState::CircuitBroken => return Ok(dispatch),
        OrchDispatchState::Dispatched => {
            if dispatch.worker.state == OrchWorkerState::Stopping {
                return Ok(dispatch);
            }
            if !worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Stopping) {
                return Err(lerr(
                    ErrorCode::LifecycleConflict,
                    format!(
                        "worker {} is {:?} and cannot move to stopping",
                        dispatch.id, dispatch.worker.state
                    ),
                ));
            }
            tx.execute(
                "UPDATE orch_workers SET state=?2, stop_cause=?3 WHERE dispatch_id=?1",
                params![
                    dispatch.id.as_str(),
                    bare(&OrchWorkerState::Stopping),
                    cause.as_str()
                ],
            )?;
            crate::store::set_worker_activity(tx, &dispatch.id, "Đang dừng")?;
            super::worker_log::append_worker_log_tx(
                tx,
                &dispatch.id,
                &dispatch.run_id,
                "Đang dừng theo yêu cầu",
                now_ms,
            )?;
            // A stopping worker can no longer use its MCP bridge token.
            tokens::revoke_tx(tx, &dispatch.id, now_ms)?;
            touch_run_tx(tx, &dispatch.run_id, now_ms)?;
            rearm_stuck_if_runnable(tx, &dispatch.run_id)?;
            let mut updated = dispatch;
            updated.worker.state = OrchWorkerState::Stopping;
            updated.updated_ms = now_ms;
            return Ok(updated);
        }
        OrchDispatchState::Pending => {}
    }

    if !worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Stopped) {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!(
                "worker {} is {:?} and cannot move to stopped",
                dispatch.id, dispatch.worker.state
            ),
        ));
    }
    let failures = fetch_orch_dispatches_for_task(tx, &dispatch.task_id)?
        .iter()
        .filter(|item| {
            matches!(
                item.state,
                OrchDispatchState::Failed | OrchDispatchState::CircuitBroken
            )
        })
        .count();
    let attempts = u32::try_from(failures + 1).unwrap_or(u32::MAX);
    let tripped = attempts >= breaker_threshold;
    let next_dispatch_state = if tripped {
        OrchDispatchState::CircuitBroken
    } else {
        OrchDispatchState::Failed
    };
    let changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, updated_ms=?4 \
         WHERE id=?5 AND state=?6",
        params![
            bare(&next_dispatch_state),
            bare(&OrchOutcome::Failed),
            "stopped before start",
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Pending),
        ],
    )?;
    if changed != 1 {
        return Err(lerr(
            ErrorCode::LifecycleConflict,
            format!("dispatch {dispatch_id} changed while stopping"),
        ));
    }
    tx.execute(
        "UPDATE orch_workers SET state=?2, stop_cause=?3 WHERE dispatch_id=?1",
        params![
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Stopped),
            cause.as_str()
        ],
    )?;
    tokens::revoke_tx(tx, &dispatch.id, now_ms)?;
    let task = fetch_orch_task(tx, &dispatch.task_id)?;
    if let Some(task) = &task
        && task.state == OrchTaskState::Dispatched
    {
        let next_task_state = if tripped {
            OrchTaskState::Failed
        } else {
            OrchTaskState::Ready
        };
        let task_changed = tx.execute(
            "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
            params![
                bare(&next_task_state),
                to_i64(now_ms),
                task.id.as_str(),
                bare(&OrchTaskState::Dispatched),
            ],
        )?;
        if task_changed != 1 {
            return Err(lerr(
                ErrorCode::LifecycleConflict,
                format!("task {} changed while stopping a dispatch", task.id),
            ));
        }
    }
    if tripped {
        let draft = SendMessage {
            run_id: dispatch.run_id.clone(),
            from: "system".to_string(),
            sender_dispatch_id: Some(dispatch.id.clone()),
            to: run_mailbox(&dispatch.run_id),
            kind: OrchMessageKind::Escalation,
            subject: format!(
                "circuit breaker: task {} failed {} times",
                dispatch.task_id, attempts
            ),
            body: format!(
                "Task {} was stopped before start after {} consecutive failed attempts. Last error: stopped before start",
                dispatch.task_id, attempts
            ),
            thread_id: None,
        };
        send_message_tx(tx, &draft, &SendOptions::default(), now_ms).map_err(|error| {
            LifecycleError {
                code: error.code,
                message: error.message,
            }
        })?;
    }
    touch_run_tx(tx, &dispatch.run_id, now_ms)?;
    rearm_stuck_if_runnable(tx, &dispatch.run_id)?;
    let mut updated = dispatch;
    updated.state = next_dispatch_state;
    updated.outcome = Some(OrchOutcome::Failed);
    updated.summary = Some("stopped before start".to_string());
    updated.worker.state = OrchWorkerState::Stopped;
    updated.updated_ms = now_ms;
    crate::attention::record_terminal_dispatch_tx(tx, &updated, now_ms)?;
    let stopped_text = match cause {
        StopCause::User | StopCause::Coordinator => cause.stop_text(),
        StopCause::Reassign | StopCause::Other => "Đã dừng trước khi bắt đầu",
    };
    super::worker_log::finish_worker_tx(
        tx,
        &updated.id,
        &updated.run_id,
        stopped_text,
        stopped_text,
        now_ms,
    )?;
    Ok(updated)
}

#[cfg(test)]
mod tests;
