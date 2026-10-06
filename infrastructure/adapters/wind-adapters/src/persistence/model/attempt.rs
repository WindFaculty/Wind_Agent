//! P3.1 — durable rows for the router's raw per-attempt facts.
//!
//! One row per PHYSICAL attempt, written from the dispatch path through the
//! [`ModelAttemptSink`] port. See `migrations/sqlite/0015_model_request_attempts.sql`
//! for why this is not a second copy of `model_requests`, and why it carries no
//! session or turn.

use crate::persistence::rows::Result;
use rusqlite::params;
use wind_kernel::Timestamp;
use wind_model::application::profile_instrumentation::{
    ModelAttemptEvent, ModelAttemptSink, ModelAttemptSinkError,
};
use wind_model::domain::CallerProvenance;
use wind_model::routing::model_profile::{ModelOutcome, ToolEmission};
use wind_platform::database::{ReadConn, Storage, StorageError, WriteTx};

/// Columns every reader decodes, in `decode_row`'s index order.
///
/// One constant rather than a repeated literal: `decode_row` addresses
/// columns by position, so a list written out twice is a list that can agree in
/// two places today and disagree after one edit. `model_revision` is selected
/// but not decoded — it keeps the positions after it stable, which is cheaper
/// than a name-based row reader and one fewer derived value to keep honest.
const ATTEMPT_COLUMNS: &str = "request_id, request_attempt, route_attempt, model_id, \
     provider_id, instance_id, outcome, tool_args_invalid, tool_emission, latency_ms, \
     fallback, committed, error_kind, failure_phase, input_tokens, output_tokens, \
     cache_read_tokens, cache_write_tokens, reasoning_tokens, total_tokens, cost_usd, \
     cost_source, model_revision, recorded_at, recorded_at_ms, caller_provenance_json";

/// One raw attempt, flattened for the row.
///
/// Every optional field is a real "never observed" marker. None of them ever
/// holds a zero standing in for missing data — a call that consumed no tokens
/// and a call nobody measured are different claims, and only the second one is
/// true when a provider returns no usage block.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRequestAttemptRow {
    pub request_id: String,
    pub request_attempt: u32,
    pub route_attempt: u32,
    pub model_id: String,
    pub provider_id: String,
    pub instance_id: String,
    pub outcome: ModelOutcome,
    pub tool_emission: ToolEmission,
    pub latency_ms: u64,
    pub fallback: bool,
    pub committed: bool,
    pub error_kind: Option<String>,
    pub failure_phase: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<String>,
    /// Unix epoch milliseconds, matching `health::now_ms()` — the clock the
    /// dispatch path already stamps every observation with.
    ///
    /// Milliseconds rather than a `Timestamp` because the router hands this
    /// value over as a `u64` and the column it feeds is the INTEGER the
    /// retention gate compares against. Converting to `Timestamp` would round
    /// to whole seconds at the boundary and make the two columns disagree
    /// about when a row expires.
    pub recorded_at_ms: u64,
    /// Identity the CALLER stated for the logical request, or `None` when it
    /// stated none (P3.4).
    ///
    /// `None` is a real answer, not a placeholder: it is what a row written
    /// before migration 0016 reads, and what a call through the pre-existing
    /// `stream` entry point reads. It is never an inferred agent version and
    /// never a version named "unknown" — the store asserts no identity it was
    /// not handed.
    ///
    /// Stored as one JSON object in `caller_provenance_json` (0016) rather than
    /// five columns, because the five are always read and written as a block and
    /// `deny_unknown_fields` on `CallerProvenance` makes the object a single
    /// schema version. It rides on this same row under the same
    /// `(request_id, request_attempt)` key, so it cannot describe one attempt
    /// while the rest of the row describes another.
    pub caller_provenance: Option<CallerProvenance>,
}

/// The `caller_provenance_json` column: the caller's claims, or SQL NULL.
///
/// Absent provenance is written as NULL, never as `{}` and never as a
/// placeholder document. `{}` would decode back into an all-absent
/// `CallerProvenance` that no longer reads as "the caller said nothing", and a
/// document naming an "unknown" version would be a claim nobody made.
///
/// Serialization cannot fail for this type (five optional strings, no maps, no
/// nested structures), but a `Result` is propagated rather than unwrapped so a
/// future field that can fail is a compile error here rather than a panic on a
/// model call's error path.
fn provenance_json(provenance: Option<&CallerProvenance>) -> Result<Option<String>> {
    provenance
        .map(|provenance| {
            serde_json::to_string(provenance)
                .map_err(|error| StorageError::Invariant(format!("provenance encode: {error}")))
        })
        .transpose()
}

