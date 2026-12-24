//! Per-model sliding-window rate-limit tracking, Google Gemini `429 QuotaFailure`/`RetryInfo`
//! parsing, exact Pacific Time (`America/Los_Angeles`) daily quota reset math,
//! and automatic RPM·TPM·RPD ceiling discovery when HTTP 429 occurs.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use reqwest::header::HeaderMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_gateway_api::{ModelRateLimit, ModelRateLimitConfig, RateLimitSource};
use windagent_types::{ModelId, ProviderId, SafeU64};

const ROLLING_MINUTE_MS: u64 = 60_000;
const MIN_RETRY_SECS: u64 = 1;
const MAX_RETRY_SECS: u64 = 300;
/// Trần số model lưu trong bảng rate-limit persisted/rolling để bộ nhớ có giới hạn.
const MAX_PERSISTED_MODELS: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaDimension {
    Rpm,
    Tpm,
    Rpd,
    Tpd,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotaViolation {
    pub dimension: QuotaDimension,
    pub limit: Option<u64>,
    pub model: Option<String>,
    pub tier: Option<String>,
    pub quota_id: Option<String>,
    pub quota_metric: Option<String>,
}

/// Structured rate-limit metadata extracted from a provider's HTTP 429 response
/// (notably Google's `google.rpc.QuotaFailure` + `google.rpc.RetryInfo` body)
/// or standard `x-ratelimit-*` headers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RateLimitNotice {
    pub retry_delay: Option<Duration>,
    pub violations: Vec<QuotaViolation>,
    pub daily_exhausted: bool,
    pub zero_quota: bool,
    pub tier: Option<String>,
    pub rpm_limit: Option<u64>,
    pub tpm_limit: Option<u64>,
    pub rpd_limit: Option<u64>,
    pub tpd_limit: Option<u64>,
    pub last_quota_id: Option<String>,
}

impl RateLimitNotice {
    #[must_use]
    pub fn has_structured_info(&self) -> bool {
        self.retry_delay.is_some()
            || !self.violations.is_empty()
            || self.daily_exhausted
            || self.zero_quota
            || self.rpm_limit.is_some()
            || self.tpm_limit.is_some()
            || self.rpd_limit.is_some()
            || self.tpd_limit.is_some()
    }

    /// Formats a concise Vietnamese summary for error display and diagnostics.
    #[must_use]
    pub fn summary_vi(&self) -> String {
        let mut parts = Vec::new();
        if let Some(tier) = &self.tier {
            parts.push(tier.clone());
        }
        if self.zero_quota {
            parts.push("hạn mức = 0 (không khả dụng ở gói hiện tại)".to_string());
        } else if self.daily_exhausted {
            if let Some(rpd) = self.rpd_limit {
                parts.push(format!("hết hạn mức ngày ({rpd} RPD)"));
            } else if let Some(tpd) = self.tpd_limit {
                parts.push(format!("hết hạn mức token ngày ({tpd} TPD)"));
            } else {
                parts.push("hết hạn mức ngày (đặt lại 00:00 giờ Thái Bình Dương)".to_string());
            }
        } else {
            if let Some(rpm) = self.rpm_limit {
                parts.push(format!("vượt {rpm} RPM"));
            }
            if let Some(tpm) = self.tpm_limit {
                parts.push(format!("vượt {tpm} TPM"));
            }
        }
        if let Some(delay) = self.retry_delay
            && !self.daily_exhausted
            && !self.zero_quota
        {
            parts.push(format!("thử lại sau {}s", delay.as_secs()));
        }
        if parts.is_empty() {
            "vượt giới hạn tần suất (429)".to_string()
        } else {
            parts.join(" · ")
        }
    }
}

/// Parses rate-limit details from an HTTP 429 response's headers and JSON body.
#[must_use]
pub fn parse_rate_limit_response(headers: &HeaderMap, body: &str) -> Option<RateLimitNotice> {
    let mut notice = RateLimitNotice::default();

    // 1. Standard x-ratelimit / anthropic-ratelimit headers if present.
    apply_header_limits(headers, &mut notice);

    // 2. JSON body (Google `google.rpc.QuotaFailure` + `google.rpc.RetryInfo`).
    if let Ok(value) = serde_json::from_str::<Value>(body) {
        apply_google_error_value(&value, &mut notice);
    } else if !body.trim().is_empty() {
        apply_message_fallbacks(body, &mut notice);
    }

    notice.has_structured_info().then_some(notice)
}

/// Parses Google RPC rate-limit details from an already-parsed JSON error frame
/// (used by SSE and Gemini Live WebSocket in-stream errors).
#[must_use]
pub fn parse_google_error_value(value: &Value) -> Option<RateLimitNotice> {
    let mut notice = RateLimitNotice::default();
    apply_google_error_value(value, &mut notice);
    notice.has_structured_info().then_some(notice)
}

fn apply_header_limits(headers: &HeaderMap, notice: &mut RateLimitNotice) {
    let header_u64 = |names: &[&str]| -> Option<u64> {
        for name in names {
            if let Some(raw) = headers.get(*name).and_then(|v| v.to_str().ok())
                && let Ok(parsed) = raw.trim().parse::<u64>()
            {
                return Some(parsed);
            }
        }
        None
    };
    if let Some(rpm) = header_u64(&[
        "x-ratelimit-limit-requests",
        "anthropic-ratelimit-requests-limit",
        "x-ratelimit-limit-rpm",
    ]) {
        notice.rpm_limit = Some(rpm);
    }
    if let Some(tpm) = header_u64(&[
        "x-ratelimit-limit-tokens",
        "anthropic-ratelimit-tokens-limit",
        "x-ratelimit-limit-tpm",
    ]) {
        notice.tpm_limit = Some(tpm);
    }
    if let Some(rpd) = header_u64(&["x-ratelimit-limit-requests-day", "x-ratelimit-limit-rpd"]) {
        notice.rpd_limit = Some(rpd);
    }
}

fn apply_google_error_value(value: &Value, notice: &mut RateLimitNotice) {
    let error = value.get("error").unwrap_or(value);
    let message = error
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or_default();

    if let Some(details) = error.get("details").and_then(Value::as_array) {
        for detail in details {
            let kind = detail
                .get("@type")
                .and_then(Value::as_str)
                .unwrap_or_default();
            if kind.ends_with("google.rpc.RetryInfo")
                && let Some(raw_delay) = detail.get("retryDelay").and_then(Value::as_str)
                && let Some(parsed) = parse_google_retry_delay(raw_delay)
            {
                notice.retry_delay = Some(parsed);
            }
            if kind.ends_with("google.rpc.QuotaFailure")
                && let Some(violations) = detail.get("violations").and_then(Value::as_array)
            {
                for item in violations {
                    let quota_id = item
                        .get("quotaId")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let quota_metric = item
                        .get("quotaMetric")
                        .and_then(Value::as_str)
                        .map(str::to_string);
                    let limit = item.get("quotaValue").and_then(value_as_u64).or_else(|| {
                        item.get("description")
                            .and_then(Value::as_str)
                            .and_then(parse_message_limit)
                    });
                    let model = item
                        .get("quotaDimensions")
                        .and_then(|d| d.get("model"))
                        .and_then(Value::as_str)
                        .map(|m| {
                            m.trim()
                                .strip_prefix("models/")
                                .unwrap_or(m.trim())
                                .to_string()
                        })
                        .filter(|m| !m.is_empty());
                    let dimension = classify_quota_dimension(
                        quota_id.as_deref(),
                        quota_metric.as_deref(),
                        message,
                    );
                    let tier = detect_tier(quota_id.as_deref(), quota_metric.as_deref(), message);
                    if notice.tier.is_none() {
                        notice.tier = tier.clone();
                    }
                    if notice.last_quota_id.is_none() {
                        notice.last_quota_id = quota_id.clone().or_else(|| quota_metric.clone());
                    }
                    if limit == Some(0) {
                        notice.zero_quota = true;
                        notice.daily_exhausted = true;
                    }
                    match dimension {
                        QuotaDimension::Rpm => {
                            if let Some(val) = limit {
                                notice.rpm_limit = Some(val);
                            }
                        }
                        QuotaDimension::Tpm => {
                            if let Some(val) = limit {
                                notice.tpm_limit = Some(val);
                            }
                        }
                        QuotaDimension::Rpd => {
                            notice.daily_exhausted = true;
                            if let Some(val) = limit {
                                notice.rpd_limit = Some(val);
                            }
                        }
                        QuotaDimension::Tpd => {
                            notice.daily_exhausted = true;
                            if let Some(val) = limit {
                                notice.tpd_limit = Some(val);
                            }
                        }
                        QuotaDimension::Unknown => {}
                    }
                    notice.violations.push(QuotaViolation {
                        dimension,
                        limit,
                        model,
                        tier,
                        quota_id,
                        quota_metric,
                    });
                }
            }
        }
    }

    apply_message_fallbacks(message, notice);
}

