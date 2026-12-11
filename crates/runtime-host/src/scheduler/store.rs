//! SQLite store for schedules and runs (DES-G5-302/303, ADR-G5-010).
//!
//! One WAL database beside the budget ledger. All state changes are short
//! guarded updates; claim and settle match on `claim_token` so a stale
//! attempt can never overwrite a newer one.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use windagent_protocol::{
    redaction::redact_secrets,
    v3::{
        MergeState, ModelRef, PendingApproval, RunDetail, RunId, RunIsolation, RunState, Schedule,
        ScheduleId, ScheduleTrigger, SessionId, SessionMode, WorkspaceId, WorktreeRegistryEntry,
        WorktreeState,
    },
};

pub const SECRET_PROMPT_WARNING: &str =
    "Prompt chứa mẫu giống bí mật đã biết; hãy chuyển sang biến môi trường hoặc credential.";

const SCHEMA_SQL: &str = "
CREATE TABLE IF NOT EXISTS schedules (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL,
    paused INTEGER NOT NULL,
    trigger_kind TEXT NOT NULL,
    trigger_params TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    prompt TEXT NOT NULL,
    model_ref TEXT,
    mode TEXT NOT NULL,
    isolation TEXT NOT NULL,
    delegate_agents TEXT NOT NULL,
    mcp_servers TEXT NOT NULL,
    per_run_max_turns INTEGER,
    per_run_max_tokens INTEGER,
    per_run_timeout_secs INTEGER,
    next_run_at_ms INTEGER,
    last_run_at_ms INTEGER,
    last_outcome TEXT,
    run_count INTEGER NOT NULL,
    skipped_count INTEGER NOT NULL,
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS schedules_due ON schedules(enabled, paused, next_run_at_ms);
CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    schedule_id TEXT NOT NULL,
    state TEXT NOT NULL,
    due_at_ms INTEGER NOT NULL,
    catch_up INTEGER NOT NULL,
    session_id TEXT,
    attempt INTEGER NOT NULL,
    claim_token TEXT,
    pending_approval TEXT,
    preapproved_keys TEXT NOT NULL,
    queue_order_at_ms INTEGER NOT NULL,
    prompt TEXT NOT NULL,
    model_ref TEXT,
    workspace_id TEXT NOT NULL,
    mode TEXT NOT NULL,
    isolation TEXT NOT NULL,
    delegate_agents TEXT NOT NULL,
    mcp_servers TEXT NOT NULL,
    per_run_max_turns INTEGER,
    per_run_max_tokens INTEGER,
    per_run_timeout_secs INTEGER,
    lease_expires_at_ms INTEGER,
    heartbeat_at_ms INTEGER,
    checkpoint_id TEXT,
    summary_item_id TEXT,
    worktree_id TEXT,
    changeset_id TEXT,
    merge_state TEXT NOT NULL,
    turns_used INTEGER NOT NULL,
    tokens_used INTEGER NOT NULL,
    spent_usd TEXT NOT NULL,
    stop_reason TEXT,
    error TEXT,
    started_at_ms INTEGER,
    finished_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS runs_state_queue ON runs(state, queue_order_at_ms, id);
CREATE INDEX IF NOT EXISTS runs_schedule_state ON runs(schedule_id, state);
CREATE INDEX IF NOT EXISTS runs_workspace_state ON runs(workspace_id, state);
CREATE TABLE IF NOT EXISTS background_worktrees (
    worktree_id TEXT PRIMARY KEY,
    run_id TEXT,
    workspace_id TEXT,
    path TEXT NOT NULL,
    base_head_sha TEXT NOT NULL,
    state TEXT NOT NULL,
    changeset_id TEXT,
    created_at_ms INTEGER NOT NULL,
    finished_at_ms INTEGER
);
CREATE INDEX IF NOT EXISTS background_worktrees_state ON background_worktrees(state);
";

const SCHEDULE_COLUMNS: &str = "id, name, enabled, paused, trigger_kind, trigger_params, \
    workspace_id, prompt, model_ref, mode, isolation, delegate_agents, mcp_servers, \
    per_run_max_turns, per_run_max_tokens, per_run_timeout_secs, next_run_at_ms, \
    last_run_at_ms, last_outcome, run_count, skipped_count, created_at_ms, updated_at_ms";
const RUN_COLUMNS: &str = "id, schedule_id, state, due_at_ms, catch_up, session_id, attempt, \
    claim_token, pending_approval, preapproved_keys, queue_order_at_ms, prompt, model_ref, \
    workspace_id, mode, isolation, delegate_agents, mcp_servers, per_run_max_turns, \
    per_run_max_tokens, per_run_timeout_secs, lease_expires_at_ms, heartbeat_at_ms, \
    checkpoint_id, summary_item_id, worktree_id, changeset_id, merge_state, turns_used, \
    tokens_used, spent_usd, stop_reason, error, started_at_ms, finished_at_ms";

#[derive(Debug)]
pub enum StoreError {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Io(std::io::Error),
    Lock,
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sqlite(error) => write!(formatter, "scheduler sqlite: {error}"),
            Self::Json(error) => write!(formatter, "scheduler json: {error}"),
            Self::Io(error) => write!(formatter, "scheduler io: {error}"),
            Self::Lock => formatter.write_str("scheduler store lock poisoned"),
        }
    }
}

impl From<rusqlite::Error> for StoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for StoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn to_u64(value: i64) -> u64 {
    u64::try_from(value.max(0)).unwrap_or(0)
}

fn opt_u64(value: Option<i64>) -> Option<u64> {
    value.map(to_u64)
}

/// Bare snake_case text for enum columns (stored without JSON quotes).
fn enum_text<T: serde::Serialize>(value: &T) -> StoreResult<String> {
    Ok(serde_json::to_string(value)?.trim_matches('"').to_string())
}

fn bare<T: serde::Serialize>(value: &T) -> String {
    enum_text(value).unwrap_or_default()
}

