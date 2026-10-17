//! Router telemetry control handlers (`desktop/05-router-dashboard`).
//!
//! Four read methods assemble the Router dashboard / health / request trace
//! from durable rows:
//!
//! * `router_dashboard_get` — metrics, hourly series and traffic shares over a
//!   window from `model_requests` + `model_usage`
//!   (`migrations/sqlite/0003_model_gateway.sql`).
//! * `router_requests_list` / `router_request_get` — durable logical requests
//!   plus their attempt chains (`model_request_attempts`, migration 0015; the
//!   router sidecar's `router_attempts` when this runtime is router-backed and
//!   the workspace sink is therefore disabled, see
//!   `composition/providers.rs:520-548`).
//! * `router_health_get` — the shared provider-health store: the router's
//!   `provider_health.db` when a sidecar DB path is known, else the host
//!   gateway's own store (`composition/providers.rs:501-518`).
//!
//! The source of truth is the workspace DB the host already owns (the same
//! source as `usage_get`); the renderer never reads a database. Values the
//! store cannot answer stay `null` — never `0`. All SQL lives in
//! `wind_adapters::persistence::router_telemetry` (the architecture gate keeps
//! SQLite out of this crate).

use serde::Serialize;
use serde_json::Value;
use std::{collections::BTreeMap, sync::Arc};

use wind_adapters::persistence::router_telemetry as telemetry;
use wind_kernel::{ErrorCode, RuntimeError, Timestamp};
use wind_model::catalog::StaticModelCatalog;
use wind_protocol::control::ControlRequest;

use crate::bootstrap::error::AppError;
use crate::control::contract::malformed;
use crate::control::handler::request_support::{map_app, to_value};
use crate::WindRuntime;

/// Default dashboard window (`wind_agent_v1.md` section 14 says 24h).
const DEFAULT_WINDOW_HOURS: u32 = 24;
/// Cap the window at one week: the hourly series would otherwise grow without
/// bound and the request scan would read a table the UI cannot page.
const MAX_WINDOW_HOURS: u32 = 168;
/// Default request-list size; the UI renders a dense table, not a full export.
const DEFAULT_REQUEST_LIMIT: u32 = 100;
const MAX_REQUEST_LIMIT: u32 = 500;
/// Bound one IPC frame: previews are for a drawer, not for shipping payloads.
const PREVIEW_CAP: usize = 2000;

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

/// `router_dashboard_get`.
pub(crate) fn dashboard(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let window_hours = match request.payload.get("window_hours") {
        None => DEFAULT_WINDOW_HOURS,
        Some(raw) => raw
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (1..=MAX_WINDOW_HOURS).contains(value))
            .ok_or_else(|| {
                malformed(
                    request,
                    format!("window_hours must be an integer in 1..={MAX_WINDOW_HOURS}"),
                )
            })?,
    };
    let now = Timestamp::now_utc();
    let now_ms = now.unix_millis();
    let start_text = now
        .plus_seconds(-i64::from(window_hours) * 3_600)
        .unwrap_or(now)
        .to_rfc3339_utc();

    let storage = Arc::clone(&runtime.core.storage);
    let (total_rows, active, rows) = storage
        .read(move |conn| {
            Ok((
                telemetry::count_model_requests(conn)?,
                telemetry::count_active_model_requests(conn)?,
                telemetry::window_rows(conn, &start_text)?,
            ))
        })
        .map_err(|error| map_app(request, AppError::Storage(error)))?;

    let catalog = runtime.models.catalog();
    let view = assemble_dashboard(
        total_rows,
        active,
        rows,
        window_hours,
        now_ms,
        |provider_id| provider_label(catalog, provider_id),
    );
    to_value(request, &view)
}