/// Decode the JSON column, refusing rather than erasing.
///
/// A malformed or wrong-schema document is a read failure, not an absent
/// claim: returning `None` for unparseable bytes would make a row whose
/// identity nobody can read indistinguishable from a row the caller never
/// filled in — which is precisely the silent erasure the column exists to
/// prevent. `CallerProvenance`'s `deny_unknown_fields` makes a typo'd key an
/// error here too, so it surfaces instead of decoding as an absent component.
fn provenance_from_json(value: Option<String>) -> Result<Option<CallerProvenance>> {
    let Some(raw) = value else {
        return Ok(None);
    };
    let decoded: CallerProvenance = serde_json::from_str(&raw)
        .map_err(|error| StorageError::Corrupt(format!("caller_provenance_json: {error}")))?;
    Ok(Some(decoded))
}

/// The RFC3339 rendering of `recorded_at_ms`, truncated to the second.
///
/// The TEXT column exists so the table reads like the rest of the schema and
/// so a human inspecting the database sees a date. Ordering and retention run
/// off `recorded_at_ms`, so the lost sub-second precision is confined to this
/// display copy — which is why nothing compares the two.
fn recorded_at_text(recorded_at_ms: u64) -> String {
    Timestamp::from_unix_seconds((recorded_at_ms / 1_000) as i64)
        .unwrap_or(Timestamp::from_unix_seconds(0).expect("epoch is representable"))
        .to_rfc3339_utc()
}