fn trigger_kind(trigger: &ScheduleTrigger) -> &'static str {
    match trigger {
        ScheduleTrigger::At { .. } => "at",
        ScheduleTrigger::Every { .. } => "every",
        ScheduleTrigger::Cron { .. } => "cron",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduleRow {
    pub id: ScheduleId,
    pub name: String,
    pub enabled: bool,
    pub paused: bool,
    pub trigger: ScheduleTrigger,
    pub workspace_id: WorkspaceId,
    pub prompt: String,
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u64>,
    pub per_run_max_tokens: Option<u64>,
    pub per_run_timeout_secs: Option<u64>,
    pub next_run_at_ms: Option<i64>,
    pub last_run_at_ms: Option<i64>,
    pub last_outcome: Option<RunState>,
    pub run_count: u64,
    pub skipped_count: u64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl ScheduleRow {
    /// Wire DTO; `warnings` is derived server-side from the prompt
    /// (DES-G5-302, SEC-G5-109) and never stored.
    pub fn to_dto(&self) -> Schedule {
        let warnings = if redact_secrets(&self.prompt).1 {
            vec![SECRET_PROMPT_WARNING.to_string()]
        } else {
            Vec::new()
        };
        Schedule {
            id: Some(self.id.clone()),
            name: self.name.clone(),
            enabled: self.enabled,
            paused: self.paused,
            trigger: self.trigger.clone(),
            workspace_id: self.workspace_id.clone(),
            prompt: self.prompt.clone(),
            model_ref: self.model_ref.clone(),
            mode: self.mode,
            isolation: self.isolation,
            delegate_agents: self.delegate_agents.clone(),
            mcp_servers: self.mcp_servers.clone(),
            per_run_max_turns: self.per_run_max_turns.map(num),
            per_run_max_tokens: self.per_run_max_tokens.map(num),
            per_run_timeout_secs: self.per_run_timeout_secs.map(num),
            next_run_at_ms: self.next_run_at_ms.map(num_i64),
            last_run_at_ms: self.last_run_at_ms.map(num_i64),
            last_outcome: self.last_outcome,
            run_count: num(self.run_count),
            skipped_count: num(self.skipped_count),
            created_at_ms: num_i64(self.created_at_ms),
            updated_at_ms: num_i64(self.updated_at_ms),
            warnings,
        }
    }
}

fn num(value: u64) -> windagent_protocol::v3::SafeU64 {
    windagent_protocol::v3::SafeU64::saturating(value)
}

fn num_i64(value: i64) -> windagent_protocol::v3::SafeU64 {
    windagent_protocol::v3::SafeU64::saturating(to_u64(value))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRow {
    pub id: RunId,
    pub schedule_id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub state: RunState,
    pub due_at_ms: i64,
    pub catch_up: bool,
    pub session_id: Option<SessionId>,
    pub attempt: u64,
    pub claim_token: Option<String>,
    pub pending_approval: Option<PendingApproval>,
    pub preapproved_keys: Vec<String>,
    pub queue_order_at_ms: i64,
    pub prompt: String,
    pub model_ref: Option<ModelRef>,
    pub mode: SessionMode,
    pub isolation: RunIsolation,
    pub delegate_agents: Vec<String>,
    pub mcp_servers: Vec<String>,
    pub per_run_max_turns: Option<u64>,
    pub per_run_max_tokens: Option<u64>,
    pub per_run_timeout_secs: Option<u64>,
    pub lease_expires_at_ms: Option<i64>,
    pub heartbeat_at_ms: Option<i64>,
    pub checkpoint_id: Option<String>,
    pub summary_item_id: Option<windagent_protocol::v3::ItemId>,
    pub worktree_id: Option<String>,
    pub changeset_id: Option<windagent_protocol::v3::ChangeSetId>,
    pub merge_state: MergeState,
    pub turns_used: u64,
    pub tokens_used: u64,
    pub spent_usd: String,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
    pub started_at_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
}

impl RunRow {
    pub fn to_summary(&self) -> windagent_protocol::v3::RunSummary {
        windagent_protocol::v3::RunSummary {
            id: self.id.clone(),
            schedule_id: self.schedule_id.clone(),
            workspace_id: self.workspace_id.clone(),
            state: self.state,
            due_at_ms: num_i64(self.due_at_ms),
            catch_up: self.catch_up,
            session_id: self.session_id.clone(),
            attempt: num(self.attempt),
            turns_used: num(self.turns_used),
            tokens_used: num(self.tokens_used),
            spent_usd: self.spent_usd.clone(),
            merge_state: self.merge_state,
            stop_reason: self.stop_reason.clone(),
            error: self.error.clone(),
            started_at_ms: self.started_at_ms.map(num_i64),
            finished_at_ms: self.finished_at_ms.map(num_i64),
        }
    }

    pub fn to_detail(&self) -> RunDetail {
        RunDetail {
            id: self.id.clone(),
            schedule_id: self.schedule_id.clone(),
            workspace_id: self.workspace_id.clone(),
            state: self.state,
            due_at_ms: num_i64(self.due_at_ms),
            catch_up: self.catch_up,
            session_id: self.session_id.clone(),
            attempt: num(self.attempt),
            turns_used: num(self.turns_used),
            tokens_used: num(self.tokens_used),
            spent_usd: self.spent_usd.clone(),
            merge_state: self.merge_state,
            stop_reason: self.stop_reason.clone(),
            error: self.error.clone(),
            started_at_ms: self.started_at_ms.map(num_i64),
            finished_at_ms: self.finished_at_ms.map(num_i64),
            prompt: self.prompt.clone(),
            model_ref: self.model_ref.clone(),
            mode: self.mode,
            isolation: self.isolation,
            delegate_agents: self.delegate_agents.clone(),
            mcp_servers: self.mcp_servers.clone(),
            pending_approval: self.pending_approval.clone(),
            checkpoint_id: self.checkpoint_id.clone(),
            summary_item_id: self.summary_item_id.clone(),
            worktree_id: self.worktree_id.clone(),
            changeset_id: self.changeset_id.clone(),
            activity: None,
            leftover_worktrees: Vec::new(),
        }
    }

    /// Snapshot of the schedule configuration at materialize time.
    pub fn from_schedule(
        schedule: &ScheduleRow,
        run_id: RunId,
        due_at_ms: i64,
        catch_up: bool,
        queue_order_at_ms: i64,
    ) -> Self {
        Self {
            id: run_id,
            schedule_id: schedule.id.clone(),
            workspace_id: schedule.workspace_id.clone(),
            state: RunState::Queued,
            due_at_ms,
            catch_up,
            session_id: None,
            attempt: 1,
            claim_token: None,
            pending_approval: None,
            preapproved_keys: Vec::new(),
            queue_order_at_ms,
            prompt: schedule.prompt.clone(),
            model_ref: schedule.model_ref.clone(),
            mode: schedule.mode,
            isolation: schedule.isolation,
            delegate_agents: schedule.delegate_agents.clone(),
            mcp_servers: schedule.mcp_servers.clone(),
            per_run_max_turns: schedule.per_run_max_turns,
            per_run_max_tokens: schedule.per_run_max_tokens,
            per_run_timeout_secs: schedule.per_run_timeout_secs,
            lease_expires_at_ms: None,
            heartbeat_at_ms: None,
            checkpoint_id: None,
            summary_item_id: None,
            worktree_id: None,
            changeset_id: None,
            merge_state: MergeState::None,
            turns_used: 0,
            tokens_used: 0,
            spent_usd: "0".to_string(),
            stop_reason: None,
            error: None,
            started_at_ms: None,
            finished_at_ms: None,
        }
    }
}

/// One durable background-worktree registry row (DES-G5-307).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeRow {
    pub worktree_id: String,
    pub run_id: Option<RunId>,
    pub workspace_id: Option<WorkspaceId>,
    pub path: String,
    pub base_head_sha: String,
    pub state: WorktreeState,
    pub changeset_id: Option<windagent_protocol::v3::ChangeSetId>,
    pub created_at_ms: i64,
    pub finished_at_ms: Option<i64>,
}

impl WorktreeRow {
    pub fn to_dto(&self) -> WorktreeRegistryEntry {
        WorktreeRegistryEntry {
            worktree_id: self.worktree_id.clone(),
            run_id: self.run_id.clone(),
            workspace_id: self.workspace_id.clone(),
            path: self.path.clone(),
            base_head_sha: self.base_head_sha.clone(),
            state: self.state,
            changeset_id: self.changeset_id.clone(),
            created_at_ms: num_i64(self.created_at_ms),
            finished_at_ms: self.finished_at_ms.map(num_i64),
        }
    }
}

/// Outcome of the atomic approvals/decide transition (DES-G5-314).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecideOutcome {
    Approved,
    /// `action_key` does not match the stored pending approval.
    Stale,
    /// Run exists but is not waiting for approval.
    NotPending,
    NotFound,
}

/// Fields an executor reports when an attempt ends (`settle`).
#[derive(Debug, Clone)]
pub struct SettleFields {
    pub state: RunState,
    pub stop_reason: Option<String>,
    pub error: Option<String>,
    pub session_id: Option<SessionId>,
    pub checkpoint_id: Option<String>,
    pub summary_item_id: Option<windagent_protocol::v3::ItemId>,
    pub worktree_id: Option<String>,
    pub changeset_id: Option<windagent_protocol::v3::ChangeSetId>,
    pub merge_state: Option<MergeState>,
    pub turns_used: Option<u64>,
    pub tokens_used: Option<u64>,
    pub spent_usd: Option<String>,
}

impl Default for SettleFields {
    fn default() -> Self {
        Self {
            state: RunState::Failed,
            stop_reason: None,
            error: None,
            session_id: None,
            checkpoint_id: None,
            summary_item_id: None,
            worktree_id: None,
            changeset_id: None,
            merge_state: None,
            turns_used: None,
            tokens_used: None,
            spent_usd: None,
        }
    }
}

/// Result of one atomic materialization attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaterializeOutcome {
    Materialized(Box<RunRow>),
    Skipped,
    /// Schedule gone, disabled/paused, not due, or a concurrent edit
    /// changed the expected due time; a later tick re-evaluates it.
    NotDue,
}