/// `router_requests_list`.
pub(crate) fn requests(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let provider_id = optional_string(request, "provider_id")?;
    let model = optional_string(request, "model")?;
    let result = optional_string(request, "result")?;
    if let Some(result) = result.as_deref() {
        if !matches!(result, "success" | "error" | "cancelled") {
            return Err(malformed(
                request,
                "result must be one of success, error, cancelled",
            ));
        }
    }
    let session_id = optional_string(request, "session_id")?;
    let limit = match request.payload.get("limit") {
        None => DEFAULT_REQUEST_LIMIT,
        Some(raw) => raw
            .as_u64()
            .and_then(|value| u32::try_from(value).ok())
            .filter(|value| (1..=MAX_REQUEST_LIMIT).contains(value))
            .ok_or_else(|| {
                malformed(
                    request,
                    format!("limit must be an integer in 1..={MAX_REQUEST_LIMIT}"),
                )
            })?,
    };

    let storage = Arc::clone(&runtime.core.storage);
    let rows = storage
        .read(move |conn| {
            telemetry::list_requests(
                conn,
                provider_id.as_deref(),
                model.as_deref(),
                result.as_deref(),
                session_id.as_deref(),
                limit,
            )
        })
        .map_err(|error| map_app(request, AppError::Storage(error)))?;

    let mut summaries: Vec<RequestSummaryView> = Vec::new();
    let mut missing_workspace_attempts: Vec<String> = Vec::new();
    for row in rows {
        let attempt_count = row.attempt_count;
        let attempt_fallback = row.attempt_fallback;
        if attempt_count == 0 {
            missing_workspace_attempts.push(row.request_id.clone());
        }
        if let Some(view) = summary_of(row, attempt_count, attempt_fallback) {
            summaries.push(view);
        }
    }

    // Router-backed workspaces do not write `model_request_attempts`
    // (`composition/providers.rs:520-548`); the router's own rows are the only
    // account of the physical attempts for those requests.
    if !missing_workspace_attempts.is_empty() {
        if let Some(path) = runtime.router_db() {
            if let Ok(stats) = telemetry::sidecar_attempt_stats(path, &missing_workspace_attempts) {
                for summary in &mut summaries {
                    if let Some((count, fallback)) = stats.get(&summary.id) {
                        summary.retries = count.saturating_sub(1);
                        summary.fallback = *fallback;
                    }
                }
            }
        }
    }

    to_value(request, &summaries)
}

/// `router_request_get`.
pub(crate) fn request(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let request_id = optional_string(request, "request_id")?
        .ok_or_else(|| malformed(request, "request_id must be a non-empty string"))?;
    let lookup = request_id.clone();

    let storage = Arc::clone(&runtime.core.storage);
    let (row, attempts, workspace_fallback) = storage
        .read(move |conn| {
            let row = telemetry::request(conn, &lookup)?;
            let attempts = telemetry::attempts(conn, &lookup)?;
            let fallback = telemetry::attempt_fallback(conn, &lookup)?;
            Ok((row, attempts, fallback))
        })
        .map_err(|error| map_app(request, AppError::Storage(error)))?;

    let Some(row) = row else {
        return Err(not_found(request, &request_id));
    };

    // The router sidecar keeps its own attempt trail; when the workspace sink
    // was disabled this is the only chain there is.
    let router_db = runtime.router_db();
    let sidecar_preview = router_db.and_then(|path| {
        telemetry::sidecar_request_preview(path, &request_id)
            .ok()
            .flatten()
    });
    let mut fallback = workspace_fallback;
    let mut attempts: Vec<AttemptView> = attempts.into_iter().map(attempt_view).collect();
    if attempts.is_empty() {
        if let Some(path) = router_db {
            attempts = telemetry::sidecar_attempts(path, &request_id)
                .unwrap_or_default()
                .into_iter()
                .map(sidecar_attempt_view)
                .collect();
            fallback = telemetry::sidecar_attempt_stats(path, std::slice::from_ref(&request_id))
                .ok()
                .and_then(|stats| stats.get(&request_id).map(|(_, fallback)| *fallback))
                .unwrap_or(false);
        }
    }

    let response_preview = row.response_json.as_deref().map(cap_preview).or_else(|| {
        sidecar_preview
            .as_ref()
            .and_then(|preview| preview.final_response_json.as_deref())
            .map(cap_preview)
    });
    let request_preview = sidecar_preview
        .as_ref()
        .and_then(|preview| preview.payload_json.as_deref())
        .and_then(request_preview_from_payload);

    let Some(mut summary) = summary_of(row, attempts.len() as u32, fallback) else {
        return Err(not_found(request, &request_id));
    };
    // `attempts` is the authoritative chain for this detail read.
    summary.retries = attempts.len().saturating_sub(1) as u32;
    summary.fallback = fallback;
    let detail = RequestDetailView {
        summary,
        request_preview,
        response_preview,
        attempts,
    };
    to_value(request, &detail)
}

