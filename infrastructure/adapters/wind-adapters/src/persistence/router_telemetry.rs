//! Read-only router telemetry projections (`desktop/05-router-dashboard`).
//!
//! The router dashboard reads two databases, both owned elsewhere:
//!
//! * the workspace DB (`model_requests` + `model_usage` + the raw per-attempt
//!   rows `model_request_attempts`) through the caller's [`ReadConn`];
//! * the standalone router's own SQLite file (`router_requests`,
//!   `router_attempts`, `provider_health.db`), opened **read-only** here when
//!   the runtime knows its path (`WIND_ROUTER_DB`).
//!
//! All SQL lives in this adapter because `SQLite -> platform/adapters/router`
//! is the repository's import rule (`tests/architecture/forbidden_imports.rs`).
//! Nothing here writes: the router process is the single writer of its file
//! and the host is the single writer of the workspace DB.

use std::collections::HashMap;
use std::path::Path;

use rusqlite::{params, OptionalExtension};
use wind_platform::database::{ReadConn, StorageError};

/// One `model_requests` row joined with `model_usage`, for the request list and
/// detail. Absent usage columns are `None` (UNKNOWN), never zeroed.
#[derive(Debug, Clone)]
pub struct RouterRequestRow {
    pub request_id: String,
    pub session_id: String,
    pub provider: String,
    pub model_id: String,
    pub state: String,
    pub requested_at: String,
    pub first_token_at: Option<String>,
    pub finished_at: Option<String>,
    pub error_kind: Option<String>,
    pub error_code: Option<String>,
    pub response_json: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    /// Workspace attempt rows for this request; 0 in router-backed workspaces
    /// (the sink is disabled, see `composition/providers.rs`).
    pub attempt_count: u32,
    pub attempt_fallback: bool,
}