/// Result of an atomic run-now insert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InsertRunOutcome {
    Inserted,
    ScheduleMissing,
    Active(Box<RunRow>),
}

fn schedule_by_id(conn: &Connection, id: &ScheduleId) -> StoreResult<Option<ScheduleRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"
    ))?;
    stmt.query_row(params![id.as_str()], schedule_from_row)
        .optional()
        .map_err(Into::into)
}

fn active_run_in(conn: &Connection, schedule_id: &ScheduleId) -> StoreResult<Option<RunRow>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT {RUN_COLUMNS} FROM runs \
         WHERE schedule_id=?1 AND state IN ('queued','running','needs_approval') \
         ORDER BY queue_order_at_ms, id LIMIT 1"
    ))?;
    stmt.query_row(params![schedule_id.as_str()], run_from_row)
        .optional()
        .map_err(Into::into)
}

fn schedule_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScheduleRow> {
    let trigger_params: String = row.get("trigger_params")?;
    let trigger: ScheduleTrigger = serde_json::from_str(&trigger_params).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })?;
    let model_ref_text: Option<String> = row.get("model_ref")?;
    let model_ref = match &model_ref_text {
        Some(text) => Some(serde_json::from_str(text).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                0,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?),
        None => None,
    };
    let mode_text: String = row.get("mode")?;
    let isolation_text: String = row.get("isolation")?;
    let delegate_text: String = row.get("delegate_agents")?;
    let mcp_text: String = row.get("mcp_servers")?;
    let last_outcome_text: Option<String> = row.get("last_outcome")?;
    Ok(ScheduleRow {
        id: ScheduleId::new(row.get::<_, String>("id")?),
        name: row.get("name")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        paused: row.get::<_, i64>("paused")? != 0,
        trigger,
        workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
        prompt: row.get("prompt")?,
        model_ref,
        mode: serde_json::from_str(&format!("\"{mode_text}\"")).unwrap_or_default(),
        isolation: serde_json::from_str(&format!("\"{isolation_text}\"")).unwrap_or_default(),
        delegate_agents: serde_json::from_str(&delegate_text).unwrap_or_default(),
        mcp_servers: serde_json::from_str(&mcp_text).unwrap_or_default(),
        per_run_max_turns: opt_u64(row.get("per_run_max_turns")?),
        per_run_max_tokens: opt_u64(row.get("per_run_max_tokens")?),
        per_run_timeout_secs: opt_u64(row.get("per_run_timeout_secs")?),
        next_run_at_ms: row.get("next_run_at_ms")?,
        last_run_at_ms: row.get("last_run_at_ms")?,
        last_outcome: match &last_outcome_text {
            Some(text) => serde_json::from_str(&format!("\"{text}\"")).ok(),
            None => None,
        },
        run_count: to_u64(row.get::<_, i64>("run_count")?),
        skipped_count: to_u64(row.get::<_, i64>("skipped_count")?),
        created_at_ms: row.get("created_at_ms")?,
        updated_at_ms: row.get("updated_at_ms")?,
    })
}

