//! SQLite tables for the orchestration core (DOC-AUTO-005 · DES-ORCH-001/005/006).
//!
//! The tables share the work database with the other domains of work, so that
//! one transaction can cover them; every statement below runs on a connection
//! of [`OrchStore::with_conn`].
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

use std::sync::Arc;

use rusqlite::{Connection, OptionalExtension, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_db::Db;
use windagent_orchestration_api::{
    OrchDispatch, OrchGate, OrchMessage, OrchOutcome, OrchRun, OrchTask, OrchTaskState, OrchWorker,
};
use windagent_run_api::ApprovalEntry;
use windagent_types::{
    ChangeSetId, Event, OrchDispatchId, OrchGateId, OrchMessageId, OrchRunId, OrchTaskId, SafeU64,
    SessionId,
};

use crate::StoreResult;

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

/// Why a worker was stopped, kept structured so display text never depends on
/// parsing an English summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StopCause {
    User,
    Coordinator,
    Reassign,
    #[default]
    Other,
}

impl StopCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Coordinator => "coordinator",
            Self::Reassign => "reassign",
            Self::Other => "other",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "user" => Self::User,
            "coordinator" => Self::Coordinator,
            "reassign" => Self::Reassign,
            _ => Self::Other,
        }
    }

    /// Short line shown as the worker's activity and log line.
    pub fn stop_text(self) -> &'static str {
        match self {
            Self::User => "Bạn đã dừng",
            Self::Coordinator => "Agent chính đã dừng",
            Self::Reassign => "Đã giao lại cho worker khác",
            Self::Other => "Đã dừng",
        }
    }
}

