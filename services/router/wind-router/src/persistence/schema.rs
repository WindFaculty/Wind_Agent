//! Persistence vocabulary: schema DDL, row projections and value mapping.
//!
//! Kept separate from [`super::RequestStore`] so the store logic stays small and
//! the on-disk contract is readable on its own.

use wind_model::domain::{CommitmentReason, ModelStreamEvent, Timestamp};

use crate::protocol::RequestState;

/// Request/attempt/event/ownership tables. Applied together with
/// [`QUOTA_WINDOW_SCHEMA`] (see [`SCHEMA`]), so a store opened on a file created
/// by an earlier build ends up with every table it needs.
const REQUEST_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS router_requests (
    request_id           TEXT PRIMARY KEY,
    idempotency_key      TEXT NOT NULL,
    payload_hash         TEXT NOT NULL,
    payload_json         TEXT NOT NULL,
    state                TEXT NOT NULL,
    created_at_utc       TEXT NOT NULL,
    updated_at_utc       TEXT NOT NULL,
    deadline_utc         TEXT NOT NULL,
    next_eligible_at_utc TEXT,
    committed            INTEGER NOT NULL DEFAULT 0,
    attempts_count       INTEGER NOT NULL DEFAULT 0,
    owner_generation     INTEGER NOT NULL DEFAULT 1,
    final_response_json  TEXT,
    error_json           TEXT,
    commitment_reason    TEXT,
    instance_id          TEXT,
    attempts_json        TEXT
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_router_requests_idempotency
    ON router_requests(idempotency_key);
-- H1: `count_non_terminal()` filters `state NOT IN (...)` and runs on every
-- submit (inside the bounded-insert transaction) and on every `/metrics`
-- scrape. Without this index the filter reads the whole table b-tree, including
-- every terminal request's `payload_json` / `final_response_json` blobs.
-- H6: the startup recovery sweep pages one state at a time ordered by
-- `request_id` (see `RequestStore::list_by_state_page`). `(state)` alone already
-- narrows the seek but leaves `ORDER BY request_id` to a temp b-tree, so the
-- page walk sorts every page; `(state, request_id)` is already in that order.
-- The whole batch is re-run on every open and every statement is
-- `IF NOT EXISTS`, which is the whole migration for a database that predates
-- the index — but `IF NOT EXISTS` cannot change the columns of an index that
-- already exists, so `RequestStore::ensure_state_index` drops and recreates a
-- mismatched one.
-- ponytail: `NOT IN` cannot be answered by index seeks, so SQLite still reports
-- `SCAN ... USING COVERING INDEX` here — the win is that the scan never touches
-- the table b-tree. If a 50k-row store still shows the scrape in profiles,
-- make this partial (`WHERE state NOT IN ('Succeeded','Failed','Cancelled',
-- 'Expired')`): the scanned b-tree then holds only the <= `max_pending_requests`
-- live rows, at the cost of no longer serving the hourly prune's terminal scan.
CREATE INDEX IF NOT EXISTS idx_router_requests_state
    ON router_requests(state, request_id);

CREATE TABLE IF NOT EXISTS router_attempts (
    attempt_id       TEXT PRIMARY KEY,
    request_id       TEXT NOT NULL REFERENCES router_requests(request_id),
    attempt_number   INTEGER NOT NULL,
    generation       INTEGER NOT NULL,
    provider_id      TEXT NOT NULL,
    model_id         TEXT NOT NULL,
    credential_ref   TEXT NOT NULL,
    started_at_utc   TEXT NOT NULL,
    finished_at_utc  TEXT,
    outcome          TEXT NOT NULL,
    error_kind       TEXT,
    usage_json       TEXT
);

CREATE TABLE IF NOT EXISTS router_events (
    request_id     TEXT NOT NULL REFERENCES router_requests(request_id),
    seq            INTEGER NOT NULL,
    event_type     TEXT NOT NULL,
    event_json     TEXT NOT NULL,
    created_at_utc TEXT NOT NULL,
    PRIMARY KEY (request_id, seq)
);

CREATE TABLE IF NOT EXISTS router_ownership (
    service_id           TEXT PRIMARY KEY,
    owner_generation     INTEGER NOT NULL,
    lease_expires_at_utc TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS router_request_policy (
    request_id       TEXT PRIMARY KEY,
    policy_revision  INTEGER NOT NULL,
    pinned_at_utc    TEXT NOT NULL
);
"#;

/// `router_quota_windows` — one declared quota window per credential group
/// (Phase 5 §6.4), plus the usage the router observed against it.
///
/// Its own batch rather than a slice of [`REQUEST_SCHEMA`] because the quota
/// window store may be opened on its own connection, while a request store still
/// has to end up with the table so an existing file catches up. [`SCHEMA`] is the
/// list both are drawn from, so the DDL exists in exactly one place.
///
/// Migration for a database created by an earlier build: this is the whole of
/// it. `CREATE TABLE IF NOT EXISTS` runs inside the same `execute_batch` sweep as
/// the rest of the schema, on every open, so opening an existing file adds the
/// table and keeps its rows. It is idempotent for the same reason the whole
/// schema is: the batch is re-run on every open, so a file that predates the
/// table catches up with no version marker, no operator step and no rebuild.
/// `used_tokens`/`used_usd` default to 0 rather than NULL so "nothing spent yet"
/// and "spend unknown" are not two states a reader has to tell apart; a row for
/// a group the configuration does not declare is inert, because the pool only
/// reads a group it was given a window for.
pub const QUOTA_WINDOW_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS router_quota_windows (
    group_id       TEXT PRIMARY KEY,
    window_seconds INTEGER NOT NULL,
    token_ceiling  INTEGER NOT NULL,
    resets_at_utc  TEXT NOT NULL,
    used_tokens    INTEGER NOT NULL DEFAULT 0,
    used_usd       REAL    NOT NULL DEFAULT 0.0
);
"#;

/// Every statement a fresh (or pre-existing) request-store file must end up
/// with, applied as two `IF NOT EXISTS` batches on every open — which is the
/// whole migration story for a file created by an earlier build.
pub const SCHEMA: &[&str] = &[REQUEST_SCHEMA, QUOTA_WINDOW_SCHEMA];

/// Attempt outcome vocabulary.
pub const ATTEMPT_RUNNING: &str = "Running";
pub const ATTEMPT_COMPLETED: &str = "Completed";
pub const ATTEMPT_FAILED: &str = "Failed";
pub const ATTEMPT_INTERRUPTED: &str = "Interrupted";
pub const ATTEMPT_UNKNOWN: &str = "UnknownOutcome";

/// Store failures surfaced to the service layer.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid persisted state {0:?}")]
    InvalidState(String),
    #[error("invalid persisted timestamp {0:?}")]
    InvalidTimestamp(String),
    #[error("request not found: {0}")]
    NotFound(String),
}

/// Row projection of `router_requests`.
#[derive(Debug, Clone)]
pub struct StoredRequest {
    pub request_id: String,
    pub idempotency_key: String,
    pub payload_hash: String,
    pub payload_json: String,
    pub state: RequestState,
    pub created_at_utc: Timestamp,
    pub updated_at_utc: Timestamp,
    pub deadline_utc: Timestamp,
    pub next_eligible_at_utc: Option<Timestamp>,
    pub committed: bool,
    pub attempts_count: u32,
    pub owner_generation: u64,
    pub final_response_json: Option<String>,
    pub error_json: Option<String>,
    pub commitment_reason: Option<CommitmentReason>,
    pub instance_id: Option<String>,
    pub attempts_json: Option<String>,
}

/// Row projection used by the startup recovery sweep. The column order it is
/// read in is fixed by `LIST_BY_STATE_PAGE_SQL` in `persistence.rs`.
///
/// Deliberately narrower than [`StoredRequest`]: the sweep only compares a
/// deadline, reads a cooldown and pushes the id, and a full row carries the two
/// blobs that dominate a stored request (`payload_json`, `final_response_json`).
/// `state` is absent because the caller asked for one state and already knows it.
#[derive(Debug, Clone)]
pub struct RecoverRow {
    pub request_id: String,
    pub deadline_utc: Timestamp,
    pub next_eligible_at_utc: Option<Timestamp>,
    pub committed: bool,
}

/// Insert parameters for a new logical request.
pub struct NewRequest<'a> {
    pub request_id: &'a str,
    pub idempotency_key: &'a str,
    pub payload_hash: &'a str,
    pub payload_json: &'a str,
    pub created_at: Timestamp,
    pub deadline: Timestamp,
    pub generation: u64,
}

