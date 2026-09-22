//! Persistence vocabulary: schema DDL, row projections and value mapping.
//!
//! Kept separate from [`super::RequestStore`] so the store logic stays small and
//! the on-disk contract is readable on its own.

use wind_model::domain::{CommitmentReason, ModelStreamEvent, Timestamp};

use crate::protocol::RequestState;

pub const SCHEMA: &str = r#"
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

pub(crate) fn parse_timestamp(raw: &str) -> Result<Timestamp, StoreError> {
    Timestamp::parse(raw).map_err(|_| StoreError::InvalidTimestamp(raw.to_string()))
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
