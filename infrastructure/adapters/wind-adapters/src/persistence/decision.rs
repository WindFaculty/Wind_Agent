//! Durable Local Decision trace: decisions, runtime logs and telemetry.
//!
//! Implements `wind_decision::DecisionTraceStore` over the generic SQLite
//! mechanics in `wind-platform`. This is the only place that knows the
//! `decision_*` tables; the decision service never writes SQL.

use std::sync::Arc;

use wind_decision::{
    DecisionKind, DecisionLogEntry, DecisionLogsQuery, DecisionMetrics, DecisionRecord,
    DecisionRecordsQuery, DecisionResult, DecisionTraceStore, LogLevel, TelemetrySample,
    TraceError,
};
use wind_platform::database::{ReadConn, Storage, StorageError, WriteTx};

use super::rows::corrupt;

pub struct DecisionTraceRepository {
    storage: Arc<Storage>,
}

impl DecisionTraceRepository {
    pub fn new(storage: Arc<Storage>) -> Self {
        Self { storage }
    }
}

fn trace_error(error: StorageError) -> TraceError {
    TraceError::new(error.to_string())
}

fn parse_enum<T>(
    value: String,
    parse: impl Fn(&str) -> Option<T>,
    field: &str,
) -> Result<T, StorageError> {
    parse(&value).ok_or_else(|| corrupt(field, value))
}

fn map_decision_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<DecisionRecord, StorageError>> {
    let id: String = row.get(0)?;
    let at: i64 = row.get(1)?;
    let kind: String = row.get(2)?;
    let input: String = row.get(3)?;
    let output: String = row.get(4)?;
    let confidence: Option<f64> = row.get(5)?;
    let latency_ms: i64 = row.get(6)?;
    let fallback: i64 = row.get(7)?;
    let fallback_reason: Option<String> = row.get(8)?;
    let result: String = row.get(9)?;
    Ok((|| {
        Ok(DecisionRecord {
            id,
            at,
            kind: parse_enum(kind, DecisionKind::parse, "decision kind")?,
            input,
            output,
            confidence,
            latency_ms,
            fallback: fallback != 0,
            fallback_reason,
            result: parse_enum(result, DecisionResult::parse, "decision result")?,
        })
    })())
}

fn map_log_row(
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<Result<DecisionLogEntry, StorageError>> {
    let seq: i64 = row.get(0)?;
    let at: i64 = row.get(1)?;
    let level: String = row.get(2)?;
    let message: String = row.get(3)?;
    Ok((|| {
        Ok(DecisionLogEntry {
            seq,
            at,
            level: parse_enum(level, LogLevel::parse, "log level")?,
            message,
        })
    })())
}

const DECISION_SELECT: &str = "SELECT id, at_ms, kind, input, output, confidence, latency_ms,
                                      fallback, fallback_reason, result
                               FROM decision_records";

/// `?1` NULL disables the kind filter; `?2` is the SQLite "no limit" `-1` when
/// the caller did not ask for one (`LIMIT NULL` is a datatype mismatch).
fn list_decisions(
    conn: &ReadConn<'_>,
    query: &DecisionRecordsQuery,
) -> Result<Vec<DecisionRecord>, StorageError> {
    let sql = format!(
        "{DECISION_SELECT} WHERE (?1 IS NULL OR kind = ?1) ORDER BY at_ms DESC, id DESC LIMIT ?2"
    );
    let mut statement = conn.raw().prepare(&sql).map_err(StorageError::from)?;
    let kind = query.kind.map(|kind| kind.as_str());
    let limit = query.limit.map(|limit| limit as i64).unwrap_or(-1);
    let rows = statement
        .query_map(rusqlite::params![kind, limit], map_decision_row)
        .map_err(StorageError::from)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)??);
    }
    Ok(out)
}

fn list_logs(
    conn: &ReadConn<'_>,
    query: &DecisionLogsQuery,
) -> Result<Vec<DecisionLogEntry>, StorageError> {
    // The newest `limit` lines, returned in ascending seq order like the wire
    // contract expects; SQLite has no "last n" so the order is flipped here.
    let mut statement = conn
        .raw()
        .prepare(
            "SELECT seq, at_ms, level, message FROM decision_logs
             WHERE (?1 IS NULL OR seq > ?1)
             ORDER BY seq DESC LIMIT ?2",
        )
        .map_err(StorageError::from)?;
    let rows = statement
        .query_map(
            rusqlite::params![
                query.after_seq,
                query.limit.map(|limit| limit as i64).unwrap_or(-1)
            ],
            map_log_row,
        )
        .map_err(StorageError::from)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(StorageError::from)??);
    }
    out.reverse();
    Ok(out)
}

fn nearest_rank(sorted: &[i64], percentile: f64) -> Option<f64> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (percentile * sorted.len() as f64).ceil() as usize;
    let index = rank.saturating_sub(1).min(sorted.len() - 1);
    Some(sorted[index] as f64)
}

