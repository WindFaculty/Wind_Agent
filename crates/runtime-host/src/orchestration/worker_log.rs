//! Worker logs: state changes, current activity and errors of one worker,
//! stored in SQLite next to the orchestration tables.
//!
//! Each worker keeps at most [`MAX_LINES_PER_WORKER`] lines (oldest dropped).
//! Lines are listed with keyset pagination from newest to oldest, so new lines
//! added while a client pages through older ones never repeat or skip a line.
//! Every appended line is also announced on a process-wide broadcast channel
//! ([`subscribe_worker_logs`]) so the event bridge can publish
//! `worker.logged`; the durable table stays the source of truth.

use std::sync::OnceLock;

use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use windagent_protocol::v3::{OrchDispatchId, OrchRunId, SafeU64};

use super::lifecycle::LifecycleError;
use super::store::{mark_worker_finished, set_worker_activity, to_i64, to_u64};
use crate::scheduler::store::{SchedulerStore, StoreResult};

/// Lines kept per worker; older lines are dropped as new ones arrive.
pub const MAX_LINES_PER_WORKER: usize = 2000;
/// Lines a page returns when the caller gives no limit, and its ceiling.
pub const DEFAULT_PAGE: usize = 50;
pub const MAX_PAGE: usize = 200;
const NOTICE_CAPACITY: usize = 512;
const MAX_LINE_CHARS: usize = 500;

/// One line of a worker's log: the shape of `WorkerLogEntry` in API v4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchLogEntry {
    pub at_ms: SafeU64,
    /// In Vietnamese.
    pub text: String,
}

/// A line just appended, for the live event bridge (`worker.logged`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLogNotice {
    pub run_id: OrchRunId,
    pub worker_id: OrchDispatchId,
    pub entry: OrchLogEntry,
}

/// One page of a worker's log, oldest first inside the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLogPage {
    pub items: Vec<OrchLogEntry>,
    /// Pass as `cursor` to read the next, older page; `None` when the start of
    /// the log was reached.
    pub next_cursor: Option<String>,
}

fn feed() -> &'static broadcast::Sender<WorkerLogNotice> {
    static FEED: OnceLock<broadcast::Sender<WorkerLogNotice>> = OnceLock::new();
    FEED.get_or_init(|| broadcast::channel(NOTICE_CAPACITY).0)
}

/// Subscribes to every new worker log line of this host process.
#[must_use]
pub fn subscribe_worker_logs() -> broadcast::Receiver<WorkerLogNotice> {
    feed().subscribe()
}

/// Announces a line that was committed to the table.
pub(crate) fn notify_worker_log(notice: WorkerLogNotice) {
    let _ = feed().send(notice);
}

/// One line, never empty, cut to a bounded length so a huge error cannot
/// bloat the log row.
fn clean_line(text: &str) -> String {
    let line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX_LINE_CHARS {
        line
    } else {
        line.chars().take(MAX_LINE_CHARS - 1).collect::<String>() + "…"
    }
}

fn prune(conn: &Connection, worker_id: &str) -> StoreResult<()> {
    conn.execute(
        "DELETE FROM orch_worker_logs WHERE worker_id=?1 AND seq NOT IN \
         (SELECT seq FROM orch_worker_logs WHERE worker_id=?1 ORDER BY seq DESC LIMIT ?2)",
        params![worker_id, MAX_LINES_PER_WORKER as i64],
    )?;
    Ok(())
}

/// Appends one line inside the caller's open transaction and prunes the
/// worker's oldest lines past the cap. The caller announces it after commit.
pub(crate) fn append_worker_log_tx(
    conn: &Connection,
    worker_id: &OrchDispatchId,
    run_id: &OrchRunId,
    text: &str,
    at_ms: SafeU64,
) -> StoreResult<OrchLogEntry> {
    let entry = OrchLogEntry {
        at_ms,
        text: clean_line(text),
    };
    conn.execute(
        "INSERT INTO orch_worker_logs (worker_id, run_id, at_ms, text) VALUES (?1, ?2, ?3, ?4)",
        params![
            worker_id.as_str(),
            run_id.as_str(),
            to_i64(at_ms),
            entry.text.as_str(),
        ],
    )?;
    prune(conn, worker_id.as_str())?;
    Ok(entry)
}

