//! `orch/update` broadcaster (DOC-AUTO-005 · DES-ORCH-016, TASK-ORCH-014).
//!
//! Triggers on the orchestration tables append one row to the internal
//! `orch_changes` log inside the same SQLite transaction as the mutation, so
//! rolled-back transactions and replayed receipts never produce events. After
//! an orchestration mutation commits, the caller runs [`flush_orch_updates`]:
//! log rows are coalesced per row, loaded as full DTOs and sent to the
//! desktop as `orch/update` notifications in sequence order; the emitted rows
//! are deleted so the log stays bounded. The log is cleared when the host
//! starts (a fresh client resyncs with the read RPCs).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use rusqlite::Connection;
use windagent_orchestration_api::OrchChange;
use windagent_protocol::v3::OrchUpdateNotification;
use windagent_types::{OrchDispatchId, OrchGateId, OrchMessageId, OrchRunId, OrchTaskId};

use crate::orchestration::Orchestrator;
use crate::work::orchestration::{
    clear_orch_changes, delete_orch_changes_through, fetch_orch_changes_after, fetch_orch_dispatch,
    fetch_orch_gate, fetch_orch_message, fetch_orch_run, fetch_orch_task,
    fetch_worker_log_notices_after, max_worker_log_seq,
};
use crate::work::{StoreResult, WorkStore};

/// In-memory cursors of the change log and of the worker log table plus a
/// lock that serialises flushes so notifications leave in sequence order.
pub struct OrchestrationEvents {
    last_seq: Mutex<i64>,
    last_log_seq: Mutex<i64>,
    flush_lock: tokio::sync::Mutex<()>,
}

impl Default for OrchestrationEvents {
    fn default() -> Self {
        Self {
            last_seq: Mutex::new(0),
            last_log_seq: Mutex::new(0),
            flush_lock: tokio::sync::Mutex::new(()),
        }
    }
}

impl OrchestrationEvents {
    /// Prepares the broadcaster at host startup: change-log rows left by a
    /// previous host process are dropped instead of replayed (the desktop
    /// resyncs with the read RPCs), and worker log lines already in the table
    /// stay quiet until a new line is appended.
    pub fn startup(store: &WorkStore) -> StoreResult<Self> {
        store.with_conn(clear_orch_changes)?;
        let last_log_seq = store.with_conn(max_worker_log_seq)?;
        Ok(Self {
            last_log_seq: Mutex::new(last_log_seq),
            ..Self::default()
        })
    }
}

fn load_change(
    conn: &Connection,
    kind: &str,
    row_id: &str,
) -> StoreResult<Option<OrchUpdateNotification>> {
    let notification = match kind {
        "run" => {
            fetch_orch_run(conn, &OrchRunId::from(row_id))?.map(|run| OrchUpdateNotification {
                run_id: run.id.clone(),
                change: OrchChange::RunUpserted { run },
            })
        }
        "task" => {
            fetch_orch_task(conn, &OrchTaskId::from(row_id))?.map(|task| OrchUpdateNotification {
                run_id: task.run_id.clone(),
                change: OrchChange::TaskUpserted { task },
            })
        }
        "dispatch" => fetch_orch_dispatch(conn, &OrchDispatchId::from(row_id))?.map(|dispatch| {
            OrchUpdateNotification {
                run_id: dispatch.run_id.clone(),
                change: OrchChange::DispatchUpserted { dispatch },
            }
        }),
        "message" => fetch_orch_message(conn, &OrchMessageId::from(row_id))?.map(|message| {
            OrchUpdateNotification {
                run_id: message.run_id.clone(),
                change: OrchChange::MessageAdded { message },
            }
        }),
        "gate" => {
            fetch_orch_gate(conn, &OrchGateId::from(row_id))?.map(|gate| OrchUpdateNotification {
                run_id: gate.run_id.clone(),
                change: OrchChange::GateUpserted { gate },
            })
        }
        _ => None,
    };
    Ok(notification)
}

