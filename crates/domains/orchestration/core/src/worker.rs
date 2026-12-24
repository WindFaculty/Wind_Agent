//! The life of one worker, each step in one transaction: it starts, it ends
//! with a report, it is stopped, or it never came up.
//!
//! The runner calls these when the worker really did something; what the
//! coordinator and the user ask for is in [`crate::commands`] and
//! [`crate::control`].

use rusqlite::{Connection, Transaction, params};
use serde::{Deserialize, Serialize};
use windagent_orchestration_api::{
    OrchDispatch, OrchDispatchState, OrchMessage, OrchMessageKind, OrchOutcome, OrchTask,
    OrchTaskState, OrchWorkerState,
};
use windagent_types::{ChangeSetId, OrchDispatchId, OrchRunId, OrchTaskId, SafeU64, SessionId};

use crate::lifecycle::{
    self, CompleteDispatchRequest, DispatchCompletion, LifecycleError, ReceiptOutcome, with_receipt,
};
use crate::mailbox::{SendMessage, SendOptions, dispatch_mailbox, run_mailbox, send_message_tx};
use crate::store::{
    StopCause, bare, fetch_orch_dispatch, fetch_orch_task, mark_worker_started_clock,
    set_worker_activity, to_i64, touch_orch_run_row,
};
use crate::worker_log::{append_worker_log_tx, completion_lines, finish_worker_tx};
use crate::{OrchStore, StoreResult, tokens};

/// Activity of a worker in the middle of its task.
pub const WORKING_ACTIVITY: &str = "Đang làm việc";

/// Result stored in the `orch_done`/`orch_worker_exit` receipt: the dispatch
/// completion plus the `worker_done` message created in the same transaction
/// (replay never duplicates the message).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCompletion {
    pub completion: DispatchCompletion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worker_done: Option<OrchMessage>,
}

/// Result of settling a stopped/failed launch worker.
#[derive(Debug, Clone)]
pub struct WorkerSettlement {
    pub dispatch: OrchDispatch,
    pub task: Option<OrchTask>,
    pub worker_done: Option<OrchMessage>,
    pub escalation: Option<OrchMessage>,
}

/// `pending -> dispatched` and worker `starting -> ready` in one transaction,
/// recording the worker `session_id`.
pub fn mark_worker_started(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    session_id: &SessionId,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = mark_worker_started_tx(&tx, dispatch_id, session_id, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn mark_worker_started_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    session_id: &SessionId,
    now_ms: SafeU64,
) -> Result<OrchDispatch, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.state != OrchDispatchState::Pending {
        return Err(LifecycleError::stale_dispatch(format!(
            "dispatch {dispatch_id} is {:?}, expected pending",
            dispatch.state
        )));
    }
    if dispatch.worker.state != OrchWorkerState::Starting {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?}, expected starting",
            dispatch.worker.state
        )));
    }
    if !lifecycle::dispatch_transition_allowed(dispatch.state, OrchDispatchState::Dispatched)
        || !lifecycle::worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Ready)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} cannot move to dispatched/ready"
        )));
    }
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&OrchDispatchState::Dispatched),
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Pending),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while starting"
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, session_id=?2 WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Ready),
            session_id.as_str(),
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Starting),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while starting"
        )));
    }
    touch_orch_run_row(tx, &dispatch.run_id, now_ms)?;
    mark_worker_started_clock(tx, dispatch_id, now_ms, WORKING_ACTIVITY)?;
    append_worker_log_tx(
        tx,
        dispatch_id,
        &dispatch.run_id,
        "Bắt đầu làm việc",
        now_ms,
    )?;
    dispatch.state = OrchDispatchState::Dispatched;
    dispatch.updated_ms = now_ms;
    dispatch.worker.state = OrchWorkerState::Ready;
    dispatch.worker.session_id = Some(session_id.clone());
    Ok(dispatch)
}