fn apply_message_fallbacks(message: &str, notice: &mut RateLimitNotice) {
    if notice.retry_delay.is_none()
        && let Some(delay) = parse_message_retry_delay(message)
    {
        notice.retry_delay = Some(delay);
    }
    if notice.tier.is_none() {
        notice.tier = detect_tier(None, None, message);
    }
    if notice.violations.is_empty()
        && let Some(limit) = parse_message_limit(message)
    {
        let dim = classify_quota_dimension(None, None, message);
        if limit == 0 {
            notice.zero_quota = true;
            notice.daily_exhausted = true;
        }
        match dim {
            QuotaDimension::Rpm => notice.rpm_limit = notice.rpm_limit.or(Some(limit)),
            QuotaDimension::Tpm => notice.tpm_limit = notice.tpm_limit.or(Some(limit)),
            QuotaDimension::Rpd => {
                notice.daily_exhausted = true;
                notice.rpd_limit = notice.rpd_limit.or(Some(limit));
            }
            QuotaDimension::Tpd => {
                notice.daily_exhausted = true;
                notice.tpd_limit = notice.tpd_limit.or(Some(limit));
            }
            QuotaDimension::Unknown => {}
        }
    }
}

fn value_as_u64(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    }
}

/// Parses Google protobuf duration strings like `"15.002899939s"`, `"42s"`, `"500ms"`.
#[must_use]
pub fn parse_google_retry_delay(raw: &str) -> Option<Duration> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if let Some(ms_raw) = trimmed.strip_suffix("ms") {
        let ms = ms_raw.trim().parse::<f64>().ok()?;
        if !ms.is_finite() || ms < 0.0 {
            return None;
        }
        let secs = ((ms / 1000.0).ceil() as u64).clamp(MIN_RETRY_SECS, MAX_RETRY_SECS);
        return Some(Duration::from_secs(secs));
    }
    let secs_raw = trimmed.strip_suffix('s')?;
    let secs = secs_raw.trim().parse::<f64>().ok()?;
    if !secs.is_finite() || secs < 0.0 {
        return None;
    }
    let rounded = (secs.ceil() as u64).clamp(MIN_RETRY_SECS, MAX_RETRY_SECS);
    Some(Duration::from_secs(rounded))
}

fn parse_message_retry_delay(message: &str) -> Option<Duration> {
    let lower = message.to_ascii_lowercase();
    let idx = lower.find("retry in ")?;
    let rest = &lower[idx + "retry in ".len()..];
    let token: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == '.' || *ch == 's' || *ch == 'm')
        .collect();
    parse_google_retry_delay(&token)
}

fn parse_message_limit(message: &str) -> Option<u64> {
    let lower = message.to_ascii_lowercase();
    let idx = lower.find("limit:")?;
    let rest = lower[idx + "limit:".len()..].trim_start();
    let digits: String = rest
        .chars()
        .take_while(|ch| ch.is_ascii_digit() || *ch == ',')
        .filter(char::is_ascii_digit)
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<u64>().ok()
}

fn classify_quota_dimension(
    quota_id: Option<&str>,
    quota_metric: Option<&str>,
    message: &str,
) -> QuotaDimension {
    let combined = format!(
        "{} {} {}",
        quota_id.unwrap_or_default(),
        quota_metric.unwrap_or_default(),
        message
    )
    .to_ascii_lowercase();

    let is_day = combined.contains("perday")
        || combined.contains("per_day")
        || combined.contains("daily")
        || combined.contains("requests_per_day")
        || combined.contains("tokens_per_day");
    let is_minute = combined.contains("perminute")
        || combined.contains("per_minute")
        || combined.contains("per_min")
        || combined.contains("requests_per_minute")
        || combined.contains("tokens_per_minute");
    let is_token = combined.contains("token");
    let is_request = combined.contains("request") || combined.contains("generate_content");

    if is_day {
        if is_token {
            QuotaDimension::Tpd
        } else {
            QuotaDimension::Rpd
        }
    } else if is_minute {
        if is_token {
            QuotaDimension::Tpm
        } else {
            QuotaDimension::Rpm
        }
    } else if is_token {
        QuotaDimension::Tpm
    } else if is_request {
        QuotaDimension::Rpm
    } else {
        QuotaDimension::Unknown
    }
}

fn detect_tier(
    quota_id: Option<&str>,
    quota_metric: Option<&str>,
    message: &str,
) -> Option<String> {
    let combined = format!(
        "{} {} {}",
        quota_id.unwrap_or_default(),
        quota_metric.unwrap_or_default(),
        message
    )
    .to_ascii_lowercase();
    if combined.contains("freetier")
        || combined.contains("free_tier")
        || combined.contains("free tier")
    {
        return Some("Free Tier".to_string());
    }
    if combined.contains("tier3") || combined.contains("tier_3") || combined.contains("tier 3") {
        return Some("Tier 3".to_string());
    }
    if combined.contains("tier2") || combined.contains("tier_2") || combined.contains("tier 2") {
        return Some("Tier 2".to_string());
    }
    if combined.contains("tier1") || combined.contains("tier_1") || combined.contains("tier 1") {
        return Some("Tier 1".to_string());
    }
    if combined.contains("paidtier") || combined.contains("paid_tier") {
        return Some("Paid Tier".to_string());
    }
    None
}

// ---------------------------------------------------------------------------
// Exact America/Los_Angeles (Pacific Time) calendar & DST calculations
// ---------------------------------------------------------------------------

/// Converts Unix day number (days since 1970-01-01) to Gregorian `(year, month, day)`.
fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m as u32, d as u32)
}