fn json_or<T: serde::de::DeserializeOwned + Default>(text: &str) -> T {
    serde_json::from_str(text).unwrap_or_default()
}

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunRow> {
    let state_text: String = row.get("state")?;
    let mode_text: String = row.get("mode")?;
    let isolation_text: String = row.get("isolation")?;
    let merge_text: String = row.get("merge_state")?;
    let pending_text: Option<String> = row.get("pending_approval")?;
    let model_text: Option<String> = row.get("model_ref")?;
    let session_text: Option<String> = row.get("session_id")?;
    let summary_text: Option<String> = row.get("summary_item_id")?;
    let changeset_text: Option<String> = row.get("changeset_id")?;
    Ok(RunRow {
        id: RunId::new(row.get::<_, String>("id")?),
        schedule_id: ScheduleId::new(row.get::<_, String>("schedule_id")?),
        workspace_id: WorkspaceId::new(row.get::<_, String>("workspace_id")?),
        state: serde_json::from_str(&format!("\"{state_text}\"")).unwrap_or(RunState::Queued),
        due_at_ms: row.get("due_at_ms")?,
        catch_up: row.get::<_, i64>("catch_up")? != 0,
        session_id: session_text.map(SessionId::new),
        attempt: to_u64(row.get::<_, i64>("attempt")?),
        claim_token: row.get("claim_token")?,
        pending_approval: pending_text
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok()),
        preapproved_keys: json_or(&row.get::<_, String>("preapproved_keys")?),
        queue_order_at_ms: row.get("queue_order_at_ms")?,
        prompt: row.get("prompt")?,
        model_ref: model_text
            .as_deref()
            .and_then(|text| serde_json::from_str(text).ok()),
        mode: serde_json::from_str(&format!("\"{mode_text}\"")).unwrap_or_default(),
        isolation: serde_json::from_str(&format!("\"{isolation_text}\"")).unwrap_or_default(),
        delegate_agents: json_or(&row.get::<_, String>("delegate_agents")?),
        mcp_servers: json_or(&row.get::<_, String>("mcp_servers")?),
        per_run_max_turns: opt_u64(row.get("per_run_max_turns")?),
        per_run_max_tokens: opt_u64(row.get("per_run_max_tokens")?),
        per_run_timeout_secs: opt_u64(row.get("per_run_timeout_secs")?),
        lease_expires_at_ms: row.get("lease_expires_at_ms")?,
        heartbeat_at_ms: row.get("heartbeat_at_ms")?,
        checkpoint_id: row.get("checkpoint_id")?,
        summary_item_id: summary_text.map(windagent_protocol::v3::ItemId::new),
        worktree_id: row.get("worktree_id")?,
        changeset_id: changeset_text.map(windagent_protocol::v3::ChangeSetId::new),
        merge_state: serde_json::from_str(&format!("\"{merge_text}\"")).unwrap_or_default(),
        turns_used: to_u64(row.get::<_, i64>("turns_used")?),
        tokens_used: to_u64(row.get::<_, i64>("tokens_used")?),
        spent_usd: row.get("spent_usd")?,
        stop_reason: row.get("stop_reason")?,
        error: row.get("error")?,
        started_at_ms: row.get("started_at_ms")?,
        finished_at_ms: row.get("finished_at_ms")?,
    })
}

fn worktree_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<WorktreeRow> {
    let state_text: String = row.get("state")?;
    let run_text: Option<String> = row.get("run_id")?;
    let workspace_text: Option<String> = row.get("workspace_id")?;
    let changeset_text: Option<String> = row.get("changeset_id")?;
    Ok(WorktreeRow {
        worktree_id: row.get("worktree_id")?,
        run_id: run_text.map(RunId::new),
        workspace_id: workspace_text.map(WorkspaceId::new),
        path: row.get("path")?,
        base_head_sha: row.get("base_head_sha")?,
        state: serde_json::from_str(&format!("\"{state_text}\""))
            .unwrap_or(WorktreeState::Leftover),
        changeset_id: changeset_text.map(windagent_protocol::v3::ChangeSetId::new),
        created_at_ms: row.get("created_at_ms")?,
        finished_at_ms: row.get("finished_at_ms")?,
    })
}

pub struct SchedulerStore {
    conn: Mutex<Connection>,
}