/// Completes a dispatch and sends the `worker_done` message in one
/// transaction wrapped in a receipt on `(request.method, request.request_id)`.
/// Replaying the same key/payload returns the stored completion without
/// duplicating the message.
pub fn complete_worker_dispatch(
    store: &OrchStore,
    request: &CompleteDispatchRequest,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    let payload = lifecycle::completion_payload(request);
    complete_worker_dispatch_with_payload(
        store,
        request,
        &payload,
        worker_done,
        breaker_threshold,
        now_ms,
    )
}

/// Like [`complete_worker_dispatch`] but with an explicit receipt payload
/// (hashed by `with_receipt`). The MCP `done` path uses the raw client
/// `OrchDoneParams` so a revoked-token replay in the bridge can recompute the
/// same payload hash without knowing the effective merged worktree result.
pub fn complete_worker_dispatch_with_display(
    store: &OrchStore,
    request: &CompleteDispatchRequest,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
    display: Option<&str>,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    let payload = lifecycle::completion_payload(request);
    complete_worker_dispatch_with_payload_and_display(
        store,
        request,
        &payload,
        worker_done,
        breaker_threshold,
        now_ms,
        display,
    )
}

pub fn complete_worker_dispatch_with_payload(
    store: &OrchStore,
    request: &CompleteDispatchRequest,
    payload: &serde_json::Value,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    complete_worker_dispatch_with_payload_and_display(
        store,
        request,
        payload,
        worker_done,
        breaker_threshold,
        now_ms,
        None,
    )
}

fn complete_worker_dispatch_with_payload_and_display(
    store: &OrchStore,
    request: &CompleteDispatchRequest,
    payload: &serde_json::Value,
    worker_done: &SendMessage,
    breaker_threshold: u32,
    now_ms: SafeU64,
    display: Option<&str>,
) -> Result<ReceiptOutcome<WorkerCompletion>, LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let Some(dispatch) = fetch_orch_dispatch(&tx, &request.dispatch_id)? else {
            return Ok(Err(LifecycleError::not_found(format!(
                "dispatch {} not found",
                request.dispatch_id
            ))));
        };
        let outcome = with_receipt(
            &tx,
            &request.method,
            &request.request_id,
            &dispatch.run_id,
            payload,
            now_ms,
            |tx| {
                let completion =
                    lifecycle::apply_complete_dispatch(tx, request, breaker_threshold, now_ms)?;
                let (activity, text) = match display {
                    Some(line) => (line.to_string(), line.to_string()),
                    None => completion_lines(
                        completion.dispatch.outcome.as_ref(),
                        completion.dispatch.summary.as_deref(),
                    ),
                };
                finish_worker_tx(
                    tx,
                    &completion.dispatch.id,
                    &completion.dispatch.run_id,
                    &activity,
                    &text,
                    now_ms,
                )?;
                let message = send_message_tx(tx, worker_done, &SendOptions::default(), now_ms)?;
                Ok(WorkerCompletion {
                    completion,
                    worker_done: Some(message),
                })
            },
        );
        match outcome {
            Ok(receipt) => {
                tx.commit()?;
                Ok(Ok(receipt))
            }
            Err(error) => Ok(Err(error)),
        }
    })?
}

fn failure_count_tx(tx: &Connection, task_id: &OrchTaskId) -> Result<u64, LifecycleError> {
    let failures: i64 = tx.query_row(
        "SELECT COUNT(*) FROM orch_dispatches WHERE task_id=?1 \
         AND state IN ('failed', 'circuit_broken')",
        params![task_id.as_str()],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(failures.max(0)).unwrap_or(0))
}