/// Converts Gregorian `(year, month, day)` to Unix day number (days since 1970-01-01).
fn days_from_civil(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Day of week for Unix day number: 0 = Sunday, 1 = Monday, ..., 6 = Saturday.
/// 1970-01-01 was Thursday (4).
fn weekday_from_days(days: i64) -> u32 {
    (days + 4).rem_euclid(7) as u32
}

/// Returns the day-of-month of the `nth` Sunday (`nth >= 1`) in `(year, month)`.
fn nth_sunday_of_month(year: i32, month: u32, nth: u32) -> u32 {
    let first_dow = weekday_from_days(days_from_civil(year, month, 1));
    let offset_to_first_sunday = (7 - first_dow) % 7;
    1 + offset_to_first_sunday + (nth - 1) * 7
}

/// Exact UTC offset in seconds for `America/Los_Angeles` at `utc_secs`:
/// - PST (`-28_800` / UTC-8) in winter
/// - PDT (`-25_200` / UTC-7) from 2nd Sunday in March 02:00 PST (10:00 UTC)
///   until 1st Sunday in November 02:00 PDT (09:00 UTC).
#[must_use]
pub fn pacific_offset_secs(utc_secs: i64) -> i64 {
    let (year, _, _) = civil_from_days(utc_secs.div_euclid(86_400));
    let dst_start_day = nth_sunday_of_month(year, 3, 2);
    let dst_end_day = nth_sunday_of_month(year, 11, 1);
    let dst_start_utc = days_from_civil(year, 3, dst_start_day) * 86_400 + 10 * 3_600;
    let dst_end_utc = days_from_civil(year, 11, dst_end_day) * 86_400 + 9 * 3_600;
    if utc_secs >= dst_start_utc && utc_secs < dst_end_utc {
        -7 * 3_600
    } else {
        -8 * 3_600
    }
}

/// Converts a Pacific local calendar date `(year, month, day)` at 00:00:00 local
/// time to exact UTC seconds.
fn pacific_midnight_utc_secs(year: i32, month: u32, day: u32) -> i64 {
    // 00:00 local time never falls on the 02:00 DST transition hour, so probing
    // with PST (-8h) and refining with the exact offset at that instant is exact.
    let approx_utc = days_from_civil(year, month, day) * 86_400 + 8 * 3_600;
    let offset = pacific_offset_secs(approx_utc);
    days_from_civil(year, month, day) * 86_400 - offset
}

/// Current date string `"YYYY-MM-DD"` in Pacific Time (`America/Los_Angeles`).
#[must_use]
pub fn pacific_day_key(now_ms: u64) -> String {
    let utc_secs = (now_ms / 1000) as i64;
    let local_secs = utc_secs + pacific_offset_secs(utc_secs);
    let (year, month, day) = civil_from_days(local_secs.div_euclid(86_400));
    format!("{year:04}-{month:02}-{day:02}")
}

/// Exact UTC epoch milliseconds of 00:00:00 Pacific Time for the day containing `now_ms`.
#[must_use]
pub fn pacific_day_start_ms(now_ms: u64) -> u64 {
    let utc_secs = (now_ms / 1000) as i64;
    let local_secs = utc_secs + pacific_offset_secs(utc_secs);
    let (year, month, day) = civil_from_days(local_secs.div_euclid(86_400));
    let start_secs = pacific_midnight_utc_secs(year, month, day).max(0) as u64;
    start_secs.saturating_mul(1000)
}

/// Exact UTC epoch milliseconds of the next 00:00:00 Pacific Time reset after `now_ms`.
#[must_use]
pub fn next_pacific_midnight_ms(now_ms: u64) -> u64 {
    let utc_secs = (now_ms / 1000) as i64;
    let local_secs = utc_secs + pacific_offset_secs(utc_secs);
    let next_local_day = local_secs.div_euclid(86_400) + 1;
    let (year, month, day) = civil_from_days(next_local_day);
    let next_secs = pacific_midnight_utc_secs(year, month, day).max(0) as u64;
    next_secs.saturating_mul(1000)
}

// ---------------------------------------------------------------------------
// Persistent & rolling per-model rate-limit tracker
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct PersistedModelState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rpm_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tpm_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    rpd_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tpd_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_rpm_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_tpm_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_rpd_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed_tpd_limit: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_quota_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cooldown_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daily_exhausted_day: Option<String>,
    #[serde(default)]
    zero_quota: bool,
    #[serde(default)]
    day_key: String,
    #[serde(default)]
    rpd_used: u64,
    #[serde(default)]
    tpd_used: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PersistedFile {
    #[serde(default)]
    models: BTreeMap<String, PersistedModelState>,
}

#[derive(Debug, Clone, Copy)]
struct CallSample {
    id: u64,
    ts_ms: u64,
    tokens: u64,
}

#[derive(Default)]
struct TrackerState {
    persisted: BTreeMap<String, PersistedModelState>,
    rolling: BTreeMap<String, VecDeque<CallSample>>,
    next_sample_id: u64,
}

/// Persisted per-model rate-limit state for diagnostics (no token data).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RateLimitDiagnostic {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub cooldown_remaining_ms: Option<u64>,
    pub daily_exhausted: bool,
}

/// Thread-safe per-model rate-limit tracker with optional JSON persistence.
pub struct RateLimitTracker {
    path: Option<PathBuf>,
    state: Mutex<TrackerState>,
}

impl Default for RateLimitTracker {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RateLimitTracker {
    #[must_use]
    pub fn new(path: Option<PathBuf>) -> Self {
        let mut persisted = BTreeMap::new();
        if let Some(ref file_path) = path
            && let Ok(raw) = std::fs::read_to_string(file_path)
            && let Ok(parsed) = serde_json::from_str::<PersistedFile>(&raw)
        {
            persisted = parsed.models;
        }
        Self {
            path,
            state: Mutex::new(TrackerState {
                persisted,
                rolling: BTreeMap::new(),
                next_sample_id: 1,
            }),
        }
    }

    /// Kept for settings backwards compatibility; runtime rate limits are
    /// measured solely via sliding-window counters and 429 responses.
    pub fn configure_manual(&self, _configs: &[ModelRateLimitConfig]) {}

    /// Reconciles persisted Pacific-day counts with SQLite `model_calls` totals
    /// at startup so previously recorded calls are immediately reflected in RPD/TPD.
    pub fn seed_daily_usage(&self, day_key: &str, rows: &[(ProviderId, ModelId, u64, u64)]) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut changed = false;
        for (provider_id, model_id, calls, tokens) in rows {
            let key = model_key(provider_id, model_id);
            let entry = state.persisted.entry(key).or_default();
            if entry.day_key != day_key {
                entry.day_key = day_key.to_string();
                entry.rpd_used = *calls;
                entry.tpd_used = *tokens;
                changed = true;
            } else {
                if *calls > entry.rpd_used {
                    entry.rpd_used = *calls;
                    changed = true;
                }
                if *tokens > entry.tpd_used {
                    entry.tpd_used = *tokens;
                    changed = true;
                }
            }
        }
        if changed {
            self.save_locked(&state.persisted);
        }
    }

    /// Records an accepted call into the 60s sliding window and daily request
    /// counter as soon as the upstream accepts the request (first byte), returning
    /// a sample ID so token usage can be attached when the stream finishes.
    pub fn record_call_started(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        now_ms: u64,
    ) -> u64 {
        let key = model_key(provider_id, model_id);
        let day_key = pacific_day_key(now_ms);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let sample_id = alloc_sample_id(&mut state.next_sample_id);
        let (rpm_used, tpm_used) = {
            let window = state.rolling.entry(key.clone()).or_default();
            prune_rolling(window, now_ms);
            window.push_back(CallSample {
                id: sample_id,
                ts_ms: now_ms,
                tokens: 0,
            });
            rolling_totals(window)
        };

        let entry = state.persisted.entry(key).or_default();
        roll_day_if_needed(entry, &day_key);
        entry.rpd_used = entry.rpd_used.saturating_add(1);
        entry.zero_quota = false;
        if entry.cooldown_until_ms.is_some_and(|until| until <= now_ms) {
            entry.cooldown_until_ms = None;
        }
        clear_stale_limits(entry, rpm_used, tpm_used, entry.rpd_used, entry.tpd_used);
        prune_state(&mut state, &day_key, now_ms);
        self.save_locked(&state.persisted);
        sample_id
    }