/// `router_health_get`.
pub(crate) fn health(
    runtime: &WindRuntime,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let now_ms = Timestamp::now_utc().unix_millis();
    let catalog = runtime.models.catalog();
    let label_of = |provider_id: &str| provider_label(catalog, provider_id);

    // Router mode: the sidecar's shared store is the authority. Fall back to
    // the host gateway's store when that file has no records (a router that
    // never observed a health transition, or no router at all).
    let mut entries: Vec<HealthEntryView> = runtime
        .router_db()
        .and_then(|path| telemetry::sidecar_provider_health_rows(path).ok().flatten())
        .map(|rows| {
            rows.into_iter()
                .map(|row| {
                    let provider_id = row
                        .scope_key
                        .split('|')
                        .next()
                        .unwrap_or(row.scope_key.as_str())
                        .to_string();
                    HealthEntryView {
                        label: provider_id.clone(),
                        message: health_message(
                            &row.state,
                            row.consecutive_failures,
                            row.rate_limit_streak,
                        ),
                        health: map_health_state(&row.state).to_string(),
                        checked_at: row
                            .updated_at_ms
                            .and_then(|value| u64::try_from(value).ok())
                            .unwrap_or_else(|| now_ms.max(0) as u64),
                        latency_ms: None,
                        provider_id,
                    }
                })
                .collect()
        })
        .filter(|entries: &Vec<HealthEntryView>| !entries.is_empty())
        .unwrap_or_default();
    if entries.is_empty() {
        for (key, record) in runtime.models.provider_health_records() {
            let provider_id = key.split('|').next().unwrap_or(key.as_str()).to_string();
            entries.push(host_health_entry(
                &provider_id,
                &record,
                runtime.models.provider_health_updated_at(&key),
                now_ms,
            ));
        }
    }
    for entry in &mut entries {
        entry.label = label_of(&entry.provider_id);
    }
    entries.sort_by(|left, right| left.provider_id.cmp(&right.provider_id));

    let status = worst_health(entries.iter().map(|entry| entry.health.as_str()));
    let view = RouterHealthView {
        status: status.to_string(),
        providers: entries,
        updated_at: now_ms,
    };
    to_value(request, &view)
}

// ---------------------------------------------------------------------------
// Dashboard assembly (pure; unit-tested with row literals)
// ---------------------------------------------------------------------------

/// Display label for a provider id, falling back to the id itself. Shared by
/// the dashboard traffic shares and the health entries.
fn provider_label(catalog: &StaticModelCatalog, provider_id: &str) -> String {
    catalog
        .providers()
        .iter()
        .find(|record| record.provider_id == provider_id)
        .map(|record| record.display_name.clone())
        .unwrap_or_else(|| provider_id.to_string())
}