#[allow(clippy::too_many_arguments)]
pub fn worker_done_draft(
    run_id: &OrchRunId,
    dispatch: &OrchDispatch,
    task_id: &OrchTaskId,
    parent_dispatch_id: Option<&OrchDispatchId>,
    from: String,
    outcome: OrchOutcome,
    summary: &str,
    changeset_id: Option<&ChangeSetId>,
    files_modified: &[String],
) -> SendMessage {
    let word = bare(&outcome);
    let mut body = format!("outcome: {word}\n{summary}");
    if let Some(id) = changeset_id {
        body.push_str(&format!("\nchangeset: {}", id.as_str()));
    }
    if !files_modified.is_empty() {
        body.push_str(&format!("\nfiles_modified: {}", files_modified.join(", ")));
    }
    SendMessage {
        run_id: run_id.clone(),
        from,
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: match parent_dispatch_id {
            Some(parent) => dispatch_mailbox(parent),
            None => run_mailbox(run_id),
        },
        kind: OrchMessageKind::WorkerDone,
        subject: format!("task {task_id} {word}"),
        body,
        thread_id: None,
    }
}

fn escalation_draft(dispatch: &OrchDispatch, task: &OrchTask, failures: u64) -> SendMessage {
    let last_error = dispatch
        .summary
        .clone()
        .or_else(|| dispatch.worker.last_error.clone())
        .unwrap_or_else(|| "unknown error".to_string());
    SendMessage {
        run_id: dispatch.run_id.clone(),
        from: "system".to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: run_mailbox(&dispatch.run_id),
        kind: OrchMessageKind::Escalation,
        subject: format!("circuit breaker: task {} failed {failures} times", task.id),
        body: format!(
            "Task {} tripped the circuit breaker after {failures} consecutive dispatch \
             failures (attempt {}); last error: {last_error}",
            task.id,
            task.attempt.get()
        ),
        thread_id: None,
    }
}

/// Fields used when a `stopping` worker is confirmed stopped.
pub struct WorkerStopSettlement {
    pub summary: String,
    pub files_modified: Vec<String>,
    pub changeset_id: Option<ChangeSetId>,
    pub cause: StopCause,
}

/// Confirms a stop: worker `stopping -> stopped`, dispatch `dispatched ->
/// failed|circuit_broken`, task `dispatched -> ready|failed`, plus the host
/// `worker_done` (from `system`) and an `escalation` mail on breaker trip, all
/// in one transaction. A dispatch that already ended is returned unchanged.
pub fn settle_worker_stopped(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    settlement: &WorkerStopSettlement,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<WorkerSettlement, LifecycleError> {
    let outcome = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = settle_worker_stopped_tx(
            &tx,
            dispatch_id,
            settlement,
            breaker_threshold,
            now_ms,
            parent_dispatch_id,
        );
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })??;
    if outcome.worker_done.is_some() {
        let _ = lifecycle::detect_stuck(store, &outcome.dispatch.run_id, now_ms);
    }
    Ok(outcome)
}