    /// Attaches token usage to a previously started call sample in the 60s
    /// sliding window and current daily token counter without double-counting RPM/RPD.
    pub fn record_call_tokens(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        sample_id: u64,
        now_ms: u64,
        input_tokens: u64,
        output_tokens: u64,
    ) {
        let total_tokens = input_tokens.saturating_add(output_tokens);
        if total_tokens == 0 {
            return;
        }
        let key = model_key(provider_id, model_id);
        let day_key = pacific_day_key(now_ms);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let (rpm_used, tpm_used) = match state.rolling.get_mut(&key) {
            Some(window) => {
                prune_rolling(window, now_ms);
                if let Some(sample) = window.iter_mut().rev().find(|s| s.id == sample_id) {
                    sample.tokens = sample.tokens.saturating_add(total_tokens);
                }
                rolling_totals(window)
            }
            None => (0, 0),
        };

        let entry = state.persisted.entry(key).or_default();
        if entry.day_key == day_key {
            entry.tpd_used = entry.tpd_used.saturating_add(total_tokens);
        }
        clear_stale_limits(entry, rpm_used, tpm_used, entry.rpd_used, entry.tpd_used);
        self.save_locked(&state.persisted);
    }

    /// Records one completed call against rolling 60s RPM/TPM and
    /// current Pacific-day RPD/TPD counters.
    pub fn record_call(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        now_ms: u64,
        input_tokens: u64,
        output_tokens: u64,
    ) {
        let total_tokens = input_tokens.saturating_add(output_tokens);
        let key = model_key(provider_id, model_id);
        let day_key = pacific_day_key(now_ms);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let sample_id = alloc_sample_id(&mut state.next_sample_id);
        let (rpm_used, tpm_used) = {
            let window = state.rolling.entry(key.clone()).or_default();
            prune_rolling(window, now_ms);
            window.push_back(CallSample {
                id: sample_id,
                ts_ms: now_ms,
                tokens: total_tokens,
            });
            rolling_totals(window)
        };

        let entry = state.persisted.entry(key).or_default();
        roll_day_if_needed(entry, &day_key);
        entry.rpd_used = entry.rpd_used.saturating_add(1);
        entry.tpd_used = entry.tpd_used.saturating_add(total_tokens);
        // A successful call clears stale zero-quota/cooldown markers.
        entry.zero_quota = false;
        if entry.cooldown_until_ms.is_some_and(|until| until <= now_ms) {
            entry.cooldown_until_ms = None;
        }
        clear_stale_limits(entry, rpm_used, tpm_used, entry.rpd_used, entry.tpd_used);
        prune_state(&mut state, &day_key, now_ms);
        self.save_locked(&state.persisted);
    }

    /// Records a 429 rate-limit response, learning exact API-reported ceilings
    /// (`quotaValue` / headers) when present, or inferring ceilings directly from
    /// the live sliding-window and daily counters at the moment the 429 occurs.
    pub fn record_429(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        retry_after: Duration,
        notice: Option<&RateLimitNotice>,
        now_ms: u64,
    ) {
        let key = model_key(provider_id, model_id);
        let day_key = pacific_day_key(now_ms);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let (window_rpm, window_tpm) = match state.rolling.get_mut(&key) {
            Some(window) => {
                prune_rolling(window, now_ms);
                rolling_totals(window)
            }
            None => (0, 0),
        };

        let entry = state.persisted.entry(key).or_default();
        roll_day_if_needed(entry, &day_key);
        let was_cooling_down = entry.cooldown_until_ms.is_some_and(|until| until > now_ms);
        let day_rpd = entry.rpd_used;
        let day_tpd = entry.tpd_used;

        let mut cooldown_until = now_ms.saturating_add(retry_after.as_millis() as u64);
        let mut learned_any_limit = false;
        let mut had_specific_dimension = false;

        if let Some(notice) = notice {
            if let Some(rpm) = notice.rpm_limit {
                entry.rpm_limit = Some(rpm);
                entry.observed_rpm_limit = None;
                learned_any_limit = true;
                had_specific_dimension = true;
            }
            if let Some(tpm) = notice.tpm_limit {
                entry.tpm_limit = Some(tpm);
                entry.observed_tpm_limit = None;
                learned_any_limit = true;
                had_specific_dimension = true;
            }
            if let Some(rpd) = notice.rpd_limit {
                entry.rpd_limit = Some(rpd);
                entry.observed_rpd_limit = None;
                learned_any_limit = true;
                had_specific_dimension = true;
            }
            if let Some(tpd) = notice.tpd_limit {
                entry.tpd_limit = Some(tpd);
                entry.observed_tpd_limit = None;
                learned_any_limit = true;
                had_specific_dimension = true;
            }
            if let Some(tier) = &notice.tier {
                entry.tier = Some(tier.clone());
            }
            if let Some(quota_id) = &notice.last_quota_id {
                entry.last_quota_id = Some(quota_id.clone());
            }
            if notice.zero_quota {
                entry.zero_quota = true;
                learned_any_limit = true;
            }
            if notice.daily_exhausted {
                entry.daily_exhausted_day = Some(day_key.clone());
                cooldown_until = next_pacific_midnight_ms(now_ms);
                had_specific_dimension = true;
                if notice.rpd_limit.is_none() && !notice.zero_quota && day_rpd > 0 {
                    update_observed(&mut entry.observed_rpd_limit, day_rpd, was_cooling_down);
                    learned_any_limit = true;
                }
            }
            for violation in &notice.violations {
                match violation.dimension {
                    QuotaDimension::Rpm => {
                        had_specific_dimension = true;
                        if notice.rpm_limit.is_none() && window_rpm > 0 {
                            update_observed(
                                &mut entry.observed_rpm_limit,
                                window_rpm,
                                was_cooling_down,
                            );
                            learned_any_limit = true;
                        }
                    }
                    QuotaDimension::Tpm => {
                        had_specific_dimension = true;
                        if notice.tpm_limit.is_none() && window_tpm > 0 {
                            update_observed(
                                &mut entry.observed_tpm_limit,
                                window_tpm,
                                was_cooling_down,
                            );
                            learned_any_limit = true;
                        }
                    }
                    QuotaDimension::Rpd => {
                        had_specific_dimension = true;
                        if notice.rpd_limit.is_none() && !notice.zero_quota && day_rpd > 0 {
                            update_observed(
                                &mut entry.observed_rpd_limit,
                                day_rpd,
                                was_cooling_down,
                            );
                            learned_any_limit = true;
                        }
                    }
                    QuotaDimension::Tpd => {
                        had_specific_dimension = true;
                        if notice.tpd_limit.is_none() && !notice.zero_quota && day_tpd > 0 {
                            update_observed(
                                &mut entry.observed_tpd_limit,
                                day_tpd,
                                was_cooling_down,
                            );
                            learned_any_limit = true;
                        }
                    }
                    QuotaDimension::Unknown => {}
                }
            }
        }

        // Opaque HTTP 429 (no explicit API ceiling or recognized dimension):
        // infer the limit directly from the live sliding-window counter.
        if !learned_any_limit && !had_specific_dimension {
            if window_rpm > 0 {
                update_observed(&mut entry.observed_rpm_limit, window_rpm, was_cooling_down);
            } else if day_rpd > 0 {
                update_observed(&mut entry.observed_rpd_limit, day_rpd, was_cooling_down);
            }
        }

        entry.cooldown_until_ms = Some(cooldown_until);
        prune_state(&mut state, &day_key, now_ms);
        self.save_locked(&state.persisted);
    }

    /// True if this model hit daily quota exhaustion (or limit 0) on the current
    /// Pacific day.
    #[must_use]
    pub fn is_daily_exhausted(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        now_ms: u64,
    ) -> bool {
        let key = model_key(provider_id, model_id);
        let day_key = pacific_day_key(now_ms);
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.persisted.get(&key).is_some_and(|entry| {
            entry.zero_quota || entry.daily_exhausted_day.as_deref() == Some(day_key.as_str())
        })
    }

