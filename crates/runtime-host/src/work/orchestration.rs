//! SQLite tables for the orchestration core (DOC-AUTO-005 · DES-ORCH-001/005/006).
//!
//! The tables share the scheduler's SQLite database and connection:
//! [`WorkStore::open`] calls [`ensure_schema`] next to the existing
//! scheduler/company schema, and every statement below runs through
//! [`WorkStore::with_conn`]. The schedule/company tables are untouched.
//!
//! Design choices:
//! - `orch_workers` is split out of `orch_dispatches`, keyed by `dispatch_id`
//!   (the protocol `OrchWorker` has no id of its own), so live workers have
//!   their own index per run and the foreign key to the dispatch is explicit.
//! - Task dependencies live in `orch_tasks.deps_json` (a JSON array of task
//!   ids) because DES-ORCH-001 lists eight `orch_*` tables and no separate
//!   dependency table; the list mirrors `OrchTask.deps` in order.
//! - `orch_messages.from_agent` / `to_target` store the protocol `from` /
//!   `to` columns (`from` is a SQL keyword); `orch_deliveries` links each
//!   `message_id` to its recipient `mailbox` and delivery batch.
//! - `orch_message_recipients(message_id, mailbox)` is the durable per-mailbox
//!   recipient queue (group addresses expand at send time); `orch_deliveries`
//!   only records created batches.
//! - `orch_receipts` adds `run_id` (+ index) to the documented primary key
//!   and columns so receipts can be removed together with a run
//!   (DES-ORCH-005).

use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_orchestration_api::{
    OrchDispatch, OrchGate, OrchMessage, OrchOutcome, OrchRun, OrchTask, OrchTaskState, OrchWorker,
};
use windagent_run_api::ApprovalEntry;
use windagent_types::{
    ChangeSetId, Event, OrchDispatchId, OrchGateId, OrchMessageId, OrchRunId, OrchTaskId, SafeU64,
    SessionId,
};

use crate::work::{StoreResult, WorkStore};

/// One line of a worker's log: the shape of `WorkerLogEntry` in API v4.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrchLogEntry {
    pub at_ms: SafeU64,
    /// In Vietnamese.
    pub text: String,
}

/// A line just committed, for the host event feed (`worker.logged`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerLogNotice {
    pub run_id: OrchRunId,
    pub worker_id: OrchDispatchId,
    pub entry: OrchLogEntry,
}

impl Event for WorkerLogNotice {}

const ORCH_SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS orch_runs (
    id TEXT PRIMARY KEY,
    objective TEXT NOT NULL,
    coordinator_session_id TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL,
    stuck_reported INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS orch_runs_coordinator ON orch_runs(coordinator_session_id);
CREATE TABLE IF NOT EXISTS orch_tasks (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    parent_id TEXT,
    kind TEXT NOT NULL DEFAULT 'work' CHECK (kind IN ('work', 'review', 'synthesis')),
    title TEXT NOT NULL,
    spec TEXT NOT NULL,
    deps_json TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL CHECK (state IN ('pending', 'ready', 'dispatched', 'completed', 'failed', 'blocked')),
    result TEXT,
    note TEXT,
    plan_order INTEGER NOT NULL DEFAULT 0,
    attempt INTEGER NOT NULL DEFAULT 0,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS orch_tasks_run_state ON orch_tasks(run_id, state);
CREATE TABLE IF NOT EXISTS orch_dispatches (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    task_id TEXT NOT NULL REFERENCES orch_tasks(id),
    retry_of TEXT REFERENCES orch_dispatches(id),
    state TEXT NOT NULL CHECK (state IN ('pending', 'dispatched', 'completed', 'failed', 'circuit_broken')),
    depth INTEGER NOT NULL DEFAULT 0,
    outcome TEXT CHECK (outcome IS NULL OR outcome IN ('succeeded', 'failed')),
    summary TEXT,
    files_modified TEXT NOT NULL DEFAULT '[]',
    changeset_id TEXT,
    parent_dispatch_id TEXT,
    created_ms INTEGER NOT NULL,
    updated_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS orch_dispatches_task_state ON orch_dispatches(task_id, state);
CREATE INDEX IF NOT EXISTS orch_dispatches_run ON orch_dispatches(run_id);
CREATE TABLE IF NOT EXISTS orch_workers (
    dispatch_id TEXT PRIMARY KEY REFERENCES orch_dispatches(id),
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    agent TEXT NOT NULL,
    model_ref TEXT,
    effort TEXT,
    kind TEXT,
    isolation TEXT NOT NULL CHECK (isolation IN ('shared', 'worktree')),
    worktree_id TEXT,
    session_id TEXT,
    state TEXT NOT NULL CHECK (state IN ('starting', 'ready', 'start_unknown', 'stopping', 'stop_unknown', 'succeeded', 'failed', 'stopped', 'abandoned')),
    last_error TEXT
);
CREATE INDEX IF NOT EXISTS orch_workers_run_state ON orch_workers(run_id, state);
CREATE TABLE IF NOT EXISTS orch_messages (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    dispatch_id TEXT,
    kind TEXT NOT NULL CHECK (kind IN ('worker_done', 'question', 'answer', 'escalation', 'status', 'gate', 'stuck', 'approval')),
    from_agent TEXT NOT NULL,
    to_target TEXT NOT NULL,
    subject TEXT NOT NULL,
    body TEXT NOT NULL,
    thread_id TEXT,
    created_ms INTEGER NOT NULL,
    delivered_ms INTEGER,
    acknowledged_ms INTEGER
);
CREATE INDEX IF NOT EXISTS orch_messages_box_order ON orch_messages(to_target, created_ms, id);
CREATE INDEX IF NOT EXISTS orch_messages_box_unread ON orch_messages(to_target, created_ms, id) WHERE delivered_ms IS NULL OR acknowledged_ms IS NULL;
CREATE TABLE IF NOT EXISTS orch_deliveries (
    batch_id TEXT NOT NULL,
    message_id TEXT NOT NULL REFERENCES orch_messages(id),
    mailbox TEXT NOT NULL,
    delivered_ms INTEGER NOT NULL,
    acknowledged_ms INTEGER,
    PRIMARY KEY (batch_id, message_id)
);
CREATE INDEX IF NOT EXISTS orch_deliveries_mailbox ON orch_deliveries(mailbox, acknowledged_ms);
CREATE TABLE IF NOT EXISTS orch_message_recipients (
    message_id TEXT NOT NULL REFERENCES orch_messages(id),
    mailbox TEXT NOT NULL,
    PRIMARY KEY (message_id, mailbox)
);
CREATE INDEX IF NOT EXISTS orch_message_recipients_mailbox ON orch_message_recipients(mailbox);
CREATE TABLE IF NOT EXISTS orch_gates (
    id TEXT PRIMARY KEY,
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    task_id TEXT NOT NULL REFERENCES orch_tasks(id),
    question TEXT NOT NULL,
    options TEXT NOT NULL DEFAULT '[]',
    state TEXT NOT NULL CHECK (state IN ('pending', 'resolved', 'timeout')),
    resolution TEXT,
    created_ms INTEGER NOT NULL,
    resolved_ms INTEGER
);
CREATE INDEX IF NOT EXISTS orch_gates_run_state ON orch_gates(run_id, state);
CREATE TABLE IF NOT EXISTS orch_receipts (
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    method TEXT NOT NULL,
    request_id TEXT NOT NULL,
    payload_hash TEXT NOT NULL,
    result_json TEXT NOT NULL,
    created_ms INTEGER NOT NULL,
    PRIMARY KEY (run_id, method, request_id)
);
CREATE INDEX IF NOT EXISTS orch_receipts_run ON orch_receipts(run_id);
CREATE TABLE IF NOT EXISTS orch_changes (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL,
    kind TEXT NOT NULL,
    row_id TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS orch_worker_tokens (
    dispatch_id TEXT PRIMARY KEY REFERENCES orch_dispatches(id),
    run_id TEXT NOT NULL REFERENCES orch_runs(id),
    token_hash TEXT,
    issued_ms INTEGER NOT NULL,
    revoked_ms INTEGER
);
CREATE UNIQUE INDEX IF NOT EXISTS orch_worker_tokens_hash
    ON orch_worker_tokens(token_hash) WHERE token_hash IS NOT NULL;
CREATE INDEX IF NOT EXISTS orch_worker_tokens_run ON orch_worker_tokens(run_id);
CREATE TRIGGER IF NOT EXISTS orch_changes_runs_insert AFTER INSERT ON orch_runs
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.id, 'run', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_runs_update AFTER UPDATE ON orch_runs
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.id, 'run', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_tasks_insert AFTER INSERT ON orch_tasks
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'task', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_tasks_update AFTER UPDATE ON orch_tasks
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'task', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_dispatches_insert AFTER INSERT ON orch_dispatches
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_dispatches_update AFTER UPDATE ON orch_dispatches
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_workers_insert AFTER INSERT ON orch_workers
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.dispatch_id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_workers_update AFTER UPDATE ON orch_workers
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'dispatch', NEW.dispatch_id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_messages_insert AFTER INSERT ON orch_messages
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'message', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_messages_update AFTER UPDATE ON orch_messages
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'message', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_gates_insert AFTER INSERT ON orch_gates
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'gate', NEW.id); END;
CREATE TRIGGER IF NOT EXISTS orch_changes_gates_update AFTER UPDATE ON orch_gates
BEGIN INSERT INTO orch_changes(run_id, kind, row_id) VALUES (NEW.run_id, 'gate', NEW.id); END;
CREATE TABLE IF NOT EXISTS orch_approvals (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL DEFAULT 'worker' CHECK (kind IN ('worker', 'company_review')),
    run_id TEXT NOT NULL,
    task_id TEXT,
    dispatch_id TEXT,
    session_id TEXT,
    workspace_id TEXT,
    message_id TEXT,
    schedule_id TEXT,
    action_key TEXT NOT NULL,
    tool TEXT NOT NULL,
    category TEXT NOT NULL,
    reason TEXT NOT NULL,
    details TEXT NOT NULL,
    action_summary TEXT NOT NULL,
    scope TEXT NOT NULL CHECK (scope IN ('coordinator', 'human_only')),
    scope_reason TEXT,
    judge_request_json TEXT,
    state TEXT NOT NULL CHECK (state IN ('pending', 'deciding', 'allowed', 'denied', 'cancelled')),
    decide_token TEXT,
    decided_by TEXT CHECK (decided_by IS NULL OR decided_by IN ('coordinator', 'human', 'system')),
    decision_reason TEXT,
    judge_json TEXT,
    created_ms INTEGER NOT NULL,
    decided_ms INTEGER,
    consumed_ms INTEGER,
    review_of TEXT,
    requested_by TEXT
);
CREATE INDEX IF NOT EXISTS orch_approvals_dispatch_state ON orch_approvals(dispatch_id, state);
CREATE INDEX IF NOT EXISTS orch_approvals_run_state ON orch_approvals(run_id, state);
CREATE TABLE IF NOT EXISTS orch_worker_logs (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    worker_id TEXT NOT NULL,
    run_id TEXT NOT NULL,
    at_ms INTEGER NOT NULL,
    text TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS orch_worker_logs_worker ON orch_worker_logs(worker_id, seq);
";

/// Adds `stuck_reported` to pre-PH05 `orch_runs` tables (idempotent).
fn ensure_orch_run_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(orch_runs)")?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !existing.iter().any(|column| column == "stuck_reported") {
        conn.execute(
            "ALTER TABLE orch_runs ADD COLUMN stuck_reported INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    Ok(())
}

/// Adds `parent_dispatch_id` to pre-PH09 `orch_dispatches` tables (idempotent).
fn ensure_orch_dispatch_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(orch_dispatches)")?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    if !existing.iter().any(|column| column == "parent_dispatch_id") {
        conn.execute(
            "ALTER TABLE orch_dispatches ADD COLUMN parent_dispatch_id TEXT",
            [],
        )?;
    }
    Ok(())
}

/// Creates the `orch_*` tables and indexes when missing; idempotent.
pub(crate) fn ensure_schema(conn: &Connection) -> StoreResult<()> {
    conn.execute_batch(ORCH_SCHEMA_SQL)?;
    ensure_orch_run_columns(conn)?;
    ensure_orch_columns(conn)?;
    ensure_orch_dispatch_columns(conn)?;
    ensure_orch_worker_columns(conn)?;
    ensure_orch_receipts_key(conn)?;
    ensure_orch_approvals_v2(conn)?;
    Ok(())
}

/// Adds the pause clock, start/finish clocks and current activity to
/// pre-control `orch_workers` tables (idempotent; old rows keep NULLs).
fn ensure_orch_worker_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(orch_workers)")?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    for (name, ddl) in [
        ("paused_ms", "paused_ms INTEGER"),
        ("started_ms", "started_ms INTEGER"),
        ("finished_ms", "finished_ms INTEGER"),
        ("activity", "activity TEXT"),
        ("stop_cause", "stop_cause TEXT"),
        ("vm_name", "vm_name TEXT"),
    ] {
        if !existing.iter().any(|column| column == name) {
            conn.execute(&format!("ALTER TABLE orch_workers ADD COLUMN {ddl}"), [])?;
        }
    }
    Ok(())
}

/// Why a worker was stopped, kept structured so display text never depends on
/// parsing an English summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum StopCause {
    User,
    Coordinator,
    Reassign,
    #[default]
    Other,
}

impl StopCause {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Coordinator => "coordinator",
            Self::Reassign => "reassign",
            Self::Other => "other",
        }
    }

    pub(crate) fn parse(raw: &str) -> Self {
        match raw {
            "user" => Self::User,
            "coordinator" => Self::Coordinator,
            "reassign" => Self::Reassign,
            _ => Self::Other,
        }
    }

    /// Short line shown as the worker's activity and log line.
    pub(crate) fn stop_text(self) -> &'static str {
        match self {
            Self::User => "Bạn đã dừng",
            Self::Coordinator => "Agent chính đã dừng",
            Self::Reassign => "Đã giao lại cho worker khác",
            Self::Other => "Đã dừng",
        }
    }
}

pub(crate) fn fetch_worker_stop_cause(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<StopCause> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT stop_cause FROM orch_workers WHERE dispatch_id=?1",
            params![dispatch_id.as_str()],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    Ok(raw.as_deref().map(StopCause::parse).unwrap_or_default())
}

/// Durable facts of a worker row that the v3 `OrchWorker` DTO does not carry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OrchWorkerMeta {
    /// Set while the worker is paused or a pause is being finished; the v3
    /// worker state stays `ready` because the v3 enum has no paused value.
    pub paused_ms: Option<SafeU64>,
    pub started_ms: Option<SafeU64>,
    pub finished_ms: Option<SafeU64>,
    /// Current activity in Vietnamese, one line.
    pub activity: Option<String>,
    /// Shared VM the worker runs in; `None` on the host.
    pub vm_name: Option<String>,
}

pub(crate) fn fetch_orch_worker_meta(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<Option<OrchWorkerMeta>> {
    conn.prepare(
        "SELECT paused_ms, started_ms, finished_ms, activity, vm_name FROM orch_workers \
         WHERE dispatch_id=?1",
    )?
    .query_row(params![dispatch_id.as_str()], |row| {
        Ok(OrchWorkerMeta {
            paused_ms: opt_safe(row.get(0)?),
            started_ms: opt_safe(row.get(1)?),
            finished_ms: opt_safe(row.get(2)?),
            activity: row.get(3)?,
            vm_name: row.get(4)?,
        })
    })
    .optional()
    .map_err(Into::into)
}

/// Places a worker that has not started yet in a shared VM.
pub(crate) fn set_worker_vm(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    vm_name: &str,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_workers SET vm_name=?2 WHERE dispatch_id=?1",
        params![dispatch_id.as_str(), vm_name],
    )?;
    Ok(())
}