/// Split into the two columns the table stores separately.
///
/// The outcome's `tool_args_invalid` flag is only meaningful on the success
/// arm, and a failure has no tool sample at all — so the column is a plain 0/1
/// rather than nullable, and 0 means "no argument was rejected", which is
/// exactly what a failure means.
fn tool_args_invalid(outcome: ModelOutcome) -> bool {
    match outcome {
        ModelOutcome::Success { tool_args_invalid } => tool_args_invalid,
        ModelOutcome::Failure => false,
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ModelRequestAttemptRepository;

impl ModelRequestAttemptRepository {
    /// Insert one attempt. Fails on a repeated `(request_id, request_attempt)`:
    /// the pair is the table's primary key because the gateway's counter is
    /// monotonic per request, so a duplicate means the same attempt was
    /// recorded twice, which is a defect to surface rather than to overwrite.
    pub fn insert(&self, tx: &WriteTx<'_>, row: &ModelRequestAttemptRow) -> Result<()> {
        let (outcome, tool_emission) = row_label(row.outcome, row.tool_emission);
        // Encoded before the statement so a serialization refusal costs no
        // partial write; the column is part of the same INSERT, so the claim
        // and the facts it describes commit or vanish together.
        let provenance = provenance_json(row.caller_provenance.as_ref())?;
        tx.raw().execute(
            "INSERT INTO model_request_attempts(
                request_id, request_attempt, route_attempt, model_id, provider_id, instance_id,
                outcome, tool_args_invalid, tool_emission, latency_ms, fallback, committed,
                error_kind, failure_phase,
                input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                reasoning_tokens, total_tokens, cost_usd, cost_source,
                recorded_at, recorded_at_ms, caller_provenance_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                     ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
            params![
                row.request_id,
                i64::from(row.request_attempt),
                i64::from(row.route_attempt),
                row.model_id,
                row.provider_id,
                row.instance_id,
                outcome,
                i64::from(tool_args_invalid(row.outcome)),
                tool_emission,
                latency_ms(row.latency_ms),
                i64::from(row.fallback),
                i64::from(row.committed),
                row.error_kind,
                row.failure_phase,
                row.input_tokens.map(|value| value as i64),
                row.output_tokens.map(|value| value as i64),
                row.cache_read_tokens.map(|value| value as i64),
                row.cache_write_tokens.map(|value| value as i64),
                row.reasoning_tokens.map(|value| value as i64),
                row.total_tokens.map(|value| value as i64),
                row.cost_usd,
                row.cost_source,
                recorded_at_text(row.recorded_at_ms),
                row.recorded_at_ms as i64,
                provenance,
            ],
        )?;
        Ok(())
    }

    /// Delete attempts older than `before`.
    ///
    /// The retention gate (P3.1). Returns how many rows went, so a caller can
    /// tell a purge that ran from a purge that had nothing to do — the
    /// difference between "nothing has expired" and "nothing is being
    /// recorded", which look identical in a table with no rows.
    pub fn purge_before(&self, tx: &WriteTx<'_>, before_ms: u64) -> Result<u64> {
        let removed = tx.raw().execute(
            "DELETE FROM model_request_attempts WHERE recorded_at_ms < ?1",
            [before_ms as i64],
        )?;
        Ok(removed as u64)
    }

    /// Attempts for one logical request, oldest first.
    ///
    /// Takes a [`ReadConn`] rather than a [`WriteTx`]: this is a read, and a
    /// read handed to `commit` queues behind the single writer thread and then
    /// blocks on its result. The replay (P3.3) reads whole windows on a request
    /// path, so paying a writer round-trip per read is a latency cost paid for
    /// nothing. `insert` and `purge_before` stay on [`WriteTx`] — those mutate.
    pub fn list_for_request(
        &self,
        conn: &ReadConn<'_>,
        request_id: &str,
    ) -> Result<Vec<ModelRequestAttemptRow>> {
        Self::query(
            conn,
            &format!(
                "SELECT {ATTEMPT_COLUMNS} FROM model_request_attempts WHERE request_id = ?1
                 ORDER BY request_attempt ASC"
            ),
            params![request_id],
        )
    }

    /// Attempts for one model, newest first, capped at `limit`.
    ///
    /// This is the P3.3 read: rebuild a model's statistics from the raw facts
    /// it actually observed rather than from the EMA that summarised them.
    ///
    /// Newest-first because a caller usually wants the recent tail; the replay
    /// reverses before folding, because an EMA is order-dependent.
    pub fn list_for_model(
        &self,
        conn: &ReadConn<'_>,
        model_id: &str,
        limit: u32,
    ) -> Result<Vec<ModelRequestAttemptRow>> {
        Self::query(
            conn,
            &format!(
                "SELECT {ATTEMPT_COLUMNS} FROM model_request_attempts WHERE model_id = ?1
                 ORDER BY recorded_at_ms DESC, request_attempt DESC LIMIT ?2"
            ),
            params![model_id, i64::from(limit)],
        )
    }

    /// How many rows are stored, for the storage-overhead metric.
    pub fn count(&self, conn: &ReadConn<'_>) -> Result<u64> {
        let total: i64 =
            conn.raw()
                .query_row("SELECT COUNT(*) FROM model_request_attempts", [], |row| {
                    row.get(0)
                })?;
        Ok(total as u64)
    }

    fn query(
        conn: &ReadConn<'_>,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<ModelRequestAttemptRow>> {
        let mut statement = conn.raw().prepare(sql)?;
        // `query_map` closure cannot return a `StorageError`, so each row decodes
        // to a nested result and the outer loop unwraps it. A malformed
        // provenance document therefore surfaces as a read error rather than a
        // silently absent identity.
        let rows = statement
            .query_map(params, |row| Ok(decode_row(row)))
            .map_err(StorageError::from)?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(StorageError::from)??);
        }
        Ok(out)
    }
}

/// The `outcome` column: one word, because the CHECK constraint admits two and
/// the tool-argument flag is already its own column.
fn outcome_label(outcome: ModelOutcome) -> &'static str {
    match outcome {
        ModelOutcome::Success { .. } => "success",
        ModelOutcome::Failure => "failure",
    }
}

/// The `tool_emission` column, reusing the enum's own serde spelling so the
/// value a Rust reader parses back is the value a SQL reader sees.
fn emission_label(emission: ToolEmission) -> &'static str {
    match emission {
        ToolEmission::NoToolCall => "no_tool_call",
        ToolEmission::ToolCallEmitted => "tool_call_emitted",
    }
}

fn row_label(outcome: ModelOutcome, emission: ToolEmission) -> (&'static str, &'static str) {
    (outcome_label(outcome), emission_label(emission))
}