fn settle_worker_stopped_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    settlement: &WorkerStopSettlement,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<WorkerSettlement, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    let mut task = fetch_task_tx(tx, &dispatch.task_id)?;
    if dispatch.state != OrchDispatchState::Dispatched {
        // Already terminal (e.g. orch_done won the race): no-op.
        return Ok(WorkerSettlement {
            dispatch,
            task: Some(task),
            worker_done: None,
            escalation: None,
        });
    }
    if dispatch.worker.state != OrchWorkerState::Stopping {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?}, expected stopping",
            dispatch.worker.state
        )));
    }
    let failures = failure_count_tx(tx, &task.id)?;
    let failure_total = failures.saturating_add(1);
    let tripped = u64::from(breaker_threshold) <= failure_total;
    let dispatch_to = if tripped {
        OrchDispatchState::CircuitBroken
    } else {
        OrchDispatchState::Failed
    };
    let task_to = if tripped {
        OrchTaskState::Failed
    } else {
        OrchTaskState::Ready
    };
    if !lifecycle::dispatch_transition_allowed(dispatch.state, dispatch_to)
        || !lifecycle::task_transition_allowed(task.state, task_to)
        || !lifecycle::worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Stopped)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "stop settlement for {dispatch_id} is not a legal transition"
        )));
    }
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, files_modified=?4, \
         changeset_id=?5, updated_ms=?6 WHERE id=?7 AND state=?8",
        params![
            bare(&dispatch_to),
            bare(&OrchOutcome::Failed),
            settlement.summary.as_str(),
            serde_json::to_string(&settlement.files_modified)?,
            settlement.changeset_id.as_ref().map(ChangeSetId::as_str),
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Dispatched),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while settling stop"
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, last_error=?2, paused_ms=NULL \
         WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Stopped),
            settlement.summary.as_str(),
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Stopping),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while settling stop"
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&task_to),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&OrchTaskState::Dispatched),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while settling stop",
            task.id
        )));
    }
    dispatch.state = dispatch_to;
    dispatch.outcome = Some(OrchOutcome::Failed);
    dispatch.summary = Some(settlement.summary.clone());
    dispatch.files_modified = settlement.files_modified.clone();
    dispatch.changeset_id = settlement.changeset_id.clone();
    dispatch.updated_ms = now_ms;
    dispatch.worker.state = OrchWorkerState::Stopped;
    dispatch.worker.last_error = Some(settlement.summary.clone());
    task.state = task_to;
    task.updated_ms = now_ms;
    let escalation = if tripped {
        Some(send_message_tx(
            tx,
            &escalation_draft(&dispatch, &task, failure_total),
            &SendOptions::default(),
            now_ms,
        )?)
    } else {
        None
    };
    let draft = worker_done_draft(
        &dispatch.run_id,
        &dispatch,
        &task.id,
        parent_dispatch_id,
        "system".to_string(),
        OrchOutcome::Failed,
        &settlement.summary,
        settlement.changeset_id.as_ref(),
        &settlement.files_modified,
    );
    let worker_done = Some(send_message_tx(
        tx,
        &draft,
        &SendOptions::default(),
        now_ms,
    )?);
    touch_orch_run_row(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    crate::attention::record_terminal_dispatch_tx(tx, &dispatch, now_ms)?;
    let (activity, text) = match settlement.cause {
        StopCause::Reassign => (
            "Đã giao lại cho worker khác".to_string(),
            settlement.summary.clone(),
        ),
        StopCause::User | StopCause::Coordinator => {
            let line = settlement.cause.stop_text().to_string();
            (line.clone(), line)
        }
        StopCause::Other => ("Đã dừng".to_string(), "Đã dừng".to_string()),
    };
    finish_worker_tx(tx, &dispatch.id, &dispatch.run_id, &activity, &text, now_ms)?;
    Ok(WorkerSettlement {
        dispatch,
        task: Some(task),
        worker_done,
        escalation,
    })
}

fn fetch_task_tx(conn: &Connection, task_id: &OrchTaskId) -> Result<OrchTask, LifecycleError> {
    fetch_orch_task(conn, task_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("task {task_id} not found")))
}

/// Marks a `stopping` worker `stop_unknown` (dispatch/task stay as they are)
/// and inserts one `status` mail into the Run mailbox.
pub fn mark_worker_stop_unknown(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
) -> Result<(OrchDispatch, Option<OrchMessage>), LifecycleError> {
    store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = mark_worker_stop_unknown_tx(&tx, dispatch_id, reason, now_ms);
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })?
}