/// One `model_requests` row for the dashboard window scan.
#[derive(Debug, Clone)]
pub struct RouterWindowRow {
    pub provider: String,
    pub model_id: String,
    pub state: String,
    pub requested_at: String,
    pub first_token_at: Option<String>,
    pub finished_at: Option<String>,
    pub error_kind: Option<String>,
    pub error_code: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

/// One physical attempt from `model_request_attempts`.
#[derive(Debug, Clone)]
pub struct RouterAttemptRow {
    pub seq: u32,
    pub provider_id: String,
    pub model: String,
    pub outcome: String,
    pub error_code: Option<String>,
    pub latency_ms: u64,
    pub at_ms: u64,
}

/// One `router_attempts` row from the standalone router's DB.
#[derive(Debug, Clone)]
pub struct RouterSidecarAttemptRow {
    pub seq: u32,
    pub provider_id: String,
    pub model: String,
    pub credential_ref: String,
    pub started_at_utc: String,
    pub finished_at_utc: Option<String>,
    pub outcome: String,
    pub error_kind: Option<String>,
}

/// One `provider_health` row from a shared health store.
#[derive(Debug, Clone)]
pub struct ProviderHealthRow {
    pub scope_key: String,
    pub state: String,
    pub consecutive_failures: u32,
    pub cooldown_until_ms: Option<i64>,
    pub rate_limit_streak: u32,
    pub updated_at_ms: Option<i64>,
}

/// The two preview blobs the router persists for one request.
#[derive(Debug, Clone)]
pub struct RouterRequestPreview {
    pub payload_json: Option<String>,
    pub final_response_json: Option<String>,
}

const TERMINAL_STATES_SQL: &str =
    "'COMPLETED','FAILED','CANCELLED','INTERRUPTED'";

/// Total durable logical requests, for "no telemetry exists yet" detection.
pub fn count_model_requests(conn: &ReadConn<'_>) -> Result<u64, StorageError> {
    let count: i64 =
        conn.raw()
            .query_row("SELECT COUNT(*) FROM model_requests", [], |row| row.get(0))?;
    Ok(count.max(0) as u64)
}

/// Requests currently in flight (nonterminal states).
pub fn count_active_model_requests(conn: &ReadConn<'_>) -> Result<u64, StorageError> {
    let count: i64 = conn.raw().query_row(
        &format!("SELECT COUNT(*) FROM model_requests WHERE state NOT IN ({TERMINAL_STATES_SQL})"),
        [],
        |row| row.get(0),
    )?;
    Ok(count.max(0) as u64)
}

/// Rows requested at or after `since_rfc3339`, newest data included. The
/// comparison goes through `julianday` because the persisted timestamps are
/// variable-width RFC3339 TEXT (see `wind-router/src/persistence/schema.rs`);
/// byte order is not chronological for them.
pub fn window_rows(
    conn: &ReadConn<'_>,
    since_rfc3339: &str,
) -> Result<Vec<RouterWindowRow>, StorageError> {
    let mut statement = conn.raw().prepare(
        "SELECT r.provider, r.model_id, r.state, r.requested_at, r.first_token_at, r.finished_at, \
                r.error_kind, r.error_code, \
                u.input_tokens, u.output_tokens, u.cache_read_tokens, u.cache_write_tokens, \
                u.total_tokens, u.cost_usd \
         FROM model_requests r LEFT JOIN model_usage u ON u.request_id = r.request_id \
         WHERE julianday(r.requested_at) >= julianday(?1)",
    )?;
    let rows = statement
        .query_map(params![since_rfc3339], map_window_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Durable terminal requests, newest first, with the workspace attempt count
/// and fallback flag folded in.
pub fn list_requests(
    conn: &ReadConn<'_>,
    provider_id: Option<&str>,
    model: Option<&str>,
    result: Option<&str>,
    session_id: Option<&str>,
    limit: u32,
) -> Result<Vec<RouterRequestRow>, StorageError> {
    let mut statement = conn.raw().prepare(&format!(
        "SELECT r.request_id, r.session_id, r.provider, r.model_id, r.state, r.requested_at, \
                r.first_token_at, r.finished_at, r.error_kind, r.error_code, r.response_json, \
                u.input_tokens, u.output_tokens, u.cache_read_tokens, u.cache_write_tokens, \
                u.total_tokens, u.cost_usd, \
                (SELECT COUNT(*) FROM model_request_attempts a WHERE a.request_id = r.request_id), \
                (SELECT COALESCE(MAX(a.fallback), 0) FROM model_request_attempts a WHERE a.request_id = r.request_id) \
         FROM model_requests r LEFT JOIN model_usage u ON u.request_id = r.request_id \
         WHERE r.state IN ({TERMINAL_STATES_SQL}) \
           AND (?1 IS NULL OR r.provider = ?1) \
           AND (?2 IS NULL OR lower(r.model_id) LIKE '%' || lower(?2) || '%') \
           AND (?3 IS NULL OR CASE ?3 \
                 WHEN 'success' THEN r.state = 'COMPLETED' \
                 WHEN 'error' THEN r.state = 'FAILED' \
                 WHEN 'cancelled' THEN r.state IN ('CANCELLED','INTERRUPTED') \
                 ELSE 1 END) \
           AND (?4 IS NULL OR r.session_id = ?4) \
         ORDER BY julianday(r.requested_at) DESC, r.request_id DESC \
         LIMIT ?5"
    ))?;
    let rows = statement
        .query_map(
            params![provider_id, model, result, session_id, limit],
            map_request_row,
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// One terminal request by id.
pub fn request(
    conn: &ReadConn<'_>,
    request_id: &str,
) -> Result<Option<RouterRequestRow>, StorageError> {
    let row = conn
        .raw()
        .query_row(
            "SELECT r.request_id, r.session_id, r.provider, r.model_id, r.state, r.requested_at, \
                    r.first_token_at, r.finished_at, r.error_kind, r.error_code, r.response_json, \
                    u.input_tokens, u.output_tokens, u.cache_read_tokens, u.cache_write_tokens, \
                    u.total_tokens, u.cost_usd, 0, 0 \
             FROM model_requests r LEFT JOIN model_usage u ON u.request_id = r.request_id \
             WHERE r.request_id = ?1",
            params![request_id],
            map_request_row,
        )
        .optional()?;
    Ok(row)
}

/// Physical attempts of one logical request, ordered by the gateway's counter.
pub fn attempts(
    conn: &ReadConn<'_>,
    request_id: &str,
) -> Result<Vec<RouterAttemptRow>, StorageError> {
    let mut statement = conn.raw().prepare(
        "SELECT request_attempt, provider_id, model_id, outcome, error_kind, latency_ms, \
                recorded_at_ms \
         FROM model_request_attempts WHERE request_id = ?1 ORDER BY request_attempt",
    )?;
    let rows = statement
        .query_map(params![request_id], |row| {
            Ok(RouterAttemptRow {
                seq: row.get::<_, i64>(0)?.max(0) as u32,
                provider_id: row.get(1)?,
                model: row.get(2)?,
                outcome: row.get(3)?,
                error_code: row.get(4)?,
                latency_ms: row.get::<_, i64>(5)?.max(0) as u64,
                at_ms: row.get::<_, i64>(6)?.max(0) as u64,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// Whether any attempt of the request was a fallback candidate.
pub fn attempt_fallback(conn: &ReadConn<'_>, request_id: &str) -> Result<bool, StorageError> {
    let value: i64 = conn.raw().query_row(
        "SELECT COALESCE(MAX(fallback), 0) FROM model_request_attempts WHERE request_id = ?1",
        params![request_id],
        |row| row.get(0),
    )?;
    Ok(value != 0)
}

// ---------------------------------------------------------------------------
// Standalone router DB (read-only)
// ---------------------------------------------------------------------------

fn open_router_db(path: &Path) -> Result<rusqlite::Connection, StorageError> {
    use rusqlite::OpenFlags;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let connection = rusqlite::Connection::open_with_flags(path, flags)?;
    // The router writes under WAL; a reader waits briefly instead of failing.
    let _ = connection.busy_timeout(std::time::Duration::from_millis(2_000));
    Ok(connection)
}

/// `router_attempts` rows for one request.
pub fn sidecar_attempts(
    db_path: &Path,
    request_id: &str,
) -> Result<Vec<RouterSidecarAttemptRow>, StorageError> {
    let connection = open_router_db(db_path)?;
    let mut statement = connection.prepare(
        "SELECT attempt_number, provider_id, model_id, credential_ref, started_at_utc, \
                finished_at_utc, outcome, error_kind \
         FROM router_attempts WHERE request_id = ?1 ORDER BY attempt_number",
    )?;
    let rows = statement
        .query_map(params![request_id], |row| {
            Ok(RouterSidecarAttemptRow {
                seq: row.get::<_, i64>(0)?.max(0) as u32,
                provider_id: row.get(1)?,
                model: row.get(2)?,
                credential_ref: row.get(3)?,
                started_at_utc: row.get(4)?,
                finished_at_utc: row.get(5)?,
                outcome: row.get(6)?,
                error_kind: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// `(attempt count, inferred fallback)` per request id. Fallback is inferred
/// from the route switching model — migration 0015's header says a fallback
/// chain walks `route_attempt 1 -> 1` across different models — because
/// `router_attempts` has no fallback column.
pub fn sidecar_attempt_stats(
    db_path: &Path,
    request_ids: &[String],
) -> Result<HashMap<String, (u32, bool)>, StorageError> {
    let connection = open_router_db(db_path)?;
    let mut stats = HashMap::new();
    for chunk in request_ids.chunks(400) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT request_id, COUNT(*), COUNT(DISTINCT model_id), COUNT(DISTINCT provider_id) \
             FROM router_attempts WHERE request_id IN ({placeholders}) GROUP BY request_id"
        );
        let mut statement = connection.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::ToSql> = chunk
            .iter()
            .map(|id| id as &dyn rusqlite::ToSql)
            .collect();
        let rows = statement.query_map(params.as_slice(), |row| {
            let id: String = row.get(0)?;
            let count: i64 = row.get(1)?;
            let models: i64 = row.get(2)?;
            let providers: i64 = row.get(3)?;
            Ok((id, count, models, providers))
        })?;
        for row in rows {
            let (id, count, models, providers) = row?;
            stats.insert(id, (count.max(0) as u32, models > 1 || providers > 1));
        }
    }
    Ok(stats)
}

/// The persisted payload/response blobs of one router request.
pub fn sidecar_request_preview(
    db_path: &Path,
    request_id: &str,
) -> Result<Option<RouterRequestPreview>, StorageError> {
    let connection = open_router_db(db_path)?;
    let preview = connection
        .query_row(
            "SELECT payload_json, final_response_json FROM router_requests WHERE request_id = ?1",
            params![request_id],
            |row| {
                Ok(RouterRequestPreview {
                    payload_json: row.get(0)?,
                    final_response_json: row.get(1)?,
                })
            },
        )
        .optional()?;
    Ok(preview)
}

/// Every row of the router's shared `provider_health.db`, or `None` when that
/// file does not exist (the router never observed a health transition).
pub fn sidecar_provider_health_rows(
    db_path: &Path,
) -> Result<Option<Vec<ProviderHealthRow>>, StorageError> {
    let health_path = db_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .join("provider_health.db");
    if !health_path.is_file() {
        return Ok(None);
    }
    let connection = open_router_db(&health_path)?;
    let mut statement = connection.prepare(
        "SELECT scope_key, state, consecutive_failures, cooldown_until_ms, \
                rate_limit_streak, updated_at_ms \
         FROM provider_health ORDER BY scope_key",
    )?;
    let rows = statement
        .query_map([], |row| {
            Ok(ProviderHealthRow {
                scope_key: row.get(0)?,
                state: row.get(1)?,
                consecutive_failures: row.get::<_, i64>(2)?.max(0) as u32,
                cooldown_until_ms: row.get(3)?,
                rate_limit_streak: row.get::<_, i64>(4)?.max(0) as u32,
                updated_at_ms: row.get(5)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Some(rows))
}

// ---------------------------------------------------------------------------
// Row mappers
// ---------------------------------------------------------------------------

fn nullable_u64(row: &rusqlite::Row<'_>, index: usize) -> rusqlite::Result<Option<u64>> {
    Ok(row
        .get::<_, Option<i64>>(index)?
        .and_then(|value| u64::try_from(value).ok()))
}

fn map_window_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RouterWindowRow> {
    Ok(RouterWindowRow {
        provider: row.get(0)?,
        model_id: row.get(1)?,
        state: row.get(2)?,
        requested_at: row.get(3)?,
        first_token_at: row.get(4)?,
        finished_at: row.get(5)?,
        error_kind: row.get(6)?,
        error_code: row.get(7)?,
        input_tokens: nullable_u64(row, 8)?,
        output_tokens: nullable_u64(row, 9)?,
        cache_read_tokens: nullable_u64(row, 10)?,
        cache_write_tokens: nullable_u64(row, 11)?,
        total_tokens: nullable_u64(row, 12)?,
        cost_usd: row.get(13)?,
    })
}

fn map_request_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<RouterRequestRow> {
    Ok(RouterRequestRow {
        request_id: row.get(0)?,
        session_id: row.get(1)?,
        provider: row.get(2)?,
        model_id: row.get(3)?,
        state: row.get(4)?,
        requested_at: row.get(5)?,
        first_token_at: row.get(6)?,
        finished_at: row.get(7)?,
        error_kind: row.get(8)?,
        error_code: row.get(9)?,
        response_json: row.get(10)?,
        input_tokens: nullable_u64(row, 11)?,
        output_tokens: nullable_u64(row, 12)?,
        cache_read_tokens: nullable_u64(row, 13)?,
        cache_write_tokens: nullable_u64(row, 14)?,
        total_tokens: nullable_u64(row, 15)?,
        cost_usd: row.get(16)?,
        attempt_count: row.get::<_, i64>(17)?.max(0) as u32,
        attempt_fallback: row.get::<_, i64>(18)? != 0,
    })
}