pub(crate) fn worker_is_paused(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<bool> {
    Ok(conn
        .query_row(
            "SELECT paused_ms IS NOT NULL FROM orch_workers WHERE dispatch_id=?1",
            params![dispatch_id.as_str()],
            |row| row.get::<_, bool>(0),
        )
        .optional()?
        .unwrap_or(false))
}

/// Marks the worker paused at `now_ms` unless it already was; returns whether
/// this call set it.
pub(crate) fn set_worker_paused(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    now_ms: SafeU64,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_workers SET paused_ms=COALESCE(paused_ms, ?2) \
         WHERE dispatch_id=?1 AND paused_ms IS NULL",
        params![dispatch_id.as_str(), to_i64(now_ms)],
    )?;
    Ok(changed == 1)
}

pub(crate) fn clear_worker_paused(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_workers SET paused_ms=NULL WHERE dispatch_id=?1 AND paused_ms IS NOT NULL",
        params![dispatch_id.as_str()],
    )?;
    Ok(changed == 1)
}

/// Records the activity line when it differs from the stored one; returns
/// whether it changed.
pub(crate) fn set_worker_activity(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    activity: &str,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_workers SET activity=?2 \
         WHERE dispatch_id=?1 AND (activity IS NULL OR activity != ?2)",
        params![dispatch_id.as_str(), activity],
    )?;
    Ok(changed == 1)
}

/// Sets the first start clock (kept on resume) and the current activity.
pub(crate) fn mark_worker_started_clock(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    now_ms: SafeU64,
    activity: &str,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_workers SET started_ms=COALESCE(started_ms, ?2), activity=?3 \
         WHERE dispatch_id=?1",
        params![dispatch_id.as_str(), to_i64(now_ms), activity],
    )?;
    Ok(())
}

/// Sets the finish clock (the first terminal moment is kept) and activity.
pub(crate) fn mark_worker_finished(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    now_ms: SafeU64,
    activity: &str,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_workers SET finished_ms=COALESCE(finished_ms, ?2), activity=?3 \
         WHERE dispatch_id=?1",
        params![dispatch_id.as_str(), to_i64(now_ms), activity],
    )?;
    Ok(())
}

/// Rebuilds `orch_receipts` when it still has the pre-FIX-3 primary key
/// `(method, request_id)`, so receipts are scoped per Run
/// `(run_id, method, request_id)` (FIX-3). Idempotent: a table already keyed by
/// `(run_id, method, request_id)` is left untouched.
fn ensure_orch_receipts_key(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(orch_receipts)")?;
    let mut pk: Vec<(i64, String)> = stmt
        .query_map([], |row| {
            Ok((row.get::<_, i64>(5)?, row.get::<_, String>(1)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    pk.sort_by_key(|(order, _)| *order);
    let key: Vec<&str> = pk
        .iter()
        .filter(|(order, _)| *order > 0)
        .map(|(_, name)| name.as_str())
        .collect();
    if key == ["run_id", "method", "request_id"] {
        return Ok(());
    }
    let tx = conn.unchecked_transaction()?;
    tx.execute_batch(
        "ALTER TABLE orch_receipts RENAME TO orch_receipts_legacy;
         CREATE TABLE orch_receipts (
             run_id TEXT NOT NULL REFERENCES orch_runs(id),
             method TEXT NOT NULL,
             request_id TEXT NOT NULL,
             payload_hash TEXT NOT NULL,
             result_json TEXT NOT NULL,
             created_ms INTEGER NOT NULL,
             PRIMARY KEY (run_id, method, request_id)
         );
         INSERT INTO orch_receipts (run_id, method, request_id, payload_hash, result_json, created_ms)
             SELECT run_id, method, request_id, payload_hash, result_json, created_ms
             FROM orch_receipts_legacy;
         DROP TABLE orch_receipts_legacy;
         CREATE INDEX IF NOT EXISTS orch_receipts_run ON orch_receipts(run_id);",
    )?;
    tx.commit()?;
    Ok(())
}

/// Rebuilds `orch_approvals` from the PH11 shape to the unified shape
/// (`kind`, company-review columns, nullable worker-only columns). Idempotent:
/// a table already on the v2 shape is left untouched; worker rows are copied
/// with `kind='worker'` inside one transaction.
fn ensure_orch_approvals_v2(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(orch_approvals)")?;
    let columns: Vec<(String, bool)> = stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(1)?, row.get::<_, i64>(3)? != 0))
        })?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    let has = |name: &str| columns.iter().any(|(column, _)| column == name);
    let not_null = |name: &str| {
        columns
            .iter()
            .find(|(column, _)| column == name)
            .is_some_and(|(_, notnull)| *notnull)
    };
    let needs_rebuild = !has("kind")
        || !has("schedule_id")
        || !has("review_of")
        || !has("requested_by")
        || not_null("dispatch_id")
        || not_null("task_id")
        || not_null("message_id");
    if needs_rebuild {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(
            "ALTER TABLE orch_approvals RENAME TO orch_approvals_legacy;
             CREATE TABLE orch_approvals (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL DEFAULT 'worker' CHECK (kind IN ('worker', 'company_review')),
                 run_id TEXT NOT NULL,
                 task_id TEXT,
                 dispatch_id TEXT,
                 session_id TEXT,
                 workspace_id TEXT,
                 message_id TEXT,
                 schedule_id TEXT,
                 action_key TEXT NOT NULL,
                 tool TEXT NOT NULL,
                 category TEXT NOT NULL,
                 reason TEXT NOT NULL,
                 details TEXT NOT NULL,
                 action_summary TEXT NOT NULL,
                 scope TEXT NOT NULL CHECK (scope IN ('coordinator', 'human_only')),
                 scope_reason TEXT,
                 judge_request_json TEXT,
                 state TEXT NOT NULL CHECK (state IN ('pending', 'deciding', 'allowed', 'denied', 'cancelled')),
                 decide_token TEXT,
                 decided_by TEXT CHECK (decided_by IS NULL OR decided_by IN ('coordinator', 'human', 'system')),
                 decision_reason TEXT,
                 judge_json TEXT,
                 created_ms INTEGER NOT NULL,
                 decided_ms INTEGER,
                 consumed_ms INTEGER,
                 review_of TEXT,
                 requested_by TEXT
             );
             INSERT INTO orch_approvals (id, kind, run_id, task_id, dispatch_id, session_id, \
              workspace_id, message_id, schedule_id, action_key, tool, category, reason, details, \
              action_summary, scope, scope_reason, judge_request_json, state, decide_token, \
              decided_by, decision_reason, judge_json, created_ms, decided_ms, consumed_ms, \
              review_of, requested_by) \
             SELECT id, 'worker', run_id, task_id, dispatch_id, session_id, workspace_id, \
              message_id, NULL, action_key, tool, category, reason, details, action_summary, \
              scope, scope_reason, judge_request_json, state, decide_token, decided_by, \
              decision_reason, judge_json, created_ms, decided_ms, consumed_ms, NULL, NULL \
             FROM orch_approvals_legacy;
             DROP TABLE orch_approvals_legacy;",
        )?;
        tx.commit()?;
    }
    let pending_sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='index' AND name='orch_approvals_pending_key'",
            [],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(sql) = pending_sql
        && !sql.contains("kind='worker'")
    {
        conn.execute("DROP INDEX orch_approvals_pending_key", [])?;
    }
    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS orch_approvals_dispatch_state \
         ON orch_approvals(dispatch_id, state);
         CREATE INDEX IF NOT EXISTS orch_approvals_run_state \
         ON orch_approvals(run_id, state);
         CREATE UNIQUE INDEX IF NOT EXISTS orch_approvals_pending_key \
         ON orch_approvals(dispatch_id, action_key) \
         WHERE kind='worker' AND state IN ('pending', 'deciding');
         CREATE UNIQUE INDEX IF NOT EXISTS orch_approvals_company_pending_key \
         ON orch_approvals(action_key) \
         WHERE kind='company_review' AND state IN ('pending', 'deciding');
         CREATE INDEX IF NOT EXISTS orch_approvals_kind_state \
         ON orch_approvals(kind, state);",
    )?;
    Ok(())
}

/// Adds columns introduced after a table first shipped, idempotently
/// (`ensure_columns` pattern in the scheduler store).
const ORCH_TASK_EXTRA_COLUMNS: &[(&str, &str)] = &[
    ("note", "note TEXT"),
    ("kind", "kind TEXT NOT NULL DEFAULT 'work'"),
    ("plan_order", "plan_order INTEGER NOT NULL DEFAULT 0"),
];

fn ensure_orch_columns(conn: &Connection) -> StoreResult<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(orch_tasks)")?;
    let existing: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);
    let had_plan_order = existing.iter().any(|column| column == "plan_order");
    for (name, ddl) in ORCH_TASK_EXTRA_COLUMNS {
        if !existing.iter().any(|column| column == name) {
            conn.execute(&format!("ALTER TABLE orch_tasks ADD COLUMN {ddl}"), [])?;
        }
    }
    if !had_plan_order {
        conn.execute("UPDATE orch_tasks SET plan_order = rowid", [])?;
    }
    let has_kind = conn
        .prepare("SELECT 1 FROM pragma_table_info('orch_workers') WHERE name='kind'")?
        .exists([])?;
    if !has_kind {
        conn.execute("ALTER TABLE orch_workers ADD COLUMN kind TEXT", [])?;
    }
    Ok(())
}

const RUN_COLUMNS: &str = "id, objective, coordinator_session_id, created_ms, updated_ms";
const TASK_COLUMNS: &str = "id, run_id, parent_id, kind, title, spec, deps_json, state, result, \
    note, attempt, created_ms, updated_ms";
const DISPATCH_SELECT: &str = "SELECT d.id, d.run_id, d.task_id, d.retry_of, d.state, \
    d.depth, d.outcome, d.summary, d.files_modified, d.changeset_id, d.created_ms, \
    d.updated_ms, w.agent, w.model_ref, w.effort, w.kind, w.isolation, w.worktree_id, \
    w.session_id, w.state AS worker_state, w.last_error \
    FROM orch_dispatches d JOIN orch_workers w ON w.dispatch_id = d.id";
const MESSAGE_COLUMNS: &str = "id, run_id, dispatch_id, kind, from_agent, to_target, \
    subject, body, thread_id, created_ms, delivered_ms, acknowledged_ms";
const DELIVERY_COLUMNS: &str = "batch_id, message_id, mailbox, delivered_ms, acknowledged_ms";
const GATE_COLUMNS: &str = "id, run_id, task_id, question, options, state, resolution, \
    created_ms, resolved_ms";
const RECEIPT_COLUMNS: &str = "method, request_id, run_id, payload_hash, result_json, created_ms";

pub(crate) fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

pub(crate) fn to_i64(value: SafeU64) -> i64 {
    i64::try_from(value.get()).unwrap_or(i64::MAX)
}

fn safe(value: i64) -> SafeU64 {
    SafeU64::saturating(to_u64(value))
}

fn opt_safe(value: Option<i64>) -> Option<SafeU64> {
    value.map(safe)
}

/// Bare snake_case text for enum columns (stored without JSON quotes).
pub(crate) fn bare<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value)
        .unwrap_or_default()
        .trim_matches('"')
        .to_string()
}

fn parse_bare<T: DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_value(Value::String(raw.to_string())).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn parse_json<T: DeserializeOwned>(raw: &str) -> rusqlite::Result<T> {
    serde_json::from_str(raw).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn opt_json<T: Serialize>(value: Option<&T>) -> StoreResult<Option<String>> {
    value
        .map(|inner| serde_json::to_string(inner).map_err(Into::into))
        .transpose()
}

/// One delivered message inside a delivery batch (DES-ORCH-006). The whole
/// batch shares `acknowledged_ms`; it is set when the recipient starts
/// processing the batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchDeliveryRow {
    pub batch_id: String,
    pub message_id: OrchMessageId,
    pub mailbox: String,
    pub delivered_ms: SafeU64,
    pub acknowledged_ms: Option<SafeU64>,
}

/// One idempotency receipt keyed by `(method, request_id)` (DES-ORCH-005).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchReceipt {
    pub method: String,
    pub request_id: String,
    pub run_id: OrchRunId,
    pub payload_hash: String,
    pub result_json: String,
    pub created_ms: SafeU64,
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchRun> {
    Ok(OrchRun {
        id: OrchRunId::new(row.get::<_, String>("id")?),
        objective: row.get("objective")?,
        coordinator_session_id: SessionId::new(row.get::<_, String>("coordinator_session_id")?),
        created_ms: safe(row.get("created_ms")?),
        updated_ms: safe(row.get("updated_ms")?),
    })
}

fn task_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchTask> {
    Ok(OrchTask {
        id: OrchTaskId::new(row.get::<_, String>("id")?),
        run_id: OrchRunId::new(row.get::<_, String>("run_id")?),
        parent_id: row
            .get::<_, Option<String>>("parent_id")?
            .map(OrchTaskId::new),
        kind: match row.get::<_, Option<String>>("kind")? {
            Some(text) => parse_bare(&text)?,
            None => windagent_orchestration_api::OrchTaskKind::Work,
        },
        title: row.get("title")?,
        spec: row.get("spec")?,
        deps: parse_json(&row.get::<_, String>("deps_json")?)?,
        state: parse_bare(&row.get::<_, String>("state")?)?,
        result: row.get("result")?,
        note: row.get("note")?,
        attempt: safe(row.get("attempt")?),
        created_ms: safe(row.get("created_ms")?),
        updated_ms: safe(row.get("updated_ms")?),
    })
}

fn worker_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchWorker> {
    Ok(OrchWorker {
        agent: row.get("agent")?,
        model_ref: match row.get::<_, Option<String>>("model_ref")? {
            Some(text) => Some(parse_json(&text)?),
            None => None,
        },
        effort: row.get("effort")?,
        kind: row.get("kind")?,
        isolation: parse_bare(&row.get::<_, String>("isolation")?)?,
        worktree_id: row.get("worktree_id")?,
        session_id: row
            .get::<_, Option<String>>("session_id")?
            .map(SessionId::new),
        state: parse_bare(&row.get::<_, String>("worker_state")?)?,
        last_error: row.get("last_error")?,
    })
}

fn dispatch_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchDispatch> {
    Ok(OrchDispatch {
        id: OrchDispatchId::new(row.get::<_, String>("id")?),
        run_id: OrchRunId::new(row.get::<_, String>("run_id")?),
        task_id: OrchTaskId::new(row.get::<_, String>("task_id")?),
        retry_of: row
            .get::<_, Option<String>>("retry_of")?
            .map(OrchDispatchId::new),
        state: parse_bare(&row.get::<_, String>("state")?)?,
        worker: worker_from_row(row)?,
        depth: safe(row.get("depth")?),
        outcome: match row.get::<_, Option<String>>("outcome")? {
            Some(text) => Some(parse_bare::<OrchOutcome>(&text)?),
            None => None,
        },
        summary: row.get("summary")?,
        files_modified: parse_json(&row.get::<_, String>("files_modified")?)?,
        changeset_id: row
            .get::<_, Option<String>>("changeset_id")?
            .map(ChangeSetId::new),
        created_ms: safe(row.get("created_ms")?),
        updated_ms: safe(row.get("updated_ms")?),
    })
}