/// A request the startup sweep decided to resume.
#[derive(Debug, Clone)]
pub struct ResumeEntry {
    pub request_id: String,
    pub ready_at: Timestamp,
}

/// Row projection of `router_attempts`.
#[derive(Debug, Clone)]
pub struct PersistedAttempt {
    pub attempt_id: String,
    pub attempt_number: u32,
    pub generation: u64,
    pub provider_id: String,
    pub model_id: String,
    pub started_at_utc: String,
    pub finished_at_utc: Option<String>,
    pub outcome: String,
    pub error_kind: Option<String>,
    pub usage_json: Option<String>,
}

pub(crate) const REQUEST_COLUMNS: &str =
    "request_id, idempotency_key, payload_hash, payload_json, state, \
created_at_utc, updated_at_utc, deadline_utc, next_eligible_at_utc, committed, attempts_count, \
owner_generation, final_response_json, error_json, commitment_reason, instance_id, attempts_json";

pub(crate) fn map_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRequest> {
    let state_raw: String = row.get(4)?;
    let state = RequestState::from_db_str(&state_raw).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            4,
            rusqlite::types::Type::Text,
            Box::new(StoreError::InvalidState(state_raw)),
        )
    })?;
    let created_raw: String = row.get(5)?;
    let updated_raw: String = row.get(6)?;
    let deadline_raw: String = row.get(7)?;
    let next_raw: Option<String> = row.get(8)?;
    Ok(StoredRequest {
        request_id: row.get(0)?,
        idempotency_key: row.get(1)?,
        payload_hash: row.get(2)?,
        payload_json: row.get(3)?,
        state,
        created_at_utc: parse_timestamp_sql(5, &created_raw)?,
        updated_at_utc: parse_timestamp_sql(6, &updated_raw)?,
        deadline_utc: parse_timestamp_sql(7, &deadline_raw)?,
        next_eligible_at_utc: next_raw
            .as_deref()
            .map(|raw| parse_timestamp_sql(8, raw))
            .transpose()?,
        committed: row.get::<_, i64>(9)? != 0,
        attempts_count: row.get::<_, i64>(10)?.max(0) as u32,
        owner_generation: row.get::<_, i64>(11)?.max(0) as u64,
        final_response_json: row.get(12)?,
        error_json: row.get(13)?,
        commitment_reason: row
            .get::<_, Option<String>>(14)?
            .and_then(|raw| parse_reason(&raw)),
        instance_id: row.get(15)?,
        attempts_json: row.get(16)?,
    })
}