/// Drains the change log on `conn` after `last_seq`: repeated changes of the
/// same row are coalesced (latest sequence wins), each surviving row is loaded
/// as its current DTO, the emitted rows are deleted and `last_seq` advances.
/// Rows whose record no longer exists are skipped (and still deleted).
pub(crate) fn drain_orch_changes(
    conn: &Connection,
    last_seq: &mut i64,
) -> StoreResult<Vec<OrchUpdateNotification>> {
    let rows = fetch_orch_changes_after(conn, *last_seq)?;
    let Some(max_seq) = rows.last().map(|(seq, _, _)| *seq) else {
        return Ok(Vec::new());
    };
    let mut latest: HashMap<(String, String), i64> = HashMap::new();
    for (seq, kind, row_id) in rows {
        latest.insert((kind, row_id), seq);
    }
    let mut entries: Vec<((String, String), i64)> = latest.into_iter().collect();
    entries.sort_by_key(|(_, seq)| *seq);
    let mut notifications = Vec::new();
    for ((kind, row_id), _) in entries {
        if let Some(notification) = load_change(conn, &kind, &row_id)? {
            notifications.push(notification);
        }
    }
    delete_orch_changes_through(conn, max_seq)?;
    *last_seq = max_seq;
    Ok(notifications)
}