/// Appends one line to a worker's log in its own transaction and announces it.
/// Fails with `not_found` when the worker row does not exist.
pub fn append_worker_log(
    store: &SchedulerStore,
    worker_id: &OrchDispatchId,
    text: &str,
    at_ms: SafeU64,
) -> Result<OrchLogEntry, LifecycleError> {
    let (run_id, entry) = store.with_conn(|conn| {
        let run_id: Option<String> = conn
            .query_row(
                "SELECT run_id FROM orch_workers WHERE dispatch_id=?1",
                params![worker_id.as_str()],
                |row| row.get(0),
            )
            .ok();
        let Some(run_id) = run_id else {
            return Ok(Err(LifecycleError::not_found(format!(
                "worker {worker_id} not found"
            ))));
        };
        let run_id = OrchRunId::from(run_id);
        let entry = append_worker_log_tx(conn, worker_id, &run_id, text, at_ms)?;
        Ok(Ok((run_id, entry)))
    })??;
    notify_worker_log(WorkerLogNotice {
        run_id,
        worker_id: worker_id.clone(),
        entry: entry.clone(),
    });
    Ok(entry)
}

/// Sets the worker's current activity and, when it changed, appends the same
/// line to its log and announces it. Store failures are ignored: the activity
/// is informational and must never break a worker turn.
pub(crate) fn record_worker_activity(
    store: &SchedulerStore,
    worker_id: &OrchDispatchId,
    activity: &str,
    at_ms: SafeU64,
) {
    let changed = store
        .with_conn(|conn| set_worker_activity(conn, worker_id, activity))
        .unwrap_or(false);
    if changed {
        let _ = append_worker_log(store, worker_id, activity, at_ms);
    }
}

/// Marks a worker finished inside the caller's transaction (keeps the first
/// finish clock, records the activity) and appends one log line. The caller
/// announces the returned notice after commit.
pub(crate) fn finish_worker_tx(
    tx: &Connection,
    dispatch_id: &OrchDispatchId,
    run_id: &OrchRunId,
    activity: &str,
    text: &str,
    at_ms: SafeU64,
) -> Result<WorkerLogNotice, LifecycleError> {
    mark_worker_finished(tx, dispatch_id, at_ms, activity)?;
    let entry = append_worker_log_tx(tx, dispatch_id, run_id, text, at_ms)?;
    Ok(WorkerLogNotice {
        run_id: run_id.clone(),
        worker_id: dispatch_id.clone(),
        entry,
    })
}

/// Activity and log line of a worker that reached a terminal completion:
/// success, or a failure whose summary is shown after `Lỗi:`.
pub(crate) fn completion_lines(
    outcome: Option<&windagent_protocol::v3::OrchOutcome>,
    summary: Option<&str>,
) -> (String, String) {
    let detail = summary.map(str::trim).filter(|text| !text.is_empty());
    if matches!(
        outcome,
        Some(windagent_protocol::v3::OrchOutcome::Succeeded)
    ) {
        let text = match detail {
            Some(detail) => format!("Hoàn thành: {detail}"),
            None => "Hoàn thành công việc".to_string(),
        };
        let activity = match detail {
            Some(detail) => format!(
                "Hoàn thành: {}",
                super::workers::truncate_chars(detail, 120)
            ),
            None => "Hoàn thành".to_string(),
        };
        return (activity, text);
    }
    let text = match detail {
        Some(detail) => format!("Lỗi: {detail}"),
        None => "Lỗi không rõ nguyên nhân".to_string(),
    };
    let activity = match detail {
        Some(detail) => format!("Lỗi: {}", super::workers::truncate_chars(detail, 120)),
        None => "Lỗi không rõ nguyên nhân".to_string(),
    };
    (activity, text)
}

fn parse_cursor(cursor: &str) -> Result<i64, LifecycleError> {
    cursor
        .parse::<i64>()
        .map_err(|_| LifecycleError::invalid_params("cursor is not valid"))
}

