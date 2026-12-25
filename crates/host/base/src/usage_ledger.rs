//! Usage ledger: dashboard totals and the paginated model call log
//! (`usage.summary`, `usage.call.list`) read from the `model_calls` index.

use std::collections::BTreeMap;

use windagent_gateway_api::Protocol;
use windagent_gateway_api::{format_usd, parse_usd_micros};
use windagent_session_api::log::{ModelCallCaller, ModelCallRouting};
use windagent_session_store::index::{ModelCallFilter, ModelCallRow};
use windagent_types::{CallId, ErrorCode, ModelId, ModelRef, ProviderId, SessionId, TurnId};

use crate::models::Models;

const MAX_PAGE: usize = 500;
const DEFAULT_PAGE: usize = 100;

/// Who made the call (mirrors the v4 `Caller` union).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UsageCaller {
    Main,
    Worker { name: String },
    Assistant,
    System,
}

/// Why the call used its model (mirrors the v4 `CallRouting`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRouting {
    /// `auto`, `failover`, `budget_downgrade` or `escalation`.
    pub cause: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageTokens {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub cached_tokens: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageTotals {
    pub calls: u64,
    pub errors: u64,
    /// Failed calls divided by `calls`, 0 to 1; 0 when there are no calls.
    pub error_rate: f64,
    pub tokens: UsageTokens,
    /// Decimal string in US dollars, such as `"1.42"`.
    pub cost_usd: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageSummary {
    pub totals: UsageTotals,
    /// One entry per UTC day, oldest first.
    pub days: Vec<(String, UsageTotals)>,
    pub providers: Vec<(ProviderId, UsageTotals)>,
    pub models: Vec<(ProviderId, ModelId, UsageTotals)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageCallRecord {
    pub call_id: CallId,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Option<Protocol>,
    pub caller: UsageCaller,
    pub task_kind: Option<String>,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub routing: Option<UsageRouting>,
    pub attempts: Vec<ModelRef>,
    pub started_ms: u64,
    pub ended_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    pub first_byte_ms: Option<u64>,
    pub tokens: Option<UsageTokens>,
    /// Decimal string in US dollars; `None` when the price is unknown.
    pub cost_usd: Option<String>,
    pub ok: bool,
    /// Name of the error code when the ledger kept one; `None` for rows that
    /// only carry the error text.
    pub error_code: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct UsageCallQuery {
    pub from_ms: u64,
    pub to_ms: u64,
    pub provider_id: Option<ProviderId>,
    pub model_id: Option<ModelId>,
    pub session_id: Option<SessionId>,
    /// `Some(true)` for successful calls only, `Some(false)` for failed ones.
    pub ok: Option<bool>,
    /// Opaque cursor from the previous page.
    pub cursor: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct UsageCallPage {
    pub items: Vec<UsageCallRecord>,
    pub next_cursor: Option<String>,
    /// Matching calls in the whole range, not only this page.
    pub total: u64,
    pub errors: u64,
}

#[derive(Default)]
struct Bucket {
    calls: u64,
    errors: u64,
    tokens: UsageTokens,
    micros: u64,
}

impl Bucket {
    fn add(
        &mut self,
        row: &windagent_session_store::index::UsageBreakdownRow,
        micros: Option<u64>,
    ) {
        self.calls += row.calls;
        self.errors += row.errors;
        self.tokens.input_tokens += row.input_tokens;
        self.tokens.output_tokens += row.output_tokens;
        self.tokens.reasoning_tokens += row.reasoning_tokens;
        self.tokens.cached_tokens += row.cache_tokens;
        self.micros = self.micros.saturating_add(micros.unwrap_or(0));
    }

    fn totals(&self) -> UsageTotals {
        UsageTotals {
            calls: self.calls,
            errors: self.errors,
            error_rate: if self.calls == 0 {
                0.0
            } else {
                self.errors as f64 / self.calls as f64
            },
            tokens: self.tokens.clone(),
            cost_usd: format_usd(self.micros),
        }
    }
}

/// Totals of cost, tokens, calls and failures by day, provider and model for
/// `[from_ms, to_ms)`; days are cut `utc_offset_minutes` east of UTC.
pub async fn usage_summary(
    state: &Models,
    from_ms: u64,
    to_ms: u64,
    utc_offset_minutes: i32,
) -> Result<UsageSummary, ErrorCode> {
    if to_ms < from_ms {
        return Err(ErrorCode::InvalidParams);
    }
    let from = i64::try_from(from_ms).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(to_ms).map_err(|_| ErrorCode::InvalidParams)?;
    let rows = state
        .index
        .reader(move |reader| reader.usage_breakdown(from, to, utc_offset_minutes))
        .await?;
    let mut total = Bucket::default();
    let mut days: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut providers: BTreeMap<String, Bucket> = BTreeMap::new();
    let mut models: BTreeMap<(String, String), Bucket> = BTreeMap::new();
    for row in &rows {
        let provider = ProviderId::from(row.provider_id.as_str());
        let model = ModelId::from(row.model_id.as_str());
        let micros = state
            .gateway
            .model_cost_usd(&provider, &model, row.input_tokens, row.output_tokens)
            .await
            .and_then(|cost| parse_usd_micros(&cost));
        total.add(row, micros);
        days.entry(row.day.clone()).or_default().add(row, micros);
        providers
            .entry(row.provider_id.clone())
            .or_default()
            .add(row, micros);
        models
            .entry((row.provider_id.clone(), row.model_id.clone()))
            .or_default()
            .add(row, micros);
    }
    Ok(UsageSummary {
        totals: total.totals(),
        days: days
            .into_iter()
            .map(|(day, bucket)| (day, bucket.totals()))
            .collect(),
        providers: providers
            .into_iter()
            .map(|(provider, bucket)| (ProviderId::from(provider), bucket.totals()))
            .collect(),
        models: models
            .into_iter()
            .map(|((provider, model), bucket)| {
                (
                    ProviderId::from(provider),
                    ModelId::from(model),
                    bucket.totals(),
                )
            })
            .collect(),
    })
}

/// One newest-first page of recorded model calls, keyset-paginated.
pub async fn usage_call_list(
    state: &Models,
    query: UsageCallQuery,
) -> Result<UsageCallPage, ErrorCode> {
    if query.to_ms < query.from_ms {
        return Err(ErrorCode::InvalidParams);
    }
    let from = i64::try_from(query.from_ms).map_err(|_| ErrorCode::InvalidParams)?;
    let to = i64::try_from(query.to_ms).map_err(|_| ErrorCode::InvalidParams)?;
    let cursor = query.cursor.as_deref().map(decode_cursor).transpose()?;
    let limit = query
        .limit
        .map(|value| value as usize)
        .unwrap_or(DEFAULT_PAGE)
        .clamp(1, MAX_PAGE);
    let filter = ModelCallFilter {
        from,
        to,
        provider_id: query.provider_id.as_ref().map(|id| id.as_str().to_string()),
        model_id: query.model_id.as_ref().map(|id| id.as_str().to_string()),
        session_id: query.session_id.as_ref().map(|id| id.as_str().to_string()),
        ok: query.ok,
        cursor,
        limit,
    };
    let page = state
        .index
        .reader(move |reader| reader.model_call_page(&filter))
        .await?;
    let mut items = Vec::with_capacity(page.rows.len());
    for row in &page.rows {
        items.push(call_from_row(state, row).await);
    }
    let next_cursor = if page.has_more {
        page.rows
            .last()
            .map(|row| encode_cursor(row.started, &row.call_id))
    } else {
        None
    };
    Ok(UsageCallPage {
        items,
        next_cursor,
        total: page.total,
        errors: page.errors,
    })
}

/// Converts one ledger row into the core call record.
pub async fn call_from_row(state: &Models, row: &ModelCallRow) -> UsageCallRecord {
    let provider_id = ProviderId::from(row.provider_id.as_str());
    let model_id = ModelId::from(row.model_id.as_str());
    let cache_total = match (row.cache_read_tokens, row.cache_write_tokens) {
        (Some(read), Some(write)) => Some(read.saturating_add(write)),
        (Some(read), None) => Some(read),
        (None, Some(write)) => Some(write),
        (None, None) => None,
    };
    let tokens = (row.input_tokens.is_some() || row.output_tokens.is_some()).then(|| UsageTokens {
        input_tokens: row.input_tokens.unwrap_or(0),
        output_tokens: row.output_tokens.unwrap_or(0),
        reasoning_tokens: row.reasoning_tokens.unwrap_or(0),
        cached_tokens: cache_total.unwrap_or(0),
    });
    let cost_usd = if tokens.is_some() {
        state
            .gateway
            .model_cost_usd(
                &provider_id,
                &model_id,
                row.input_tokens.unwrap_or(0),
                row.output_tokens.unwrap_or(0),
            )
            .await
    } else {
        None
    };
    let started_ms = u64::try_from(row.started).unwrap_or(0);
    let ended_ms = row.ended.and_then(|value| u64::try_from(value).ok());
    let error = row
        .error
        .as_deref()
        .map(str::trim)
        .filter(|message| !message.is_empty())
        .map(str::to_string);
    UsageCallRecord {
        call_id: CallId::from(row.call_id.as_str()),
        provider_id,
        model_id,
        protocol: parse_protocol(&row.protocol),
        caller: parse_caller(row.caller.as_ref(), &row.source),
        task_kind: row.task_kind.clone(),
        session_id: (!row.session_id.trim().is_empty())
            .then(|| SessionId::from(row.session_id.as_str())),
        turn_id: row.turn_id.as_deref().map(TurnId::from),
        routing: row.routing.as_ref().map(parse_routing),
        attempts: row
            .attempts
            .iter()
            .map(|attempt| ModelRef {
                provider_id: ProviderId::from(attempt.provider_id.as_str()),
                model_id: ModelId::from(attempt.model_id.as_str()),
            })
            .collect(),
        started_ms,
        ended_ms,
        duration_ms: ended_ms.map(|ended| ended.saturating_sub(started_ms)),
        first_byte_ms: row.first_byte_ms,
        tokens,
        cost_usd,
        ok: error.is_none(),
        error_code: row.error_code.clone(),
        error,
    }
}

fn parse_caller(caller: Option<&ModelCallCaller>, source: &str) -> UsageCaller {
    let Some(caller) = caller else {
        // Rows written before the caller column: calls of external agents are
        // workers of the session they ran for; everything else is the main agent.
        return if source == "external_agent" {
            UsageCaller::Worker {
                name: "external agent".to_string(),
            }
        } else {
            UsageCaller::Main
        };
    };
    match caller.kind.as_str() {
        "worker" => UsageCaller::Worker {
            name: caller.name.clone().unwrap_or_default(),
        },
        "assistant" => UsageCaller::Assistant,
        "system" => UsageCaller::System,
        _ => UsageCaller::Main,
    }
}

fn parse_routing(routing: &ModelCallRouting) -> UsageRouting {
    UsageRouting {
        cause: routing.cause.clone(),
        note: routing.note.clone(),
    }
}

fn parse_protocol(raw: &str) -> Option<Protocol> {
    match raw {
        "openai_chat" => Some(Protocol::OpenaiChat),
        "openai_responses" => Some(Protocol::OpenaiResponses),
        "anthropic_messages" => Some(Protocol::AnthropicMessages),
        "gemini_generate_content" => Some(Protocol::GeminiGenerateContent),
        "gemini_live" => Some(Protocol::GeminiLive),
        "gemini_decisions" => Some(Protocol::GeminiDecisions),
        "ollama" => Some(Protocol::Ollama),
        _ => None,
    }
}

fn encode_cursor(started: i64, call_id: &str) -> String {
    format!("{started}:{call_id}")
}

fn decode_cursor(raw: &str) -> Result<(i64, String), ErrorCode> {
    let (started, call_id) = raw.split_once(':').ok_or(ErrorCode::InvalidParams)?;
    if call_id.is_empty() {
        return Err(ErrorCode::InvalidParams);
    }
    let started = started
        .parse::<i64>()
        .map_err(|_| ErrorCode::InvalidParams)?;
    Ok((started, call_id.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_session_api::log::ModelCallAttempt;

    #[test]
    fn cursors_round_trip_and_reject_garbage() {
        let cursor = encode_cursor(1_700_000_000_000, "call:with:colons");
        assert_eq!(
            decode_cursor(&cursor).unwrap(),
            (1_700_000_000_000, "call:with:colons".to_string())
        );
        assert_eq!(decode_cursor("nope"), Err(ErrorCode::InvalidParams));
        assert_eq!(decode_cursor("12:"), Err(ErrorCode::InvalidParams));
    }

    #[test]
    fn call_rows_map_to_records_with_caller_routing_and_attempts() {
        let row = ModelCallRow {
            call_id: "call-1".to_string(),
            session_id: "ses-1".to_string(),
            turn_id: Some("turn-1".to_string()),
            provider_id: "p".to_string(),
            model_id: "m".to_string(),
            protocol: "openai_chat".to_string(),
            started: 1_000,
            first_byte_ms: Some(50),
            ended: Some(1_400),
            input_tokens: Some(10),
            output_tokens: Some(20),
            reasoning_tokens: Some(3),
            cache_read_tokens: Some(4),
            cache_write_tokens: Some(1),
            error: None,
            error_code: None,
            source: "internal".to_string(),
            caller: Some(ModelCallCaller {
                kind: "worker".to_string(),
                name: Some("Khảo sát".to_string()),
            }),
            task_kind: Some("code".to_string()),
            routing: Some(ModelCallRouting {
                cause: "auto".to_string(),
                note: Some("Auto, luật 1".to_string()),
            }),
            attempts: vec![
                ModelCallAttempt {
                    provider_id: "p".to_string(),
                    model_id: "m".to_string(),
                },
                ModelCallAttempt {
                    provider_id: "q".to_string(),
                    model_id: "n".to_string(),
                },
            ],
        };
        let caller = parse_caller(row.caller.as_ref(), &row.source);
        assert_eq!(
            caller,
            UsageCaller::Worker {
                name: "Khảo sát".to_string()
            }
        );
        let routing = parse_routing(row.routing.as_ref().unwrap());
        assert_eq!(routing.cause, "auto");
        assert_eq!(row.attempts.len(), 2);
        assert_eq!(parse_caller(None, "internal"), UsageCaller::Main);
        assert!(matches!(
            parse_caller(None, "external_agent"),
            UsageCaller::Worker { .. }
        ));
        assert_eq!(parse_protocol("ollama"), Some(Protocol::Ollama));
    }

    #[test]
    fn buckets_sum_calls_errors_tokens_and_micros() {
        let row = windagent_session_store::index::UsageBreakdownRow {
            day: "2026-12-24".to_string(),
            provider_id: "p".to_string(),
            model_id: "m".to_string(),
            input_tokens: 10,
            output_tokens: 5,
            reasoning_tokens: 1,
            cache_tokens: 2,
            calls: 3,
            errors: 1,
        };
        let mut bucket = Bucket::default();
        bucket.add(&row, Some(1_250_000));
        let totals = bucket.totals();
        assert_eq!(totals.calls, 3);
        assert_eq!(totals.errors, 1);
        assert!((totals.error_rate - 1.0 / 3.0).abs() < 1e-9);
        assert_eq!(totals.cost_usd, "1.25");
        assert_eq!(totals.tokens.cached_tokens, 2);
        assert_eq!(Bucket::default().totals().error_rate, 0.0);
    }
}
