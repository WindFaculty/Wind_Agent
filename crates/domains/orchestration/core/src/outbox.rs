//! What changed in the orchestration tables and was not announced yet.
//!
//! Database triggers append one row to the `orch_changes` log inside the
//! transaction of the change, so work that was rolled back and receipts that
//! are replayed never announce anything. [`Outbox::drain`] turns the new rows
//! into notifications, one per changed record, and deletes them so that the
//! log stays bounded. New worker log lines are read by sequence.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use rusqlite::Connection;
use windagent_orchestration_api::{OrchChange, OrchUpdateNotification};
use windagent_types::{OrchDispatchId, OrchGateId, OrchMessageId, OrchRunId, OrchTaskId};

use crate::StoreResult;
use crate::store::{
    OrchStore, WorkerLogNotice, clear_orch_changes, delete_orch_changes_through,
    fetch_orch_changes_after, fetch_orch_dispatch, fetch_orch_gate, fetch_orch_message,
    fetch_orch_run, fetch_orch_task, fetch_worker_log_notices_after, max_worker_log_seq,
};

/// How far the change log and the worker log were read.
#[derive(Default)]
pub struct Outbox {
    changes: Mutex<i64>,
    logs: Mutex<i64>,
}

impl Outbox {
    /// Starts after everything a previous host process wrote: clients load a
    /// snapshot after a restart instead of old changes.
    pub fn startup(store: &OrchStore) -> StoreResult<Self> {
        store.with_conn(clear_orch_changes)?;
        Ok(Self {
            changes: Mutex::default(),
            logs: Mutex::new(store.with_conn(max_worker_log_seq)?),
        })
    }

    /// The records that changed since the last call, in order of their last
    /// change.
    pub fn changes(&self, store: &OrchStore) -> StoreResult<Vec<OrchUpdateNotification>> {
        let mut seq = self.changes.lock().unwrap_or_else(PoisonError::into_inner);
        store.with_conn(|conn| drain_orch_changes(conn, &mut seq))
    }

    /// The worker log lines written since the last call.
    pub fn logs(&self, store: &OrchStore) -> StoreResult<Vec<WorkerLogNotice>> {
        let mut seq = self.logs.lock().unwrap_or_else(PoisonError::into_inner);
        let rows = store.with_conn(|conn| fetch_worker_log_notices_after(conn, *seq))?;
        if let Some((last, _)) = rows.last() {
            *seq = *last;
        }
        Ok(rows.into_iter().map(|(_, notice)| notice).collect())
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
pub fn drain_orch_changes(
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

#[cfg(test)]
mod tests;
