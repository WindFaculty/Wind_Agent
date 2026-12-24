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
use crate::work::WorkStore;
use crate::work::orchestration::{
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
    store: &WorkStore,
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
pub(crate) struct WorkerSpec {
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
pub(crate) fn start_dispatch_tx(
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
        crate::work::orchestration::set_worker_vm(tx, &dispatch.id, vm_name)?;
    }
    crate::work::orchestration::set_orch_dispatch_parent(tx, &dispatch.id, parent_dispatch_id)?;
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
pub(crate) fn start_dispatch(
    store: &WorkStore,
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
pub(crate) fn start_dispatch_issued(
    store: &WorkStore,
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
pub(crate) fn open_gate_tx(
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
pub(crate) fn resolve_gate_tx(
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
pub(crate) fn stop_dispatch_tx(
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
            crate::work::orchestration::set_worker_activity(tx, &dispatch.id, "Đang dừng")?;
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
    crate::work::attention::record_terminal_dispatch_tx(tx, &updated, now_ms)?;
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
mod tests {
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_orchestration_api::{OrchRun, OrchTask};
    use windagent_types::{OrchTaskId, SessionId};

    use super::*;
    use crate::orchestration::mailbox::receive_batch;

    fn open_store() -> (WorkStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = WorkStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn insert_run(store: &WorkStore, id: &str) -> OrchRunId {
        let run_id = OrchRunId::from(id);
        store
            .insert_orch_run(&OrchRun {
                id: run_id.clone(),
                objective: "commands test".to_string(),
                coordinator_session_id: SessionId::from("sess_coord"),
                created_ms: SafeU64::new(1_000),
                updated_ms: SafeU64::new(1_000),
            })
            .unwrap();
        run_id
    }

    fn insert_task(
        store: &WorkStore,
        run_id: &OrchRunId,
        id: &str,
        state: OrchTaskState,
    ) -> OrchTask {
        let task = OrchTask {
            id: OrchTaskId::from(id),
            run_id: run_id.clone(),
            kind: Default::default(),
            parent_id: None,
            title: format!("Task {id}"),
            spec: "spec".to_string(),
            deps: Vec::new(),
            state,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(100),
            updated_ms: SafeU64::new(100),
        };
        store.insert_orch_task(&task).unwrap();
        task
    }

    fn open(
        store: &WorkStore,
        task_id: &OrchTaskId,
        question: &str,
        options: &[String],
        now: SafeU64,
    ) -> Result<OrchGate, LifecycleError> {
        run_in_tx(store, |tx| {
            open_gate_tx(tx, task_id, question, options, now)
        })
    }

    fn resolve(
        store: &WorkStore,
        gate_id: &OrchGateId,
        resolution: &str,
        now: SafeU64,
    ) -> Result<OrchGate, LifecycleError> {
        run_in_tx(store, |tx| resolve_gate_tx(tx, gate_id, resolution, now))
    }

    fn stop(
        store: &WorkStore,
        dispatch_id: &OrchDispatchId,
        breaker_threshold: u32,
        now: SafeU64,
    ) -> Result<OrchDispatch, LifecycleError> {
        run_in_tx(store, |tx| {
            stop_dispatch_tx(tx, dispatch_id, breaker_threshold, now, StopCause::Other)
        })
    }

    fn worker_spec(isolation: OrchIsolation) -> WorkerSpec {
        WorkerSpec {
            agent: "internal".to_string(),
            model_ref: None,
            effort: None,
            kind: None,
            isolation,
            worktree_id: None,
            vm_name: None,
        }
    }

    #[test]
    fn start_dispatch_moves_ready_task_to_dispatched_with_pending_dispatch() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
        let dispatch = start_dispatch(
            &store,
            &task.id,
            worker_spec(OrchIsolation::Worktree),
            0,
            None,
            SafeU64::new(2_000),
        )
        .unwrap();
        assert_eq!(dispatch.state, OrchDispatchState::Pending);
        assert_eq!(dispatch.worker.state, OrchWorkerState::Starting);
        assert_eq!(dispatch.worker.isolation, OrchIsolation::Worktree);
        assert_eq!(dispatch.depth, SafeU64::new(0));
        let stored_task = store.get_orch_task(&task.id).unwrap().unwrap();
        assert_eq!(stored_task.state, OrchTaskState::Dispatched);
        assert_eq!(stored_task.updated_ms, SafeU64::new(2_000));

        // Starting an already dispatched task is rejected.
        let error = start_dispatch(
            &store,
            &task.id,
            worker_spec(OrchIsolation::Shared),
            0,
            None,
            SafeU64::new(2_100),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::LifecycleConflict);
        // Unknown task.
        let error = start_dispatch(
            &store,
            &OrchTaskId::from("task_missing"),
            worker_spec(OrchIsolation::Shared),
            0,
            None,
            SafeU64::new(2_100),
        )
        .unwrap_err();
        assert_eq!(error.code(), &ErrorCode::NotFound);
    }

    #[test]
    fn open_and_resolve_gate_block_and_unblock_the_task() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
        let gate = open(
            &store,
            &task.id,
            "Ship it?",
            &["yes".to_string(), "no".to_string()],
            SafeU64::new(2_000),
        )
        .unwrap();
        assert_eq!(gate.state, OrchGateState::Pending);
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Blocked
        );

        // Resolution must be one of the options.
        let error = resolve(&store, &gate.id, "maybe", SafeU64::new(2_100)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::InvalidParams);

        let resolved = resolve(&store, &gate.id, "yes", SafeU64::new(2_200)).unwrap();
        assert_eq!(resolved.state, OrchGateState::Resolved);
        assert_eq!(resolved.resolution.as_deref(), Some("yes"));
        assert_eq!(resolved.resolved_ms, Some(SafeU64::new(2_200)));
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );

        // Same answer again is idempotent; a different answer conflicts.
        let again = resolve(&store, &gate.id, "yes", SafeU64::new(2_300)).unwrap();
        assert_eq!(again, resolved);
        let error = resolve(&store, &gate.id, "no", SafeU64::new(2_400)).unwrap_err();
        assert_eq!(error.code(), &ErrorCode::AnswerConflict);

        // A fresh gate on the ready task blocks it again until resolved.
        let gate_two = open(&store, &task.id, "Second?", &[], SafeU64::new(2_500)).unwrap();
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Blocked
        );
        resolve(&store, &gate_two.id, "ok", SafeU64::new(2_700)).unwrap();
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );
    }

    #[test]
    fn stop_pending_dispatch_settles_and_retry_uses_ph05_helper() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
        let dispatch = start_dispatch(
            &store,
            &task.id,
            worker_spec(OrchIsolation::Shared),
            0,
            None,
            SafeU64::new(2_000),
        )
        .unwrap();
        let stopped = stop(&store, &dispatch.id, 3, SafeU64::new(2_100)).unwrap();
        assert_eq!(stopped.state, OrchDispatchState::Failed);
        assert_eq!(stopped.worker.state, OrchWorkerState::Stopped);
        assert_eq!(stopped.outcome, Some(OrchOutcome::Failed));
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Ready
        );
        // Stopping a terminal dispatch is a no-op.
        let again = stop(&store, &dispatch.id, 3, SafeU64::new(2_200)).unwrap();
        assert_eq!(again, stopped);

        // Retry the failed dispatch, overriding isolation.
        let outcome = super::super::lifecycle::retry_dispatch(
            &store,
            &super::super::lifecycle::RetryDispatchRequest {
                method: "orch_retry".to_string(),
                request_id: "call-retry-1".to_string(),
                dispatch_id: dispatch.id.clone(),
                worktree_id: None,
                isolation: Some(OrchIsolation::Worktree),
            },
            SafeU64::new(2_300),
        )
        .unwrap();
        let retried = outcome.result.dispatch;
        assert_eq!(retried.retry_of.as_ref(), Some(&dispatch.id));
        assert_eq!(retried.state, OrchDispatchState::Pending);
        assert_eq!(retried.worker.isolation, OrchIsolation::Worktree);
        let stored_task = store.get_orch_task(&task.id).unwrap().unwrap();
        assert_eq!(stored_task.state, OrchTaskState::Dispatched);
        assert_eq!(stored_task.attempt, SafeU64::new(1));
    }

    #[test]
    fn stop_pending_dispatch_trips_breaker_at_threshold_and_escalates() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
        let dispatch = start_dispatch(
            &store,
            &task.id,
            worker_spec(OrchIsolation::Shared),
            0,
            None,
            SafeU64::new(2_000),
        )
        .unwrap();
        let stopped = stop(&store, &dispatch.id, 1, SafeU64::new(2_100)).unwrap();
        assert_eq!(stopped.state, OrchDispatchState::CircuitBroken);
        assert_eq!(
            store.get_orch_task(&task.id).unwrap().unwrap().state,
            OrchTaskState::Failed
        );
        let mailbox = run_mailbox(&run_id);
        let batch = receive_batch(&store, &mailbox, None, SafeU64::new(2_200))
            .unwrap()
            .expect("escalation batch");
        assert_eq!(batch.messages.len(), 1);
        let message = &batch.messages[0];
        assert_eq!(message.kind, OrchMessageKind::Escalation);
        assert_eq!(message.r#from, "system");
        assert_eq!(message.dispatch_id.as_ref(), Some(&dispatch.id));
    }

    #[test]
    fn stop_dispatched_worker_moves_to_stopping_only() {
        let (store, _dir) = open_store();
        let run_id = insert_run(&store, "run_1");
        let task = insert_task(&store, &run_id, "task_1", OrchTaskState::Ready);
        let dispatch = start_dispatch(
            &store,
            &task.id,
            worker_spec(OrchIsolation::Shared),
            0,
            None,
            SafeU64::new(2_000),
        )
        .unwrap();
        super::super::lifecycle::transition_dispatch(
            &store,
            &dispatch.id,
            OrchDispatchState::Dispatched,
            SafeU64::new(2_050),
        )
        .unwrap();
        super::super::lifecycle::transition_worker(&store, &dispatch.id, OrchWorkerState::Ready)
            .unwrap();
        let stopping = stop(&store, &dispatch.id, 3, SafeU64::new(2_100)).unwrap();
        assert_eq!(stopping.state, OrchDispatchState::Dispatched);
        assert_eq!(stopping.worker.state, OrchWorkerState::Stopping);
        let stored = store.get_orch_dispatch(&dispatch.id).unwrap().unwrap();
        assert_eq!(stored.worker.state, OrchWorkerState::Stopping);
    }
}