fn from_label<'a>(outcome: &'a str, emission: &'a str) -> (ModelOutcome, ToolEmission) {
    let restored_outcome = match outcome {
        "success" => ModelOutcome::Success {
            tool_args_invalid: false,
        },
        _ => ModelOutcome::Failure,
    };
    let restored_emission = match emission {
        "tool_call_emitted" => ToolEmission::ToolCallEmitted,
        _ => ToolEmission::NoToolCall,
    };
    (restored_outcome, restored_emission)
}

fn decode_row(row: &rusqlite::Row<'_>) -> Result<ModelRequestAttemptRow> {
    let outcome_text: String = row.get(6)?;
    let emission_text: String = row.get(8)?;
    let (outcome, tool_emission) = from_label(&outcome_text, &emission_text);
    let tool_args_invalid: i64 = row.get(7)?;
    let outcome = match (outcome, tool_args_invalid != 0) {
        (ModelOutcome::Success { .. }, invalid) => ModelOutcome::Success {
            tool_args_invalid: invalid,
        },
        (ModelOutcome::Failure, _) => ModelOutcome::Failure,
    };
    let input_tokens: Option<i64> = row.get(14)?;
    let output_tokens: Option<i64> = row.get(15)?;
    let cache_read_tokens: Option<i64> = row.get(16)?;
    let cache_write_tokens: Option<i64> = row.get(17)?;
    let reasoning_tokens: Option<i64> = row.get(18)?;
    let total_tokens: Option<i64> = row.get(19)?;
    Ok(ModelRequestAttemptRow {
        request_id: row.get(0)?,
        request_attempt: row.get::<_, i64>(1)? as u32,
        route_attempt: row.get::<_, i64>(2)? as u32,
        model_id: row.get(3)?,
        provider_id: row.get(4)?,
        instance_id: row.get(5)?,
        outcome,
        tool_emission,
        latency_ms: row.get::<_, i64>(9)? as u64,
        fallback: row.get::<_, i64>(10)? != 0,
        committed: row.get::<_, i64>(11)? != 0,
        error_kind: row.get(12)?,
        failure_phase: row.get(13)?,
        input_tokens: input_tokens.map(|value| value as u64),
        output_tokens: output_tokens.map(|value| value as u64),
        cache_read_tokens: cache_read_tokens.map(|value| value as u64),
        cache_write_tokens: cache_write_tokens.map(|value| value as u64),
        reasoning_tokens: reasoning_tokens.map(|value| value as u64),
        total_tokens: total_tokens.map(|value| value as u64),
        cost_usd: row.get(20)?,
        cost_source: row.get(21)?,
        recorded_at_ms: row.get::<_, i64>(24)? as u64,
        // Column 25 (P3.4). Fail-closed: a document this cannot read is an
        // error, never an absent claim.
        caller_provenance: provenance_from_json(row.get(25)?)?,
    })
}

/// `u64` milliseconds into a column SQLite stores as a signed INTEGER.
///
/// A latency measured in wall-clock milliseconds cannot reach `i64::MAX`, so
/// the saturation is unreachable in practice — but it is written rather than
/// left to an `as` cast, because a silent wrap on an out-of-range value would
/// store a negative latency for a row whose CHECK constraint would then reject
/// it, turning a representable fact into a lost one.
fn latency_ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

/// Store the raw attempt facts in the runtime's SQLite store.
///
/// # Why this calls `Storage::commit` from the dispatch path
///
/// It blocks: `commit` submits to the single writer thread and then waits for
/// its result. That is a real cost on a path that has already paid for a
/// provider call, and it is bounded by the writer's queue depth and the
/// `busy_timeout`, not by anything this type controls.
///
/// The alternative — a second connection with its own transaction — is worse,
/// and not only because it would be faster. G02-01 states that every mutation
/// of a storage root funnels through one writer thread; a second writer would
/// make the row order depend on which connection won, and a raw-fact store
/// whose replay order varies is a store two replays disagree about.
///
/// # Why a failure here is not an error for the caller
///
/// [`ModelAttemptSink::persist`] cannot fail the model call. A refused
/// telemetry row is strictly less bad than a failed paid request, so the
/// refusal is reported to the instrumentation — which counts it — and the
/// dispatch path moves on. The `Err` returned here exists so the counter has
/// something to count, not so a caller can act on it.
#[derive(Debug, Clone)]
pub struct SqliteModelAttemptSink {
    storage: std::sync::Arc<Storage>,
}