fn message_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchMessage> {
    Ok(OrchMessage {
        id: OrchMessageId::new(row.get::<_, String>("id")?),
        run_id: OrchRunId::new(row.get::<_, String>("run_id")?),
        dispatch_id: row
            .get::<_, Option<String>>("dispatch_id")?
            .map(OrchDispatchId::new),
        kind: parse_bare(&row.get::<_, String>("kind")?)?,
        r#from: row.get("from_agent")?,
        to: row.get("to_target")?,
        subject: row.get("subject")?,
        body: row.get("body")?,
        thread_id: row.get("thread_id")?,
        created_ms: safe(row.get("created_ms")?),
        delivered_ms: opt_safe(row.get("delivered_ms")?),
        acknowledged_ms: opt_safe(row.get("acknowledged_ms")?),
    })
}

fn delivery_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchDeliveryRow> {
    Ok(OrchDeliveryRow {
        batch_id: row.get("batch_id")?,
        message_id: OrchMessageId::new(row.get::<_, String>("message_id")?),
        mailbox: row.get("mailbox")?,
        delivered_ms: safe(row.get("delivered_ms")?),
        acknowledged_ms: opt_safe(row.get("acknowledged_ms")?),
    })
}

fn gate_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchGate> {
    Ok(OrchGate {
        id: OrchGateId::new(row.get::<_, String>("id")?),
        run_id: OrchRunId::new(row.get::<_, String>("run_id")?),
        task_id: OrchTaskId::new(row.get::<_, String>("task_id")?),
        question: row.get("question")?,
        options: parse_json(&row.get::<_, String>("options")?)?,
        state: parse_bare(&row.get::<_, String>("state")?)?,
        resolution: row.get("resolution")?,
        created_ms: safe(row.get("created_ms")?),
        resolved_ms: opt_safe(row.get("resolved_ms")?),
    })
}

fn receipt_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchReceipt> {
    Ok(OrchReceipt {
        method: row.get("method")?,
        request_id: row.get("request_id")?,
        run_id: OrchRunId::new(row.get::<_, String>("run_id")?),
        payload_hash: row.get("payload_hash")?,
        result_json: row.get("result_json")?,
        created_ms: safe(row.get("created_ms")?),
    })
}

// -- Id generators ---------------------------------------------------------

#[must_use]
pub fn new_orch_run_id() -> OrchRunId {
    OrchRunId::new(format!("run_{}", uuid::Uuid::new_v4()))
}

#[must_use]
pub fn new_orch_task_id() -> OrchTaskId {
    OrchTaskId::new(format!("task_{}", uuid::Uuid::new_v4()))
}

#[must_use]
pub fn new_orch_dispatch_id() -> OrchDispatchId {
    OrchDispatchId::new(format!("disp_{}", uuid::Uuid::new_v4()))
}

#[must_use]
pub fn new_orch_message_id() -> OrchMessageId {
    OrchMessageId::new(format!("msg_{}", uuid::Uuid::new_v4()))
}

#[must_use]
pub fn new_orch_gate_id() -> OrchGateId {
    OrchGateId::new(format!("gate_{}", uuid::Uuid::new_v4()))
}

// -- Connection-level helpers (used inside caller transactions) -----------

pub(crate) fn insert_orch_run_row(conn: &Connection, run: &OrchRun) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_runs (id, objective, coordinator_session_id, created_ms, \
         updated_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            run.id.as_str(),
            run.objective.as_str(),
            run.coordinator_session_id.as_str(),
            to_i64(run.created_ms),
            to_i64(run.updated_ms),
        ],
    )?;
    Ok(())
}

pub(crate) fn fetch_orch_run(conn: &Connection, id: &OrchRunId) -> StoreResult<Option<OrchRun>> {
    let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM orch_runs WHERE id=?1"))?;
    stmt.query_row(params![id.as_str()], run_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn insert_orch_task_row(conn: &Connection, task: &OrchTask) -> StoreResult<()> {
    let plan_order: i64 = conn.query_row(
        "SELECT COALESCE(MAX(plan_order), 0) + 1 FROM orch_tasks WHERE run_id=?1",
        params![task.run_id.as_str()],
        |row| row.get(0),
    )?;
    conn.execute(
        "INSERT INTO orch_tasks (id, run_id, parent_id, kind, title, spec, deps_json, \
         state, result, note, plan_order, attempt, created_ms, updated_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            task.id.as_str(),
            task.run_id.as_str(),
            task.parent_id.as_ref().map(OrchTaskId::as_str),
            bare(&task.kind),
            task.title.as_str(),
            task.spec.as_str(),
            serde_json::to_string(&task.deps)?,
            bare(&task.state),
            task.result.as_deref(),
            task.note.as_deref(),
            plan_order,
            to_i64(task.attempt),
            to_i64(task.created_ms),
            to_i64(task.updated_ms),
        ],
    )?;
    Ok(())
}

pub(crate) fn fetch_orch_task(conn: &Connection, id: &OrchTaskId) -> StoreResult<Option<OrchTask>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLUMNS} FROM orch_tasks WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], task_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn fetch_orch_tasks(
    conn: &Connection,
    run_id: &OrchRunId,
    state: Option<OrchTaskState>,
) -> StoreResult<Vec<OrchTask>> {
    let state_text = state.map(|value| bare(&value));
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLUMNS} FROM orch_tasks \
         WHERE run_id=?1 AND (?2 IS NULL OR state=?2) ORDER BY plan_order, rowid"
    ))?;
    let rows = stmt.query_map(params![run_id.as_str(), state_text], task_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn fetch_orch_dispatch(
    conn: &Connection,
    id: &OrchDispatchId,
) -> StoreResult<Option<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!("{DISPATCH_SELECT} WHERE d.id=?1"))?;
    stmt.query_row(params![id.as_str()], dispatch_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn fetch_orch_worker(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<Option<OrchWorker>> {
    let mut stmt = conn.prepare(
        "SELECT agent, model_ref, effort, kind, isolation, worktree_id, session_id, \
         state AS worker_state, last_error FROM orch_workers WHERE dispatch_id=?1",
    )?;
    stmt.query_row(params![dispatch_id.as_str()], worker_from_row)
        .optional()
        .map_err(Into::into)
}

// -- connection-level mailbox helpers (used inside caller transactions) --

/// Inserts the dispatch row and its worker row on `conn`; the caller owns
/// the transaction (use [`WorkStore::insert_orch_dispatch`] for a
/// standalone atomic insert).
pub(crate) fn insert_orch_dispatch_row(
    conn: &Connection,
    dispatch: &OrchDispatch,
) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_dispatches (id, run_id, task_id, retry_of, state, depth, \
         outcome, summary, files_modified, changeset_id, created_ms, updated_ms) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            dispatch.id.as_str(),
            dispatch.run_id.as_str(),
            dispatch.task_id.as_str(),
            dispatch.retry_of.as_ref().map(OrchDispatchId::as_str),
            bare(&dispatch.state),
            to_i64(dispatch.depth),
            dispatch.outcome.as_ref().map(bare),
            dispatch.summary.as_deref(),
            serde_json::to_string(&dispatch.files_modified)?,
            dispatch.changeset_id.as_ref().map(ChangeSetId::as_str),
            to_i64(dispatch.created_ms),
            to_i64(dispatch.updated_ms),
        ],
    )?;
    let worker = &dispatch.worker;
    conn.execute(
        "INSERT INTO orch_workers (dispatch_id, run_id, agent, model_ref, effort, \
         isolation, worktree_id, session_id, state, last_error, kind) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            dispatch.id.as_str(),
            dispatch.run_id.as_str(),
            worker.agent.as_str(),
            opt_json(worker.model_ref.as_ref())?,
            worker.effort.as_deref(),
            bare(&worker.isolation),
            worker.worktree_id.as_deref(),
            worker.session_id.as_ref().map(SessionId::as_str),
            bare(&worker.state),
            worker.last_error.as_deref(),
            worker.kind.as_deref(),
        ],
    )?;
    Ok(())
}

/// All dispatches of a run (with their joined worker), in insertion order
/// (`rowid`), which is the FIFO/current-dispatch order (FIX-3).
pub(crate) fn fetch_orch_dispatches(
    conn: &Connection,
    run_id: &OrchRunId,
) -> StoreResult<Vec<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!(
        "{DISPATCH_SELECT} WHERE d.run_id=?1 ORDER BY d.rowid"
    ))?;
    let rows = stmt.query_map(params![run_id.as_str()], dispatch_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub(crate) fn fetch_orch_message(
    conn: &Connection,
    id: &OrchMessageId,
) -> StoreResult<Option<OrchMessage>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {MESSAGE_COLUMNS} FROM orch_messages WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], message_from_row)
        .optional()
        .map_err(Into::into)
}

/// All dispatches of one task in insertion order (`rowid`); the last one is
/// the task's current dispatch. `rowid` (not `(created_ms, id)`) keeps the
/// order correct when a retry is created in the same millisecond as the
/// previous dispatch (FIX-3).
pub(crate) fn fetch_orch_dispatches_for_task(
    conn: &Connection,
    task_id: &OrchTaskId,
) -> StoreResult<Vec<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!(
        "{DISPATCH_SELECT} WHERE d.task_id=?1 ORDER BY d.rowid"
    ))?;
    let rows = stmt.query_map(params![task_id.as_str()], dispatch_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// All `pending` dispatches across Runs, in insertion order (`rowid`), i.e.
/// the worker queue FIFO (PH10).
pub(crate) fn fetch_pending_orch_dispatches(conn: &Connection) -> StoreResult<Vec<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!(
        "{DISPATCH_SELECT} WHERE d.state='pending' ORDER BY d.rowid"
    ))?;
    let rows = stmt.query_map([], dispatch_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Stores the durable parent link of a dispatch (internal column, not part
/// of the DTO): `Some(parent)` for helper workers started by a worker,
/// `None` for coordinator-started dispatches (PH09).
pub(crate) fn set_orch_dispatch_parent(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
    parent: Option<&OrchDispatchId>,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_dispatches SET parent_dispatch_id=?2 WHERE id=?1",
        params![dispatch_id.as_str(), parent.map(OrchDispatchId::as_str)],
    )?;
    Ok(())
}

/// Durable parent link of one dispatch (`None` when the column is NULL or the
/// dispatch does not exist).
pub(crate) fn orch_dispatch_parent(
    conn: &Connection,
    dispatch_id: &OrchDispatchId,
) -> StoreResult<Option<OrchDispatchId>> {
    let parent: Option<Option<String>> = conn
        .query_row(
            "SELECT parent_dispatch_id FROM orch_dispatches WHERE id=?1",
            params![dispatch_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(parent.flatten().map(OrchDispatchId::from))
}

/// All durable parent links of one Run (dispatches without a parent are
/// present with `None`).
pub(crate) fn orch_dispatch_parents(
    conn: &Connection,
    run_id: &OrchRunId,
) -> StoreResult<std::collections::HashMap<OrchDispatchId, Option<OrchDispatchId>>> {
    let mut stmt = conn.prepare(
        "SELECT id, parent_dispatch_id FROM orch_dispatches WHERE run_id=?1 ORDER BY rowid",
    )?;
    let rows = stmt.query_map(params![run_id.as_str()], |row| {
        let id: String = row.get(0)?;
        let parent: Option<String> = row.get(1)?;
        Ok((OrchDispatchId::from(id), parent.map(OrchDispatchId::from)))
    })?;
    rows.collect::<Result<std::collections::HashMap<_, _>, _>>()
        .map_err(Into::into)
}

/// Mailboxes that received `message_id` (expanded group targets were stored
/// per recipient when the message was sent).
pub(crate) fn list_orch_message_recipients(
    conn: &Connection,
    message_id: &OrchMessageId,
) -> StoreResult<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT mailbox FROM orch_message_recipients WHERE message_id=?1 ORDER BY rowid",
    )?;
    let rows = stmt.query_map(params![message_id.as_str()], |row| row.get(0))?;
    rows.collect::<Result<Vec<String>, _>>().map_err(Into::into)
}

/// True when `mailbox` has at least one message that is not yet acknowledged
/// (including messages of an open, unacknowledged batch).
pub(crate) fn mailbox_has_pending(conn: &Connection, mailbox: &str) -> StoreResult<bool> {
    let found: i64 = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM orch_message_recipients r \
         WHERE r.mailbox=?1 AND NOT EXISTS (SELECT 1 FROM orch_deliveries d \
           WHERE d.message_id=r.message_id AND d.mailbox=r.mailbox \
             AND d.acknowledged_ms IS NOT NULL))",
        params![mailbox],
        |row| row.get(0),
    )?;
    Ok(found != 0)
}

/// Coordinator session of a Run (`None` when the session owns no Run). When
/// several Runs point at the same session the latest one wins, matching the
/// `resolve_existing_run` rule used by the coordinator tools.
pub(crate) fn find_orch_run_by_coordinator(
    conn: &Connection,
    session_id: &SessionId,
) -> StoreResult<Option<OrchRun>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM orch_runs WHERE coordinator_session_id=?1 \
         ORDER BY created_ms DESC, id DESC LIMIT 1"
    ))?;
    stmt.query_row(params![session_id.as_str()], run_from_row)
        .optional()
        .map_err(Into::into)
}

/// Dispatch bound to a worker session (`orch_workers.session_id`), used by
/// the turn-end hook to wake the worker mailbox (PH09).
pub(crate) fn fetch_orch_dispatch_by_worker_session(
    conn: &Connection,
    session_id: &SessionId,
) -> StoreResult<Option<OrchDispatchId>> {
    let found: Option<String> = conn
        .query_row(
            "SELECT dispatch_id FROM orch_workers WHERE session_id=?1",
            params![session_id.as_str()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.map(OrchDispatchId::from))
}

/// Inserts one gate row on `conn`; the caller owns the transaction.
pub(crate) fn insert_orch_gate_row(conn: &Connection, gate: &OrchGate) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_gates (id, run_id, task_id, question, options, state, \
         resolution, created_ms, resolved_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            gate.id.as_str(),
            gate.run_id.as_str(),
            gate.task_id.as_str(),
            gate.question.as_str(),
            serde_json::to_string(&gate.options)?,
            bare(&gate.state),
            gate.resolution.as_deref(),
            to_i64(gate.created_ms),
            gate.resolved_ms.map(to_i64),
        ],
    )?;
    Ok(())
}

pub(crate) fn fetch_orch_gate(conn: &Connection, id: &OrchGateId) -> StoreResult<Option<OrchGate>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {GATE_COLUMNS} FROM orch_gates WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], gate_from_row)
        .optional()
        .map_err(Into::into)
}

// -- Approvals (PH11 worker + PH22 company review, unified) ----------------

pub(crate) const APPROVAL_KIND_WORKER: &str = "worker";
pub(crate) const APPROVAL_KIND_COMPANY_REVIEW: &str = "company_review";

/// One row of `orch_approvals`: either a worker permission `Ask` awaiting a
/// coordinator or human decision (`kind='worker'`), or a company review
/// escalation awaiting the owner (`kind='company_review'`). Worker rows use
/// the claim/finalize state machine and `consumed_ms`; company rows keep
/// their decided history (`allowed`/`denied`) and never touch worker guards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OrchApprovalRow {
    pub id: String,
    pub kind: String,
    pub run_id: String,
    pub task_id: Option<String>,
    pub dispatch_id: Option<String>,
    pub session_id: Option<String>,
    pub workspace_id: Option<String>,
    pub message_id: Option<String>,
    pub schedule_id: Option<String>,
    pub action_key: String,
    pub tool: String,
    pub category: String,
    pub reason: String,
    pub details: String,
    pub action_summary: String,
    pub scope: String,
    pub scope_reason: Option<String>,
    pub judge_request_json: Option<String>,
    pub state: String,
    pub decide_token: Option<String>,
    pub decided_by: Option<String>,
    pub decision_reason: Option<String>,
    pub judge_json: Option<String>,
    pub created_ms: SafeU64,
    pub decided_ms: Option<SafeU64>,
    pub consumed_ms: Option<SafeU64>,
    pub review_of: Option<String>,
    pub requested_by: Option<String>,
}