fn mark_worker_stop_unknown_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    now_ms: SafeU64,
) -> Result<(OrchDispatch, Option<OrchMessage>), LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.worker.state == OrchWorkerState::StopUnknown {
        return Ok((dispatch, None));
    }
    if dispatch.state != OrchDispatchState::Dispatched
        || dispatch.worker.state != OrchWorkerState::Stopping
        || !lifecycle::worker_transition_allowed(
            dispatch.worker.state,
            OrchWorkerState::StopUnknown,
        )
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?}/{:?} and cannot move to stop_unknown",
            dispatch.state, dispatch.worker.state
        )));
    }
    tx.execute(
        "UPDATE orch_workers SET state=?2, last_error=?3 WHERE dispatch_id=?1",
        params![
            dispatch.id.as_str(),
            bare(&OrchWorkerState::StopUnknown),
            reason,
        ],
    )?;
    let body = format!(
        "Worker {} stop was not confirmed: {reason}. The worker may still be running; \
         dispatch {} remains dispatched until it is fenced.",
        dispatch.id, dispatch.id
    );
    let draft = SendMessage {
        run_id: dispatch.run_id.clone(),
        from: "system".to_string(),
        sender_dispatch_id: Some(dispatch.id.clone()),
        to: run_mailbox(&dispatch.run_id),
        kind: OrchMessageKind::Status,
        subject: format!("worker {} stop not confirmed", dispatch.id),
        body,
        thread_id: None,
    };
    let message = send_message_tx(tx, &draft, &SendOptions::default(), now_ms)?;
    touch_orch_run_row(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    let text = "Không xác nhận được việc dừng worker";
    set_worker_activity(tx, dispatch_id, text)?;
    append_worker_log_tx(tx, dispatch_id, &dispatch.run_id, text, now_ms)?;
    dispatch.worker.state = OrchWorkerState::StopUnknown;
    dispatch.worker.last_error = Some(reason.to_string());
    Ok((dispatch, Some(message)))
}