    /// Time remaining in a recorded 429 cooldown, or `None` when the model has
    /// no active cooldown. Read-only: never creates a persisted entry.
    #[must_use]
    pub fn cooldown_remaining(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        now_ms: u64,
    ) -> Option<Duration> {
        let key = model_key(provider_id, model_id);
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .persisted
            .get(&key)
            .and_then(|entry| entry.cooldown_until_ms)
            .filter(|until| *until > now_ms)
            .map(|until| Duration::from_millis(until - now_ms))
    }

    /// Read-only diagnostics for every persisted model entry, without creating
    /// new entries: active 429 cooldown remaining and Pacific-day exhaustion.
    #[must_use]
    pub fn diagnostics(&self, now_ms: u64) -> Vec<RateLimitDiagnostic> {
        let day_key = pacific_day_key(now_ms);
        let state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state
            .persisted
            .iter()
            .filter_map(|(key, entry)| {
                let (provider, model) = key.split_once("::")?;
                let cooldown_remaining_ms = entry
                    .cooldown_until_ms
                    .filter(|until| *until > now_ms)
                    .map(|until| until - now_ms);
                let daily_exhausted = entry.zero_quota
                    || entry.daily_exhausted_day.as_deref() == Some(day_key.as_str());
                Some(RateLimitDiagnostic {
                    provider_id: ProviderId::from(provider),
                    model_id: ModelId::from(model),
                    cooldown_remaining_ms,
                    daily_exhausted,
                })
            })
            .collect()
    }

    /// Returns the live rate-limit snapshot for one model. Always returns `Some`
    /// for Google models so the dashboard shows live RPM/TPM/RPD and reset time;
    /// for other providers, returns `Some` once calls or 429s are observed.
    #[must_use]
    pub fn snapshot(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        is_google: bool,
        now_ms: u64,
    ) -> Option<ModelRateLimit> {
        let key = model_key(provider_id, model_id);
        let day_key = pacific_day_key(now_ms);
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let (rpm_used, tpm_used) = match state.rolling.get_mut(&key) {
            Some(window) => {
                prune_rolling(window, now_ms);
                rolling_totals(window)
            }
            None => (0, 0),
        };

        let persisted = state.persisted.get(&key).cloned();

        if !is_google && persisted.is_none() && rpm_used == 0 {
            return None;
        }

        let (rpd_used, tpd_used, daily_exhausted, cooldown_until_ms) = match &persisted {
            Some(entry) => {
                let same_day = entry.day_key == day_key;
                let rpd = if same_day { entry.rpd_used } else { 0 };
                let tpd = if same_day { entry.tpd_used } else { 0 };
                let exhausted = entry.zero_quota
                    || entry.daily_exhausted_day.as_deref() == Some(day_key.as_str());
                let cooldown = entry.cooldown_until_ms.filter(|&until| until > now_ms);
                (rpd, tpd, exhausted, cooldown)
            }
            None => (0, 0, false, None),
        };

        let api_rpm = persisted.as_ref().and_then(|p| p.rpm_limit);
        let api_tpm = persisted.as_ref().and_then(|p| p.tpm_limit);
        let api_rpd = persisted.as_ref().and_then(|p| p.rpd_limit);
        let api_tpd = persisted.as_ref().and_then(|p| p.tpd_limit);

        let obs_rpm = persisted.as_ref().and_then(|p| p.observed_rpm_limit);
        let obs_tpm = persisted.as_ref().and_then(|p| p.observed_tpm_limit);
        let obs_rpd = persisted.as_ref().and_then(|p| p.observed_rpd_limit);
        let obs_tpd = persisted.as_ref().and_then(|p| p.observed_tpd_limit);

        let rpm_limit = api_rpm.or(obs_rpm);
        let tpm_limit = api_tpm.or(obs_tpm);
        let rpd_limit = api_rpd.or(obs_rpd);
        let tpd_limit = api_tpd.or(obs_tpd);

        let has_api =
            api_rpm.is_some() || api_tpm.is_some() || api_rpd.is_some() || api_tpd.is_some();
        let has_observed =
            obs_rpm.is_some() || obs_tpm.is_some() || obs_rpd.is_some() || obs_tpd.is_some();
        let source = if has_api {
            Some(RateLimitSource::Api)
        } else if has_observed {
            Some(RateLimitSource::Observed)
        } else {
            None
        };

        Some(ModelRateLimit {
            rpm_used: SafeU64::saturating(rpm_used),
            rpm_limit: rpm_limit.map(SafeU64::saturating),
            tpm_used: SafeU64::saturating(tpm_used),
            tpm_limit: tpm_limit.map(SafeU64::saturating),
            rpd_used: SafeU64::saturating(rpd_used),
            rpd_limit: rpd_limit.map(SafeU64::saturating),
            tpd_used: SafeU64::saturating(tpd_used),
            tpd_limit: tpd_limit.map(SafeU64::saturating),
            rpd_reset_at_ms: is_google
                .then(|| SafeU64::saturating(next_pacific_midnight_ms(now_ms))),
            cooldown_until_ms: cooldown_until_ms.map(SafeU64::saturating),
            daily_exhausted,
            tier: persisted.as_ref().and_then(|p| p.tier.clone()),
            source,
            last_quota_id: persisted.as_ref().and_then(|p| p.last_quota_id.clone()),
        })
    }

    fn save_locked(&self, persisted: &BTreeMap<String, PersistedModelState>) {
        let Some(ref path) = self.path else {
            return;
        };
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let file = PersistedFile {
            models: persisted.clone(),
        };
        if let Ok(encoded) = serde_json::to_string_pretty(&file) {
            let _ = std::fs::write(path, encoded);
        }
    }
}

fn alloc_sample_id(next: &mut u64) -> u64 {
    if *next == 0 {
        *next = 1;
    }
    let id = *next;
    *next = next.wrapping_add(1);
    if *next == 0 {
        *next = 1;
    }
    id
}

fn roll_day_if_needed(entry: &mut PersistedModelState, day_key: &str) {
    if entry.day_key != day_key {
        entry.day_key = day_key.to_string();
        entry.rpd_used = 0;
        entry.tpd_used = 0;
        entry.daily_exhausted_day = None;
    }
}

fn update_observed(slot: &mut Option<u64>, observed: u64, was_cooling_down: bool) {
    if observed == 0 {
        return;
    }
    if was_cooling_down {
        *slot = Some(slot.map_or(observed, |prev| prev.max(observed)));
    } else {
        *slot = Some(observed);
    }
}

fn clear_stale_limits(
    entry: &mut PersistedModelState,
    rpm_used: u64,
    tpm_used: u64,
    rpd_used: u64,
    tpd_used: u64,
) {
    if entry.observed_rpm_limit.is_some_and(|lim| rpm_used > lim) {
        entry.observed_rpm_limit = None;
    }
    if entry.rpm_limit.is_some_and(|lim| rpm_used > lim) {
        entry.rpm_limit = None;
    }
    if entry.observed_tpm_limit.is_some_and(|lim| tpm_used > lim) {
        entry.observed_tpm_limit = None;
    }
    if entry.tpm_limit.is_some_and(|lim| tpm_used > lim) {
        entry.tpm_limit = None;
    }
    if entry.observed_rpd_limit.is_some_and(|lim| rpd_used > lim) {
        entry.observed_rpd_limit = None;
    }
    if entry.rpd_limit.is_some_and(|lim| rpd_used > lim) {
        entry.rpd_limit = None;
    }
    if entry.observed_tpd_limit.is_some_and(|lim| tpd_used > lim) {
        entry.observed_tpd_limit = None;
    }
    if entry.tpd_limit.is_some_and(|lim| tpd_used > lim) {
        entry.tpd_limit = None;
    }
}