/// Row mapper for [`RecoverRow`], mirroring [`map_request`] for the projection
/// the recovery page walk selects.
pub(crate) fn map_recover_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RecoverRow> {
    let deadline_raw: String = row.get(1)?;
    let next_raw: Option<String> = row.get(2)?;
    Ok(RecoverRow {
        request_id: row.get(0)?,
        deadline_utc: parse_timestamp_sql(1, &deadline_raw)?,
        next_eligible_at_utc: next_raw
            .as_deref()
            .map(|raw| parse_timestamp_sql(2, raw))
            .transpose()?,
        committed: row.get::<_, i64>(3)? != 0,
    })
}

pub(crate) fn parse_timestamp(raw: &str) -> Result<Timestamp, StoreError> {
    Timestamp::parse(raw).map_err(|_| StoreError::InvalidTimestamp(raw.to_string()))
}

/// Chronological sort key for a canonical-UTC timestamp column, as a SQL
/// expression over `operand` (a column name or a bind parameter).
///
/// `Timestamp::to_rfc3339_utc` trims trailing zeros off the fraction, so what
/// lands in a TEXT column is **variable width**: `...T10:00:00Z`,
/// `...T10:00:00.5Z`, `...T10:00:00.504Z`. Compared as TEXT that is not
/// chronological — `'.'` (0x2E) and `'0'` (0x30) both sort below `'Z'` (0x5A),
/// so 500 ms lands *before* 0 ms of the same second and 504 ms before 500 ms.
/// Every `ORDER BY <timestamp>` and `<timestamp> <op> ?` in this store is
/// written against this expression instead, and the bound goes through the same
/// one so the two sides are padded identically.
///
/// `substr(operand,1,19)` is `YYYY-MM-DDTHH:MM:SS`; `substr(operand,21)` is
/// the trimmed fraction plus the trailing `Z`, or the lone `Z` when there is no
/// fraction. Padding *right* to nine digits and keeping the `Z` yields a
/// fixed-width 30-character key, so plain byte order is time order.
/// ponytail: the root fix is to make `to_rfc3339_utc` fixed width, but that
/// changes the canonical format for the whole workspace and only pays off once
/// *every* store that orders a timestamp column can migrate its existing rows
/// in the same release (this one, `budget_journal.rs`, and ~20 more under
/// `infrastructure/`, `runtime/` and `integrations/`). Until they can all be
/// migrated together, normalise in the comparison instead: that is correct for
/// rows already on disk *and* rows written later, with no migration. Delete this
/// helper once the format itself is the key.
pub(crate) fn ts_order_key(operand: &str) -> String {
    format!(
        "substr({operand},1,19) || '.' \
         || substr(rtrim(substr({operand},21),'Z') || '000000000',1,9) || 'Z'"
    )
}