pub fn fetch_worker_stop_cause(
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

pub fn fetch_orch_worker_meta(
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
pub fn set_worker_vm(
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

pub fn worker_is_paused(conn: &Connection, dispatch_id: &OrchDispatchId) -> StoreResult<bool> {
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
pub fn set_worker_paused(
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

pub fn clear_worker_paused(conn: &Connection, dispatch_id: &OrchDispatchId) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_workers SET paused_ms=NULL WHERE dispatch_id=?1 AND paused_ms IS NOT NULL",
        params![dispatch_id.as_str()],
    )?;
    Ok(changed == 1)
}

/// Records the activity line when it differs from the stored one; returns
/// whether it changed.
pub fn set_worker_activity(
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
pub fn mark_worker_started_clock(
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
pub fn mark_worker_finished(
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

pub fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

pub fn to_i64(value: SafeU64) -> i64 {
    i64::try_from(value.get()).unwrap_or(i64::MAX)
}

fn safe(value: i64) -> SafeU64 {
    SafeU64::saturating(to_u64(value))
}

fn opt_safe(value: Option<i64>) -> Option<SafeU64> {
    value.map(safe)
}

/// Bare snake_case text for enum columns (stored without JSON quotes).
pub fn bare<T: Serialize>(value: &T) -> String {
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

pub fn insert_orch_run_row(conn: &Connection, run: &OrchRun) -> StoreResult<()> {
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

pub fn fetch_orch_run(conn: &Connection, id: &OrchRunId) -> StoreResult<Option<OrchRun>> {
    let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM orch_runs WHERE id=?1"))?;
    stmt.query_row(params![id.as_str()], run_from_row)
        .optional()
        .map_err(Into::into)
}

pub fn insert_orch_task_row(conn: &Connection, task: &OrchTask) -> StoreResult<()> {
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

pub fn fetch_orch_task(conn: &Connection, id: &OrchTaskId) -> StoreResult<Option<OrchTask>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {TASK_COLUMNS} FROM orch_tasks WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], task_from_row)
        .optional()
        .map_err(Into::into)
}

pub fn fetch_orch_tasks(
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

pub fn fetch_orch_dispatch(
    conn: &Connection,
    id: &OrchDispatchId,
) -> StoreResult<Option<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!("{DISPATCH_SELECT} WHERE d.id=?1"))?;
    stmt.query_row(params![id.as_str()], dispatch_from_row)
        .optional()
        .map_err(Into::into)
}

pub fn fetch_orch_worker(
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
/// the transaction (use [`OrchStore::insert_orch_dispatch`] for a
/// standalone atomic insert).
pub fn insert_orch_dispatch_row(conn: &Connection, dispatch: &OrchDispatch) -> StoreResult<()> {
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
pub fn fetch_orch_dispatches(
    conn: &Connection,
    run_id: &OrchRunId,
) -> StoreResult<Vec<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!(
        "{DISPATCH_SELECT} WHERE d.run_id=?1 ORDER BY d.rowid"
    ))?;
    let rows = stmt.query_map(params![run_id.as_str()], dispatch_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

pub fn fetch_orch_message(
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
pub fn fetch_orch_dispatches_for_task(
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
pub fn fetch_pending_orch_dispatches(conn: &Connection) -> StoreResult<Vec<OrchDispatch>> {
    let mut stmt = conn.prepare(&format!(
        "{DISPATCH_SELECT} WHERE d.state='pending' ORDER BY d.rowid"
    ))?;
    let rows = stmt.query_map([], dispatch_from_row)?;
    rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
}

/// Stores the durable parent link of a dispatch (internal column, not part
/// of the DTO): `Some(parent)` for helper workers started by a worker,
/// `None` for coordinator-started dispatches (PH09).
pub fn set_orch_dispatch_parent(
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
pub fn orch_dispatch_parent(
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
pub fn orch_dispatch_parents(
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
pub fn list_orch_message_recipients(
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
pub fn mailbox_has_pending(conn: &Connection, mailbox: &str) -> StoreResult<bool> {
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
pub fn find_orch_run_by_coordinator(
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
pub fn fetch_orch_dispatch_by_worker_session(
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
pub fn insert_orch_gate_row(conn: &Connection, gate: &OrchGate) -> StoreResult<()> {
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

pub fn fetch_orch_gate(conn: &Connection, id: &OrchGateId) -> StoreResult<Option<OrchGate>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {GATE_COLUMNS} FROM orch_gates WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], gate_from_row)
        .optional()
        .map_err(Into::into)
}

// -- Approvals (PH11 worker + PH22 company review, unified) ----------------

pub const APPROVAL_KIND_WORKER: &str = "worker";
pub const APPROVAL_KIND_COMPANY_REVIEW: &str = "company_review";

/// One row of `orch_approvals`: either a worker permission `Ask` awaiting a
/// coordinator or human decision (`kind='worker'`), or a company review
/// escalation awaiting the owner (`kind='company_review'`). Worker rows use
/// the claim/finalize state machine and `consumed_ms`; company rows keep
/// their decided history (`allowed`/`denied`) and never touch worker guards.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrchApprovalRow {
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

pub fn company_review_action_summary(reason: &str) -> String {
    if reason.chars().count() <= 200 {
        reason.to_string()
    } else {
        let mut out: String = reason.chars().take(199).collect();
        out.push('…');
        out
    }
}

pub fn insert_orch_approval_row(conn: &Connection, row: &OrchApprovalRow) -> StoreResult<()> {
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
pub fn company_review_row_from_entry(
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
pub fn insert_company_review_approval_row(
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
pub fn fetch_orch_approval(conn: &Connection, id: &str) -> StoreResult<Option<OrchApprovalRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {APPROVAL_COLUMNS} FROM orch_approvals WHERE id=?1 AND kind='worker'"
    ))?;
    stmt.query_row(params![id], approval_from_row)
        .optional()
        .map_err(Into::into)
}

pub fn fetch_orch_approval_by_message(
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
pub fn fetch_company_review_approval_by_action_key(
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
pub fn find_orch_approvals(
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
pub fn list_pending_orch_approvals(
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

pub fn count_pending_orch_approvals(conn: &Connection) -> StoreResult<u64> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM orch_approvals WHERE state='pending'",
        [],
        |row| row.get(0),
    )?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// `pending -> deciding` claim; `false` when another answerer won first.
pub fn claim_orch_approval(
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
pub fn release_orch_approval_claim(conn: &Connection, id: &str, token: &str) -> StoreResult<bool> {
    let changed = conn.execute(
        "UPDATE orch_approvals SET state='pending', decide_token=NULL, decided_by=NULL, \
         decided_ms=NULL WHERE id=?1 AND kind='worker' AND state='deciding' AND decide_token=?2",
        params![id, token],
    )?;
    Ok(changed == 1)
}

/// `deciding -> allowed|denied` finalize guarded by the claim token.
pub fn finalize_orch_approval(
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
pub fn cancel_orch_approvals_tx(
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
pub fn consume_allowed_orch_approval(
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
pub fn find_dispatch_grant(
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
pub fn claim_company_review_approval(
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
pub fn release_company_review_claim(conn: &Connection, id: &str, token: &str) -> StoreResult<bool> {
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
pub fn finalize_company_review_claim(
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
pub fn recover_company_review_claims(conn: &Connection) -> StoreResult<usize> {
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
pub fn clear_orch_changes(conn: &Connection) -> StoreResult<()> {
    conn.execute("DELETE FROM orch_changes", [])?;
    Ok(())
}

/// Rows appended after `after_seq`, in sequence order: `(seq, kind, row_id)`.
pub fn fetch_orch_changes_after(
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
pub fn delete_orch_changes_through(conn: &Connection, seq: i64) -> StoreResult<()> {
    conn.execute("DELETE FROM orch_changes WHERE seq <= ?1", params![seq])?;
    Ok(())
}

/// Newest worker log sequence in the table (the outbox starts after it, so
/// lines from a previous host process are not re-announced).
pub fn max_worker_log_seq(conn: &Connection) -> StoreResult<i64> {
    conn.query_row(
        "SELECT COALESCE(MAX(seq), 0) FROM orch_worker_logs",
        [],
        |row| row.get(0),
    )
    .map_err(Into::into)
}

/// Worker log lines appended after `after_seq`, in sequence order.
pub fn fetch_worker_log_notices_after(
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
pub fn count_orch_changes(conn: &Connection) -> StoreResult<i64> {
    conn.query_row("SELECT COUNT(*) FROM orch_changes", [], |row| row.get(0))
        .map_err(Into::into)
}

/// Bumps `orch_runs.updated_ms` on `conn` (the caller owns the transaction).
/// Names the session that coordinates a run.
pub fn set_run_coordinator(
    conn: &Connection,
    run_id: &OrchRunId,
    session_id: &SessionId,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_runs SET coordinator_session_id=?2 WHERE id=?1",
        params![run_id.as_str(), session_id.as_str()],
    )?;
    Ok(())
}

/// Moves a task to `state`; without a `result` the stored one stays.
pub fn set_orch_task_state(
    conn: &Connection,
    task_id: &OrchTaskId,
    state: OrchTaskState,
    result: Option<&str>,
    now: i64,
) -> StoreResult<()> {
    conn.execute(
        "UPDATE orch_tasks SET state=?2, result=COALESCE(?3, result), updated_ms=?4 WHERE id=?1",
        params![
            task_id.as_str(),
            windagent_db::enum_text(&state)?,
            result,
            now
        ],
    )?;
    Ok(())
}

pub fn touch_orch_run_row(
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

pub fn insert_orch_message_row(conn: &Connection, message: &OrchMessage) -> StoreResult<()> {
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

pub fn insert_orch_recipient_row(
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

pub fn insert_orch_delivery_row(conn: &Connection, delivery: &OrchDeliveryRow) -> StoreResult<()> {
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

pub fn fetch_orch_receipt(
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

pub fn insert_orch_receipt_row(conn: &Connection, receipt: &OrchReceipt) -> StoreResult<()> {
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
pub fn pending_for_mailbox(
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
pub fn open_batch_for(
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

pub fn batch_messages_for(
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
pub fn ack_batch_rows(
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
pub fn recompute_message_times(conn: &Connection, message_id: &OrchMessageId) -> StoreResult<()> {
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

pub struct OrchStore {
    db: Arc<Db>,
}

impl OrchStore {
    pub fn open(db: Arc<Db>) -> StoreResult<Self> {
        db.migrate("orchestration", crate::schema::MIGRATIONS)?;
        Ok(Self { db })
    }

    #[cfg(test)]
    pub(crate) fn open_file(path: &std::path::Path) -> StoreResult<Self> {
        let options = windagent_db::DbOptions {
            foreign_keys: false,
            ..windagent_db::DbOptions::default()
        };
        Self::open(Arc::new(Db::open_with(path, options)?))
    }

    /// Runs `f` on the shared connection under the lock of the database.
    pub fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> StoreResult<T>) -> StoreResult<T> {
        self.db.read(f)
    }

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
mod tests;