const APPROVAL_COLUMNS: &str = "id, kind, run_id, task_id, dispatch_id, session_id, workspace_id, \
    message_id, schedule_id, action_key, tool, category, reason, details, action_summary, scope, \
    scope_reason, judge_request_json, state, decide_token, decided_by, decision_reason, judge_json, \
    created_ms, decided_ms, consumed_ms, review_of, requested_by";

const APPROVAL_INSERT_SQL: &str = "INSERT INTO orch_approvals (id, kind, run_id, task_id, \
    dispatch_id, session_id, workspace_id, message_id, schedule_id, action_key, tool, category, \
    reason, details, action_summary, scope, scope_reason, judge_request_json, state, decide_token, \
    decided_by, decision_reason, judge_json, created_ms, decided_ms, consumed_ms, review_of, \
    requested_by) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, \
    ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)";

fn approval_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<OrchApprovalRow> {
    Ok(OrchApprovalRow {
        id: row.get("id")?,
        kind: row.get("kind")?,
        run_id: row.get("run_id")?,
        task_id: row.get("task_id")?,
        dispatch_id: row.get("dispatch_id")?,
        session_id: row.get("session_id")?,
        workspace_id: row.get("workspace_id")?,
        message_id: row.get("message_id")?,
        schedule_id: row.get("schedule_id")?,
        action_key: row.get("action_key")?,
        tool: row.get("tool")?,
        category: row.get("category")?,
        reason: row.get("reason")?,
        details: row.get("details")?,
        action_summary: row.get("action_summary")?,
        scope: row.get("scope")?,
        scope_reason: row.get("scope_reason")?,
        judge_request_json: row.get("judge_request_json")?,
        state: row.get("state")?,
        decide_token: row.get("decide_token")?,
        decided_by: row.get("decided_by")?,
        decision_reason: row.get("decision_reason")?,
        judge_json: row.get("judge_json")?,
        created_ms: safe(row.get("created_ms")?),
        decided_ms: opt_safe(row.get("decided_ms")?),
        consumed_ms: opt_safe(row.get("consumed_ms")?),
        review_of: row.get("review_of")?,
        requested_by: row.get("requested_by")?,
    })
}

#[must_use]
pub fn new_orch_approval_id() -> String {
    format!("appr_{}", uuid::Uuid::new_v4())
}

pub(crate) fn company_review_action_summary(reason: &str) -> String {
    if reason.chars().count() <= 200 {
        reason.to_string()
    } else {
        let mut out: String = reason.chars().take(199).collect();
        out.push('…');
        out
    }
}

pub(crate) fn insert_orch_approval_row(
    conn: &Connection,
    row: &OrchApprovalRow,
) -> StoreResult<()> {
    conn.execute(
        APPROVAL_INSERT_SQL,
        params![
            row.id,
            row.kind,
            row.run_id,
            row.task_id,
            row.dispatch_id,
            row.session_id,
            row.workspace_id,
            row.message_id,
            row.schedule_id,
            row.action_key,
            row.tool,
            row.category,
            row.reason,
            row.details,
            row.action_summary,
            row.scope,
            row.scope_reason,
            row.judge_request_json,
            row.state,
            row.decide_token,
            row.decided_by,
            row.decision_reason,
            row.judge_json,
            to_i64(row.created_ms),
            row.decided_ms.map(to_i64),
            row.consumed_ms.map(to_i64),
            row.review_of,
            row.requested_by,
        ],
    )?;
    Ok(())
}

/// Builds the unified row for a company review escalation `ApprovalEntry`.
pub(crate) fn company_review_row_from_entry(
    entry: &ApprovalEntry,
    workspace_id: Option<&str>,
) -> OrchApprovalRow {
    OrchApprovalRow {
        id: new_orch_approval_id(),
        kind: APPROVAL_KIND_COMPANY_REVIEW.to_string(),
        run_id: entry.run_id.as_str().to_string(),
        task_id: entry.task_id.as_ref().map(|id| id.as_str().to_string()),
        dispatch_id: None,
        session_id: entry.session_id.as_ref().map(|id| id.as_str().to_string()),
        workspace_id: workspace_id.map(str::to_string),
        message_id: None,
        schedule_id: entry.schedule_id.as_ref().map(|id| id.as_str().to_string()),
        action_key: entry.action_key.clone(),
        tool: "company_review".to_string(),
        category: bare(&entry.category),
        reason: entry.reason.clone(),
        details: entry.details.clone(),
        action_summary: company_review_action_summary(&entry.reason),
        scope: "human_only".to_string(),
        scope_reason: Some("company review escalation".to_string()),
        judge_request_json: None,
        state: "pending".to_string(),
        decide_token: None,
        decided_by: None,
        decision_reason: None,
        judge_json: None,
        created_ms: entry.since_at_ms,
        decided_ms: None,
        consumed_ms: None,
        review_of: entry.review_of.as_ref().map(|id| id.as_str().to_string()),
        requested_by: entry
            .requested_by
            .as_ref()
            .map(|id| id.as_str().to_string()),
    }
}

/// Inserts/replaces the pending company-review approval for one escalation
/// (`INSERT OR REPLACE` keeps the legacy `company_approvals` upsert behaviour).
pub(crate) fn insert_company_review_approval_row(
    conn: &Connection,
    entry: &ApprovalEntry,
    workspace_id: Option<&str>,
) -> StoreResult<()> {
    let row = company_review_row_from_entry(entry, workspace_id);
    conn.execute(
        &APPROVAL_INSERT_SQL.replacen("INSERT INTO", "INSERT OR REPLACE INTO", 1),
        params![
            row.id,
            row.kind,
            row.run_id,
            row.task_id,
            row.dispatch_id,
            row.session_id,
            row.workspace_id,
            row.message_id,
            row.schedule_id,
            row.action_key,
            row.tool,
            row.category,
            row.reason,
            row.details,
            row.action_summary,
            row.scope,
            row.scope_reason,
            row.judge_request_json,
            row.state,
            row.decide_token,
            row.decided_by,
            row.decision_reason,
            row.judge_json,
            to_i64(row.created_ms),
            row.decided_ms.map(to_i64),
            row.consumed_ms.map(to_i64),
            row.review_of,
            row.requested_by,
        ],
    )?;
    Ok(())
}

/// Worker approval row by id (company review rows are never resolved through
/// the worker claim/audit/answer-mail path).
pub(crate) fn fetch_orch_approval(
    conn: &Connection,
    id: &str,
) -> StoreResult<Option<OrchApprovalRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {APPROVAL_COLUMNS} FROM orch_approvals WHERE id=?1 AND kind='worker'"
    ))?;
    stmt.query_row(params![id], approval_from_row)
        .optional()
        .map_err(Into::into)
}

pub(crate) fn fetch_orch_approval_by_message(
    conn: &Connection,
    message_id: &str,
) -> StoreResult<Option<OrchApprovalRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {APPROVAL_COLUMNS} FROM orch_approvals WHERE message_id=?1 AND kind='worker'"
    ))?;
    stmt.query_row(params![message_id], approval_from_row)
        .optional()
        .map_err(Into::into)
}

/// Latest company-review approval for an escalation `action_key`: a pending or
/// deciding row wins over decided history, newest first.
pub(crate) fn fetch_company_review_approval_by_action_key(
    conn: &Connection,
    action_key: &str,
) -> StoreResult<Option<OrchApprovalRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {APPROVAL_COLUMNS} FROM orch_approvals \
         WHERE kind='company_review' AND action_key=?1 \
         ORDER BY CASE state WHEN 'pending' THEN 0 WHEN 'deciding' THEN 1 ELSE 2 END, \
         created_ms DESC, rowid DESC LIMIT 1"
    ))?;
    stmt.query_row(params![action_key], approval_from_row)
        .optional()
        .map_err(Into::into)
}

/// All worker rows matching `(run_id, action_key)` and, when given,
/// `dispatch_id`, oldest first. Used by `approvals/decide` and the worker guard.
pub(crate) fn find_orch_approvals(
    conn: &Connection,
    run_id: &str,
    action_key: &str,
    dispatch_id: Option<&str>,
) -> StoreResult<Vec<OrchApprovalRow>> {
    let sql = match dispatch_id {
        Some(_) => format!(
            "SELECT {APPROVAL_COLUMNS} FROM orch_approvals \
             WHERE kind='worker' AND run_id=?1 AND action_key=?2 AND dispatch_id=?3 \
             ORDER BY created_ms, rowid"
        ),
        None => format!(
            "SELECT {APPROVAL_COLUMNS} FROM orch_approvals \
             WHERE kind='worker' AND run_id=?1 AND action_key=?2 ORDER BY created_ms, rowid"
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = match dispatch_id {
        Some(dispatch_id) => stmt
            .query_map(params![run_id, action_key, dispatch_id], approval_from_row)?
            .collect::<Result<Vec<_>, _>>()?,
        None => stmt
            .query_map(params![run_id, action_key], approval_from_row)?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows)
}

/// Pending approvals for the human inbox (both worker and company review
/// kinds), optionally filtered by workspace id.
pub(crate) fn list_pending_orch_approvals(
    conn: &Connection,
    workspace_id: Option<&str>,
) -> StoreResult<Vec<OrchApprovalRow>> {
    let sql = match workspace_id {
        Some(_) => format!(
            "SELECT {APPROVAL_COLUMNS} FROM orch_approvals \
             WHERE state='pending' AND workspace_id=?1 ORDER BY created_ms, rowid"
        ),
        None => format!(
            "SELECT {APPROVAL_COLUMNS} FROM orch_approvals \
             WHERE state='pending' ORDER BY created_ms, rowid"
        ),
    };
    let mut stmt = conn.prepare(&sql)?;
    let rows = match workspace_id {
        Some(workspace_id) => stmt
            .query_map(params![workspace_id], approval_from_row)?
            .collect::<Result<Vec<_>, _>>()?,
        None => stmt
            .query_map([], approval_from_row)?
            .collect::<Result<Vec<_>, _>>()?,
    };
    Ok(rows)
}

pub(crate) fn count_pending_orch_approvals(conn: &Connection) -> StoreResult<u64> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM orch_approvals WHERE state='pending'",
        [],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// `pending -> deciding` claim; `false` when another answerer won first.
pub(crate) fn claim_orch_approval(
    conn: &Connection,
    id: &str,
    token: &str,
    approver: &str,
    now: SafeU64,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='deciding', decide_token=?2, decided_by=?3, \
         decided_ms=?4 WHERE id=?1 AND kind='worker' AND state='pending'",
        params![id, token, approver, to_i64(now)],
    )?;
    Ok(changed == 1)
}

/// Gives an unreleased `deciding` claim back to `pending` (audit failure).
pub(crate) fn release_orch_approval_claim(
    conn: &Connection,
    id: &str,
    token: &str,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='pending', decide_token=NULL, decided_by=NULL, \
         decided_ms=NULL WHERE id=?1 AND kind='worker' AND state='deciding' AND decide_token=?2",
        params![id, token],
    )?;
    Ok(changed == 1)
}

/// `deciding -> allowed|denied` finalize guarded by the claim token.
pub(crate) fn finalize_orch_approval(
    conn: &Connection,
    id: &str,
    token: &str,
    state: &str,
    decision_reason: Option<&str>,
    judge_json: Option<&str>,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state=?3, decision_reason=?4, judge_json=?5 \
         WHERE id=?1 AND kind='worker' AND state='deciding' AND decide_token=?2",
        params![id, token, state, decision_reason, judge_json],
    )?;
    Ok(changed == 1)
}

/// Cancels every `pending|deciding` worker approval of a dispatch (stop,
/// abandon, timeout, restart, completion). Returns the number of rows cancelled.
pub(crate) fn cancel_orch_approvals_tx(
    conn: &Connection,
    dispatch_id: &str,
    reason: &str,
    now: SafeU64,
) -> StoreResult<usize> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='cancelled', decided_by='system', \
         decision_reason=?2, decided_ms=?3 \
         WHERE kind='worker' AND dispatch_id=?1 AND state IN ('pending', 'deciding')",
        params![dispatch_id, reason, to_i64(now)],
    )?;
    Ok(changed)
}

/// Consumes one `allowed` row of `(dispatch_id, action_key)` once:
/// `true` when the worker guard may `AutoAllow` the retried action.
pub(crate) fn consume_allowed_orch_approval(
    conn: &Connection,
    dispatch_id: &str,
    action_key: &str,
    now: SafeU64,
) -> StoreResult<bool> {
    let id: Option<String> = conn
        .query_row(
            "SELECT id FROM orch_approvals WHERE kind='worker' AND dispatch_id=?1 \
             AND action_key=?2 AND state='allowed' AND consumed_ms IS NULL \
             ORDER BY decided_ms, rowid LIMIT 1",
            params![dispatch_id, action_key],
            |row| row.get(0),
        )
        .optional()?;
    let Some(id) = id else {
        return Ok(false);
    };
    let changed = conn.execute(
        "UPDATE orch_approvals SET consumed_ms=?2 WHERE id=?1 AND consumed_ms IS NULL",
        params![id, to_i64(now)],
    )?;
    Ok(changed == 1)
}

/// The approval a person allowed with `scope_reason = scope`, which covers more
/// than one action of `dispatch_id`.
pub(crate) fn find_dispatch_grant(
    conn: &Connection,
    dispatch_id: &str,
    scope: &str,
) -> StoreResult<Option<String>> {
    Ok(conn
        .query_row(
            "SELECT id FROM orch_approvals WHERE kind='worker' AND dispatch_id=?1 \
             AND scope_reason=?2 AND state='allowed' AND decided_by='human' LIMIT 1",
            params![dispatch_id, scope],
            |row| row.get(0),
        )
        .optional()?)
}

/// `pending -> deciding` claim for a company review approval (human owner).
pub(crate) fn claim_company_review_approval(
    conn: &Connection,
    id: &str,
    token: &str,
    now: SafeU64,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='deciding', decide_token=?2, decided_by='human', \
         decided_ms=?3 WHERE id=?1 AND kind='company_review' AND state='pending'",
        params![id, token, to_i64(now)],
    )?;
    Ok(changed == 1)
}

/// Releases a company review claim back to `pending` on an internal failure
/// before any work state changed.
pub(crate) fn release_company_review_claim(
    conn: &Connection,
    id: &str,
    token: &str,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='pending', decide_token=NULL, decided_by=NULL, \
         decided_ms=NULL WHERE id=?1 AND kind='company_review' AND state='deciding' \
         AND decide_token=?2",
        params![id, token],
    )?;
    Ok(changed == 1)
}

/// `deciding -> allowed|denied` finalize for a company review approval; the
/// row keeps its decided history instead of being deleted.
pub(crate) fn finalize_company_review_claim(
    conn: &Connection,
    id: &str,
    token: &str,
    state: &str,
    decision_reason: Option<&str>,
    now: SafeU64,
) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state=?3, decision_reason=?4, decided_ms=?5 \
         WHERE id=?1 AND kind='company_review' AND state='deciding' AND decide_token=?2",
        params![id, token, state, decision_reason, to_i64(now)],
    )?;
    Ok(changed == 1)
}

/// Returns company-review approvals left in `deciding` by a host crash
/// during a decision to `pending` so the owner can decide again on startup.
pub(crate) fn recover_company_review_claims(conn: &Connection) -> StoreResult<usize> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='pending', decide_token=NULL, decided_by=NULL, \
         decided_ms=NULL WHERE kind='company_review' AND state='deciding'",
        [],
    )?;
    Ok(changed)
}