fn metrics(conn: &ReadConn<'_>) -> Result<DecisionMetrics, StorageError> {
    let raw = conn.raw();
    let requests: i64 = raw
        .query_row("SELECT COUNT(*) FROM decision_records", [], |row| {
            row.get(0)
        })
        .map_err(StorageError::from)?;
    let accepted: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM decision_records WHERE result = 'accepted'",
            [],
            |row| row.get(0),
        )
        .map_err(StorageError::from)?;
    let fallbacks: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM decision_records WHERE fallback = 1",
            [],
            |row| row.get(0),
        )
        .map_err(StorageError::from)?;
    let mut latencies: Vec<i64> = {
        let mut statement = raw
            .prepare("SELECT latency_ms FROM decision_records ORDER BY latency_ms")
            .map_err(StorageError::from)?;
        let rows = statement
            .query_map([], |row| row.get(0))
            .map_err(StorageError::from)?;
        rows.collect::<rusqlite::Result<Vec<i64>>>()
            .map_err(StorageError::from)?
    };
    latencies.sort_unstable();

    let telemetry = raw
        .query_row(
            "SELECT decode_tps, prefill_tps, context_used_pct, vram_used_mb
             FROM decision_telemetry ORDER BY seq DESC LIMIT 1",
            [],
            |row| {
                Ok((
                    row.get::<_, Option<f64>>(0)?,
                    row.get::<_, Option<f64>>(1)?,
                    row.get::<_, Option<f64>>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            },
        )
        .ok();

    Ok(DecisionMetrics {
        requests: Some(requests as u64),
        decision_latency_p50_ms: (requests > 0)
            .then(|| nearest_rank(&latencies, 0.50))
            .flatten(),
        decision_latency_p95_ms: (requests > 0)
            .then(|| nearest_rank(&latencies, 0.95))
            .flatten(),
        decode_tps: telemetry.as_ref().and_then(|(decode, ..)| *decode),
        prefill_tps: telemetry.as_ref().and_then(|(_, prefill, ..)| *prefill),
        context_used_pct: telemetry.as_ref().and_then(|(_, _, context, _)| *context),
        vram_used_mb: telemetry.and_then(|(.., vram)| vram),
        success_rate: (requests > 0).then(|| accepted as f64 / requests as f64),
        fallback_rate: (requests > 0).then(|| fallbacks as f64 / requests as f64),
    })
}

fn insert_decision(tx: &WriteTx<'_>, record: &DecisionRecord) -> Result<(), StorageError> {
    tx.raw()
        .execute(
            "INSERT INTO decision_records(id, at_ms, kind, input, output, confidence,
                latency_ms, fallback, fallback_reason, result)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            rusqlite::params![
                record.id,
                record.at,
                record.kind.as_str(),
                record.input,
                record.output,
                record.confidence,
                record.latency_ms,
                i64::from(record.fallback),
                record.fallback_reason,
                record.result.as_str(),
            ],
        )
        .map_err(StorageError::from)?;
    Ok(())
}

fn insert_log(
    tx: &WriteTx<'_>,
    at: i64,
    level: LogLevel,
    message: &str,
) -> Result<(), StorageError> {
    tx.raw()
        .execute(
            "INSERT INTO decision_logs(at_ms, level, message) VALUES (?1, ?2, ?3)",
            rusqlite::params![at, level.as_str(), message],
        )
        .map_err(StorageError::from)?;
    Ok(())
}

fn insert_telemetry(
    tx: &WriteTx<'_>,
    at: i64,
    sample: &TelemetrySample,
) -> Result<(), StorageError> {
    tx.raw()
        .execute(
            "INSERT INTO decision_telemetry(at_ms, decode_tps, prefill_tps, context_used_pct,
                vram_used_mb)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                at,
                sample.decode_tps,
                sample.prefill_tps,
                sample.context_used_pct,
                sample.vram_used_mb,
            ],
        )
        .map_err(StorageError::from)?;
    Ok(())
}

impl DecisionTraceStore for DecisionTraceRepository {
    fn append_decision(&self, record: &DecisionRecord) -> Result<(), TraceError> {
        let record = record.clone();
        self.storage
            .commit(move |tx| insert_decision(tx, &record))
            .map_err(trace_error)
    }

    fn list_decisions(
        &self,
        query: &DecisionRecordsQuery,
    ) -> Result<Vec<DecisionRecord>, TraceError> {
        let query = query.clone();
        self.storage
            .read(move |conn| list_decisions(conn, &query))
            .map_err(trace_error)
    }

    fn append_log(&self, at: i64, level: LogLevel, message: &str) -> Result<(), TraceError> {
        let message = message.to_string();
        self.storage
            .commit(move |tx| insert_log(tx, at, level, &message))
            .map_err(trace_error)
    }

    fn list_logs(&self, query: &DecisionLogsQuery) -> Result<Vec<DecisionLogEntry>, TraceError> {
        let query = query.clone();
        self.storage
            .read(move |conn| list_logs(conn, &query))
            .map_err(trace_error)
    }

    fn append_telemetry(&self, at: i64, sample: &TelemetrySample) -> Result<(), TraceError> {
        let sample = sample.clone();
        self.storage
            .commit(move |tx| insert_telemetry(tx, at, &sample))
            .map_err(trace_error)
    }

    fn metrics(&self) -> Result<DecisionMetrics, TraceError> {
        self.storage.read(metrics).map_err(trace_error)
    }
}