fn assemble_dashboard(
    total_rows: u64,
    active: u64,
    rows: Vec<telemetry::RouterWindowRow>,
    window_hours: u32,
    now_ms: i64,
    label_of: impl Fn(&str) -> String,
) -> DashboardView {
    let bucket_ms = 3_600_000i64;
    let window_ms = i64::from(window_hours) * bucket_ms;
    let window_start = now_ms - window_ms;
    let bucket_count = window_hours.max(1) as usize;

    let mut requests = vec![0u64; bucket_count];
    let mut errors = vec![0u64; bucket_count];
    let mut tokens: Vec<Option<u64>> = vec![None; bucket_count];
    let mut cost: Vec<Option<f64>> = vec![None; bucket_count];
    let mut durations: Vec<f64> = Vec::new();
    let mut ttfts: Vec<f64> = Vec::new();
    let mut input_tokens: Option<u64> = None;
    let mut output_tokens: Option<u64> = None;
    let mut cache_tokens: Option<u64> = None;
    let mut total_tokens: Option<u64> = None;
    let mut cost_usd: Option<f64> = None;
    let mut rate_limited = 0u64;
    let mut error_count = 0u64;
    let mut terminal_count = 0u64;
    let mut throughput_tokens: Option<u64> = None;
    let mut throughput_ms: u64 = 0;
    let mut by_provider: BTreeMap<String, u64> = BTreeMap::new();
    let mut by_model: BTreeMap<(String, String), u64> = BTreeMap::new();

    let window_rows = rows.len() as u64;
    for row in rows {
        let Some(at) = parse_ms(&row.requested_at) else {
            continue;
        };
        let bucket = ((at - window_start) / bucket_ms).clamp(0, bucket_count as i64 - 1) as usize;
        requests[bucket] += 1;
        by_provider
            .entry(row.provider.clone())
            .and_modify(|count| *count += 1)
            .or_insert(1);
        by_model
            .entry((row.model_id.clone(), row.provider.clone()))
            .and_modify(|count| *count += 1)
            .or_insert(1);

        let result = result_of(&row.state);
        if result == Some("error") {
            error_count += 1;
            errors[bucket] += 1;
        }
        if result.is_some() {
            terminal_count += 1;
        }
        if row.error_code.as_deref() == Some("PROVIDER_RATE_LIMITED")
            || row.error_kind.as_deref() == Some("RATE_LIMIT")
        {
            rate_limited += 1;
        }

        input_tokens = sum_option(input_tokens, row.input_tokens);
        output_tokens = sum_option(output_tokens, row.output_tokens);
        let row_cache = sum_cache(row.cache_read_tokens, row.cache_write_tokens);
        cache_tokens = sum_option(cache_tokens, row_cache);
        let row_total = row.total_tokens.or_else(|| {
            if row.input_tokens.is_some() || row.output_tokens.is_some() {
                Some(row.input_tokens.unwrap_or(0) + row.output_tokens.unwrap_or(0))
            } else {
                None
            }
        });
        total_tokens = sum_option(total_tokens, row_total);
        cost_usd = sum_option_f64(cost_usd, row.cost_usd);
        tokens[bucket] = sum_option(tokens[bucket], row_total);
        cost[bucket] = sum_option_f64(cost[bucket], row.cost_usd);

        let duration = row
            .finished_at
            .as_deref()
            .and_then(parse_ms)
            .filter(|end| *end >= at)
            .map(|end| (end - at) as f64);
        if let Some(duration) = duration {
            durations.push(duration);
        }
        let ttft = row
            .first_token_at
            .as_deref()
            .and_then(parse_ms)
            .filter(|first| *first >= at)
            .map(|first| (first - at) as f64);
        if let Some(ttft) = ttft {
            ttfts.push(ttft);
        }
        if let (Some(output), Some(duration)) = (row.output_tokens, duration) {
            throughput_tokens = sum_option(throughput_tokens, Some(output));
            throughput_ms = throughput_ms.saturating_add(duration as u64);
        }
    }

    let started = total_rows > 0;
    let metrics = MetricsView {
        requests: started.then_some(window_rows),
        active_requests: started.then_some(active),
        input_tokens,
        output_tokens,
        cache_tokens,
        total_tokens,
        cost_usd,
        error_rate: (terminal_count > 0)
            .then(|| round1(error_count as f64 / terminal_count as f64 * 100.0)),
        rate_limited: started.then_some(rate_limited),
        latency_p50_ms: percentile(&mut durations, 50.0),
        latency_p95_ms: percentile(&mut durations, 95.0),
        latency_p99_ms: percentile(&mut durations, 99.0),
        ttft_ms: average(&ttfts),
        tokens_per_sec: tokens_per_second(throughput_tokens, throughput_ms),
    };

    let mut series = Vec::new();
    if started {
        let request_points: Vec<f64> = requests.iter().map(|v| *v as f64).collect();
        series.push(bucket_series(
            "requests",
            "Requests",
            "requests",
            window_start,
            bucket_ms,
            &request_points,
        ));
        if total_tokens.is_some() {
            let token_points: Vec<f64> = tokens.iter().map(|v| v.unwrap_or(0) as f64).collect();
            series.push(bucket_series(
                "tokens",
                "Tokens",
                "tokens",
                window_start,
                bucket_ms,
                &token_points,
            ));
        }
        if cost_usd.is_some() {
            let cost_points: Vec<f64> = cost.iter().map(|v| v.unwrap_or(0.0)).collect();
            series.push(bucket_series(
                "cost",
                "Cost",
                "usd",
                window_start,
                bucket_ms,
                &cost_points,
            ));
        }
        series.push(bucket_series(
            "errors",
            "Errors",
            "errors",
            window_start,
            bucket_ms,
            &errors.iter().map(|value| *value as f64).collect::<Vec<_>>(),
        ));
    }

    let total = window_rows.max(1) as f64;
    let mut provider_traffic: Vec<ProviderTrafficView> = by_provider
        .into_iter()
        .map(|(provider_id, requests)| ProviderTrafficView {
            label: label_of(&provider_id),
            provider_id,
            requests,
            share: round1(requests as f64 / total * 100.0),
        })
        .collect();
    provider_traffic.sort_by(|left, right| {
        right
            .requests
            .cmp(&left.requests)
            .then(left.provider_id.cmp(&right.provider_id))
    });
    let mut model_traffic: Vec<ModelTrafficView> = by_model
        .into_iter()
        .map(|((model, provider_id), requests)| ModelTrafficView {
            model,
            provider_id,
            requests,
            share: round1(requests as f64 / total * 100.0),
        })
        .collect();
    model_traffic.sort_by(|left, right| {
        right
            .requests
            .cmp(&left.requests)
            .then(left.model.cmp(&right.model))
    });

    DashboardView {
        metrics,
        series,
        provider_traffic,
        model_traffic,
        generated_at: now_ms,
    }
}