fn parse_timestamp_sql(index: usize, raw: &str) -> rusqlite::Result<Timestamp> {
    parse_timestamp(raw).map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            index,
            rusqlite::types::Type::Text,
            Box::new(StoreError::InvalidTimestamp(raw.to_string())),
        )
    })
}

pub(crate) fn commitment_db(reason: CommitmentReason) -> &'static str {
    match reason {
        CommitmentReason::UserVisibleContent => "user_visible_content",
        CommitmentReason::ExternalAction => "external_action",
    }
}

fn parse_reason(raw: &str) -> Option<CommitmentReason> {
    match raw {
        "user_visible_content" => Some(CommitmentReason::UserVisibleContent),
        "external_action" => Some(CommitmentReason::ExternalAction),
        _ => None,
    }
}

pub(crate) fn commitment_reason_of(event: &ModelStreamEvent) -> Option<CommitmentReason> {
    match event {
        ModelStreamEvent::Committed { reason, .. } => Some(*reason),
        _ => None,
    }
}

pub(crate) fn event_type(event: &ModelStreamEvent) -> &'static str {
    match event {
        ModelStreamEvent::Started { .. } => "started",
        ModelStreamEvent::TextDelta { .. } => "text_delta",
        ModelStreamEvent::ReasoningDelta { .. } => "reasoning_delta",
        ModelStreamEvent::ToolCallStarted { .. } => "tool_call_started",
        ModelStreamEvent::ToolCallArgumentsDelta { .. } => "tool_call_arguments_delta",
        ModelStreamEvent::ToolCallCompleted { .. } => "tool_call_completed",
        ModelStreamEvent::UsageUpdate { .. } => "usage_update",
        ModelStreamEvent::Committed { .. } => "committed",
        ModelStreamEvent::Completed { .. } => "completed",
        ModelStreamEvent::Cancelled => "cancelled",
        ModelStreamEvent::Error { .. } => "error",
    }
}

pub(crate) fn error_kind(error_json: Option<&str>) -> Option<String> {
    let raw = error_json?;
    let value: serde_json::Value = serde_json::from_str(raw).ok()?;
    value
        .get("kind")
        .and_then(|kind| kind.as_str())
        .map(|kind| kind.to_string())
}
