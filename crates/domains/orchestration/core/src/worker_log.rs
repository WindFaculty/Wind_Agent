//! Worker logs: state changes, current activity and errors of one worker,
//! stored in SQLite next to the orchestration tables.
//!
//! Each worker keeps at most [`MAX_LINES_PER_WORKER`] lines (oldest dropped).
//! Lines are listed with keyset pagination from newest to oldest, so new lines
//! added while a client pages through older ones never repeat or skip a line.
//! New lines reach API v4 through the host outbox ([`super::events`]): the
//! table's sequence is drained after each mutation, so a settled snapshot
//! already includes the lines of the change it reports.

use rusqlite::{Connection, params};
use windagent_types::{OrchDispatchId, OrchRunId, SafeU64};

use crate::error::LifecycleError;
use crate::store::OrchLogEntry;
use crate::store::{mark_worker_finished, set_worker_activity, to_i64, to_u64};
use crate::{OrchStore, StoreResult};

/// Lines kept per worker; older lines are dropped as new ones arrive.
pub const MAX_LINES_PER_WORKER: usize = 2000;
/// Lines a page returns when the caller gives no limit, and its ceiling.
pub const DEFAULT_PAGE: usize = 50;
pub const MAX_PAGE: usize = 200;
const MAX_LINE_CHARS: usize = 500;

/// One page of a worker's log, oldest first inside the page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLogPage {
    pub items: Vec<OrchLogEntry>,
    /// Pass as `cursor` to read the next, older page; `None` when the start of
    /// the log was reached.
    pub next_cursor: Option<String>,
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
/// worker's oldest lines past the cap. [`super::events::flush_orch_updates`]
/// delivers it to the host event feed after commit.
pub fn append_worker_log_tx(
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

/// Appends one line to a worker's log in its own transaction.
/// Fails with `not_found` when the worker row does not exist.
pub fn append_worker_log(
    store: &OrchStore,
    worker_id: &OrchDispatchId,
    text: &str,
    at_ms: SafeU64,
) -> Result<OrchLogEntry, LifecycleError> {
    store.with_conn(|conn| {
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
        Ok(Ok(entry))
    })?
}

/// Sets the worker's current activity and, when it changed, appends the same
/// line to its log; returns whether a line was added (the caller wakes the
/// host feed). Store failures are ignored: the activity is informational and
/// must never break a worker turn.
pub fn record_worker_activity(
    store: &OrchStore,
    worker_id: &OrchDispatchId,
    activity: &str,
    at_ms: SafeU64,
) -> bool {
    let changed = store
        .with_conn(|conn| set_worker_activity(conn, worker_id, activity))
        .unwrap_or(false);
    if changed {
        let _ = append_worker_log(store, worker_id, activity, at_ms);
    }
    changed
}

/// Marks a worker finished inside the caller's transaction (keeps the first
/// finish clock, records the activity) and appends one log line. The caller
/// announces the returned notice after commit.
pub fn finish_worker_tx(
    tx: &Connection,
    dispatch_id: &OrchDispatchId,
    run_id: &OrchRunId,
    activity: &str,
    text: &str,
    at_ms: SafeU64,
) -> Result<(), LifecycleError> {
    mark_worker_finished(tx, dispatch_id, at_ms, activity)?;
    append_worker_log_tx(tx, dispatch_id, run_id, text, at_ms)?;
    Ok(())
}

/// Activity and log line of a worker that reached a terminal completion:
/// success, or a failure whose summary is shown after `Lỗi:`.
pub fn completion_lines(
    outcome: Option<&windagent_orchestration_api::OrchOutcome>,
    summary: Option<&str>,
) -> (String, String) {
    let detail = summary.map(str::trim).filter(|text| !text.is_empty());
    if matches!(
        outcome,
        Some(windagent_orchestration_api::OrchOutcome::Succeeded)
    ) {
        let text = match detail {
            Some(detail) => format!("Hoàn thành: {detail}"),
            None => "Hoàn thành công việc".to_string(),
        };
        let activity = match detail {
            Some(detail) => format!("Hoàn thành: {}", windagent_text::clip_chars(detail, 120)),
            None => "Hoàn thành".to_string(),
        };
        return (activity, text);
    }
    let text = match detail {
        Some(detail) => format!("Lỗi: {detail}"),
        None => "Lỗi không rõ nguyên nhân".to_string(),
    };
    let activity = match detail {
        Some(detail) => format!("Lỗi: {}", windagent_text::clip_chars(detail, 120)),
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
    store: &OrchStore,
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
mod tests;