fn bucket_series(
    id: &'static str,
    label: &'static str,
    unit: &'static str,
    window_start: i64,
    bucket_ms: i64,
    values: &[f64],
) -> SeriesView {
    SeriesView {
        id,
        label,
        unit,
        points: values
            .iter()
            .enumerate()
            .map(|(index, value)| PointView {
                t: window_start + index as i64 * bucket_ms,
                v: *value,
            })
            .collect(),
    }
}

/// Nearest-rank percentile over a sorted-in-place copy. `None` when the sample
/// is empty -- an empty sample is unknown, not zero.
fn percentile(values: &mut [f64], percent: f64) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(|left, right| left.partial_cmp(right).unwrap_or(std::cmp::Ordering::Equal));
    let rank = ((percent / 100.0) * values.len() as f64).ceil() as usize;
    values.get(rank.saturating_sub(1)).copied()
}

fn average(values: &[f64]) -> Option<f64> {
    (!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64)
}

/// Aggregate streaming throughput: output tokens over summed durations of the
/// requests that reported both. A derived number, not a per-stream timer --
/// `None` when no request supplied both halves.
fn tokens_per_second(tokens: Option<u64>, duration_ms: u64) -> Option<f64> {
    let tokens = tokens?;
    if duration_ms == 0 {
        return None;
    }
    Some(tokens as f64 / (duration_ms as f64 / 1000.0))
}

fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

fn parse_ms(raw: &str) -> Option<i64> {
    Timestamp::parse(raw).ok().map(Timestamp::unix_millis)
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

fn sum_cache(read: Option<u64>, write: Option<u64>) -> Option<u64> {
    match (read, write) {
        (Some(read), Some(write)) => Some(read.saturating_add(write)),
        (Some(value), None) | (None, Some(value)) => Some(value),
        (None, None) => None,
    }
}

/// Terminal state -> TS `RequestResult`. Nonterminal rows have no wire result
/// and stay out of the trace.
fn result_of(state: &str) -> Option<&'static str> {
    match state {
        "COMPLETED" => Some("success"),
        "FAILED" => Some("error"),
        "CANCELLED" | "INTERRUPTED" => Some("cancelled"),
        _ => None,
    }
}

fn summary_of(
    row: telemetry::RouterRequestRow,
    attempt_count: u32,
    attempt_fallback: bool,
) -> Option<RequestSummaryView> {
    let at = parse_ms(&row.requested_at)?;
    let result = result_of(&row.state)?;
    let ttft = row
        .first_token_at
        .as_deref()
        .and_then(parse_ms)
        .filter(|first| *first >= at)
        .map(|first| (first - at) as f64);
    let duration = row
        .finished_at
        .as_deref()
        .and_then(parse_ms)
        .filter(|end| *end >= at)
        .map(|end| (end - at) as f64);
    Some(RequestSummaryView {
        id: row.request_id,
        at,
        session_id: Some(row.session_id),
        // The workspace store keeps no agent identity; the router's caller
        // provenance carries version strings, not an agent id.
        agent_id: None,
        provider_id: row.provider,
        model: row.model_id,
        credential_alias: None,
        ttft_ms: ttft,
        duration_ms: duration,
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
        cache_tokens: sum_cache(row.cache_read_tokens, row.cache_write_tokens),
        cost_usd: row.cost_usd,
        retries: attempt_count.saturating_sub(1),
        fallback: attempt_fallback,
        result,
        error_code: row.error_code.or(row.error_kind),
    })
}