fn rolling_totals(window: &VecDeque<CallSample>) -> (u64, u64) {
    let rpm = window.len() as u64;
    let tpm = window
        .iter()
        .fold(0u64, |acc, sample| acc.saturating_add(sample.tokens));
    (rpm, tpm)
}

fn model_key(provider_id: &ProviderId, model_id: &ModelId) -> String {
    format!("{}::{}", provider_id.as_str(), model_id.as_str())
}

fn prune_rolling(window: &mut VecDeque<CallSample>, now_ms: u64) {
    let cutoff = now_ms.saturating_sub(ROLLING_MINUTE_MS);
    while window.front().is_some_and(|sample| sample.ts_ms < cutoff) {
        window.pop_front();
    }
}

fn entry_has_active_guard(entry: &PersistedModelState, day_key: &str, now_ms: u64) -> bool {
    entry.zero_quota
        || entry.cooldown_until_ms.is_some_and(|until| until > now_ms)
        || entry.daily_exhausted_day.as_deref() == Some(day_key)
}

fn entry_has_learned_limits(entry: &PersistedModelState) -> bool {
    entry.rpm_limit.is_some()
        || entry.tpm_limit.is_some()
        || entry.rpd_limit.is_some()
        || entry.tpd_limit.is_some()
        || entry.observed_rpm_limit.is_some()
        || entry.observed_tpm_limit.is_some()
        || entry.observed_rpd_limit.is_some()
        || entry.observed_tpd_limit.is_some()
}

/// Dọn entry quá ngày không còn guard/trần đã học và giữ kích thước map
/// persisted/rolling không vượt `MAX_PERSISTED_MODELS`.
fn prune_state(state: &mut TrackerState, day_key: &str, now_ms: u64) {
    state.persisted.retain(|_, entry| {
        entry.day_key == day_key
            || entry_has_active_guard(entry, day_key, now_ms)
            || entry_has_learned_limits(entry)
    });
    if state.persisted.len() > MAX_PERSISTED_MODELS {
        let mut excess = state.persisted.len() - MAX_PERSISTED_MODELS;
        let removable: Vec<String> = state
            .persisted
            .iter()
            .filter(|(_, entry)| !entry_has_active_guard(entry, day_key, now_ms))
            .map(|(key, _)| key.clone())
            .take(excess)
            .collect();
        for key in removable {
            state.persisted.remove(&key);
            excess = excess.saturating_sub(1);
        }
        if excess > 0 {
            let extra: Vec<String> = state.persisted.keys().take(excess).cloned().collect();
            for key in extra {
                state.persisted.remove(&key);
            }
        }
    }
    if state.rolling.len() > MAX_PERSISTED_MODELS {
        state.rolling.retain(|_, window| {
            prune_rolling(window, now_ms);
            !window.is_empty()
        });
        if state.rolling.len() > MAX_PERSISTED_MODELS {
            let excess = state.rolling.len() - MAX_PERSISTED_MODELS;
            let extra: Vec<String> = state.rolling.keys().take(excess).cloned().collect();
            for key in extra {
                state.rolling.remove(&key);
            }
        }
    }
}