impl SqliteModelAttemptSink {
    pub fn new(storage: std::sync::Arc<Storage>) -> Self {
        Self { storage }
    }
}

impl ModelAttemptSink for SqliteModelAttemptSink {
    fn persist(&self, event: &ModelAttemptEvent) -> std::result::Result<(), ModelAttemptSinkError> {
        let row = ModelRequestAttemptRow {
            request_id: event.request_id.clone(),
            request_attempt: event.request_attempt,
            route_attempt: event.route_attempt,
            model_id: event.model_id.clone(),
            provider_id: event.provider_id.clone(),
            instance_id: event.instance_id.clone(),
            outcome: event.outcome,
            tool_emission: event.emission,
            latency_ms: event.latency_ms,
            fallback: event.fallback,
            committed: event.committed,
            error_kind: event.error_kind.clone(),
            failure_phase: event.failure_phase.clone(),
            input_tokens: event.usage.as_ref().and_then(|u| u.input_tokens),
            output_tokens: event.usage.as_ref().and_then(|u| u.output_tokens),
            cache_read_tokens: event.usage.as_ref().and_then(|u| u.cache_read_tokens),
            cache_write_tokens: event.usage.as_ref().and_then(|u| u.cache_write_tokens),
            reasoning_tokens: event.usage.as_ref().and_then(|u| u.reasoning_tokens),
            total_tokens: event.usage.as_ref().and_then(|u| u.total_tokens),
            cost_usd: event.usage.as_ref().and_then(|u| u.cost_usd),
            cost_source: event.usage.as_ref().and_then(|u| u.cost_source.clone()),
            recorded_at_ms: event.recorded_at_ms,
            // P3.4: copied verbatim from the event. This module neither derives
            // a component nor supplies a default version — before this mapping
            // existed the field was simply dropped here, so a restart lost the
            // identity the caller had stated. `record_attempt_with_provenance`
            // already normalized and dropped an all-blank provenance, so `None`
            // here means the caller genuinely stated nothing.
            caller_provenance: event.provenance.clone(),
        };
        self.storage
            .commit(move |tx| ModelRequestAttemptRepository.insert(tx, &row))
            .map_err(sink_error)
    }
}

/// Carry the storage failure without its detail.
///
/// The instrumentation counts this error and drops it; nothing renders it. The
/// message is kept because a store that cannot explain why it is unavailable
/// is hard to diagnose, but it names the storage failure and never the event —
/// an error path that echoed the row would be a place request text and
/// provider identifiers could be printed from.
fn sink_error(error: StorageError) -> ModelAttemptSinkError {
    ModelAttemptSinkError::Unavailable(error.to_string())
}

/// How long raw attempt rows survive (P3.1's privacy/retention gate).
///
/// Age-bounded only. A count bound is deliberately absent: the rows are small,
/// uniform and cheap to delete by age, and a second bound would add a policy
/// knob whose only effect is to delete rows *inside* the window an operator
/// explicitly asked to keep.
///
/// `0` disables the gate — an explicit "keep everything", distinct from the
/// default window rather than collapsing onto it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModelAttemptRetention {
    pub retention_ms: u64,
}

impl ModelAttemptRetention {
    pub const fn new(retention_ms: u64) -> Self {
        Self { retention_ms }
    }

    pub const fn is_enabled(&self) -> bool {
        self.retention_ms > 0
    }

    /// The newest `recorded_at_ms` a row may carry and still survive.
    ///
    /// Saturating on the subtraction rather than wrapping: a window longer than
    /// the current epoch would otherwise produce a threshold in the far
    /// future (past every row, which happens to be right) via wraparound to a
    /// negative one (which would purge everything, which is not).
    pub fn threshold_ms(&self, now_ms: u64) -> u64 {
        now_ms.saturating_sub(self.retention_ms)
    }
}

/// The gate itself: delete expired rows on demand.
///
/// Takes the clock as an argument rather than reading it, so a test can place
/// rows on either side of the threshold without sleeping and without a fake
/// global clock.
pub fn purge_expired_attempts(
    storage: &Storage,
    retention: ModelAttemptRetention,
    now_ms: u64,
) -> Result<u64> {
    if !retention.is_enabled() {
        return Ok(0);
    }
    let threshold = retention.threshold_ms(now_ms);
    storage.commit(move |tx| ModelRequestAttemptRepository.purge_before(tx, threshold))
}