fn attempt_view(row: telemetry::RouterAttemptRow) -> AttemptView {
    AttemptView {
        seq: row.seq,
        provider_id: row.provider_id,
        model: row.model,
        credential_alias: None,
        at: row.at_ms as i64,
        duration_ms: Some(row.latency_ms as f64),
        ok: row.outcome == "success",
        error_code: row.error_code,
    }
}

fn sidecar_attempt_view(row: telemetry::RouterSidecarAttemptRow) -> AttemptView {
    let at = parse_ms(&row.started_at_utc).unwrap_or_default();
    let duration = row
        .finished_at_utc
        .as_deref()
        .and_then(parse_ms)
        .filter(|end| *end >= at)
        .map(|end| (end - at) as f64);
    let alias = row
        .credential_ref
        .strip_prefix("secret://")
        .unwrap_or(row.credential_ref.as_str())
        .to_string();
    AttemptView {
        seq: row.seq,
        provider_id: row.provider_id,
        model: row.model,
        credential_alias: (!alias.is_empty()).then_some(alias),
        at,
        duration_ms: duration,
        ok: row.outcome == "Completed",
        error_code: row.error_kind,
    }
}

/// Build a request preview from the router's persisted `CreateRequest` JSON.
/// Deliberately a compact digest (model, session, message roles and a short
/// text excerpt), not the raw payload.
fn request_preview_from_payload(raw: &str) -> Option<String> {
    let payload: Value = serde_json::from_str(raw).ok()?;
    let model = payload
        .get("model_id")
        .and_then(Value::as_str)
        .unwrap_or("(unknown)");
    let session = payload
        .get("session_id")
        .and_then(Value::as_str)
        .unwrap_or("(unbound)");
    let mut out =
        format!("POST /v1/chat/completions\nmodel: {model}\nsession: {session}\nmessages:\n");
    if let Some(messages) = payload.get("messages").and_then(Value::as_array) {
        for message in messages.iter().take(6) {
            let role = message.get("role").and_then(Value::as_str).unwrap_or("?");
            let text = message
                .get("blocks")
                .and_then(Value::as_array)
                .map(|blocks| {
                    blocks
                        .iter()
                        .filter_map(|block| block.get("text").and_then(Value::as_str))
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default();
            out.push_str(&format!("  {role}: {}\n", excerpt(&text, 200)));
        }
    }
    Some(cap_preview(&out))
}

fn excerpt(text: &str, max: usize) -> String {
    let compact: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if compact.chars().count() <= max {
        return compact;
    }
    let mut out: String = compact.chars().take(max).collect();
    out.push('…');
    out
}

fn cap_preview(text: &str) -> String {
    if text.chars().count() <= PREVIEW_CAP {
        return text.to_string();
    }
    let mut out: String = text.chars().take(PREVIEW_CAP).collect();
    out.push('…');
    out
}

// ---------------------------------------------------------------------------
// Health
// ---------------------------------------------------------------------------

fn host_health_entry(
    provider_id: &str,
    record: &wind_model::routing::HealthRecord,
    updated_at: Option<u64>,
    now_ms: i64,
) -> HealthEntryView {
    let state = record.state.as_str();
    HealthEntryView {
        provider_id: provider_id.to_string(),
        label: provider_id.to_string(),
        health: map_health_state(state).to_string(),
        // The in-memory store cannot date a record; the read time is the only
        // honest timestamp left, and the UI labels it "checked".
        checked_at: updated_at.unwrap_or(now_ms.max(0) as u64),
        latency_ms: None,
        message: health_message(state, record.consecutive_failures, record.rate_limit_streak),
    }
}

/// Wire vocabulary has four states; the store has six. Cooling states that
/// mean "reachable but rejected" read as degraded; states that mean "we will
/// not even try" read as offline.
fn map_health_state(state: &str) -> &'static str {
    match state {
        "healthy" => "healthy",
        "degraded" | "rate_limited" | "auth_failed" => "degraded",
        "unavailable" | "circuit_open" => "offline",
        _ => "unknown",
    }
}

fn health_message(state: &str, failures: u32, rate_limit_streak: u32) -> Option<String> {
    match state {
        "healthy" => None,
        "degraded" => Some(format!("{failures} consecutive failure(s)")),
        "rate_limited" => Some(if rate_limit_streak > 0 {
            format!("rate limited ({rate_limit_streak} consecutive)")
        } else {
            "rate limited".to_string()
        }),
        "auth_failed" => Some("credential rejected".to_string()),
        "unavailable" => Some("provider reported unavailable".to_string()),
        "circuit_open" => Some("circuit open after repeated failures".to_string()),
        other => Some(format!("health state {other}")),
    }
}

fn worst_health<'a>(states: impl Iterator<Item = &'a str>) -> &'static str {
    let mut saw_any = false;
    let mut saw_unknown = false;
    let mut saw_degraded = false;
    for state in states {
        saw_any = true;
        match state {
            "offline" => return "offline",
            "degraded" => saw_degraded = true,
            "healthy" => {}
            _ => saw_unknown = true,
        }
    }
    if !saw_any {
        return "unknown";
    }
    if saw_degraded {
        return "degraded";
    }
    if saw_unknown {
        return "unknown";
    }
    "healthy"
}