/// Drains pending `orch/update` notifications and new worker log lines and
/// sends them through the host notifier. No-op when no client is connected
/// (the change log is kept for the next flush; log lines are read by sequence,
/// so nothing is lost either). Best effort: store errors are logged, never
/// propagated.
pub async fn flush_orch_updates(state: &Arc<Orchestrator>) {
    let Some(notifier) = state.notifier() else {
        return;
    };
    let _guard = state.orchestration_events.flush_lock.lock().await;
    let drained = {
        let mut last_seq = *state
            .orchestration_events
            .last_seq
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = state
            .work
            .with_conn(|conn| drain_orch_changes(conn, &mut last_seq));
        match result {
            Ok(notifications) => {
                *state
                    .orchestration_events
                    .last_seq
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = last_seq;
                Ok(notifications)
            }
            Err(error) => Err(error),
        }
    };
    match drained {
        Ok(notifications) => {
            for notification in notifications {
                notifier.notify_orch_update(notification).await;
            }
        }
        Err(error) => eprintln!("windagent-runtime-host: drain orch/update failed: {error}"),
    }
    let logs = {
        let mut last_log_seq = *state
            .orchestration_events
            .last_log_seq
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let result = state.work.with_conn(|conn| {
            let rows = fetch_worker_log_notices_after(conn, last_log_seq)?;
            if let Some((seq, _)) = rows.last() {
                last_log_seq = *seq;
            }
            Ok(rows)
        });
        match result {
            Ok(rows) => {
                *state
                    .orchestration_events
                    .last_log_seq
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner) = last_log_seq;
                Ok(rows)
            }
            Err(error) => Err(error),
        }
    };
    match logs {
        Ok(rows) => {
            for (_, notice) in rows {
                notifier.notify_worker_log(notice);
            }
        }
        Err(error) => eprintln!("windagent-runtime-host: drain worker logs failed: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;
    use tempfile::tempdir;
    use windagent_orchestration_api::{
        OrchDispatch, OrchDispatchState, OrchGate, OrchGateState, OrchMessage, OrchMessageKind,
        OrchOutcome, OrchRun, OrchTask, OrchTaskState, OrchWorker, OrchWorkerState,
    };
    use windagent_types::{SafeU64, SessionId};

    use super::*;
    use crate::orchestration::lifecycle::{LifecycleError, with_receipt};
    use crate::work::orchestration::{count_orch_changes, insert_orch_task_row, to_i64};

    fn open_store() -> (WorkStore, TempDir) {
        let dir = tempdir().unwrap();
        let store = WorkStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn sample_run(id: &str) -> OrchRun {
        OrchRun {
            id: OrchRunId::from(id),
            objective: "orch/update test".to_string(),
            coordinator_session_id: SessionId::from("sess_coord"),
            created_ms: SafeU64::new(1_000),
            updated_ms: SafeU64::new(1_000),
        }
    }

    fn sample_task(run_id: &OrchRunId, id: &str, state: OrchTaskState) -> OrchTask {
        OrchTask {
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
            created_ms: SafeU64::new(1_100),
            updated_ms: SafeU64::new(1_100),
        }
    }

    fn sample_dispatch(
        run_id: &OrchRunId,
        task_id: &OrchTaskId,
        id: &str,
        state: OrchDispatchState,
        worker_state: OrchWorkerState,
    ) -> OrchDispatch {
        OrchDispatch {
            id: OrchDispatchId::from(id),
            run_id: run_id.clone(),
            task_id: task_id.clone(),
            retry_of: None,
            state,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: windagent_orchestration_api::OrchIsolation::Shared,
                worktree_id: None,
                session_id: None,
                state: worker_state,
                last_error: None,
            },
            depth: SafeU64::new(1),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(1_200),
            updated_ms: SafeU64::new(1_200),
        }
    }

    fn sample_message(run_id: &OrchRunId, id: &str) -> OrchMessage {
        OrchMessage {
            id: OrchMessageId::from(id),
            run_id: run_id.clone(),
            dispatch_id: None,
            kind: OrchMessageKind::Question,
            r#from: "agent:internal".to_string(),
            to: format!("run:{}", run_id.as_str()),
            subject: "question".to_string(),
            body: "body".to_string(),
            thread_id: None,
            created_ms: SafeU64::new(1_300),
            delivered_ms: None,
            acknowledged_ms: None,
        }
    }

    fn sample_gate(run_id: &OrchRunId, task_id: &OrchTaskId, id: &str) -> OrchGate {
        OrchGate {
            id: OrchGateId::from(id),
            run_id: run_id.clone(),
            task_id: task_id.clone(),
            question: "Ship it?".to_string(),
            options: vec!["yes".to_string(), "no".to_string()],
            state: OrchGateState::Pending,
            resolution: None,
            created_ms: SafeU64::new(1_400),
            resolved_ms: None,
        }
    }

    fn drain(store: &WorkStore, last_seq: &mut i64) -> Vec<OrchUpdateNotification> {
        store
            .with_conn(|conn| drain_orch_changes(conn, last_seq))
            .unwrap()
    }

    fn change_count(store: &WorkStore) -> i64 {
        store.with_conn(count_orch_changes).unwrap()
    }

    #[test]
    fn triggers_log_every_orchestration_table_and_drain_maps_all_variants() {
        let (store, _dir) = open_store();
        let run = sample_run("run_1");
        let task = sample_task(&run.id, "task_1", OrchTaskState::Ready);
        let dispatch = sample_dispatch(
            &run.id,
            &task.id,
            "disp_1",
            OrchDispatchState::Pending,
            OrchWorkerState::Starting,
        );
        let message = sample_message(&run.id, "msg_1");
        let gate = sample_gate(&run.id, &task.id, "gate_1");
        store.insert_orch_run(&run).unwrap();
        store.insert_orch_task(&task).unwrap();
        store.insert_orch_dispatch(&dispatch).unwrap();
        store.insert_orch_message(&message).unwrap();
        store.insert_orch_gate(&gate).unwrap();

        let mut last_seq = 0;
        let notifications = drain(&store, &mut last_seq);
        // The dispatch and its worker are coalesced into one dispatch_upserted.
        assert_eq!(notifications.len(), 5, "{notifications:?}");
        let mut kinds: Vec<&str> = notifications
            .iter()
            .map(|notification| match &notification.change {
                OrchChange::RunUpserted { .. } => "run",
                OrchChange::TaskUpserted { .. } => "task",
                OrchChange::DispatchUpserted { .. } => "dispatch",
                OrchChange::MessageAdded { .. } => "message",
                OrchChange::GateUpserted { .. } => "gate",
            })
            .collect();
        kinds.sort_unstable();
        assert_eq!(kinds, vec!["dispatch", "gate", "message", "run", "task"]);
        assert!(notifications.iter().all(|item| item.run_id == run.id));
        assert!(last_seq > 0);
        assert_eq!(change_count(&store), 0, "drained rows are deleted");
    }

    #[test]
    fn drain_coalesces_repeated_updates_to_the_latest_state_in_sequence_order() {
        let (store, _dir) = open_store();
        let run = sample_run("run_1");
        let task = sample_task(&run.id, "task_1", OrchTaskState::Ready);
        let dispatch = sample_dispatch(
            &run.id,
            &task.id,
            "disp_1",
            OrchDispatchState::Pending,
            OrchWorkerState::Starting,
        );
        store.insert_orch_run(&run).unwrap();
        store.insert_orch_task(&task).unwrap();
        store.insert_orch_dispatch(&dispatch).unwrap();
        let mut last_seq = 0;
        assert_eq!(drain(&store, &mut last_seq).len(), 3);
        assert_eq!(change_count(&store), 0);

        // Task update, then worker update (worker rows map to dispatch).
        store
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE orch_tasks SET state='dispatched', note='đang làm' WHERE id='task_1'",
                    [],
                )?;
                conn.execute(
                    "UPDATE orch_workers SET state='ready' WHERE dispatch_id='disp_1'",
                    [],
                )?;
                Ok(())
            })
            .unwrap();
        let notifications = drain(&store, &mut last_seq);
        assert_eq!(notifications.len(), 2, "{notifications:?}");
        match &notifications[0].change {
            OrchChange::TaskUpserted { task } => {
                assert_eq!(task.state, OrchTaskState::Dispatched);
                assert_eq!(task.note.as_deref(), Some("đang làm"));
            }
            other => panic!("expected task first, got {other:?}"),
        }
        match &notifications[1].change {
            OrchChange::DispatchUpserted { dispatch } => {
                assert_eq!(dispatch.worker.state, OrchWorkerState::Ready);
            }
            other => panic!("expected dispatch second, got {other:?}"),
        }
        assert_eq!(change_count(&store), 0);

        // Message insert + delivery update coalesce to one message_added.
        store
            .insert_orch_message(&sample_message(&run.id, "msg_1"))
            .unwrap();
        store
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE orch_messages SET delivered_ms=?2 WHERE id=?1",
                    rusqlite::params!["msg_1", to_i64(SafeU64::new(2_000))],
                )?;
                Ok(())
            })
            .unwrap();
        let notifications = drain(&store, &mut last_seq);
        assert_eq!(notifications.len(), 1, "{notifications:?}");
        match &notifications[0].change {
            OrchChange::MessageAdded { message } => {
                assert_eq!(message.delivered_ms, Some(SafeU64::new(2_000)));
            }
            other => panic!("expected message, got {other:?}"),
        }

        // Gate insert + resolve coalesce to one gate_upserted.
        store
            .insert_orch_gate(&sample_gate(&run.id, &task.id, "gate_1"))
            .unwrap();
        store
            .with_conn(|conn| {
                conn.execute(
                    "UPDATE orch_gates SET state='resolved', resolution='yes', resolved_ms=?2 WHERE id=?1",
                    rusqlite::params!["gate_1", to_i64(SafeU64::new(2_100))],
                )?;
                Ok(())
            })
            .unwrap();
        let notifications = drain(&store, &mut last_seq);
        assert_eq!(notifications.len(), 1, "{notifications:?}");
        match &notifications[0].change {
            OrchChange::GateUpserted { gate } => {
                assert_eq!(gate.state, OrchGateState::Resolved);
                assert_eq!(gate.resolution.as_deref(), Some("yes"));
            }
            other => panic!("expected gate, got {other:?}"),
        }
        assert_eq!(change_count(&store), 0);
    }

    #[test]
    fn rolled_back_transactions_and_replayed_receipts_add_no_change_rows() {
        let (store, _dir) = open_store();
        let run = sample_run("run_1");
        store.insert_orch_run(&run).unwrap();
        let mut last_seq = 0;
        drain(&store, &mut last_seq);
        assert_eq!(change_count(&store), 0);

        // Rolled-back insert leaves no change row.
        store
            .with_conn(|conn| {
                let tx = conn.unchecked_transaction()?;
                tx.execute(
                    "INSERT INTO orch_tasks (id, run_id, title, spec, deps_json, state, \
                     created_ms, updated_ms) VALUES ('task_rb', 'run_1', 't', 's', '[]', 'ready', 1, 1)",
                    [],
                )?;
                drop(tx);
                Ok(())
            })
            .unwrap();
        assert_eq!(change_count(&store), 0);
        assert!(drain(&store, &mut last_seq).is_empty());

        // A replayed receipt does not run the mutation again, so only the
        // first call logs a task change.
        let payload = serde_json::json!({ "op": "add" });
        let task = sample_task(&run.id, "task_receipt", OrchTaskState::Ready);
        let result: Result<(), LifecycleError> = store
            .with_conn(|conn| {
                Ok((|| -> Result<(), LifecycleError> {
                    let tx = conn.unchecked_transaction()?;
                    let apply =
                        |tx: &rusqlite::Transaction<'_>| -> Result<OrchTask, LifecycleError> {
                            insert_orch_task_row(tx, &task)?;
                            Ok(task.clone())
                        };
                    let first = with_receipt(
                        &tx,
                        "test_op",
                        "req-1",
                        &run.id,
                        &payload,
                        SafeU64::new(2_000),
                        apply,
                    )?;
                    assert!(!first.replayed);
                    let apply_again =
                        |tx: &rusqlite::Transaction<'_>| -> Result<OrchTask, LifecycleError> {
                            insert_orch_task_row(tx, &task)?;
                            Ok(task.clone())
                        };
                    let second = with_receipt(
                        &tx,
                        "test_op",
                        "req-1",
                        &run.id,
                        &payload,
                        SafeU64::new(2_001),
                        apply_again,
                    )?;
                    assert!(second.replayed);
                    tx.commit()?;
                    Ok(())
                })())
            })
            .unwrap();
        result.unwrap();
        assert_eq!(change_count(&store), 1, "only the first apply logs a row");
        let notifications = drain(&store, &mut last_seq);
        assert_eq!(notifications.len(), 1);
        assert!(matches!(
            notifications[0].change,
            OrchChange::TaskUpserted { .. }
        ));
    }

    #[test]
    fn change_log_stays_bounded_across_many_updates_and_startup_clears_it() {
        let (store, _dir) = open_store();
        let run = sample_run("run_1");
        let task = sample_task(&run.id, "task_1", OrchTaskState::Ready);
        store.insert_orch_run(&run).unwrap();
        store.insert_orch_task(&task).unwrap();
        let mut last_seq = 0;
        drain(&store, &mut last_seq);
        assert_eq!(change_count(&store), 0);

        // Many updates without draining accumulate rows...
        for step in 0..5 {
            store
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE orch_tasks SET note=?1 WHERE id='task_1'",
                        rusqlite::params![format!("note {step}")],
                    )?;
                    Ok(())
                })
                .unwrap();
        }
        assert_eq!(change_count(&store), 5);

        // ...but each drain deletes everything it emitted, so the table does
        // not grow over repeated update/drain cycles.
        let mut drained = 0;
        for step in 0..40 {
            store
                .with_conn(|conn| {
                    conn.execute(
                        "UPDATE orch_tasks SET note=?1 WHERE id='task_1'",
                        rusqlite::params![format!("cycle {step}")],
                    )?;
                    Ok(())
                })
                .unwrap();
            let notifications = drain(&store, &mut last_seq);
            assert_eq!(notifications.len(), 1);
            drained += notifications.len();
            assert_eq!(change_count(&store), 0, "cycle {step} left rows behind");
        }
        assert_eq!(drained, 40);
        let seq_after_cycles = last_seq;

        // Host startup clears rows left by a previous process.
        store
            .with_conn(|conn| {
                conn.execute("UPDATE orch_tasks SET note='stale' WHERE id='task_1'", [])?;
                Ok(())
            })
            .unwrap();
        assert_eq!(change_count(&store), 1);
        let events = OrchestrationEvents::startup(&store).unwrap();
        assert_eq!(change_count(&store), 0);
        assert_eq!(*events.last_seq.lock().unwrap(), 0);
        // New rows after startup still have higher AUTOINCREMENT sequences and
        // are drained from cursor 0.
        store
            .with_conn(|conn| {
                conn.execute("UPDATE orch_tasks SET note='fresh' WHERE id='task_1'", [])?;
                Ok(())
            })
            .unwrap();
        let mut fresh_seq = 0;
        let notifications = drain(&store, &mut fresh_seq);
        assert_eq!(notifications.len(), 1);
        assert!(fresh_seq > seq_after_cycles);
        assert_eq!(change_count(&store), 0);
    }

    #[test]
    fn failed_state_without_outcome_does_not_break_dispatch_serialization() {
        // Regression guard for DispatchUpserted mapping: a failed dispatch with
        // outcome and summary round-trips through the change log.
        let (store, _dir) = open_store();
        let run = sample_run("run_1");
        let task = sample_task(&run.id, "task_1", OrchTaskState::Ready);
        let mut dispatch = sample_dispatch(
            &run.id,
            &task.id,
            "disp_1",
            OrchDispatchState::Failed,
            OrchWorkerState::Failed,
        );
        dispatch.outcome = Some(OrchOutcome::Failed);
        dispatch.summary = Some("boom".to_string());
        store.insert_orch_run(&run).unwrap();
        store.insert_orch_task(&task).unwrap();
        store.insert_orch_dispatch(&dispatch).unwrap();
        let mut last_seq = 0;
        let notifications = drain(&store, &mut last_seq);
        let mapped = notifications
            .into_iter()
            .find_map(|notification| match notification.change {
                OrchChange::DispatchUpserted { dispatch } => Some(dispatch),
                _ => None,
            })
            .expect("dispatch notification");
        assert_eq!(mapped, dispatch);
    }
}