/// Fails a `pending` dispatch whose worker could not be started: worker
/// `starting -> failed`, dispatch `pending -> failed|circuit_broken`, task
/// `dispatched -> ready|failed`, host `worker_done` from `system`, plus
/// `escalation` on breaker trip, in one transaction. Returns `None` when the
/// dispatch is no longer pending (e.g. it was stopped before launch).
pub fn fail_worker_launch(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<Option<WorkerSettlement>, LifecycleError> {
    let outcome = store.with_conn(|conn| {
        let tx = conn.unchecked_transaction()?;
        let outcome = fail_worker_launch_tx(
            &tx,
            dispatch_id,
            reason,
            breaker_threshold,
            now_ms,
            parent_dispatch_id,
        );
        if outcome.is_ok() {
            tx.commit()?;
        }
        Ok(outcome)
    })??;
    if let Some(settlement) = &outcome
        && settlement.worker_done.is_some()
    {
        let _ = lifecycle::detect_stuck(store, &settlement.dispatch.run_id, now_ms);
    }
    Ok(outcome)
}

fn fail_worker_launch_tx(
    tx: &Transaction<'_>,
    dispatch_id: &OrchDispatchId,
    reason: &str,
    breaker_threshold: u32,
    now_ms: SafeU64,
    parent_dispatch_id: Option<&OrchDispatchId>,
) -> Result<Option<WorkerSettlement>, LifecycleError> {
    let mut dispatch = fetch_orch_dispatch(tx, dispatch_id)?
        .ok_or_else(|| LifecycleError::not_found(format!("dispatch {dispatch_id} not found")))?;
    if dispatch.state != OrchDispatchState::Pending {
        return Ok(None);
    }
    if dispatch.worker.state != OrchWorkerState::Starting
        || !lifecycle::worker_transition_allowed(dispatch.worker.state, OrchWorkerState::Failed)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} is {:?} and cannot fail a launch",
            dispatch.worker.state
        )));
    }
    let mut task = fetch_task_tx(tx, &dispatch.task_id)?;
    let failures = failure_count_tx(tx, &task.id)?;
    let failure_total = failures.saturating_add(1);
    let tripped = u64::from(breaker_threshold) <= failure_total;
    let dispatch_to = if tripped {
        OrchDispatchState::CircuitBroken
    } else {
        OrchDispatchState::Failed
    };
    let task_to = if tripped {
        OrchTaskState::Failed
    } else {
        OrchTaskState::Ready
    };
    if !lifecycle::dispatch_transition_allowed(dispatch.state, dispatch_to)
        || !lifecycle::task_transition_allowed(task.state, task_to)
    {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "launch failure for {dispatch_id} is not a legal transition"
        )));
    }
    let dispatch_changed = tx.execute(
        "UPDATE orch_dispatches SET state=?1, outcome=?2, summary=?3, files_modified='[]', \
         updated_ms=?4 WHERE id=?5 AND state=?6",
        params![
            bare(&dispatch_to),
            bare(&OrchOutcome::Failed),
            reason,
            to_i64(now_ms),
            dispatch.id.as_str(),
            bare(&OrchDispatchState::Pending),
        ],
    )?;
    if dispatch_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "dispatch {dispatch_id} changed while failing launch"
        )));
    }
    let worker_changed = tx.execute(
        "UPDATE orch_workers SET state=?1, last_error=?2 WHERE dispatch_id=?3 AND state=?4",
        params![
            bare(&OrchWorkerState::Failed),
            reason,
            dispatch.id.as_str(),
            bare(&OrchWorkerState::Starting),
        ],
    )?;
    if worker_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "worker {dispatch_id} changed while failing launch"
        )));
    }
    let task_changed = tx.execute(
        "UPDATE orch_tasks SET state=?1, updated_ms=?2 WHERE id=?3 AND state=?4",
        params![
            bare(&task_to),
            to_i64(now_ms),
            task.id.as_str(),
            bare(&OrchTaskState::Dispatched),
        ],
    )?;
    if task_changed != 1 {
        return Err(LifecycleError::lifecycle_conflict(format!(
            "task {} changed while failing launch",
            task.id
        )));
    }
    dispatch.state = dispatch_to;
    dispatch.outcome = Some(OrchOutcome::Failed);
    dispatch.summary = Some(reason.to_string());
    dispatch.files_modified = Vec::new();
    dispatch.updated_ms = now_ms;
    dispatch.worker.state = OrchWorkerState::Failed;
    dispatch.worker.last_error = Some(reason.to_string());
    task.state = task_to;
    task.updated_ms = now_ms;
    let escalation = if tripped {
        Some(send_message_tx(
            tx,
            &escalation_draft(&dispatch, &task, failure_total),
            &SendOptions::default(),
            now_ms,
        )?)
    } else {
        None
    };
    let draft = worker_done_draft(
        &dispatch.run_id,
        &dispatch,
        &task.id,
        parent_dispatch_id,
        "system".to_string(),
        OrchOutcome::Failed,
        reason,
        None,
        &[],
    );
    let worker_done = Some(send_message_tx(
        tx,
        &draft,
        &SendOptions::default(),
        now_ms,
    )?);
    touch_orch_run_row(tx, &dispatch.run_id, now_ms)?;
    tokens::revoke_tx(tx, dispatch_id, now_ms)?;
    crate::attention::record_terminal_dispatch_tx(tx, &dispatch, now_ms)?;
    let text = "Không khởi động được worker".to_string();
    let activity = "Không khởi động được worker".to_string();
    finish_worker_tx(tx, &dispatch.id, &dispatch.run_id, &activity, &text, now_ms)?;
    Ok(Some(WorkerSettlement {
        dispatch,
        task: Some(task),
        worker_done,
        escalation,
    }))
}

/// Why the last attempt of the worker went wrong. The dispatch keeps its state.
pub fn record_error(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    reason: &str,
) -> StoreResult<()> {
    set_column(store, dispatch_id, "last_error", reason)
}

pub fn set_worktree(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    worktree_id: &str,
) -> StoreResult<()> {
    set_column(store, dispatch_id, "worktree_id", worktree_id)
}

fn set_column(
    store: &OrchStore,
    dispatch_id: &OrchDispatchId,
    column: &str,
    value: &str,
) -> StoreResult<()> {
    store.with_conn(|conn| {
        conn.execute(
            &format!("UPDATE orch_workers SET {column}=?2 WHERE dispatch_id=?1"),
            params![dispatch_id.as_str(), value],
        )?;
        Ok(())
    })
}