// ---------------------------------------------------------------------------
// Views (camelCase wire)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct MetricsView {
    requests: Option<u64>,
    active_requests: Option<u64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_tokens: Option<u64>,
    total_tokens: Option<u64>,
    cost_usd: Option<f64>,
    error_rate: Option<f64>,
    rate_limited: Option<u64>,
    latency_p50_ms: Option<f64>,
    latency_p95_ms: Option<f64>,
    latency_p99_ms: Option<f64>,
    ttft_ms: Option<f64>,
    tokens_per_sec: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
struct PointView {
    t: i64,
    v: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct SeriesView {
    id: &'static str,
    label: &'static str,
    unit: &'static str,
    points: Vec<PointView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderTrafficView {
    provider_id: String,
    label: String,
    requests: u64,
    share: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ModelTrafficView {
    model: String,
    provider_id: String,
    requests: u64,
    share: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DashboardView {
    metrics: MetricsView,
    series: Vec<SeriesView>,
    provider_traffic: Vec<ProviderTrafficView>,
    model_traffic: Vec<ModelTrafficView>,
    generated_at: i64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RequestSummaryView {
    id: String,
    at: i64,
    session_id: Option<String>,
    agent_id: Option<String>,
    provider_id: String,
    model: String,
    credential_alias: Option<String>,
    ttft_ms: Option<f64>,
    duration_ms: Option<f64>,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_tokens: Option<u64>,
    cost_usd: Option<f64>,
    retries: u32,
    fallback: bool,
    result: &'static str,
    error_code: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct AttemptView {
    seq: u32,
    provider_id: String,
    model: String,
    credential_alias: Option<String>,
    at: i64,
    duration_ms: Option<f64>,
    ok: bool,
    error_code: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RequestDetailView {
    #[serde(flatten)]
    summary: RequestSummaryView,
    request_preview: Option<String>,
    response_preview: Option<String>,
    attempts: Vec<AttemptView>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct HealthEntryView {
    provider_id: String,
    label: String,
    health: String,
    checked_at: u64,
    latency_ms: Option<f64>,
    message: Option<String>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct RouterHealthView {
    status: String,
    providers: Vec<HealthEntryView>,
    updated_at: i64,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn optional_string(request: &ControlRequest, field: &str) -> Result<Option<String>, RuntimeError> {
    match request.payload.get(field) {
        None => Ok(None),
        Some(Value::Null) => Ok(None),
        Some(Value::String(value)) if !value.trim().is_empty() => Ok(Some(value.clone())),
        Some(_) => Err(malformed(
            request,
            format!("{field} must be a non-empty string"),
        )),
    }
}

fn not_found(request: &ControlRequest, request_id: &str) -> RuntimeError {
    crate::control::contract::error(
        request,
        ErrorCode::NotFound,
        format!("request {request_id} is not a durable terminal request"),
    )
}
#[cfg(test)]
mod tests;