#[must_use]
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderName, HeaderValue};

    #[test]
    fn pacific_dst_transitions_and_midnight_reset_are_exact() {
        // 2026-12-18 14:00:00 UTC is 2026-12-18 06:00:00 PST (UTC-8).
        let winter_utc_secs = days_from_civil(2026, 12, 18) * 86_400 + 14 * 3_600;
        assert_eq!(pacific_offset_secs(winter_utc_secs), -8 * 3_600);
        let winter_ms = (winter_utc_secs as u64) * 1000;
        assert_eq!(pacific_day_key(winter_ms), "2026-12-18");
        assert_eq!(
            pacific_day_start_ms(winter_ms),
            ((days_from_civil(2026, 12, 18) * 86_400 + 8 * 3_600) as u64) * 1000
        );
        assert_eq!(
            next_pacific_midnight_ms(winter_ms),
            ((days_from_civil(2026, 12, 19) * 86_400 + 8 * 3_600) as u64) * 1000
        );

        // 2026-07-15 14:00:00 UTC is 2026-07-15 07:00:00 PDT (UTC-7).
        let summer_utc_secs = days_from_civil(2026, 7, 15) * 86_400 + 14 * 3_600;
        assert_eq!(pacific_offset_secs(summer_utc_secs), -7 * 3_600);
        let summer_ms = (summer_utc_secs as u64) * 1000;
        assert_eq!(pacific_day_key(summer_ms), "2026-07-15");
        assert_eq!(
            next_pacific_midnight_ms(summer_ms),
            ((days_from_civil(2026, 7, 16) * 86_400 + 7 * 3_600) as u64) * 1000
        );

        // 2026-12-18 05:30:00 UTC is still 2026-12-17 21:30:00 PST!
        let prev_day_ms =
            ((days_from_civil(2026, 12, 18) * 86_400 + 5 * 3_600 + 1800) as u64) * 1000;
        assert_eq!(pacific_day_key(prev_day_ms), "2026-12-17");
    }

    #[test]
    fn parses_google_quota_failure_and_retry_info_for_tpm_rpm_and_rpd() {
        let tpm_body = r#"{
            "error": {
                "code": 429,
                "message": "You exceeded your current quota... Please retry in 15.002899939s.",
                "status": "RESOURCE_EXHAUSTED",
                "details": [
                    {
                        "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                        "violations": [{
                            "quotaMetric": "generativelanguage.googleapis.com/generate_content_free_tier_input_token_count",
                            "quotaId": "GenerateContentInputTokensPerModelPerMinute-FreeTier",
                            "quotaDimensions": { "location": "global", "model": "gemini-2.5-pro" },
                            "quotaValue": "125000"
                        }]
                    },
                    {
                        "@type": "type.googleapis.com/google.rpc.RetryInfo",
                        "retryDelay": "15.002899939s"
                    }
                ]
            }
        }"#;
        let notice = parse_rate_limit_response(&HeaderMap::new(), tpm_body).expect("tpm notice");
        assert_eq!(notice.tpm_limit, Some(125_000));
        assert_eq!(notice.tier.as_deref(), Some("Free Tier"));
        assert_eq!(notice.retry_delay, Some(Duration::from_secs(16)));
        assert!(!notice.daily_exhausted);
        assert!(!notice.zero_quota);

        let rpd_body = r#"{
            "error": {
                "code": 429,
                "message": "Quota exceeded",
                "status": "RESOURCE_EXHAUSTED",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                    "violations": [{
                        "quotaMetric": "generativelanguage.googleapis.com/generate_content_free_tier_requests",
                        "quotaId": "GenerateRequestsPerDayPerProjectPerModel-FreeTier",
                        "quotaDimensions": { "model": "gemini-2.5-flash" },
                        "quotaValue": "20"
                    }]
                }]
            }
        }"#;
        let rpd = parse_rate_limit_response(&HeaderMap::new(), rpd_body).expect("rpd notice");
        assert_eq!(rpd.rpd_limit, Some(20));
        assert!(rpd.daily_exhausted);
        assert!(!rpd.zero_quota);

        let zero_body = r#"{
            "error": {
                "code": 429,
                "status": "RESOURCE_EXHAUSTED",
                "details": [{
                    "@type": "type.googleapis.com/google.rpc.QuotaFailure",
                    "violations": [{
                        "quotaId": "GenerateRequestsPerMinutePerProjectPerModel-FreeTier",
                        "quotaValue": "0"
                    }]
                }]
            }
        }"#;
        let zero = parse_rate_limit_response(&HeaderMap::new(), zero_body).expect("zero notice");
        assert!(zero.zero_quota);
        assert!(zero.daily_exhausted);
        assert_eq!(zero.rpm_limit, Some(0));
    }

    #[test]
    fn parses_standard_ratelimit_headers_and_merges_tracker_state() {
        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("x-ratelimit-limit-requests"),
            HeaderValue::from_static("60"),
        );
        headers.insert(
            HeaderName::from_static("x-ratelimit-limit-tokens"),
            HeaderValue::from_static("250000"),
        );
        let notice = parse_rate_limit_response(&headers, "").expect("header notice");
        assert_eq!(notice.rpm_limit, Some(60));
        assert_eq!(notice.tpm_limit, Some(250_000));

        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("gemini");
        let m = ModelId::new("gemini-2.5-flash");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        tracker.record_call(&p, &m, t0, 1200, 300);
        tracker.record_429(&p, &m, Duration::from_secs(15), Some(&notice), t0 + 1000);

        let snap = tracker.snapshot(&p, &m, true, t0 + 2000).expect("snapshot");
        assert_eq!(snap.rpm_used.get(), 1);
        assert_eq!(snap.tpm_used.get(), 1500);
        assert_eq!(snap.rpd_used.get(), 1);
        assert_eq!(snap.rpm_limit.map(SafeU64::get), Some(60));
        assert_eq!(snap.tpm_limit.map(SafeU64::get), Some(250_000));
        assert_eq!(snap.source, Some(RateLimitSource::Api));
        assert_eq!(snap.cooldown_until_ms.map(SafeU64::get), Some(t0 + 16_000));

        // After 61 seconds, rolling RPM/TPM drop to 0 while RPD persists.
        let later = tracker.snapshot(&p, &m, true, t0 + 61_000).expect("later");
        assert_eq!(later.rpm_used.get(), 0);
        assert_eq!(later.tpm_used.get(), 0);
        assert_eq!(later.rpd_used.get(), 1);
        assert!(later.cooldown_until_ms.is_none());

        // Legacy manual configuration no longer overrides runtime sliding-window / 429 ceilings.
        tracker.configure_manual(&[ModelRateLimitConfig {
            provider_id: p.clone(),
            model_id: m.clone(),
            rpm: Some(SafeU64::new(15)),
            tpm: None,
            rpd: Some(SafeU64::new(500)),
            tpd: None,
        }]);
        let unchanged = tracker
            .snapshot(&p, &m, true, t0 + 61_000)
            .expect("unchanged");
        assert_eq!(unchanged.rpm_limit.map(SafeU64::get), Some(60));
        assert_eq!(unchanged.tpm_limit.map(SafeU64::get), Some(250_000));
        assert_eq!(unchanged.rpd_limit, None);
        assert_eq!(unchanged.source, Some(RateLimitSource::Api));
    }

    #[test]
    fn infers_limits_from_sliding_window_on_opaque_429_and_self_heals() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("openrouter");
        let m = ModelId::new("deepseek/deepseek-r1:free");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        // 3 calls succeed within 60s (using two-phase start + token attachment).
        for idx in 0..3u64 {
            let sample_id = tracker.record_call_started(&p, &m, t0 + idx * 5_000);
            tracker.record_call_tokens(&p, &m, sample_id, t0 + idx * 5_000 + 800, 400, 100);
        }

        // Before 429: live sliding window only, no ceiling yet, and non-Google omits PT reset.
        let before = tracker
            .snapshot(&p, &m, false, t0 + 16_000)
            .expect("before");
        assert_eq!(before.rpm_used.get(), 3);
        assert_eq!(before.tpm_used.get(), 1_500);
        assert_eq!(before.rpd_used.get(), 3);
        assert_eq!(before.rpm_limit, None);
        assert_eq!(before.source, None);
        assert_eq!(before.rpd_reset_at_ms, None);

        // 4th call hits an opaque HTTP 429 (no headers, no structured body).
        tracker.record_429(&p, &m, Duration::from_secs(30), None, t0 + 17_000);
        let after_429 = tracker
            .snapshot(&p, &m, false, t0 + 18_000)
            .expect("after 429");
        assert_eq!(after_429.rpm_limit.map(SafeU64::get), Some(3));
        assert_eq!(after_429.source, Some(RateLimitSource::Observed));
        assert_eq!(
            after_429.cooldown_until_ms.map(SafeU64::get),
            Some(t0 + 47_000)
        );

        // Retry during cooldown after 1 old sample ages out does not shrink observed limit.
        tracker.record_429(&p, &m, Duration::from_secs(20), None, t0 + 62_000);
        // Note: t0 + 62_000 is after cooldown (t0 + 47_000), test during active cooldown at t0 + 40_000.
        let tracker2 = RateLimitTracker::default();
        tracker2.record_call(&p, &m, t0, 100, 50);
        tracker2.record_call(&p, &m, t0 + 25_000, 100, 50);
        tracker2.record_call(&p, &m, t0 + 30_000, 100, 50);
        tracker2.record_429(&p, &m, Duration::from_secs(40), None, t0 + 35_000);
        // At t0 + 65_000, still in cooldown (until t0 + 75_000), first sample fell out (window=2).
        tracker2.record_429(&p, &m, Duration::from_secs(20), None, t0 + 65_000);
        let during_cd = tracker2
            .snapshot(&p, &m, false, t0 + 66_000)
            .expect("during_cd");
        assert_eq!(during_cd.rpm_limit.map(SafeU64::get), Some(3));

        // Self-healing: if 4 calls later succeed in a fresh 60s window, stale observed ceiling of 3 clears.
        let t_next = t0 + 120_000;
        for idx in 0..4u64 {
            tracker2.record_call(&p, &m, t_next + idx * 1_000, 100, 50);
        }
        let healed = tracker2
            .snapshot(&p, &m, false, t_next + 5_000)
            .expect("healed");
        assert_eq!(healed.rpm_used.get(), 4);
        assert_eq!(healed.rpm_limit, None);
        assert_eq!(healed.source, None);

        // Opaque 429 on first request of a new minute after daily calls infers RPD ceiling.
        let t_later = t_next + 120_000;
        tracker2.record_429(&p, &m, Duration::from_secs(60), None, t_later);
        let rpd_inferred = tracker2
            .snapshot(&p, &m, false, t_later + 1_000)
            .expect("rpd_inferred");
        assert_eq!(rpd_inferred.rpm_used.get(), 0);
        assert_eq!(rpd_inferred.rpd_used.get(), 7);
        assert_eq!(rpd_inferred.rpd_limit.map(SafeU64::get), Some(7));
        assert_eq!(rpd_inferred.source, Some(RateLimitSource::Observed));
    }

    #[test]
    fn infers_specific_dimension_from_sliding_window_when_429_omits_numeric_limit() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("gemini");
        let m = ModelId::new("gemini-2.5-pro");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        tracker.record_call(&p, &m, t0, 40_000, 10_000);
        tracker.record_call(&p, &m, t0 + 2_000, 50_000, 25_000);

        let notice = RateLimitNotice {
            retry_delay: Some(Duration::from_secs(15)),
            violations: vec![QuotaViolation {
                dimension: QuotaDimension::Tpm,
                limit: None,
                model: Some("gemini-2.5-pro".to_string()),
                tier: Some("Free Tier".to_string()),
                quota_id: Some("GenerateContentInputTokensPerModelPerMinute-FreeTier".to_string()),
                quota_metric: None,
            }],
            tier: Some("Free Tier".to_string()),
            ..RateLimitNotice::default()
        };

        tracker.record_429(&p, &m, Duration::from_secs(15), Some(&notice), t0 + 3_000);
        let snap = tracker.snapshot(&p, &m, true, t0 + 4_000).expect("snap");
        assert_eq!(snap.tpm_limit.map(SafeU64::get), Some(125_000));
        assert_eq!(snap.rpm_limit, None);
        assert_eq!(snap.source, Some(RateLimitSource::Observed));
        assert_eq!(snap.tier.as_deref(), Some("Free Tier"));
    }

    #[test]
    fn cooldown_remaining_reflects_recorded_429_until_expiry() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("openrouter");
        let m = ModelId::new("deepseek/deepseek-r1:free");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        assert_eq!(tracker.cooldown_remaining(&p, &m, t0), None);
        tracker.record_429(&p, &m, Duration::from_secs(30), None, t0);
        assert_eq!(
            tracker.cooldown_remaining(&p, &m, t0),
            Some(Duration::from_secs(30))
        );
        assert_eq!(
            tracker.cooldown_remaining(&p, &m, t0 + 10_000),
            Some(Duration::from_secs(20))
        );
        assert_eq!(tracker.cooldown_remaining(&p, &m, t0 + 30_000), None);
        assert_eq!(tracker.cooldown_remaining(&p, &m, t0 + 60_000), None);

        // Unknown models are never persisted by a read.
        let other = ModelId::new("other");
        assert_eq!(tracker.cooldown_remaining(&p, &other, t0), None);
    }

    #[test]
    fn prune_state_drops_stale_previous_day_entries_without_guards_or_limits() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("openrouter");
        let day1 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;
        let day2 = ((days_from_civil(2026, 12, 19) * 86_400 + 16 * 3_600) as u64) * 1000;

        tracker.record_call(&p, &ModelId::new("stale-model"), day1, 100, 50);
        tracker.record_429(
            &p,
            &ModelId::new("learned-model"),
            Duration::from_secs(10),
            Some(&RateLimitNotice {
                rpm_limit: Some(20),
                ..RateLimitNotice::default()
            }),
            day1,
        );
        // On day2, a new call triggers pruning of stale day1 entries without learned ceilings.
        tracker.record_call(&p, &ModelId::new("today-model"), day2, 100, 50);

        let diags = tracker.diagnostics(day2);
        let ids: Vec<&str> = diags.iter().map(|d| d.model_id.as_str()).collect();
        assert!(
            !ids.contains(&"stale-model"),
            "stale day1 model must be pruned: {ids:?}"
        );
        assert!(
            ids.contains(&"learned-model"),
            "learned ceiling must be kept: {ids:?}"
        );
        assert!(
            ids.contains(&"today-model"),
            "today model must be kept: {ids:?}"
        );
    }

    #[test]
    fn prune_state_caps_persisted_models_and_prioritizes_active_cooldowns() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("bench");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        let active = ModelId::new("active-429");
        tracker.record_429(&p, &active, Duration::from_secs(120), None, t0);
        for index in 0..(MAX_PERSISTED_MODELS + 40) {
            tracker.record_call(&p, &ModelId::new(format!("m-{index:04}")), t0, 10, 5);
        }
        let diags = tracker.diagnostics(t0);
        assert!(
            diags.len() <= MAX_PERSISTED_MODELS,
            "persisted map exceeded cap: {}",
            diags.len()
        );
        assert!(
            diags
                .iter()
                .any(|d| d.model_id == active && d.cooldown_remaining_ms.is_some()),
            "active 429 cooldown must survive pruning"
        );
    }

    #[test]
    fn record_call_started_and_tokens_avoid_double_counting_rpd() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("gemini");
        let m = ModelId::new("gemini-2.5-flash");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        let sample = tracker.record_call_started(&p, &m, t0);
        tracker.record_call_tokens(&p, &m, sample, t0 + 100, 300, 200);
        let snap = tracker.snapshot(&p, &m, true, t0 + 200).expect("snap");
        assert_eq!(snap.rpm_used.get(), 1);
        assert_eq!(snap.rpd_used.get(), 1);
        assert_eq!(snap.tpm_used.get(), 500);
        assert_eq!(snap.tpd_used.get(), 500);
    }

    #[test]
    fn daily_exhaustion_clears_on_next_pacific_day() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("gemini");
        let m = ModelId::new("gemini-2.5-pro");
        let day1 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;
        let day2 = ((days_from_civil(2026, 12, 19) * 86_400 + 16 * 3_600) as u64) * 1000;

        tracker.record_429(
            &p,
            &m,
            Duration::from_secs(10),
            Some(&RateLimitNotice {
                daily_exhausted: true,
                rpd_limit: Some(50),
                ..RateLimitNotice::default()
            }),
            day1,
        );
        assert!(tracker.is_daily_exhausted(&p, &m, day1));
        assert!(!tracker.is_daily_exhausted(&p, &m, day2));
    }

    #[test]
    fn seed_daily_usage_preserves_higher_existing_counts() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("openrouter");
        let m = ModelId::new("m1");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;
        let day_key = pacific_day_key(t0);

        tracker.seed_daily_usage(&day_key, &[(p.clone(), m.clone(), 10, 5_000)]);
        tracker.seed_daily_usage(&day_key, &[(p.clone(), m.clone(), 3, 1_000)]);
        let snap = tracker.snapshot(&p, &m, false, t0).expect("snap");
        assert_eq!(snap.rpd_used.get(), 10);
        assert_eq!(snap.tpd_used.get(), 5_000);
    }

    #[test]
    fn notice_summary_vi_formats_all_limit_dimensions() {
        let zero = RateLimitNotice {
            zero_quota: true,
            tier: Some("Free Tier".to_string()),
            ..RateLimitNotice::default()
        };
        assert!(zero.summary_vi().contains("hạn mức = 0"));
        assert!(zero.has_structured_info());

        let rpd = RateLimitNotice {
            daily_exhausted: true,
            rpd_limit: Some(25),
            ..RateLimitNotice::default()
        };
        assert!(rpd.summary_vi().contains("25 RPD"));

        let tpd = RateLimitNotice {
            daily_exhausted: true,
            tpd_limit: Some(100_000),
            ..RateLimitNotice::default()
        };
        assert!(tpd.summary_vi().contains("100000 TPD"));

        let rpm = RateLimitNotice {
            rpm_limit: Some(15),
            tpm_limit: Some(250_000),
            retry_delay: Some(Duration::from_secs(7)),
            ..RateLimitNotice::default()
        };
        let rendered = rpm.summary_vi();
        assert!(rendered.contains("15 RPM"));
        assert!(rendered.contains("250000 TPM"));
        assert!(rendered.contains("7s"));
    }

    #[test]
    fn diagnostics_reports_active_cooldown_and_hides_expired_cooldown() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("openrouter");
        let m = ModelId::new("m-rl");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;

        tracker.record_429(&p, &m, Duration::from_secs(30), None, t0);
        let active = tracker.diagnostics(t0 + 5_000);
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].cooldown_remaining_ms, Some(25_000));
        assert!(!active[0].daily_exhausted);

        let expired = tracker.diagnostics(t0 + 40_000);
        assert_eq!(expired.len(), 1);
        assert_eq!(expired[0].cooldown_remaining_ms, None);
    }

    #[test]
    fn rolling_map_prunes_empty_windows_above_cap() {
        let tracker = RateLimitTracker::default();
        let p = ProviderId::new("bench");
        let t0 = ((days_from_civil(2026, 12, 18) * 86_400 + 16 * 3_600) as u64) * 1000;
        for index in 0..(MAX_PERSISTED_MODELS + 20) {
            tracker.record_call(&p, &ModelId::new(format!("r-{index:04}")), t0, 10, 5);
        }
        // 2 minutes later, all old rolling windows are empty and pruned on next call.
        tracker.record_call(&p, &ModelId::new("fresh"), t0 + 120_000, 10, 5);
        let state = tracker.state.lock().unwrap();
        assert!(state.rolling.len() <= MAX_PERSISTED_MODELS);
        assert!(state.rolling.contains_key("bench::fresh"));
    }
}