impl SchedulerStore {
    pub fn open(path: &Path) -> StoreResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(StoreError::Io)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL; PRAGMA foreign_keys=OFF;",
        )?;
        conn.execute_batch(SCHEMA_SQL)?;
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    fn lock(&self) -> StoreResult<std::sync::MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| StoreError::Lock)
    }

    // -- schedules -------------------------------------------------------

    pub fn insert_schedule(&self, row: &ScheduleRow) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            &format!("INSERT INTO schedules ({SCHEDULE_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23)"),
            params![
                row.id.as_str(),
                row.name.as_str(),
                i64::from(row.enabled),
                i64::from(row.paused),
                trigger_kind(&row.trigger),
                serde_json::to_string(&row.trigger).unwrap_or_default(),
                row.workspace_id.as_str(),
                row.prompt.as_str(),
                row.model_ref
                    .as_ref()
                    .map(|model| serde_json::to_string(model).unwrap_or_default()),
                bare(&row.mode),
                bare(&row.isolation),
                serde_json::to_string(&row.delegate_agents).unwrap_or_default(),
                serde_json::to_string(&row.mcp_servers).unwrap_or_default(),
                row.per_run_max_turns.map(to_i64),
                row.per_run_max_tokens.map(to_i64),
                row.per_run_timeout_secs.map(to_i64),
                row.next_run_at_ms,
                row.last_run_at_ms,
                row.last_outcome.map(|state| bare(&state)),
                to_i64(row.run_count),
                to_i64(row.skipped_count),
                row.created_at_ms,
                row.updated_at_ms,
            ],
        )?;
        Ok(())
    }

    /// Updates only the caller-owned schedule fields (never counters or
    /// last-outcome, which materialize/settle own). With `preserve_next`
    /// the stored `next_run_at_ms` is left untouched, so an edit cannot
    /// revert a next due time a concurrent tick just advanced.
    pub fn update_schedule(&self, row: &ScheduleRow, preserve_next: bool) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE schedules SET name=?2, enabled=?3, paused=?4, trigger_kind=?5, \
             trigger_params=?6, workspace_id=?7, prompt=?8, model_ref=?9, mode=?10, \
             isolation=?11, delegate_agents=?12, mcp_servers=?13, per_run_max_turns=?14, \
             per_run_max_tokens=?15, per_run_timeout_secs=?16, \
             next_run_at_ms=CASE WHEN ?18 THEN next_run_at_ms ELSE ?17 END, \
             updated_at_ms=?19 WHERE id=?1",
            params![
                row.id.as_str(),
                row.name.as_str(),
                i64::from(row.enabled),
                i64::from(row.paused),
                trigger_kind(&row.trigger),
                serde_json::to_string(&row.trigger).unwrap_or_default(),
                row.workspace_id.as_str(),
                row.prompt.as_str(),
                row.model_ref
                    .as_ref()
                    .map(|model| serde_json::to_string(model).unwrap_or_default()),
                bare(&row.mode),
                bare(&row.isolation),
                serde_json::to_string(&row.delegate_agents).unwrap_or_default(),
                serde_json::to_string(&row.mcp_servers).unwrap_or_default(),
                row.per_run_max_turns.map(to_i64),
                row.per_run_max_tokens.map(to_i64),
                row.per_run_timeout_secs.map(to_i64),
                row.next_run_at_ms,
                preserve_next,
                row.updated_at_ms,
            ],
        )? == 1)
    }

    /// Toggles only `paused` (+ `updated_at_ms`); never writes the rest
    /// of a possibly stale schedule snapshot.
    pub fn set_schedule_paused(
        &self,
        id: &ScheduleId,
        paused: bool,
        updated_at_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE schedules SET paused=?2, updated_at_ms=?3 WHERE id=?1",
            params![id.as_str(), i64::from(paused), updated_at_ms],
        )? == 1)
    }

    pub fn get_schedule(&self, id: &ScheduleId) -> StoreResult<Option<ScheduleRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM schedules WHERE id=?1"
        ))?;
        stmt.query_row(params![id.as_str()], schedule_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_schedules(
        &self,
        workspace_id: Option<&WorkspaceId>,
    ) -> StoreResult<Vec<ScheduleRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM schedules \
             WHERE (?1 IS NULL OR workspace_id=?1) ORDER BY created_at_ms, id"
        ))?;
        let rows = stmt.query_map(
            params![workspace_id.map(WorkspaceId::as_str)],
            schedule_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn delete_schedule(&self, id: &ScheduleId) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute("DELETE FROM schedules WHERE id=?1", params![id.as_str()])? == 1)
    }

    /// Enabled, unpaused schedules whose next due time has arrived.
    pub fn due_schedules(&self, now_ms: i64) -> StoreResult<Vec<ScheduleRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {SCHEDULE_COLUMNS} FROM schedules \
             WHERE enabled=1 AND paused=0 AND next_run_at_ms IS NOT NULL \
               AND next_run_at_ms<=?1 \
             ORDER BY next_run_at_ms, id"
        ))?;
        let rows = stmt.query_map(params![now_ms], schedule_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Materializes one due occurrence in a single IMMEDIATE transaction
    /// (DES-G5-304): the schedule is re-read inside the transaction, the
    /// active-run check and the conditional schedule UPDATE (expected
    /// `next_run_at_ms`, exactly one row) run there too, and the run row
    /// is inserted from the fresh snapshot. `compute` maps the fresh
    /// schedule to `(next_run_at_ms, catch_up)`; its error is a
    /// per-schedule failure (inner `Err`), not a store failure.
    pub fn materialize_one<F>(
        &self,
        schedule_id: &ScheduleId,
        wall: i64,
        run_id: RunId,
        compute: F,
    ) -> StoreResult<Result<MaterializeOutcome, String>>
    where
        F: FnOnce(&ScheduleRow) -> Result<(Option<i64>, bool), String>,
    {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let Some(schedule) = schedule_by_id(&tx, schedule_id)? else {
            return Ok(Ok(MaterializeOutcome::NotDue));
        };
        if !schedule.enabled || schedule.paused {
            return Ok(Ok(MaterializeOutcome::NotDue));
        }
        let Some(fired) = schedule.next_run_at_ms else {
            return Ok(Ok(MaterializeOutcome::NotDue));
        };
        if fired > wall {
            return Ok(Ok(MaterializeOutcome::NotDue));
        }
        let (next, catch_up) = match compute(&schedule) {
            Ok(value) => value,
            Err(error) => return Ok(Err(error)),
        };
        if active_run_in(&tx, schedule_id)?.is_some() {
            let changed = tx.execute(
                "UPDATE schedules SET next_run_at_ms=?2, skipped_count=?3, \
                 updated_at_ms=?4 WHERE id=?1 AND next_run_at_ms=?5",
                params![
                    schedule_id.as_str(),
                    next,
                    to_i64(schedule.skipped_count + 1),
                    wall,
                    fired,
                ],
            )?;
            if changed != 1 {
                return Ok(Ok(MaterializeOutcome::NotDue));
            }
            tx.commit()?;
            return Ok(Ok(MaterializeOutcome::Skipped));
        }
        let run = RunRow::from_schedule(&schedule, run_id, fired, catch_up, wall);
        let changed = tx.execute(
            "UPDATE schedules SET next_run_at_ms=?2, run_count=?3, \
             last_run_at_ms=?4, updated_at_ms=?4 WHERE id=?1 AND next_run_at_ms=?5",
            params![
                schedule_id.as_str(),
                next,
                to_i64(schedule.run_count + 1),
                wall,
                fired,
            ],
        )?;
        if changed != 1 {
            return Ok(Ok(MaterializeOutcome::NotDue));
        }
        insert_run_sql(&tx, &run)?;
        tx.commit()?;
        Ok(Ok(MaterializeOutcome::Materialized(Box::new(run))))
    }

    /// Inserts a run-now row only if the schedule still exists and has
    /// no active run, checked inside the same IMMEDIATE transaction.
    pub fn insert_run_now(&self, run: &RunRow) -> StoreResult<InsertRunOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if schedule_by_id(&tx, &run.schedule_id)?.is_none() {
            return Ok(InsertRunOutcome::ScheduleMissing);
        }
        if let Some(active) = active_run_in(&tx, &run.schedule_id)? {
            return Ok(InsertRunOutcome::Active(Box::new(active)));
        }
        insert_run_sql(&tx, run)?;
        tx.commit()?;
        Ok(InsertRunOutcome::Inserted)
    }

    pub fn mark_schedule_outcome(
        &self,
        schedule_id: &ScheduleId,
        outcome: RunState,
        at_ms: i64,
    ) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "UPDATE schedules SET last_outcome=?2, last_run_at_ms=?3 WHERE id=?1",
            params![schedule_id.as_str(), enum_text(&outcome)?, at_ms],
        )?;
        Ok(())
    }

    // -- runs ------------------------------------------------------------

    pub fn insert_run(&self, run: &RunRow) -> StoreResult<()> {
        let conn = self.lock()?;
        insert_run_sql(&conn, run)
    }

    pub fn get_run(&self, id: &RunId) -> StoreResult<Option<RunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!("SELECT {RUN_COLUMNS} FROM runs WHERE id=?1"))?;
        stmt.query_row(params![id.as_str()], run_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_runs(
        &self,
        schedule_id: Option<&ScheduleId>,
        workspace_id: Option<&WorkspaceId>,
        state: Option<RunState>,
        limit: usize,
    ) -> StoreResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let state_text = state.map(|value| enum_text(&value)).transpose()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs \
             WHERE (?1 IS NULL OR schedule_id=?1) \
               AND (?2 IS NULL OR workspace_id=?2) \
               AND (?3 IS NULL OR state=?3) \
             ORDER BY due_at_ms DESC, rowid DESC LIMIT ?4"
        ))?;
        let rows = stmt.query_map(
            params![
                schedule_id.map(ScheduleId::as_str),
                workspace_id.map(WorkspaceId::as_str),
                state_text,
                to_i64(limit as u64),
            ],
            run_from_row,
        )?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn runs_in_state(&self, state: RunState) -> StoreResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(&format!(
            "SELECT {RUN_COLUMNS} FROM runs WHERE state=?1 ORDER BY queue_order_at_ms, id"
        ))?;
        let rows = stmt.query_map(params![enum_text(&state)?], run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn active_run_for_schedule(&self, schedule_id: &ScheduleId) -> StoreResult<Option<RunRow>> {
        let conn = self.lock()?;
        active_run_in(&conn, schedule_id)
    }

    pub fn count_runs_in_state(&self, state: RunState) -> StoreResult<u64> {
        let conn = self.lock()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM runs WHERE state=?1",
            params![enum_text(&state)?],
            |row| row.get(0),
        )?;
        Ok(to_u64(count))
    }

    /// Queued runs eligible to claim under store-level rules, oldest
    /// first (eligible-oldest, DES-G5-304): schedule switches on, no
    /// other active run for the schedule, no earlier queued run for the
    /// schedule, and no shared-workspace lock held by another running
    /// shared run. A blocked candidate never blocks later candidates.
    pub fn eligible_queued(&self) -> StoreResult<Vec<RunRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT r.* FROM runs r \
             JOIN schedules s ON s.id=r.schedule_id \
             WHERE r.state='queued' AND s.enabled=1 AND s.paused=0 \
               AND NOT EXISTS (SELECT 1 FROM runs o WHERE o.id<>r.id \
                     AND o.schedule_id=r.schedule_id \
                     AND o.state IN ('running','needs_approval')) \
               AND NOT EXISTS (SELECT 1 FROM runs o WHERE o.id<>r.id \
                     AND o.schedule_id=r.schedule_id AND o.state='queued' \
                     AND (o.queue_order_at_ms<r.queue_order_at_ms \
                          OR (o.queue_order_at_ms=r.queue_order_at_ms AND o.id<r.id))) \
               AND (r.isolation<>'shared' OR NOT EXISTS (SELECT 1 FROM runs o \
                     WHERE o.id<>r.id AND o.workspace_id=r.workspace_id \
                       AND o.isolation='shared' AND o.state='running')) \
             ORDER BY r.queue_order_at_ms, r.id",
        )?;
        let rows = stmt.query_map([], run_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    /// Atomic claim: exactly one caller moves the row queued -> running.
    pub fn claim_run(
        &self,
        run_id: &RunId,
        claim_token: &str,
        wall_now_ms: i64,
        lease_expires_wall_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='running', claim_token=?2, lease_expires_at_ms=?3, \
             heartbeat_at_ms=?4, started_at_ms=?4 \
             WHERE id=?1 AND state='queued' AND claim_token IS NULL",
            params![
                run_id.as_str(),
                claim_token,
                lease_expires_wall_ms,
                wall_now_ms
            ],
        )? == 1)
    }

    pub fn heartbeat_run(
        &self,
        run_id: &RunId,
        claim_token: &str,
        wall_now_ms: i64,
        lease_expires_wall_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET heartbeat_at_ms=?3, lease_expires_at_ms=?4 \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                wall_now_ms,
                lease_expires_wall_ms
            ],
        )? == 1)
    }

    /// Records the session/worktree an executor opened for its attempt.
    pub fn record_attempt_session(
        &self,
        run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET session_id=COALESCE(?3, session_id), \
             worktree_id=COALESCE(?4, worktree_id) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                session_id.map(SessionId::as_str),
                worktree_id,
            ],
        )? == 1)
    }

    /// Settle guarded by `(run_id, claim_token)` (DES-G5-304).
    pub fn settle_run(
        &self,
        run_id: &RunId,
        claim_token: &str,
        fields: &SettleFields,
        finished_at_ms: i64,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state=?3, stop_reason=COALESCE(?4, stop_reason), \
             error=COALESCE(?5, error), finished_at_ms=?6, pending_approval=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, \
             session_id=COALESCE(?7, session_id), checkpoint_id=COALESCE(?8, checkpoint_id), \
             summary_item_id=COALESCE(?9, summary_item_id), \
             worktree_id=COALESCE(?10, worktree_id), changeset_id=COALESCE(?11, changeset_id), \
             merge_state=COALESCE(?12, merge_state), \
             turns_used=COALESCE(?13, turns_used), tokens_used=COALESCE(?14, tokens_used), \
             spent_usd=COALESCE(?15, spent_usd) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                enum_text(&fields.state)?,
                fields.stop_reason,
                fields.error,
                finished_at_ms,
                fields.session_id.as_ref().map(SessionId::as_str),
                fields.checkpoint_id,
                fields.summary_item_id.as_ref().map(|id| id.as_str()),
                fields.worktree_id,
                fields
                    .changeset_id
                    .as_ref()
                    .map(windagent_protocol::v3::ChangeSetId::as_str),
                fields
                    .merge_state
                    .map(|state| enum_text(&state))
                    .transpose()?,
                fields.turns_used.map(to_i64),
                fields.tokens_used.map(to_i64),
                fields.spent_usd,
            ],
        )? == 1)
    }

    /// running -> needs_approval, guarded by the attempt token.
    pub fn request_approval(
        &self,
        run_id: &RunId,
        claim_token: &str,
        pending: &PendingApproval,
        fields: &SettleFields,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='needs_approval', pending_approval=?3, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, \
             session_id=COALESCE(?4, session_id), checkpoint_id=COALESCE(?5, checkpoint_id), \
             summary_item_id=COALESCE(?6, summary_item_id), worktree_id=COALESCE(?7, worktree_id), \
             turns_used=COALESCE(?8, turns_used), tokens_used=COALESCE(?9, tokens_used) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                serde_json::to_string(pending)?,
                fields.session_id.as_ref().map(SessionId::as_str),
                fields.checkpoint_id,
                fields.summary_item_id.as_ref().map(|id| id.as_str()),
                fields.worktree_id,
                fields.turns_used.map(to_i64),
                fields.tokens_used.map(to_i64),
            ],
        )? == 1)
    }

    /// Moves a run back to queued as a fresh attempt: counters and the
    /// previous attempt's session links are reset (DES-G5-303).
    pub fn requeue_run(
        &self,
        run_id: &RunId,
        from_state: RunState,
        new_attempt: u64,
        queue_order_at_ms: i64,
        clear_pending: bool,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='queued', attempt=?3, queue_order_at_ms=?4, \
             session_id=NULL, checkpoint_id=NULL, summary_item_id=NULL, \
             changeset_id=NULL, merge_state='none', worktree_id=NULL, \
             turns_used=0, tokens_used=0, spent_usd='0', stop_reason=NULL, error=NULL, \
             started_at_ms=NULL, finished_at_ms=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, \
             pending_approval=CASE WHEN ?5 THEN NULL ELSE pending_approval END \
             WHERE id=?1 AND state=?2",
            params![
                run_id.as_str(),
                enum_text(&from_state)?,
                to_i64(new_attempt),
                queue_order_at_ms,
                clear_pending,
            ],
        )? == 1)
    }

    pub fn cancel_run(&self, run_id: &RunId, finished_at_ms: i64) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET state='cancelled', pending_approval=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, finished_at_ms=?2 \
             WHERE id=?1 AND state IN ('queued','running','needs_approval','interrupted')",
            params![run_id.as_str(), finished_at_ms],
        )? == 1)
    }

    /// Records session/worktree/checkpoint opened for an attempt.
    pub fn record_attempt_details(
        &self,
        run_id: &RunId,
        claim_token: &str,
        session_id: Option<&SessionId>,
        worktree_id: Option<&str>,
        checkpoint_id: Option<&str>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE runs SET session_id=COALESCE(?3, session_id), \
             worktree_id=COALESCE(?4, worktree_id), checkpoint_id=COALESCE(?5, checkpoint_id) \
             WHERE id=?1 AND state='running' AND claim_token=?2",
            params![
                run_id.as_str(),
                claim_token,
                session_id.map(SessionId::as_str),
                worktree_id,
                checkpoint_id,
            ],
        )? == 1)
    }

    /// Atomic approvals/decide allow: validates `action_key` against the
    /// stored pending approval inside one IMMEDIATE transaction, appends
    /// it to `preapproved_keys`, and requeues the run as a fresh attempt.
    pub fn decide_pending(
        &self,
        run_id: &RunId,
        action_key: &str,
        new_attempt: u64,
        wall: i64,
    ) -> StoreResult<DecideOutcome> {
        let mut conn = self.lock()?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row: Option<(String, Option<String>, String)> = tx
            .query_row(
                "SELECT state, pending_approval, preapproved_keys FROM runs WHERE id=?1",
                params![run_id.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let Some((state_text, pending_text, keys_text)) = row else {
            return Ok(DecideOutcome::NotFound);
        };
        let state: RunState =
            serde_json::from_str(&format!("\"{state_text}\"")).unwrap_or(RunState::Queued);
        if state != RunState::NeedsApproval {
            return Ok(DecideOutcome::NotPending);
        }
        let Some(pending_text) = pending_text else {
            return Ok(DecideOutcome::NotPending);
        };
        let pending: PendingApproval = match serde_json::from_str(&pending_text) {
            Ok(pending) => pending,
            Err(_) => return Ok(DecideOutcome::NotPending),
        };
        if pending.action_key != action_key {
            return Ok(DecideOutcome::Stale);
        }
        let mut keys: Vec<String> = serde_json::from_str(&keys_text).unwrap_or_default();
        if !keys.iter().any(|key| key == action_key) {
            keys.push(action_key.to_string());
        }
        let changed = tx.execute(
            "UPDATE runs SET state='queued', attempt=?3, queue_order_at_ms=?4, \
             session_id=NULL, checkpoint_id=NULL, summary_item_id=NULL, \
             changeset_id=NULL, merge_state='none', worktree_id=NULL, \
             turns_used=0, tokens_used=0, spent_usd='0', stop_reason=NULL, error=NULL, \
             started_at_ms=NULL, finished_at_ms=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, pending_approval=NULL, \
             preapproved_keys=?5 \
             WHERE id=?1 AND state='needs_approval'",
            params![
                run_id.as_str(),
                action_key,
                to_i64(new_attempt),
                wall,
                serde_json::to_string(&keys).unwrap_or_default(),
            ],
        )?;
        if changed != 1 {
            return Ok(DecideOutcome::NotPending);
        }
        tx.commit()?;
        Ok(DecideOutcome::Approved)
    }

    pub fn count_runs_by_state(&self) -> StoreResult<std::collections::BTreeMap<RunState, u64>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare("SELECT state, COUNT(*) FROM runs GROUP BY state")?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?;
        let mut counts = std::collections::BTreeMap::new();
        for row in rows {
            let (state_text, count) = row?;
            if let Ok(state) = serde_json::from_str::<RunState>(&format!("\"{state_text}\"")) {
                counts.insert(state, to_u64(count));
            }
        }
        Ok(counts)
    }

    /// Earliest next due time among enabled, unpaused schedules.
    pub fn next_due_any(&self) -> StoreResult<Option<i64>> {
        let conn = self.lock()?;
        let next: Option<i64> = conn.query_row(
            "SELECT MIN(next_run_at_ms) FROM schedules WHERE enabled=1 AND paused=0",
            [],
            |row| row.get(0),
        )?;
        Ok(next)
    }

    // -- background worktree registry (DES-G5-307) ------------------------

    pub fn insert_worktree(&self, row: &WorktreeRow) -> StoreResult<()> {
        let conn = self.lock()?;
        conn.execute(
            "INSERT INTO background_worktrees (worktree_id, run_id, workspace_id, path, \
             base_head_sha, state, changeset_id, created_at_ms, finished_at_ms) \
             VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![
                row.worktree_id,
                row.run_id.as_ref().map(RunId::as_str),
                row.workspace_id.as_ref().map(WorkspaceId::as_str),
                row.path,
                row.base_head_sha,
                enum_text(&row.state)?,
                row.changeset_id
                    .as_ref()
                    .map(windagent_protocol::v3::ChangeSetId::as_str),
                row.created_at_ms,
                row.finished_at_ms,
            ],
        )?;
        Ok(())
    }

    pub fn update_worktree_state(
        &self,
        worktree_id: &str,
        state: WorktreeState,
        changeset_id: Option<&windagent_protocol::v3::ChangeSetId>,
        finished_at_ms: Option<i64>,
    ) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE background_worktrees SET state=?2, \
             changeset_id=COALESCE(?3, changeset_id), finished_at_ms=COALESCE(?4, finished_at_ms) \
             WHERE worktree_id=?1",
            params![
                worktree_id,
                enum_text(&state)?,
                changeset_id.map(windagent_protocol::v3::ChangeSetId::as_str),
                finished_at_ms,
            ],
        )? == 1)
    }

    pub fn set_worktree_base_sha(&self, worktree_id: &str, sha: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "UPDATE background_worktrees SET base_head_sha=?2 WHERE worktree_id=?1",
            params![worktree_id, sha],
        )? == 1)
    }

    pub fn get_worktree(&self, worktree_id: &str) -> StoreResult<Option<WorktreeRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT worktree_id, run_id, workspace_id, path, base_head_sha, state, \
             changeset_id, created_at_ms, finished_at_ms \
             FROM background_worktrees WHERE worktree_id=?1",
        )?;
        stmt.query_row(params![worktree_id], worktree_from_row)
            .optional()
            .map_err(Into::into)
    }

    pub fn list_worktrees(&self) -> StoreResult<Vec<WorktreeRow>> {
        let conn = self.lock()?;
        let mut stmt = conn.prepare(
            "SELECT worktree_id, run_id, workspace_id, path, base_head_sha, state, \
             changeset_id, created_at_ms, finished_at_ms \
             FROM background_worktrees ORDER BY created_at_ms, worktree_id",
        )?;
        let rows = stmt.query_map([], worktree_from_row)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(Into::into)
    }

    pub fn delete_worktree(&self, worktree_id: &str) -> StoreResult<bool> {
        let conn = self.lock()?;
        Ok(conn.execute(
            "DELETE FROM background_worktrees WHERE worktree_id=?1",
            params![worktree_id],
        )? == 1)
    }

    /// Crash recovery: every still-running row becomes interrupted.
    pub fn interrupt_running(&self, finished_at_ms: i64) -> StoreResult<u64> {
        let conn = self.lock()?;
        let changed = conn.execute(
            "UPDATE runs SET state='interrupted', pending_approval=NULL, claim_token=NULL, \
             lease_expires_at_ms=NULL, heartbeat_at_ms=NULL, finished_at_ms=?1 \
             WHERE state='running'",
            params![finished_at_ms],
        )?;
        Ok(to_u64(changed as i64))
    }
}

