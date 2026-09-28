//! Durable model usage records and aggregates.

use crate::persistence::rows::*;
use rusqlite::OptionalExtension;
use wind_kernel::{SessionId, Timestamp};
use wind_platform::database::{ReadConn, StorageError, WriteTx};

#[derive(Debug, Clone, PartialEq)]
pub struct ModelUsageRow {
    pub request_id: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<String>,
    pub pricing_source: Option<String>,
    pub pricing_version: Option<String>,
    pub recorded_at: Timestamp,
}

/// Aggregate usage. `None` means every row had UNKNOWN for that field.
///
/// `Serialize` so `usage_get` can return the aggregate verbatim over the control
/// plane. `Option` becomes JSON `null`, which is the honest wire form for
/// UNKNOWN here -- the same rule the rest of this file's rows follow.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize)]
pub struct UsageTotals {
    pub requests: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ModelUsageRepository;

impl ModelUsageRepository {
    pub fn upsert(&self, tx: &WriteTx<'_>, row: &ModelUsageRow) -> Result<()> {
        tx.raw()
            .execute(
                "INSERT INTO model_usage(request_id, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, total_tokens, cost_usd, cost_source,
                    pricing_source, pricing_version, recorded_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                 ON CONFLICT(request_id) DO UPDATE SET
                   input_tokens = excluded.input_tokens,
                   output_tokens = excluded.output_tokens,
                   cache_read_tokens = excluded.cache_read_tokens,
                   cache_write_tokens = excluded.cache_write_tokens,
                   reasoning_tokens = excluded.reasoning_tokens,
                   total_tokens = excluded.total_tokens,
                   cost_usd = excluded.cost_usd,
                   cost_source = excluded.cost_source,
                   pricing_source = excluded.pricing_source,
                   pricing_version = excluded.pricing_version,
                   recorded_at = excluded.recorded_at",
                rusqlite::params![
                    row.request_id,
                    row.input_tokens.map(|value| value as i64),
                    row.output_tokens.map(|value| value as i64),
                    row.cache_read_tokens.map(|value| value as i64),
                    row.cache_write_tokens.map(|value| value as i64),
                    row.reasoning_tokens.map(|value| value as i64),
                    row.total_tokens.map(|value| value as i64),
                    row.cost_usd,
                    row.cost_source,
                    row.pricing_source,
                    row.pricing_version,
                    row.recorded_at.to_rfc3339_utc(),
                ],
            )
            .map_err(StorageError::from)?;
        Ok(())
    }

    pub fn get(&self, conn: &ReadConn<'_>, request_id: &str) -> Result<Option<ModelUsageRow>> {
        conn.raw()
            .query_row(
                MODEL_USAGE_SELECT,
                rusqlite::params![request_id],
                map_model_usage_row,
            )
            .optional()
            .map_err(StorageError::from)?
            .transpose()
    }

    pub fn totals(&self, conn: &ReadConn<'_>) -> Result<UsageTotals> {
        aggregate_usage(conn)
    }