// -- orch/update change log (PH14, internal) --------------------------------

/// Drops the whole change log (host startup: rows from a previous process are
/// not replayed; the desktop resyncs with the read RPCs).
pub(crate) fn clear_orch_changes(conn: &Connection) -> StoreResult<()> {
    conn.execute("DELETE FROM orch_changes", [])?;
    Ok(())
}

/// Rows appended after `after_seq`, in sequence order: `(seq, kind, row_id)`.
pub(crate) fn fetch_orch_changes_after(
    conn: &Connection,
    after_seq: i64,
) -> StoreResult<Vec<(i64, String, String)>> {
    let mut stmt =
        conn.prepare("SELECT seq, kind, row_id FROM orch_changes WHERE seq > ?1 ORDER BY seq")?;
    let rows = stmt.query_map(params![after_seq], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Deletes the emitted rows so the change log stays bounded.
pub(crate) fn delete_orch_changes_through(conn: &Connection, seq: i64) -> StoreResult<()> {
    conn.execute("DELETE FROM orch_changes WHERE seq <= ?1", params![seq])?;
    Ok(())
}

/// Newest worker log sequence in the table (the outbox starts after it, so
/// lines from a previous host process are not re-announced).
pub(crate) fn max_worker_log_seq(conn: &Connection) -> StoreResult<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM orch_worker_logs",
        [],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

/// Worker log lines appended after `after_seq`, in sequence order.
pub(crate) fn fetch_worker_log_notices_after(
    conn: &Connection,
    after_seq: i64,
) -> StoreResult<Vec<(i64, WorkerLogNotice)>> {
    let mut stmt = conn.prepare(
        "SELECT seq, worker_id, run_id, at_ms, text FROM orch_worker_logs \
         WHERE seq > ?1 ORDER BY seq",
    )?;
    let rows = stmt.query_map(params![after_seq], |row| {
        let seq: i64 = row.get(0)?;
        let worker_id: String = row.get(1)?;
        let run_id: String = row.get(2)?;
        let at_ms: i64 = row.get(3)?;
        let text: String = row.get(4)?;
        Ok((
            seq,
            WorkerLogNotice {
                run_id: OrchRunId::from(run_id),
                worker_id: OrchDispatchId::from(worker_id),
                entry: OrchLogEntry {
                    at_ms: SafeU64::new(to_u64(at_ms)),
                    text,
                },
            },
        ))
    })?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

#[cfg(test)]
pub(crate) fn count_orch_changes(conn: &Connection) -> StoreResult<i64> {
    conn.query_row("SELECT COUNT(*) FROM orch_changes", [], |row| row.get(0))
        .map_err(Into::into)
}

/// Bumps `orch_runs.updated_ms` on `conn` (the caller owns the transaction).
pub(crate) fn touch_orch_run_row(
    conn: &Connection,
    run_id: &OrchRunId,
    now_ms: SafeU64,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_runs SET updated_ms=?2 WHERE id=?1",
        params![run_id.as_str(), to_i64(now_ms)],
    )?;
    Ok(())
}

pub(crate) fn insert_orch_message_row(conn: &Connection, message: &OrchMessage) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_messages (id, run_id, dispatch_id, kind, from_agent, \
         to_target, subject, body, thread_id, created_ms, delivered_ms, \
         acknowledged_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        params![
            message.id.as_str(),
            message.run_id.as_str(),
            message.dispatch_id.as_ref().map(OrchDispatchId::as_str),
            bare(&message.kind),
            message.r#from.as_str(),
            message.to.as_str(),
            message.subject.as_str(),
            message.body.as_str(),
            message.thread_id.as_deref(),
            to_i64(message.created_ms),
            message.delivered_ms.map(to_i64),
            message.acknowledged_ms.map(to_i64),
        ],
    )?;
    Ok(())
}

pub(crate) fn insert_orch_recipient_row(
    conn: &Connection,
    message_id: &OrchMessageId,
    mailbox: &str,
) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_message_recipients (message_id, mailbox) VALUES (?1, ?2)",
        params![message_id.as_str(), mailbox],
    )?;
    Ok(())
}

pub(crate) fn insert_orch_delivery_row(
    conn: &Connection,
    delivery: &OrchDeliveryRow,
) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_deliveries (batch_id, message_id, mailbox, delivered_ms, \
         acknowledged_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            delivery.batch_id.as_str(),
            delivery.message_id.as_str(),
            delivery.mailbox.as_str(),
            to_i64(delivery.delivered_ms),
            delivery.acknowledged_ms.map(to_i64),
        ],
    )?;
    Ok(())
}

pub(crate) fn fetch_orch_receipt(
    conn: &Connection,
    run_id: &OrchRunId,
    method: &str,
    request_id: &str,
) -> StoreResult<Option<OrchReceipt>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RECEIPT_COLUMNS} FROM orch_receipts \
         WHERE run_id=?1 AND method=?2 AND request_id=?3"
    ))?;
    stmt.query_row(
        params![run_id.as_str(), method, request_id],
        receipt_from_row,
    )
    .optional()
    .map_err(Into::into)
}

pub(crate) fn insert_orch_receipt_row(conn: &Connection, receipt: &OrchReceipt) -> StoreResult<()> {
    conn.execute(
        "INSERT INTO orch_receipts (method, request_id, run_id, payload_hash, \
         result_json, created_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            receipt.method.as_str(),
            receipt.request_id.as_str(),
            receipt.run_id.as_str(),
            receipt.payload_hash.as_str(),
            receipt.result_json.as_str(),
            to_i64(receipt.created_ms),
        ],
    )?;
    Ok(())
}

/// Messages waiting for `mailbox`: recipients without an acknowledged
/// delivery row, in monotonic insertion order (`orch_messages.rowid`), so
/// two messages with the same `created_ms` keep their send order.
pub(crate) fn pending_for_mailbox(
    conn: &Connection,
    mailbox: &str,
    limit: Option<usize>,
) -> StoreResult<Vec<OrchMessage>> {
    let mut messages = Vec::new();
    match limit {
        Some(limit) => {
            let sql = "SELECT m.* FROM orch_message_recipients r \
                 JOIN orch_messages m ON m.id = r.message_id \
                 WHERE r.mailbox = ?1 AND NOT EXISTS (SELECT 1 FROM orch_deliveries d \
                   WHERE d.mailbox = ?1 AND d.message_id = r.message_id \
                     AND d.acknowledged_ms IS NOT NULL) \
                 ORDER BY m.rowid LIMIT ?2";
            let mut stmt = conn.prepare(sql)?;
            let limit = u64::try_from(limit).unwrap_or(u64::MAX);
            let rows = stmt.query_map(
                params![mailbox, to_i64(SafeU64::saturating(limit))],
                message_from_row,
            )?;
            for row in rows {
                messages.push(row?);
            }
        }
        None => {
            let sql = "SELECT m.* FROM orch_message_recipients r \
                 JOIN orch_messages m ON m.id = r.message_id \
                 WHERE r.mailbox = ?1 AND NOT EXISTS (SELECT 1 FROM orch_deliveries d \
                   WHERE d.mailbox = ?1 AND d.message_id = r.message_id \
                     AND d.acknowledged_ms IS NOT NULL) \
                 ORDER BY m.rowid";
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(params![mailbox], message_from_row)?;
            for row in rows {
                messages.push(row?);
            }
        }
    }
    Ok(messages)
}

/// The mailbox's open (unacknowledged) batch, if any, with its messages in
/// FIFO order.
pub(crate) fn open_batch_for(
    conn: &Connection,
    mailbox: &str,
) -> StoreResult<Option<(String, Vec<OrchMessage>)>> {
    let batch_id: Option<String> = conn
        .query_row(
            "SELECT batch_id FROM orch_deliveries \
             WHERE mailbox=?1 AND acknowledged_ms IS NULL ORDER BY rowid LIMIT 1",
            params![mailbox],
            |row| row.get(0),
        )
        .optional()?;
    let Some(batch_id) = batch_id else {
        return Ok(None);
    };
    let messages = batch_messages_for(conn, mailbox, &batch_id)?;
    Ok(Some((batch_id, messages)))
}

pub(crate) fn batch_messages_for(
    conn: &Connection,
    mailbox: &str,
    batch_id: &str,
) -> StoreResult<Vec<OrchMessage>> {
    let mut stmt = conn.prepare(
        "SELECT m.* FROM orch_deliveries d JOIN orch_messages m ON m.id = d.message_id \
         WHERE d.mailbox=?1 AND d.batch_id=?2 ORDER BY m.rowid",
    )?;
    let rows = stmt.query_map(params![mailbox, batch_id], message_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Marks every row of `(mailbox, batch_id)` acknowledged, keeping the first
/// acknowledgement timestamp; returns the number of rows in the batch.
pub(crate) fn ack_batch_rows(
    conn: &Connection,
    mailbox: &str,
    batch_id: &str,
    acknowledged_ms: SafeU64,
) -> StoreResult<usize> {
    conn.execute(
        "UPDATE orch_deliveries SET acknowledged_ms = COALESCE(acknowledged_ms, ?3) \
         WHERE mailbox=?1 AND batch_id=?2",
        params![mailbox, batch_id, to_i64(acknowledged_ms)],
    )?;
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM orch_deliveries WHERE mailbox=?1 AND batch_id=?2",
        params![mailbox, batch_id],
        |row| row.get(0),
    )?;
    Ok(usize::try_from(to_u64(count)).unwrap_or(usize::MAX))
}

/// Recomputes the derived `delivered_ms` / `acknowledged_ms` on
/// `orch_messages` from `orch_deliveries` (the single source of truth):
/// `delivered_ms` is the first delivery and `acknowledged_ms` exists only
/// once every recipient acknowledged.
pub(crate) fn recompute_message_times(
    conn: &Connection,
    message_id: &OrchMessageId,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_messages SET \
           delivered_ms = (SELECT MIN(delivered_ms) FROM orch_deliveries WHERE message_id = ?1), \
           acknowledged_ms = CASE \
             WHEN EXISTS (SELECT 1 FROM orch_deliveries WHERE message_id = ?1) \
              AND NOT EXISTS (SELECT 1 FROM orch_message_recipients r \
                WHERE r.message_id = ?1 AND NOT EXISTS (SELECT 1 FROM orch_deliveries d \
                  WHERE d.message_id = ?1 AND d.mailbox = r.mailbox \
                    AND d.acknowledged_ms IS NOT NULL)) \
             THEN (SELECT MAX(acknowledged_ms) FROM orch_deliveries WHERE message_id = ?1) \
             ELSE NULL END \
         WHERE id = ?1",
        params![message_id.as_str()],
    )?;
    Ok(())
}

// -- CRUD ------------------------------------------------------------------

impl WorkStore {
    // -- runs --------------------------------------------------------------

    pub fn insert_orch_run(&self, run: &OrchRun) -> StoreResult<()> {
        self.with_conn(|conn| insert_orch_run_row(conn, run))
    }

    pub fn get_orch_run(&self, id: &OrchRunId) -> StoreResult<Option<OrchRun>> {
        self.with_conn(|conn| fetch_orch_run(conn, id))
    }

    pub fn list_orch_runs(&self) -> StoreResult<Vec<OrchRun>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM orch_runs ORDER BY created_ms, id"
            ))?;
            let rows = stmt.query_map([], run_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }

    /// Runs that still have something to do: no task yet, or a task that is
    /// not completed. Finished runs pile up, so callers that look often use
    /// this instead of [`Self::list_orch_runs`].
    pub fn list_open_orch_runs(&self) -> StoreResult<Vec<OrchRun>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RUN_COLUMNS} FROM orch_runs WHERE \
                 NOT EXISTS (SELECT 1 FROM orch_tasks WHERE run_id = orch_runs.id) \
                 OR EXISTS (SELECT 1 FROM orch_tasks WHERE run_id = orch_runs.id \
                 AND state <> 'completed') ORDER BY created_ms, id"
            ))?;
            let rows = stmt.query_map([], run_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }

    // -- tasks -------------------------------------------------------------

    pub fn insert_orch_task(&self, task: &OrchTask) -> StoreResult<()> {
        self.with_conn(|conn| insert_orch_task_row(conn, task))
    }

    pub fn get_orch_task(&self, id: &OrchTaskId) -> StoreResult<Option<OrchTask>> {
        self.with_conn(|conn| fetch_orch_task(conn, id))
    }

    pub fn list_orch_tasks(
        &self,
        run_id: &OrchRunId,
        state: Option<OrchTaskState>,
    ) -> StoreResult<Vec<OrchTask>> {
        self.with_conn(|conn| fetch_orch_tasks(conn, run_id, state))
    }

    // -- dispatches + workers ---------------------------------------------

    /// Inserts the dispatch row and its worker row in one transaction.
    pub fn insert_orch_dispatch(&self, dispatch: &OrchDispatch) -> StoreResult<()> {
        self.with_conn(|conn| {
            let tx = conn.unchecked_transaction()?;
            insert_orch_dispatch_row(&tx, dispatch)?;
            tx.commit()?;
            Ok(())
        })
    }

    pub fn get_orch_dispatch(&self, id: &OrchDispatchId) -> StoreResult<Option<OrchDispatch>> {
        self.with_conn(|conn| fetch_orch_dispatch(conn, id))
    }

    pub fn list_orch_dispatches(&self, run_id: &OrchRunId) -> StoreResult<Vec<OrchDispatch>> {
        self.with_conn(|conn| fetch_orch_dispatches(conn, run_id))
    }

    /// All `pending` dispatches (worker queue FIFO by `rowid`, PH10).
    pub fn list_pending_orch_dispatches(&self) -> StoreResult<Vec<OrchDispatch>> {
        self.with_conn(fetch_pending_orch_dispatches)
    }

    pub fn get_orch_worker(&self, dispatch_id: &OrchDispatchId) -> StoreResult<Option<OrchWorker>> {
        self.with_conn(|conn| fetch_orch_worker(conn, dispatch_id))
    }

    // -- messages + deliveries --------------------------------------------

    pub fn insert_orch_message(&self, message: &OrchMessage) -> StoreResult<()> {
        self.with_conn(|conn| insert_orch_message_row(conn, message))
    }

    pub fn get_orch_message(&self, id: &OrchMessageId) -> StoreResult<Option<OrchMessage>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {MESSAGE_COLUMNS} FROM orch_messages WHERE id=?1"
            ))?;
            stmt.query_row(params![id.as_str()], message_from_row)
                .optional()
                .map_err(Into::into)
        })
    }

    /// FIFO by monotonic insertion order (`orch_messages.rowid`), matching
    /// mailbox delivery order even when messages share `created_ms`
    /// (DES-ORCH-006, FIX-3). `unread_only` keeps messages not yet delivered
    /// or not yet acknowledged.
    pub fn list_orch_messages(
        &self,
        run_id: &OrchRunId,
        unread_only: bool,
    ) -> StoreResult<Vec<OrchMessage>> {
        self.with_conn(|conn| {
            let sql = if unread_only {
                format!(
                    "SELECT {MESSAGE_COLUMNS} FROM orch_messages WHERE run_id=?1 \
                     AND (delivered_ms IS NULL OR acknowledged_ms IS NULL) \
                     ORDER BY rowid"
                )
            } else {
                format!(
                    "SELECT {MESSAGE_COLUMNS} FROM orch_messages WHERE run_id=?1 \
                     ORDER BY rowid"
                )
            };
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![run_id.as_str()], message_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }

    pub fn insert_orch_delivery(&self, delivery: &OrchDeliveryRow) -> StoreResult<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO orch_deliveries (batch_id, message_id, mailbox, delivered_ms, \
                 acknowledged_ms) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    delivery.batch_id.as_str(),
                    delivery.message_id.as_str(),
                    delivery.mailbox.as_str(),
                    to_i64(delivery.delivered_ms),
                    delivery.acknowledged_ms.map(to_i64),
                ],
            )?;
            Ok(())
        })
    }

    pub fn list_orch_deliveries(&self, mailbox: &str) -> StoreResult<Vec<OrchDeliveryRow>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {DELIVERY_COLUMNS} FROM orch_deliveries WHERE mailbox=?1 \
                 ORDER BY delivered_ms, batch_id, message_id"
            ))?;
            let rows = stmt.query_map(params![mailbox], delivery_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }

    // -- gates -------------------------------------------------------------

    pub fn insert_orch_gate(&self, gate: &OrchGate) -> StoreResult<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO orch_gates (id, run_id, task_id, question, options, state, \
                 resolution, created_ms, resolved_ms) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    gate.id.as_str(),
                    gate.run_id.as_str(),
                    gate.task_id.as_str(),
                    gate.question.as_str(),
                    serde_json::to_string(&gate.options)?,
                    bare(&gate.state),
                    gate.resolution.as_deref(),
                    to_i64(gate.created_ms),
                    gate.resolved_ms.map(to_i64),
                ],
            )?;
            Ok(())
        })
    }

    pub fn get_orch_gate(&self, id: &OrchGateId) -> StoreResult<Option<OrchGate>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {GATE_COLUMNS} FROM orch_gates WHERE id=?1"
            ))?;
            stmt.query_row(params![id.as_str()], gate_from_row)
                .optional()
                .map_err(Into::into)
        })
    }

    pub fn list_orch_gates(&self, run_id: &OrchRunId) -> StoreResult<Vec<OrchGate>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {GATE_COLUMNS} FROM orch_gates WHERE run_id=?1 ORDER BY created_ms, id"
            ))?;
            let rows = stmt.query_map(params![run_id.as_str()], gate_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }

    // -- receipts ----------------------------------------------------------

    pub fn insert_orch_receipt(&self, receipt: &OrchReceipt) -> StoreResult<()> {
        self.with_conn(|conn| insert_orch_receipt_row(conn, receipt))
    }

    pub fn get_orch_receipt(
        &self,
        run_id: &OrchRunId,
        method: &str,
        request_id: &str,
    ) -> StoreResult<Option<OrchReceipt>> {
        self.with_conn(|conn| fetch_orch_receipt(conn, run_id, method, request_id))
    }

    pub fn list_orch_receipts(&self, run_id: &OrchRunId) -> StoreResult<Vec<OrchReceipt>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(&format!(
                "SELECT {RECEIPT_COLUMNS} FROM orch_receipts WHERE run_id=?1 \
                 ORDER BY created_ms, method, request_id"
            ))?;
            let rows = stmt.query_map(params![run_id.as_str()], receipt_from_row)?;
            rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
        })
    }
}