fn insert_run_sql(conn: &Connection, run: &RunRow) -> StoreResult<()> {
    conn.execute(
        &format!("INSERT INTO runs ({RUN_COLUMNS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21,?22,?23,?24,?25,?26,?27,?28,?29,?30,?31,?32,?33,?34,?35)"),
        params![
            run.id.as_str(),
            run.schedule_id.as_str(),
            bare(&run.state),
            run.due_at_ms,
            i64::from(run.catch_up),
            run.session_id.as_ref().map(|id| id.as_str().to_string()),
            to_i64(run.attempt),
            run.claim_token.clone(),
            run.pending_approval
                .as_ref()
                .map(|pending| serde_json::to_string(pending).unwrap_or_default()),
            serde_json::to_string(&run.preapproved_keys).unwrap_or_default(),
            run.queue_order_at_ms,
            run.prompt.as_str(),
            run.model_ref
                .as_ref()
                .map(|model| serde_json::to_string(model).unwrap_or_default()),
            run.workspace_id.as_str(),
            bare(&run.mode),
            bare(&run.isolation),
            serde_json::to_string(&run.delegate_agents).unwrap_or_default(),
            serde_json::to_string(&run.mcp_servers).unwrap_or_default(),
            run.per_run_max_turns.map(to_i64),
            run.per_run_max_tokens.map(to_i64),
            run.per_run_timeout_secs.map(to_i64),
            run.lease_expires_at_ms,
            run.heartbeat_at_ms,
            run.checkpoint_id.clone(),
            run.summary_item_id.as_ref().map(|id| id.as_str().to_string()),
            run.worktree_id.clone(),
            run.changeset_id.as_ref().map(|id| id.as_str().to_string()),
            bare(&run.merge_state),
            to_i64(run.turns_used),
            to_i64(run.tokens_used),
            run.spent_usd.as_str(),
            run.stop_reason.clone(),
            run.error.clone(),
            run.started_at_ms,
            run.finished_at_ms,
        ],
    )?;
    Ok(())
}