    pub fn totals_for_session(
        &self,
        conn: &ReadConn<'_>,
        session: &SessionId,
    ) -> Result<UsageTotals> {
        let session = session.clone();
        let mut statement = conn
            .raw()
            .prepare("SELECT request_id FROM model_requests WHERE session_id = ?1")
            .map_err(StorageError::from)?;
        let ids: Vec<String> = statement
            .query_map(rusqlite::params![session.as_str()], |row| row.get(0))
            .map_err(StorageError::from)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(StorageError::from)?;
        let mut totals = UsageTotals::default();
        for id in ids {
            if let Some(row) = self.get(conn, &id)? {
                totals.requests += 1;
                totals.input_tokens = sum_option(totals.input_tokens, row.input_tokens);
                totals.output_tokens = sum_option(totals.output_tokens, row.output_tokens);
                totals.reasoning_tokens = sum_option(totals.reasoning_tokens, row.reasoning_tokens);
                totals.cache_read_tokens =
                    sum_option(totals.cache_read_tokens, row.cache_read_tokens);
                totals.cache_write_tokens =
                    sum_option(totals.cache_write_tokens, row.cache_write_tokens);
                totals.total_tokens = sum_option(totals.total_tokens, row.total_tokens);
                totals.cost_usd = sum_option_f64(totals.cost_usd, row.cost_usd);
            }
        }
        Ok(totals)
    }
}

fn aggregate_usage(conn: &ReadConn<'_>) -> Result<UsageTotals> {
    let mut totals = UsageTotals::default();
    let mut statement = conn
        .raw()
        .prepare(
            "SELECT request_id, input_tokens, output_tokens, cache_read_tokens,
                    cache_write_tokens, reasoning_tokens, total_tokens, cost_usd,
                    cost_source, pricing_source, pricing_version, recorded_at
             FROM model_usage",
        )
        .map_err(StorageError::from)?;
    let rows = statement
        .query_map([], map_model_usage_row)
        .map_err(StorageError::from)?;
    for row in rows {
        let row = row.map_err(StorageError::from)??;
        totals.requests += 1;
        totals.input_tokens = sum_option(totals.input_tokens, row.input_tokens);
        totals.output_tokens = sum_option(totals.output_tokens, row.output_tokens);
        totals.reasoning_tokens = sum_option(totals.reasoning_tokens, row.reasoning_tokens);
        totals.cache_read_tokens = sum_option(totals.cache_read_tokens, row.cache_read_tokens);
        totals.cache_write_tokens = sum_option(totals.cache_write_tokens, row.cache_write_tokens);
        totals.total_tokens = sum_option(totals.total_tokens, row.total_tokens);
        totals.cost_usd = sum_option_f64(totals.cost_usd, row.cost_usd);
    }
    Ok(totals)
}

fn sum_option(base: Option<u64>, value: Option<u64>) -> Option<u64> {
    match (base, value) {
        (Some(base), Some(value)) => Some(base.saturating_add(value)),
        (Some(base), None) => Some(base),
        (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

fn sum_option_f64(base: Option<f64>, value: Option<f64>) -> Option<f64> {
    match (base, value) {
        (Some(base), Some(value)) => Some(base + value),
        (Some(base), None) => Some(base),
        (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

const MODEL_USAGE_SELECT: &str =
    "SELECT request_id, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
            reasoning_tokens, total_tokens, cost_usd, cost_source, pricing_source,
            pricing_version, recorded_at
     FROM model_usage WHERE request_id = ?1";

fn map_model_usage_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Result<ModelUsageRow>> {
    let request_id: String = row.get(0)?;
    let input_tokens: Option<i64> = row.get(1)?;
    let output_tokens: Option<i64> = row.get(2)?;
    let cache_read_tokens: Option<i64> = row.get(3)?;
    let cache_write_tokens: Option<i64> = row.get(4)?;
    let reasoning_tokens: Option<i64> = row.get(5)?;
    let total_tokens: Option<i64> = row.get(6)?;
    let cost_usd: Option<f64> = row.get(7)?;
    let cost_source: Option<String> = row.get(8)?;
    let pricing_source: Option<String> = row.get(9)?;
    let pricing_version: Option<String> = row.get(10)?;
    let recorded_at: String = row.get(11)?;
    Ok((|| {
        Ok(ModelUsageRow {
            request_id,
            input_tokens: input_tokens.map(|value| value as u64),
            output_tokens: output_tokens.map(|value| value as u64),
            cache_read_tokens: cache_read_tokens.map(|value| value as u64),
            cache_write_tokens: cache_write_tokens.map(|value| value as u64),
            reasoning_tokens: reasoning_tokens.map(|value| value as u64),
            total_tokens: total_tokens.map(|value| value as u64),
            cost_usd,
            cost_source,
            pricing_source,
            pricing_version,
            recorded_at: parse_timestamp(recorded_at)?,
        })
    })())
}