#[cfg(test)]
mod tests {
    use tempfile::tempdir;
    use windagent_orchestration_api::{
        OrchDispatchState, OrchGateState, OrchIsolation, OrchMessageKind, OrchWorkerState,
    };
    use windagent_types::{ModelId, ModelRef, ProviderId};

    use super::*;
    use crate::work::WorkStore;

    fn open_store() -> (WorkStore, tempfile::TempDir) {
        let dir = tempdir().unwrap();
        let store = WorkStore::open(&dir.path().join("scheduler.sqlite")).unwrap();
        (store, dir)
    }

    fn table_names(store: &WorkStore) -> Vec<String> {
        store
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type='table' AND name LIKE 'orch_%' \
                     ORDER BY name",
                )?;
                let names = stmt
                    .query_map([], |row| row.get::<_, String>(0))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(names)
            })
            .unwrap()
    }

    fn schema_snapshot(store: &WorkStore) -> Vec<(String, String, String)> {
        store
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT type, name, COALESCE(sql, '') FROM sqlite_master ORDER BY type, name",
                )?;
                let rows = stmt
                    .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap()
    }

    fn model() -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from("openrouter"),
            model_id: ModelId::from("flint"),
        }
    }

    fn sample_run() -> OrchRun {
        OrchRun {
            id: OrchRunId::from("run_1"),
            objective: "Ship orchestration".to_string(),
            coordinator_session_id: SessionId::from("sess-coord"),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_worker() -> OrchWorker {
        OrchWorker {
            agent: "acp:opencode".to_string(),
            model_ref: Some(model()),
            effort: Some("high".to_string()),
            kind: None,
            isolation: OrchIsolation::Worktree,
            worktree_id: Some("wt-1".to_string()),
            session_id: Some(SessionId::from("sess-worker")),
            state: OrchWorkerState::Ready,
            last_error: Some("none".to_string()),
        }
    }

    fn sample_task() -> OrchTask {
        OrchTask {
            id: OrchTaskId::from("task_1"),
            run_id: OrchRunId::from("run_1"),
            kind: Default::default(),
            parent_id: Some(OrchTaskId::from("task_0")),
            title: "Add protocol types".to_string(),
            spec: "Define the orch v3 surface".to_string(),
            deps: vec![OrchTaskId::from("task_0"), OrchTaskId::from("task_2")],
            state: OrchTaskState::Ready,
            result: Some("done".to_string()),
            note: Some("working".to_string()),
            attempt: SafeU64::new(2),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_dispatch() -> OrchDispatch {
        OrchDispatch {
            id: OrchDispatchId::from("disp_1"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            retry_of: Some(OrchDispatchId::from("disp_0")),
            state: OrchDispatchState::Dispatched,
            worker: sample_worker(),
            depth: SafeU64::new(1),
            outcome: Some(OrchOutcome::Succeeded),
            summary: Some("all tests pass".to_string()),
            files_modified: vec!["crates/protocol/src/v3/orch.rs".to_string()],
            changeset_id: Some(ChangeSetId::from("cs-1")),
            created_ms: SafeU64::new(1_700_000_000_000),
            updated_ms: SafeU64::new(1_700_000_001_000),
        }
    }

    fn sample_message() -> OrchMessage {
        OrchMessage {
            id: OrchMessageId::from("msg_1"),
            run_id: OrchRunId::from("run_1"),
            dispatch_id: Some(OrchDispatchId::from("disp_1")),
            kind: OrchMessageKind::WorkerDone,
            r#from: "agent:internal".to_string(),
            to: "run:run_1".to_string(),
            subject: "Task done".to_string(),
            body: "Finished task_1".to_string(),
            thread_id: Some("thread-1".to_string()),
            created_ms: SafeU64::new(1_700_000_000_000),
            delivered_ms: Some(SafeU64::new(1_700_000_000_500)),
            acknowledged_ms: Some(SafeU64::new(1_700_000_000_800)),
        }
    }

    fn sample_gate() -> OrchGate {
        OrchGate {
            id: OrchGateId::from("gate_1"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            question: "Which branch?".to_string(),
            options: vec!["main".to_string(), "feature".to_string()],
            state: OrchGateState::Resolved,
            resolution: Some("main".to_string()),
            created_ms: SafeU64::new(1_700_000_000_000),
            resolved_ms: Some(SafeU64::new(1_700_000_001_000)),
        }
    }

    fn sample_delivery() -> OrchDeliveryRow {
        OrchDeliveryRow {
            batch_id: "batch_1".to_string(),
            message_id: OrchMessageId::from("msg_1"),
            mailbox: "run:run_1".to_string(),
            delivered_ms: SafeU64::new(1_700_000_000_500),
            acknowledged_ms: None,
        }
    }

    fn sample_receipt() -> OrchReceipt {
        OrchReceipt {
            method: "orch/worker.stop".to_string(),
            request_id: "req-1".to_string(),
            run_id: OrchRunId::from("run_1"),
            payload_hash: "a".repeat(64),
            result_json: r#"{"dispatch":{"id":"disp_1"}}"#.to_string(),
            created_ms: SafeU64::new(1_700_000_000_000),
        }
    }

    #[test]
    fn pre_ph03_database_gains_orch_tables_and_keeps_old_rows() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE schedules (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, enabled INTEGER NOT NULL,
                    paused INTEGER NOT NULL, trigger_kind TEXT NOT NULL,
                    trigger_params TEXT NOT NULL, workspace_id TEXT NOT NULL,
                    prompt TEXT NOT NULL, model_ref TEXT, mode TEXT NOT NULL,
                    isolation TEXT NOT NULL, delegate_agents TEXT NOT NULL,
                    mcp_servers TEXT NOT NULL, per_run_max_turns INTEGER,
                    per_run_max_tokens INTEGER, per_run_timeout_secs INTEGER,
                    next_run_at_ms INTEGER, last_run_at_ms INTEGER, last_outcome TEXT,
                    run_count INTEGER NOT NULL, skipped_count INTEGER NOT NULL,
                    created_at_ms INTEGER NOT NULL, updated_at_ms INTEGER NOT NULL
                );
                INSERT INTO schedules VALUES (
                    'sched-old','old',1,0,'every',
                    '{\"type\":\"every\",\"every_seconds\":60}','ws-1','legacy',NULL,
                    'normal','worktree','[]','[]',NULL,NULL,NULL,NULL,NULL,NULL,0,0,1,1
                );
                CREATE TABLE company_departments (
                    id TEXT PRIMARY KEY, name TEXT NOT NULL, parent_id TEXT,
                    path TEXT NOT NULL, enabled INTEGER NOT NULL
                );
                INSERT INTO company_departments VALUES ('dept-old','Old',NULL,'/old',1);",
            )
            .unwrap();
        }

        let store = WorkStore::open(&path).unwrap();
        assert_eq!(
            table_names(&store),
            vec![
                "orch_approvals",
                "orch_attention_items",
                "orch_changes",
                "orch_company_runs",
                "orch_company_task_meta",
                "orch_deliveries",
                "orch_dispatches",
                "orch_gates",
                "orch_message_recipients",
                "orch_messages",
                "orch_receipts",
                "orch_runs",
                "orch_tasks",
                "orch_trigger_events",
                "orch_trigger_runs",
                "orch_trigger_state",
                "orch_triggers",
                "orch_worker_logs",
                "orch_worker_tokens",
                "orch_workers",
            ]
        );
        let old_schedule = store
            .schedules()
            .get(&windagent_types::ScheduleId::new("sched-old"))
            .unwrap()
            .expect("pre-PH03 schedule survives");
        assert_eq!(old_schedule.name, "old");
        let old_department: String = store
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT name FROM company_departments WHERE id='dept-old'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(old_department, "Old");
        let before = schema_snapshot(&store);
        drop(store);

        // Reopening is idempotent: no schema change and the old row is intact.
        let reopened = WorkStore::open(&path).unwrap();
        assert_eq!(schema_snapshot(&reopened), before);
        assert!(
            reopened
                .schedules()
                .get(&windagent_types::ScheduleId::new("sched-old"))
                .unwrap()
                .is_some()
        );
        // Thirteen orch_* tables from PH01–PH11 (the original nine,
        // orch_changes, orch_worker_tokens and orch_approvals) plus the four
        // PH20 trigger tables, orch_attention_items, the PH22 company mapping
        // tables and orch_worker_logs.
        assert_eq!(table_names(&reopened).len(), 20);
    }

    #[test]
    fn a_pre_control_workers_table_gains_columns_and_log_table() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE orch_workers (
                    dispatch_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    agent TEXT NOT NULL,
                    model_ref TEXT,
                    effort TEXT,
                    kind TEXT,
                    isolation TEXT NOT NULL,
                    worktree_id TEXT,
                    session_id TEXT,
                    state TEXT NOT NULL,
                    last_error TEXT
                );
                INSERT INTO orch_workers (dispatch_id, run_id, agent, isolation, state)
                VALUES ('disp_old', 'run_old', 'internal', 'shared', 'ready');",
            )
            .unwrap();
        }
        let store = WorkStore::open(&path).unwrap();
        let columns: Vec<String> = store
            .with_conn(|conn| {
                let mut stmt = conn.prepare("PRAGMA table_info(orch_workers)")?;
                let rows = stmt
                    .query_map([], |row| row.get::<_, String>(1))?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();
        for column in [
            "paused_ms",
            "started_ms",
            "finished_ms",
            "activity",
            "stop_cause",
        ] {
            assert!(
                columns.iter().any(|name| name == column),
                "missing column {column}"
            );
        }
        let old_id = OrchDispatchId::from("disp_old");
        let meta = store
            .with_conn(|conn| fetch_orch_worker_meta(conn, &old_id))
            .unwrap()
            .expect("old worker row survives");
        assert_eq!(meta, OrchWorkerMeta::default());
        let worker = store.get_orch_worker(&old_id).unwrap().unwrap();
        assert_eq!(worker.state, OrchWorkerState::Ready);
        drop(store);

        // Reopening the migrated DB changes nothing.
        let reopened = WorkStore::open(&path).unwrap();
        let logs: i64 = reopened
            .with_conn(|conn| {
                Ok(conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master \
                     WHERE type='table' AND name='orch_worker_logs'",
                    [],
                    |row| row.get(0),
                )?)
            })
            .unwrap();
        assert_eq!(logs, 1);
        let meta = reopened
            .with_conn(|conn| fetch_orch_worker_meta(conn, &old_id))
            .unwrap()
            .expect("old worker row survives reopen");
        assert_eq!(meta, OrchWorkerMeta::default());
    }

    #[test]
    fn a_workers_table_without_kind_gains_the_column() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        let store = WorkStore::open(&path).unwrap();
        store
            .with_conn(|conn| {
                conn.execute_batch(
                    "PRAGMA foreign_keys=OFF;
                     ALTER TABLE orch_workers DROP COLUMN kind;
                     INSERT INTO orch_workers (dispatch_id, run_id, agent, isolation, state)
                     VALUES ('disp_old','run_old','internal','shared','starting');",
                )?;
                Ok(())
            })
            .unwrap();
        drop(store);

        let reopened = WorkStore::open(&path).unwrap();
        let worker = reopened
            .with_conn(|conn| fetch_orch_worker(conn, &OrchDispatchId::from("disp_old")))
            .unwrap()
            .expect("old worker row");
        assert_eq!(worker.kind, None);
    }

    #[test]
    fn check_constraints_reject_unknown_states() {
        let (store, _dir) = open_store();
        for sql in [
            "INSERT INTO orch_tasks (id, run_id, title, spec, state, attempt, created_ms, updated_ms) \
             VALUES ('task_x','run_x','t','s','bogus',0,1,1)",
            "INSERT INTO orch_dispatches (id, run_id, task_id, state, depth, files_modified, \
             created_ms, updated_ms) VALUES ('disp_x','run_x','task_x','bogus',0,'[]',1,1)",
            "INSERT INTO orch_dispatches (id, run_id, task_id, state, depth, outcome, \
             files_modified, created_ms, updated_ms) \
             VALUES ('disp_x','run_x','task_x','pending',0,'bogus','[]',1,1)",
            "INSERT INTO orch_workers (dispatch_id, run_id, agent, isolation, state) \
             VALUES ('disp_x','run_x','internal','shared','bogus')",
            "INSERT INTO orch_workers (dispatch_id, run_id, agent, isolation, state) \
             VALUES ('disp_x','run_x','internal','bogus','ready')",
            "INSERT INTO orch_gates (id, run_id, task_id, question, options, state, created_ms) \
             VALUES ('gate_x','run_x','task_x','q','[]','bogus',1)",
            "INSERT INTO orch_messages (id, run_id, kind, from_agent, to_target, subject, body, \
             created_ms) VALUES ('msg_x','run_x','bogus','coordinator','run:run_x','s','b',1)",
        ] {
            let result = store.with_conn(|conn| {
                conn.execute(sql, [])?;
                Ok(())
            });
            assert!(result.is_err(), "CHECK must reject: {sql}");
        }
    }

    #[test]
    fn every_documented_state_is_accepted_by_check_constraints() {
        let (store, _dir) = open_store();
        store.insert_orch_run(&sample_run()).unwrap();
        for (index, state) in [
            OrchTaskState::Pending,
            OrchTaskState::Ready,
            OrchTaskState::Dispatched,
            OrchTaskState::Completed,
            OrchTaskState::Failed,
            OrchTaskState::Blocked,
        ]
        .into_iter()
        .enumerate()
        {
            let mut task = sample_task();
            task.id = OrchTaskId::from(format!("task_state_{index}"));
            task.state = state;
            store.insert_orch_task(&task).unwrap();
            assert_eq!(store.get_orch_task(&task.id).unwrap().unwrap().state, state);
        }
        for (index, state) in [
            OrchDispatchState::Pending,
            OrchDispatchState::Dispatched,
            OrchDispatchState::Completed,
            OrchDispatchState::Failed,
            OrchDispatchState::CircuitBroken,
        ]
        .into_iter()
        .enumerate()
        {
            for (outcome_index, outcome) in [OrchOutcome::Succeeded, OrchOutcome::Failed]
                .into_iter()
                .enumerate()
            {
                let mut dispatch = sample_dispatch();
                dispatch.id = OrchDispatchId::from(format!("disp_state_{index}_{outcome_index}"));
                dispatch.state = state;
                dispatch.outcome = Some(outcome);
                store.insert_orch_dispatch(&dispatch).unwrap();
                let stored = store.get_orch_dispatch(&dispatch.id).unwrap().unwrap();
                assert_eq!(stored.state, state);
                assert_eq!(stored.outcome, Some(outcome));
            }
        }
        for (index, state) in [
            OrchWorkerState::Starting,
            OrchWorkerState::Ready,
            OrchWorkerState::StartUnknown,
            OrchWorkerState::Stopping,
            OrchWorkerState::StopUnknown,
            OrchWorkerState::Succeeded,
            OrchWorkerState::Failed,
            OrchWorkerState::Stopped,
            OrchWorkerState::Abandoned,
        ]
        .into_iter()
        .enumerate()
        {
            for (isolation_index, isolation) in [OrchIsolation::Shared, OrchIsolation::Worktree]
                .into_iter()
                .enumerate()
            {
                let mut dispatch = sample_dispatch();
                dispatch.id =
                    OrchDispatchId::from(format!("disp_worker_{index}_{isolation_index}"));
                dispatch.worker.state = state;
                dispatch.worker.isolation = isolation;
                store.insert_orch_dispatch(&dispatch).unwrap();
                let stored = store.get_orch_worker(&dispatch.id).unwrap().unwrap();
                assert_eq!(stored.state, state);
                assert_eq!(stored.isolation, isolation);
            }
        }
        for (index, kind) in [
            OrchMessageKind::WorkerDone,
            OrchMessageKind::Question,
            OrchMessageKind::Answer,
            OrchMessageKind::Escalation,
            OrchMessageKind::Status,
            OrchMessageKind::Gate,
            OrchMessageKind::Stuck,
            OrchMessageKind::Approval,
        ]
        .into_iter()
        .enumerate()
        {
            let mut message = sample_message();
            message.id = OrchMessageId::from(format!("msg_kind_{index}"));
            message.kind = kind;
            store.insert_orch_message(&message).unwrap();
            assert_eq!(
                store.get_orch_message(&message.id).unwrap().unwrap().kind,
                kind
            );
        }
        for (index, state) in [
            OrchGateState::Pending,
            OrchGateState::Resolved,
            OrchGateState::Timeout,
        ]
        .into_iter()
        .enumerate()
        {
            let mut gate = sample_gate();
            gate.id = OrchGateId::from(format!("gate_state_{index}"));
            gate.state = state;
            store.insert_orch_gate(&gate).unwrap();
            assert_eq!(store.get_orch_gate(&gate.id).unwrap().unwrap().state, state);
        }
    }

    #[test]
    fn pre_plan_order_tasks_gain_schema_order_from_insertion_order() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE orch_runs (
                    id TEXT PRIMARY KEY, objective TEXT NOT NULL,
                    coordinator_session_id TEXT NOT NULL, created_ms INTEGER NOT NULL,
                    updated_ms INTEGER NOT NULL
                );
                INSERT INTO orch_runs VALUES ('run_old', 'old', 'sess', 1, 1);
                CREATE TABLE orch_tasks (
                    id TEXT PRIMARY KEY, run_id TEXT NOT NULL, parent_id TEXT,
                    title TEXT NOT NULL, spec TEXT NOT NULL,
                    deps_json TEXT NOT NULL DEFAULT '[]', state TEXT NOT NULL,
                    result TEXT, note TEXT, attempt INTEGER NOT NULL DEFAULT 0,
                    created_ms INTEGER NOT NULL, updated_ms INTEGER NOT NULL
                );
                INSERT INTO orch_tasks (id, run_id, title, spec, state, created_ms, updated_ms)
                VALUES ('task_z', 'run_old', 'Z', 'z', 'ready', 5, 5),
                       ('task_a', 'run_old', 'A', 'a', 'ready', 5, 5);",
            )
            .unwrap();
        }
        let store = WorkStore::open(&path).unwrap();
        let ids = |store: &WorkStore| -> Vec<String> {
            store
                .list_orch_tasks(&OrchRunId::from("run_old"), None)
                .unwrap()
                .into_iter()
                .map(|task| task.id.as_str().to_string())
                .collect()
        };
        assert_eq!(ids(&store), vec!["task_z", "task_a"]);
        let mut later = sample_task();
        later.id = OrchTaskId::from("task_m");
        later.run_id = OrchRunId::from("run_old");
        store.insert_orch_task(&later).unwrap();
        assert_eq!(ids(&store), vec!["task_z", "task_a", "task_m"]);
    }

    #[test]
    fn orch_runs_round_trip_and_list_in_creation_order() {
        let (store, _dir) = open_store();
        let run = sample_run();
        store.insert_orch_run(&run).unwrap();
        assert_eq!(store.get_orch_run(&run.id).unwrap(), Some(run.clone()));

        let mut later = sample_run();
        later.id = OrchRunId::from("run_2");
        later.objective = "Second".to_string();
        later.created_ms = SafeU64::new(1_700_000_002_000);
        store.insert_orch_run(&later).unwrap();

        let mut earlier = sample_run();
        earlier.id = OrchRunId::from("run_0");
        earlier.created_ms = SafeU64::new(1_699_999_999_000);
        store.insert_orch_run(&earlier).unwrap();

        let runs = store.list_orch_runs().unwrap();
        assert_eq!(
            runs.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            vec!["run_0", "run_1", "run_2"]
        );
        assert_eq!(runs[1], run);
        assert_eq!(
            store.get_orch_run(&OrchRunId::from("run_missing")).unwrap(),
            None
        );
    }

    #[test]
    fn orch_tasks_round_trip_with_deps_and_filter_by_run_and_state() {
        let (store, _dir) = open_store();
        let task = sample_task();
        store.insert_orch_task(&task).unwrap();
        assert_eq!(store.get_orch_task(&task.id).unwrap(), Some(task.clone()));

        // Minimal task: every optional column NULL and no deps.
        let minimal = OrchTask {
            id: OrchTaskId::from("task_min"),
            run_id: OrchRunId::from("run_1"),
            kind: Default::default(),
            parent_id: None,
            title: "Minimal".to_string(),
            spec: "No optional fields".to_string(),
            deps: Vec::new(),
            state: OrchTaskState::Pending,
            result: None,
            note: None,
            attempt: SafeU64::new(0),
            created_ms: SafeU64::new(1_700_000_000_100),
            updated_ms: SafeU64::new(1_700_000_000_200),
        };
        store.insert_orch_task(&minimal).unwrap();
        assert_eq!(store.get_orch_task(&minimal.id).unwrap(), Some(minimal));

        let mut other_run = task.clone();
        other_run.id = OrchTaskId::from("task_other");
        other_run.run_id = OrchRunId::from("run_2");
        other_run.state = OrchTaskState::Completed;
        store.insert_orch_task(&other_run).unwrap();

        let all = store
            .list_orch_tasks(&OrchRunId::from("run_1"), None)
            .unwrap();
        assert_eq!(
            all.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            vec!["task_1", "task_min"]
        );
        assert_eq!(all[0], task);
        let ready = store
            .list_orch_tasks(&OrchRunId::from("run_1"), Some(OrchTaskState::Ready))
            .unwrap();
        assert_eq!(
            ready
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["task_1"]
        );
        let pending = store
            .list_orch_tasks(&OrchRunId::from("run_1"), Some(OrchTaskState::Pending))
            .unwrap();
        assert_eq!(
            pending
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["task_min"]
        );
        assert!(
            store
                .list_orch_tasks(&OrchRunId::from("run_1"), Some(OrchTaskState::Failed))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn orch_dispatches_and_workers_round_trip() {
        let (store, _dir) = open_store();
        let dispatch = sample_dispatch();
        store.insert_orch_dispatch(&dispatch).unwrap();
        assert_eq!(
            store.get_orch_dispatch(&dispatch.id).unwrap(),
            Some(dispatch.clone())
        );
        assert_eq!(
            store.get_orch_worker(&dispatch.id).unwrap(),
            Some(dispatch.worker.clone())
        );

        // Minimal dispatch: every optional column NULL.
        let minimal = OrchDispatch {
            id: OrchDispatchId::from("disp_min"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            retry_of: None,
            state: OrchDispatchState::Pending,
            worker: OrchWorker {
                agent: "internal".to_string(),
                model_ref: None,
                effort: None,
                kind: None,
                isolation: OrchIsolation::Shared,
                worktree_id: None,
                session_id: None,
                state: OrchWorkerState::Starting,
                last_error: None,
            },
            depth: SafeU64::new(0),
            outcome: None,
            summary: None,
            files_modified: Vec::new(),
            changeset_id: None,
            created_ms: SafeU64::new(1_700_000_000_100),
            updated_ms: SafeU64::new(1_700_000_000_200),
        };
        store.insert_orch_dispatch(&minimal).unwrap();
        assert_eq!(
            store.get_orch_dispatch(&minimal.id).unwrap(),
            Some(minimal.clone())
        );
        assert_eq!(
            store.get_orch_worker(&minimal.id).unwrap(),
            Some(minimal.worker)
        );

        let mut other_run = dispatch.clone();
        other_run.id = OrchDispatchId::from("disp_other");
        other_run.run_id = OrchRunId::from("run_2");
        store.insert_orch_dispatch(&other_run).unwrap();

        let dispatches = store
            .list_orch_dispatches(&OrchRunId::from("run_1"))
            .unwrap();
        assert_eq!(
            dispatches
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["disp_1", "disp_min"]
        );
        assert_eq!(dispatches[0], dispatch);
        assert_eq!(
            store
                .get_orch_dispatch(&OrchDispatchId::from("disp_missing"))
                .unwrap(),
            None
        );
    }

    #[test]
    fn orch_messages_round_trip_in_fifo_order_and_filter_unread() {
        let (store, _dir) = open_store();
        let message = sample_message();
        store.insert_orch_message(&message).unwrap();
        assert_eq!(
            store.get_orch_message(&message.id).unwrap(),
            Some(message.clone())
        );

        let minimal = OrchMessage {
            id: OrchMessageId::from("msg_min"),
            run_id: OrchRunId::from("run_1"),
            dispatch_id: None,
            kind: OrchMessageKind::Question,
            r#from: "agent:internal".to_string(),
            to: "run:run_1".to_string(),
            subject: "Need input".to_string(),
            body: "Which branch?".to_string(),
            thread_id: None,
            created_ms: SafeU64::new(1_700_000_000_000),
            delivered_ms: None,
            acknowledged_ms: None,
        };
        store.insert_orch_message(&minimal).unwrap();
        assert_eq!(
            store.get_orch_message(&minimal.id).unwrap(),
            Some(minimal.clone())
        );

        // FIFO by insertion order (rowid), even when created_ms ties.
        let mut acked = sample_message();
        acked.id = OrchMessageId::from("msg_0");
        acked.delivered_ms = Some(SafeU64::new(1_700_000_000_500));
        acked.acknowledged_ms = Some(SafeU64::new(1_700_000_000_800));
        store.insert_orch_message(&acked).unwrap();
        let mut later = sample_message();
        later.id = OrchMessageId::from("msg_later");
        later.created_ms = SafeU64::new(1_700_000_002_000);
        later.delivered_ms = None;
        later.acknowledged_ms = None;
        store.insert_orch_message(&later).unwrap();

        let all = store
            .list_orch_messages(&OrchRunId::from("run_1"), false)
            .unwrap();
        assert_eq!(
            all.iter().map(|item| item.id.as_str()).collect::<Vec<_>>(),
            vec!["msg_1", "msg_min", "msg_0", "msg_later"]
        );
        assert_eq!(all[0], message);

        // Unread = not delivered or not acknowledged.
        let unread = store
            .list_orch_messages(&OrchRunId::from("run_1"), true)
            .unwrap();
        assert_eq!(
            unread
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["msg_min", "msg_later"]
        );
        let mut delivered_unacked = sample_message();
        delivered_unacked.id = OrchMessageId::from("msg_unacked");
        delivered_unacked.acknowledged_ms = None;
        store.insert_orch_message(&delivered_unacked).unwrap();
        let unread = store
            .list_orch_messages(&OrchRunId::from("run_1"), true)
            .unwrap();
        assert!(unread.iter().any(|item| item.id.as_str() == "msg_unacked"));
        assert!(!unread.iter().any(|item| item.id.as_str() == "msg_1"));
    }

    #[test]
    fn orch_deliveries_round_trip_and_list_by_mailbox() {
        let (store, _dir) = open_store();
        let delivery = sample_delivery();
        store.insert_orch_delivery(&delivery).unwrap();
        assert_eq!(
            store.list_orch_deliveries("run:run_1").unwrap(),
            vec![delivery.clone()]
        );

        let mut acked = OrchDeliveryRow {
            batch_id: "batch_2".to_string(),
            message_id: OrchMessageId::from("msg_2"),
            mailbox: "run:run_1".to_string(),
            delivered_ms: SafeU64::new(1_700_000_000_600),
            acknowledged_ms: Some(SafeU64::new(1_700_000_000_900)),
        };
        store.insert_orch_delivery(&acked).unwrap();
        let other_box = OrchDeliveryRow {
            batch_id: "batch_1".to_string(),
            message_id: OrchMessageId::from("msg_3"),
            mailbox: "dispatch:disp_1".to_string(),
            delivered_ms: SafeU64::new(1_700_000_000_400),
            acknowledged_ms: None,
        };
        store.insert_orch_delivery(&other_box).unwrap();

        let run_box = store.list_orch_deliveries("run:run_1").unwrap();
        assert_eq!(run_box.len(), 2);
        assert_eq!(run_box[0], delivery);
        assert_eq!(run_box[1].acknowledged_ms, acked.acknowledged_ms);
        let dispatch_box = store.list_orch_deliveries("dispatch:disp_1").unwrap();
        assert_eq!(dispatch_box, vec![other_box]);

        acked.acknowledged_ms = None;
        store.insert_orch_delivery(&acked).unwrap_err();
    }

    #[test]
    fn orch_gates_round_trip() {
        let (store, _dir) = open_store();
        let gate = sample_gate();
        store.insert_orch_gate(&gate).unwrap();
        assert_eq!(store.get_orch_gate(&gate.id).unwrap(), Some(gate.clone()));

        let minimal = OrchGate {
            id: OrchGateId::from("gate_min"),
            run_id: OrchRunId::from("run_1"),
            task_id: OrchTaskId::from("task_1"),
            question: "Proceed?".to_string(),
            options: Vec::new(),
            state: OrchGateState::Pending,
            resolution: None,
            created_ms: SafeU64::new(1_700_000_000_500),
            resolved_ms: None,
        };
        store.insert_orch_gate(&minimal).unwrap();
        assert_eq!(
            store.get_orch_gate(&minimal.id).unwrap(),
            Some(minimal.clone())
        );

        let mut other_run = gate.clone();
        other_run.id = OrchGateId::from("gate_other");
        other_run.run_id = OrchRunId::from("run_2");
        store.insert_orch_gate(&other_run).unwrap();

        let gates = store.list_orch_gates(&OrchRunId::from("run_1")).unwrap();
        assert_eq!(
            gates
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["gate_1", "gate_min"]
        );
        assert_eq!(gates[0], gate);
    }

    #[test]
    fn orch_receipts_round_trip_by_key_and_by_run() {
        let (store, _dir) = open_store();
        let receipt = sample_receipt();
        store.insert_orch_receipt(&receipt).unwrap();
        assert_eq!(
            store
                .get_orch_receipt(&receipt.run_id, "orch/worker.stop", "req-1")
                .unwrap(),
            Some(receipt.clone())
        );
        assert_eq!(
            store
                .get_orch_receipt(&receipt.run_id, "orch/worker.stop", "req-2")
                .unwrap(),
            None
        );
        assert_eq!(
            store
                .get_orch_receipt(&receipt.run_id, "orch/worker.retry", "req-1")
                .unwrap(),
            None
        );

        let other = OrchReceipt {
            method: "orch/worker.retry".to_string(),
            request_id: "req-1".to_string(),
            run_id: OrchRunId::from("run_2"),
            payload_hash: "b".repeat(64),
            result_json: "{}".to_string(),
            created_ms: SafeU64::new(1_700_000_000_100),
        };
        store.insert_orch_receipt(&other).unwrap();
        // FIX-3: the receipt key is scoped by Run, so the same (method,
        // request_id) in another Run is a distinct receipt.
        let same_key_other_run = OrchReceipt {
            method: "orch/worker.stop".to_string(),
            request_id: "req-1".to_string(),
            run_id: OrchRunId::from("run_2"),
            payload_hash: "c".repeat(64),
            result_json: "{}".to_string(),
            created_ms: SafeU64::new(1_700_000_000_200),
        };
        store.insert_orch_receipt(&same_key_other_run).unwrap();
        // A duplicate within the same Run is still rejected by the primary key.
        let duplicate = OrchReceipt {
            payload_hash: "d".repeat(64),
            ..same_key_other_run.clone()
        };
        store.insert_orch_receipt(&duplicate).unwrap_err();

        assert_eq!(
            store.list_orch_receipts(&OrchRunId::from("run_1")).unwrap(),
            vec![receipt]
        );
        assert_eq!(
            store.list_orch_receipts(&OrchRunId::from("run_2")).unwrap(),
            vec![other, same_key_other_run]
        );
    }

    #[test]
    fn pre_fix3_receipts_table_is_rebuilt_with_run_scoped_key() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE orch_runs (
                    id TEXT PRIMARY KEY,
                    objective TEXT NOT NULL,
                    coordinator_session_id TEXT NOT NULL,
                    created_ms INTEGER NOT NULL,
                    updated_ms INTEGER NOT NULL
                );
                CREATE TABLE orch_receipts (
                    method TEXT NOT NULL,
                    request_id TEXT NOT NULL,
                    run_id TEXT NOT NULL REFERENCES orch_runs(id),
                    payload_hash TEXT NOT NULL,
                    result_json TEXT NOT NULL,
                    created_ms INTEGER NOT NULL,
                    PRIMARY KEY (method, request_id)
                );
                INSERT INTO orch_runs VALUES ('run_1', 'o', 'sess-1', 1, 1);
                INSERT INTO orch_runs VALUES ('run_2', 'o', 'sess-2', 1, 1);
                INSERT INTO orch_receipts VALUES ('orch/test', 'req-1', 'run_1', 'aa', '1', 100);",
            )
            .unwrap();
        }
        let store = WorkStore::open(&path).unwrap();
        let legacy = store
            .get_orch_receipt(&OrchRunId::from("run_1"), "orch/test", "req-1")
            .unwrap()
            .expect("legacy receipt preserved");
        assert_eq!(legacy.result_json, "1");
        store
            .insert_orch_receipt(&OrchReceipt {
                method: "orch/test".to_string(),
                request_id: "req-1".to_string(),
                run_id: OrchRunId::from("run_2"),
                payload_hash: "bb".to_string(),
                result_json: "2".to_string(),
                created_ms: SafeU64::new(200),
            })
            .unwrap();
        assert_eq!(
            store
                .get_orch_receipt(&OrchRunId::from("run_2"), "orch/test", "req-1")
                .unwrap()
                .unwrap()
                .result_json,
            "2"
        );
        drop(store);

        // Reopening is idempotent and keeps both rows.
        let reopened = WorkStore::open(&path).unwrap();
        assert!(
            reopened
                .get_orch_receipt(&OrchRunId::from("run_1"), "orch/test", "req-1")
                .unwrap()
                .is_some()
        );
        assert!(
            reopened
                .get_orch_receipt(&OrchRunId::from("run_2"), "orch/test", "req-1")
                .unwrap()
                .is_some()
        );
        let mut pk: Vec<(i64, String)> = reopened
            .with_conn(|conn| {
                let mut stmt = conn.prepare("PRAGMA table_info(orch_receipts)")?;
                let rows = stmt
                    .query_map([], |row| {
                        Ok((row.get::<_, i64>(5)?, row.get::<_, String>(1)?))
                    })?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            })
            .unwrap();
        pk.retain(|(order, _)| *order > 0);
        pk.sort_by_key(|(order, _)| *order);
        let names: Vec<&str> = pk.iter().map(|(_, name)| name.as_str()).collect();
        assert_eq!(names, vec!["run_id", "method", "request_id"]);
    }

    #[test]
    fn id_generators_use_documented_prefixes_and_are_unique() {
        assert!(new_orch_run_id().as_str().starts_with("run_"));
        assert!(new_orch_task_id().as_str().starts_with("task_"));
        assert!(new_orch_dispatch_id().as_str().starts_with("disp_"));
        assert!(new_orch_message_id().as_str().starts_with("msg_"));
        assert!(new_orch_gate_id().as_str().starts_with("gate_"));

        assert_ne!(new_orch_run_id(), new_orch_run_id());
        assert_ne!(new_orch_task_id(), new_orch_task_id());
        assert_ne!(new_orch_dispatch_id(), new_orch_dispatch_id());
        assert_ne!(new_orch_message_id(), new_orch_message_id());
        assert_ne!(new_orch_gate_id(), new_orch_gate_id());
    }

    #[test]
    fn orch_approvals_v2_rebuild_preserves_worker_rows_and_indexes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(
                "CREATE TABLE orch_approvals (
                    id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    task_id TEXT NOT NULL,
                    dispatch_id TEXT NOT NULL,
                    session_id TEXT,
                    workspace_id TEXT,
                    message_id TEXT NOT NULL,
                    action_key TEXT NOT NULL,
                    tool TEXT NOT NULL,
                    category TEXT NOT NULL,
                    reason TEXT NOT NULL,
                    details TEXT NOT NULL,
                    action_summary TEXT NOT NULL,
                    scope TEXT NOT NULL CHECK (scope IN ('coordinator', 'human_only')),
                    scope_reason TEXT,
                    judge_request_json TEXT,
                    state TEXT NOT NULL CHECK (state IN ('pending', 'deciding', 'allowed', 'denied', 'cancelled')),
                    decide_token TEXT,
                    decided_by TEXT CHECK (decided_by IS NULL OR decided_by IN ('coordinator', 'human', 'system')),
                    decision_reason TEXT,
                    judge_json TEXT,
                    created_ms INTEGER NOT NULL,
                    decided_ms INTEGER,
                    consumed_ms INTEGER
                );
                CREATE INDEX orch_approvals_dispatch_state ON orch_approvals(dispatch_id, state);
                CREATE INDEX orch_approvals_run_state ON orch_approvals(run_id, state);
                CREATE UNIQUE INDEX orch_approvals_pending_key
                    ON orch_approvals(dispatch_id, action_key) WHERE state IN ('pending', 'deciding');
                INSERT INTO orch_approvals VALUES (
                    'appr_old_pending', 'run_1', 'task_1', 'disp_1', 'sess-1', 'ws-1', 'msg_1',
                    'key-pending', 'write_file', 'write_file', 'needs permission', 'a.txt',
                    'Write a.txt', 'human_only', 'outside workspace', NULL, 'pending', NULL, NULL,
                    NULL, NULL, 100, NULL, NULL
                );
                INSERT INTO orch_approvals VALUES (
                    'appr_old_allowed', 'run_1', 'task_1', 'disp_1', 'sess-1', 'ws-1', 'msg_2',
                    'key-allowed', 'delete_file', 'delete', 'delete?', 'b.txt', 'Delete b.txt',
                    'coordinator', NULL, '{\"x\":1}', 'allowed', 'dec_tok', 'human', 'ok', NULL,
                    200, 250, 300
                );",
            )
            .unwrap();
        }
        let store = WorkStore::open(&path).unwrap();
        let pending = store
            .with_conn(|conn| fetch_orch_approval(conn, "appr_old_pending"))
            .unwrap()
            .expect("old pending worker row survives");
        assert_eq!(pending.kind, "worker");
        assert_eq!(pending.run_id, "run_1");
        assert_eq!(pending.task_id.as_deref(), Some("task_1"));
        assert_eq!(pending.dispatch_id.as_deref(), Some("disp_1"));
        assert_eq!(pending.message_id.as_deref(), Some("msg_1"));
        assert_eq!(pending.action_key, "key-pending");
        assert_eq!(pending.state, "pending");
        assert_eq!(pending.created_ms, SafeU64::new(100));
        assert!(pending.schedule_id.is_none());
        assert!(pending.review_of.is_none());
        assert!(pending.requested_by.is_none());

        let allowed = store
            .with_conn(|conn| fetch_orch_approval(conn, "appr_old_allowed"))
            .unwrap()
            .expect("old allowed worker row survives");
        assert_eq!(allowed.kind, "worker");
        assert_eq!(allowed.state, "allowed");
        assert_eq!(allowed.decide_token.as_deref(), Some("dec_tok"));
        assert_eq!(allowed.decided_by.as_deref(), Some("human"));
        assert_eq!(allowed.decision_reason.as_deref(), Some("ok"));
        assert_eq!(allowed.decided_ms, Some(SafeU64::new(250)));
        assert_eq!(allowed.consumed_ms, Some(SafeU64::new(300)));
        assert_eq!(allowed.judge_request_json.as_deref(), Some("{\"x\":1}"));

        // New columns are nullable/added and the pending index is scoped to
        // worker rows; the company partial unique index exists.
        let (pending_sql, company_index): (String, i64) = store
            .with_conn(|conn| {
                let pending_sql: String = conn.query_row(
                    "SELECT sql FROM sqlite_master WHERE type='index' \
                     AND name='orch_approvals_pending_key'",
                    [],
                    |row| row.get(0),
                )?;
                let company_index: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='index' \
                     AND name='orch_approvals_company_pending_key'",
                    [],
                    |row| row.get(0),
                )?;
                Ok((pending_sql, company_index))
            })
            .unwrap();
        assert!(pending_sql.contains("kind='worker'"), "{pending_sql}");
        assert_eq!(company_index, 1);

        let before = schema_snapshot(&store);
        drop(store);
        let reopened = WorkStore::open(&path).unwrap();
        assert_eq!(schema_snapshot(&reopened), before);
        assert!(
            reopened
                .with_conn(|conn| fetch_orch_approval(conn, "appr_old_pending"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn recover_company_review_claims_resets_only_company_deciding_rows() {
        let (store, _dir) = open_store();
        store
            .with_conn(|conn| {
                for (id, kind, state) in [
                    ("appr_company", "company_review", "deciding"),
                    ("appr_worker", "worker", "deciding"),
                ] {
                    conn.execute(
                        "INSERT INTO orch_approvals (id, kind, run_id, task_id, dispatch_id, \
                         session_id, workspace_id, message_id, schedule_id, action_key, tool, \
                         category, reason, details, action_summary, scope, scope_reason, \
                         judge_request_json, state, decide_token, decided_by, decision_reason, \
                         judge_json, created_ms, decided_ms, consumed_ms, review_of, requested_by) \
                         VALUES (?1, ?2, 'run-1', NULL, NULL, NULL, NULL, NULL, NULL, ?3, \
                         'company_review', 'external_agent', 'r', 'd', 'r', 'human_only', NULL, \
                         NULL, ?4, 'dec_tok', 'human', NULL, NULL, 1, 2, NULL, NULL, NULL)",
                        params![id, kind, format!("key-{id}"), state],
                    )?;
                }
                Ok(())
            })
            .unwrap();
        let recovered = store.with_conn(recover_company_review_claims).unwrap();
        assert_eq!(recovered, 1);
        let company = store
            .with_conn(|conn| fetch_company_review_approval_by_action_key(conn, "key-appr_company"))
            .unwrap()
            .unwrap();
        assert_eq!(company.state, "pending");
        assert!(company.decide_token.is_none());
        assert!(company.decided_by.is_none());
        assert!(company.decided_ms.is_none());
        let worker = store
            .with_conn(|conn| fetch_orch_approval(conn, "appr_worker"))
            .unwrap()
            .unwrap();
        assert_eq!(worker.state, "deciding");
        assert_eq!(worker.decide_token.as_deref(), Some("dec_tok"));
    }

    #[test]
    fn opening_an_existing_db_is_idempotent_with_orch_rows() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("scheduler.sqlite");
        let (run, task, dispatch, message, gate, delivery, receipt) = {
            let store = WorkStore::open(&path).unwrap();
            let run = sample_run();
            let task = sample_task();
            let dispatch = sample_dispatch();
            let message = sample_message();
            let gate = sample_gate();
            let delivery = sample_delivery();
            let receipt = sample_receipt();
            store.insert_orch_run(&run).unwrap();
            store.insert_orch_task(&task).unwrap();
            store.insert_orch_dispatch(&dispatch).unwrap();
            store.insert_orch_message(&message).unwrap();
            store.insert_orch_gate(&gate).unwrap();
            store.insert_orch_delivery(&delivery).unwrap();
            store.insert_orch_receipt(&receipt).unwrap();
            (run, task, dispatch, message, gate, delivery, receipt)
        };
        let reopened = WorkStore::open(&path).unwrap();
        assert_eq!(reopened.get_orch_run(&run.id).unwrap(), Some(run));
        assert_eq!(reopened.get_orch_task(&task.id).unwrap(), Some(task));
        assert_eq!(
            reopened.get_orch_dispatch(&dispatch.id).unwrap(),
            Some(dispatch)
        );
        assert_eq!(
            reopened.get_orch_message(&message.id).unwrap(),
            Some(message)
        );
        assert_eq!(reopened.get_orch_gate(&gate.id).unwrap(), Some(gate));
        assert_eq!(
            reopened.list_orch_deliveries(&delivery.mailbox).unwrap(),
            vec![delivery]
        );
        assert_eq!(
            reopened
                .get_orch_receipt(&receipt.run_id, &receipt.method, &receipt.request_id)
                .unwrap(),
            Some(receipt)
        );
    }
}