fn page_size(limit: Option<u32>) -> usize {
    match limit {
        None => DEFAULT_PAGE,
        Some(value) => (value as usize).clamp(1, MAX_PAGE),
    }
}

/// Reads one page of a worker's log: the `limit` newest lines older than
/// `cursor` (or the newest lines when there is no cursor), oldest first inside
/// the page. `next_cursor` points at the oldest line returned so the next call
/// continues with older lines; lines added meanwhile have larger sequence
/// numbers and never shift a page already read.
pub fn list_worker_log(
    store: &SchedulerStore,
    worker_id: &OrchDispatchId,
    cursor: Option<&str>,
    limit: Option<u32>,
) -> Result<WorkerLogPage, LifecycleError> {
    let before = cursor.map(parse_cursor).transpose()?;
    let take = page_size(limit);
    let rows: Vec<(i64, i64, String)> = store.with_conn(|conn| {
        let exists: bool = conn
            .prepare("SELECT 1 FROM orch_workers WHERE dispatch_id=?1")?
            .exists(params![worker_id.as_str()])?;
        if !exists {
            return Ok(Err(LifecycleError::not_found(format!(
                "worker {worker_id} not found"
            ))));
        }
        let mut stmt = conn.prepare(
            "SELECT seq, at_ms, text FROM orch_worker_logs \
             WHERE worker_id=?1 AND (?2 IS NULL OR seq < ?2) \
             ORDER BY seq DESC LIMIT ?3",
        )?;
        let rows = stmt
            .query_map(
                params![worker_id.as_str(), before, take as i64 + 1],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Ok(rows))
    })??;
    let has_more = rows.len() > take;
    let taken: Vec<(i64, i64, String)> = rows.into_iter().take(take).collect();
    // The query went newest -> oldest; the page reads oldest first. The oldest
    // taken line is the continuation key for the next, older page.
    let next_cursor = if has_more {
        taken.last().map(|(seq, _, _)| seq.to_string())
    } else {
        None
    };
    let items: Vec<OrchLogEntry> = taken
        .into_iter()
        .rev()
        .map(|(_, at_ms, text)| OrchLogEntry {
            at_ms: SafeU64::new(to_u64(at_ms)),
            text,
        })
        .collect();
    Ok(WorkerLogPage { items, next_cursor })
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::*;
    use crate::orchestration::store::new_orch_run_id;

    fn open_store() -> (SchedulerStore, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let store = SchedulerStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn seed_worker(store: &SchedulerStore, worker_id: &OrchDispatchId) {
        use windagent_protocol::v3::{
            OrchDispatch, OrchDispatchState, OrchIsolation, OrchWorker, OrchWorkerState,
        };
        let run_id = new_orch_run_id();
        let task_id = windagent_protocol::v3::OrchTaskId::from("task_1");
        store
            .with_conn(|conn| {
                conn.execute(
                    "INSERT INTO orch_runs (id, objective, coordinator_session_id, created_ms, updated_ms) \
                     VALUES (?1, 'obj', 'sess', 1, 1)",
                    params![run_id.as_str()],
                )?;
                conn.execute(
                    "INSERT INTO orch_tasks (id, run_id, title, spec, deps_json, state, created_ms, updated_ms) \
                     VALUES ('task_1', ?1, 'Task', 'spec', '[]', 'dispatched', 1, 1)",
                    params![run_id.as_str()],
                )?;
                Ok(())
            })
            .unwrap();
        let dispatch = OrchDispatch {
            id: worker_id.clone(),
            run_id,
            task_id,
            retry_of: None,
            state: OrchDispatchState::Dispatched,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
                session_id: None,
                state: OrchWorkerState::Ready,
                last_error: None,
            },
            depth: SafeU64::new(0),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(1),
            updated_ms: SafeU64::new(1),
        };
        store.insert_orch_dispatch(&dispatch).unwrap();
    }

    fn at(ms: u64) -> SafeU64 {
        SafeU64::new(ms)
    }

    #[test]
    fn pages_walk_from_newest_to_oldest_without_gaps_or_repeats() {
        let (store, _dir) = open_store();
        let worker = OrchDispatchId::from("disp_1");
        seed_worker(&store, &worker);
        for index in 0..7 {
            append_worker_log(&store, &worker, &format!("dòng {index}"), at(100 + index)).unwrap();
        }
        let first = list_worker_log(&store, &worker, None, Some(3)).unwrap();
        assert_eq!(
            first
                .items
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["dòng 4", "dòng 5", "dòng 6"],
            "newest page is oldest-first inside the page"
        );
        let second =
            list_worker_log(&store, &worker, first.next_cursor.as_deref(), Some(3)).unwrap();
        assert_eq!(
            second
                .items
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["dòng 1", "dòng 2", "dòng 3"]
        );
        let third =
            list_worker_log(&store, &worker, second.next_cursor.as_deref(), Some(3)).unwrap();
        assert_eq!(
            third
                .items
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["dòng 0"]
        );
        assert_eq!(third.next_cursor, None);
    }

    #[test]
    fn lines_added_while_paging_do_not_shift_or_repeat_a_page() {
        let (store, _dir) = open_store();
        let worker = OrchDispatchId::from("disp_1");
        seed_worker(&store, &worker);
        for index in 0..5 {
            append_worker_log(&store, &worker, &format!("cũ {index}"), at(10 + index)).unwrap();
        }
        let first = list_worker_log(&store, &worker, None, Some(3)).unwrap();
        assert_eq!(first.items.len(), 3);
        let cursor = first.next_cursor.clone().expect("older lines exist");
        // New lines arrive between page loads.
        for index in 0..4 {
            append_worker_log(&store, &worker, &format!("mới {index}"), at(50 + index)).unwrap();
        }
        let second = list_worker_log(&store, &worker, Some(&cursor), Some(3)).unwrap();
        assert_eq!(
            second
                .items
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["cũ 0", "cũ 1"]
        );
        assert_eq!(second.next_cursor, None);
        // The newest page is unchanged for a fresh reader.
        let fresh = list_worker_log(&store, &worker, None, Some(2)).unwrap();
        assert_eq!(
            fresh
                .items
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["mới 2", "mới 3"]
        );
    }

    #[test]
    fn each_worker_keeps_the_newest_lines_up_to_the_cap() {
        let (store, _dir) = open_store();
        let worker = OrchDispatchId::from("disp_1");
        seed_worker(&store, &worker);
        for index in 0..(MAX_LINES_PER_WORKER + 5) {
            append_worker_log(
                &store,
                &worker,
                &format!("dòng {index}"),
                at(index as u64 + 1),
            )
            .unwrap();
        }
        let count: i64 = store
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM orch_worker_logs WHERE worker_id=?1",
                    params![worker.as_str()],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(count, MAX_LINES_PER_WORKER as i64);
        let newest = list_worker_log(&store, &worker, None, Some(1)).unwrap();
        assert_eq!(
            newest.items[0].text,
            format!("dòng {}", MAX_LINES_PER_WORKER + 4)
        );
        let mut cursor = None;
        let mut seen = 0usize;
        loop {
            let page = list_worker_log(&store, &worker, cursor.as_deref(), Some(200)).unwrap();
            seen += page.items.len();
            cursor = page.next_cursor;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(seen, MAX_LINES_PER_WORKER);
    }

    #[test]
    fn a_new_line_is_announced_and_bad_input_is_refused() {
        let (store, _dir) = open_store();
        let worker = OrchDispatchId::from("disp_1");
        seed_worker(&store, &worker);
        let mut rx = subscribe_worker_logs();
        let entry = append_worker_log(&store, &worker, "  Nhận   việc\n", at(7)).unwrap();
        assert_eq!(entry.text, "Nhận việc", "one trimmed line");
        let notice = rx.try_recv().expect("notice");
        assert_eq!(notice.worker_id, worker);
        assert_eq!(notice.entry, entry);
        assert!(matches!(
            append_worker_log(&store, &OrchDispatchId::from("disp_missing"), "x", at(1)),
            Err(LifecycleError { .. })
        ));
        assert!(list_worker_log(&store, &worker, Some("abc"), None).is_err());
        assert!(
            list_worker_log(&store, &OrchDispatchId::from("disp_missing"), None, None).is_err()
        );
    }
}
