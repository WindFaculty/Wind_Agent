//! USD budgets, the bundled price table and the reservation ledger
//! (DES-G4-025).
//!
//! `prices.json` is an array of entries; `input_usd_per_mtok` and
//! `output_usd_per_mtok` are decimal USD strings per million tokens:
//!
//! ```json
//! [{ "provider_id": "openai", "model_id": "gpt-x",
//!    "input_usd_per_mtok": "1.25", "output_usd_per_mtok": "10" }]
//! ```
//!
//! Catalog entries may carry their own `price`, which wins over this table.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_protocol::v3::{
    Budget, BudgetPeriod, BudgetScope, BudgetState, BudgetStatus, ProviderId, SafeU64,
};

use crate::error::GatewayError;

const BUNDLED_PRICES: &str = include_str!("prices.json");
/// Amounts are tracked in micro-USD so no float ever touches money.
pub const MICROS_PER_USD: u64 = 1_000_000;
/// OpenRouter public catalog endpoint carrying per-token pricing.
pub const OPENROUTER_MODELS_URL: &str = "https://openrouter.ai/api/v1/models";
/// Minimum interval between OpenRouter pricing fetches (24 hours).
pub const OPENROUTER_PRICE_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const MAX_PRICES_RESPONSE_BYTES: usize = 16 * 1024 * 1024;
const PRICE_FETCH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Price {
    pub input_micros_per_mtok: u64,
    pub output_micros_per_mtok: u64,
}

impl Price {
    pub const ZERO: Self = Self {
        input_micros_per_mtok: 0,
        output_micros_per_mtok: 0,
    };

    #[must_use]
    pub fn cost_micros(self, input_tokens: u64, output_tokens: u64) -> u64 {
        per_token_cost(input_tokens, self.input_micros_per_mtok)
            .saturating_add(per_token_cost(output_tokens, self.output_micros_per_mtok))
    }

    #[must_use]
    pub fn estimate_micros(self, input_tokens: u64, max_output_tokens: u64) -> u64 {
        self.cost_micros(input_tokens, max_output_tokens)
    }
}

fn per_token_cost(tokens: u64, micros_per_mtok: u64) -> u64 {
    let cost = u128::from(tokens) * u128::from(micros_per_mtok) / u128::from(MICROS_PER_USD);
    u64::try_from(cost).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PriceEntry {
    provider_id: String,
    model_id: String,
    input_usd_per_mtok: String,
    output_usd_per_mtok: String,
}

/// Bundled prices merged with catalog overrides.
#[derive(Debug, Clone, Default)]
pub struct PriceTable {
    entries: BTreeMap<(String, String), Price>,
}

impl PriceTable {
    #[must_use]
    pub fn bundled() -> Self {
        Self::from_json(BUNDLED_PRICES).expect("bundled prices.json is valid")
    }

    pub fn from_json(raw: &str) -> Result<Self, serde_json::Error> {
        let entries: Vec<PriceEntry> = serde_json::from_str(raw)?;
        Ok(Self {
            entries: entries
                .into_iter()
                .filter_map(|entry| {
                    let price = Price {
                        input_micros_per_mtok: parse_usd_micros(&entry.input_usd_per_mtok)?,
                        output_micros_per_mtok: parse_usd_micros(&entry.output_usd_per_mtok)?,
                    };
                    Some(((entry.provider_id, entry.model_id), price))
                })
                .collect(),
        })
    }

    #[must_use]
    pub fn get(&self, provider_id: &str, model_id: &str) -> Option<Price> {
        self.entries
            .get(&(provider_id.to_string(), model_id.to_string()))
            .copied()
    }
}

/// Parses a non-negative decimal USD string into micro-USD. Digits past the
/// sixth decimal are truncated; prices never need sub-micro precision.
#[must_use]
pub fn parse_usd_micros(value: &str) -> Option<u64> {
    let value = value.trim();
    if value.is_empty() || value.starts_with('-') || value.starts_with('+') {
        return None;
    }
    let (whole, fraction) = match value.split_once('.') {
        Some((whole, fraction)) => (whole, fraction),
        None => (value, ""),
    };
    if whole.is_empty() || !whole.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    if !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let whole: u64 = whole.parse().ok()?;
    let mut micros = 0u64;
    for (index, byte) in fraction.bytes().take(6).enumerate() {
        let digit = u64::from(byte - b'0');
        micros += digit * 10u64.pow(5 - index as u32);
    }
    whole.checked_mul(MICROS_PER_USD)?.checked_add(micros)
}

/// Renders micro-USD as the shortest exact decimal string.
#[must_use]
pub fn format_usd(micros: u64) -> String {
    let whole = micros / MICROS_PER_USD;
    let fraction = micros % MICROS_PER_USD;
    if fraction == 0 {
        return whole.to_string();
    }
    let fraction = format!("{fraction:06}");
    let fraction = fraction.trim_end_matches('0');
    format!("{whole}.{fraction}")
}

/// Converts a per-token decimal USD string (as returned by OpenRouter
/// `pricing.prompt` / `pricing.completion`, including scientific notation) into
/// micro-USD per million tokens without floating-point rounding drift.
///
/// Negative values (such as OpenRouter's `"-1"` sentinel for dynamic routing)
/// and malformed inputs return `None`.
#[must_use]
pub fn usd_per_token_to_micros_per_mtok(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.starts_with('+') {
        return None;
    }
    let (mantissa, exp) = match trimmed.find(['e', 'E']) {
        Some(index) => {
            let exp: i32 = trimmed[index + 1..].parse().ok()?;
            if !(-30..=30).contains(&exp) {
                return None;
            }
            (&trimmed[..index], exp)
        }
        None => (trimmed, 0),
    };
    let (whole, frac) = match mantissa.split_once('.') {
        Some((whole, frac)) => (whole, frac),
        None => (mantissa, ""),
    };
    if (whole.is_empty() && frac.is_empty())
        || !whole.bytes().all(|byte| byte.is_ascii_digit())
        || !frac.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    // 1 USD/token = 10^6 USD/mtok = 10^12 micro-USD/mtok.
    let scale = exp
        .checked_sub(i32::try_from(frac.len()).ok()?)?
        .checked_add(12)?;
    let combined = format!("{whole}{frac}");
    let digits = combined.trim_start_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    if scale >= 0 {
        let base: u128 = digits.parse().ok()?;
        let factor = 10u128.checked_pow(u32::try_from(scale).ok()?)?;
        let micros = base.checked_mul(factor)?;
        u64::try_from(micros).ok()
    } else {
        let drop = usize::try_from(-scale).ok()?;
        if drop >= digits.len() {
            Some(0)
        } else {
            digits[..digits.len() - drop].parse().ok()
        }
    }
}

#[derive(Debug, Deserialize)]
struct OpenRouterModelsPayload {
    #[serde(default)]
    data: Vec<OpenRouterModelItem>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterModelItem {
    #[serde(default)]
    id: String,
    #[serde(default)]
    pricing: Option<OpenRouterPricing>,
}

#[derive(Debug, Deserialize)]
struct OpenRouterPricing {
    #[serde(default)]
    prompt: Option<Value>,
    #[serde(default)]
    completion: Option<Value>,
}

fn pricing_field_as_string(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Parses OpenRouter `GET /api/v1/models` JSON into `model_id -> Price`.
pub fn parse_openrouter_models_prices(
    body: &[u8],
) -> Result<BTreeMap<String, Price>, serde_json::Error> {
    let payload: OpenRouterModelsPayload = serde_json::from_slice(body)?;
    let mut prices = BTreeMap::new();
    for item in payload.data {
        let id = item.id.trim();
        if id.is_empty() {
            continue;
        }
        let Some(pricing) = item.pricing else {
            continue;
        };
        let Some(prompt_raw) = pricing_field_as_string(pricing.prompt.as_ref()) else {
            continue;
        };
        let Some(completion_raw) = pricing_field_as_string(pricing.completion.as_ref()) else {
            continue;
        };
        let Some(input_micros_per_mtok) = usd_per_token_to_micros_per_mtok(&prompt_raw) else {
            continue;
        };
        let Some(output_micros_per_mtok) = usd_per_token_to_micros_per_mtok(&completion_raw) else {
            continue;
        };
        prices.insert(
            id.to_string(),
            Price {
                input_micros_per_mtok,
                output_micros_per_mtok,
            },
        );
    }
    Ok(prices)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PersistedPriceCache {
    fetched_at_ms: u64,
    entries: Vec<PriceEntry>,
}

#[derive(Debug, Default)]
struct PriceCacheState {
    fetched_at_ms: Option<u64>,
    entries: BTreeMap<String, Price>,
}

/// 24-hour cached OpenRouter pricing store persisted in the profile cache dir.
#[derive(Debug)]
pub struct OpenRouterPriceCache {
    cache_path: Option<PathBuf>,
    models_url: String,
    ttl: Duration,
    state: RwLock<PriceCacheState>,
}

impl OpenRouterPriceCache {
    #[must_use]
    pub fn load(cache_path: Option<PathBuf>, models_url: String) -> Self {
        Self::load_with_ttl(cache_path, models_url, OPENROUTER_PRICE_CACHE_TTL)
    }

    #[must_use]
    pub fn load_with_ttl(cache_path: Option<PathBuf>, models_url: String, ttl: Duration) -> Self {
        let mut state = PriceCacheState::default();
        if let Some(path) = &cache_path
            && let Ok(raw) = std::fs::read_to_string(path)
            && let Ok(persisted) = serde_json::from_str::<PersistedPriceCache>(&raw)
        {
            state.fetched_at_ms = Some(persisted.fetched_at_ms);
            for entry in persisted.entries {
                if let (Some(input), Some(output)) = (
                    parse_usd_micros(&entry.input_usd_per_mtok),
                    parse_usd_micros(&entry.output_usd_per_mtok),
                ) {
                    state.entries.insert(
                        entry.model_id,
                        Price {
                            input_micros_per_mtok: input,
                            output_micros_per_mtok: output,
                        },
                    );
                }
            }
        }
        Self {
            cache_path,
            models_url,
            ttl,
            state: RwLock::new(state),
        }
    }

    #[must_use]
    pub fn get(&self, model_id: &str) -> Option<Price> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entries
            .get(model_id)
            .copied()
    }

    #[must_use]
    pub fn is_stale(&self, now_ms: u64) -> bool {
        let state = self
            .state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let ttl_ms = u64::try_from(self.ttl.as_millis()).unwrap_or(u64::MAX);
        state
            .fetched_at_ms
            .is_none_or(|fetched| now_ms.saturating_sub(fetched) >= ttl_ms)
    }

    #[must_use]
    pub fn fetched_at_ms(&self) -> Option<u64> {
        self.state
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fetched_at_ms
    }

    /// Updates in-memory and on-disk cache from a raw OpenRouter `/api/v1/models` body.
    /// Existing cache entries are untouched if parsing fails.
    pub fn update_from_models_body(&self, body: &[u8], now_ms: u64) -> Result<usize, GatewayError> {
        let parsed = parse_openrouter_models_prices(body).map_err(|error| {
            GatewayError::Network(format!("invalid OpenRouter pricing payload: {error}"))
        })?;
        let count = parsed.len();
        let persisted = PersistedPriceCache {
            fetched_at_ms: now_ms,
            entries: parsed
                .iter()
                .map(|(model_id, price)| PriceEntry {
                    provider_id: "openrouter".to_string(),
                    model_id: model_id.clone(),
                    input_usd_per_mtok: format_usd(price.input_micros_per_mtok),
                    output_usd_per_mtok: format_usd(price.output_micros_per_mtok),
                })
                .collect(),
        };
        if let Some(path) = &self.cache_path {
            write_price_cache(path, &persisted)?;
        }
        let mut state = self
            .state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.fetched_at_ms = Some(now_ms);
        state.entries = parsed;
        Ok(count)
    }

    /// Fetches OpenRouter pricing at most once per TTL (default 24 h).
    /// Returns `Ok(true)` when a refresh succeeded, `Ok(false)` when still fresh.
    /// On failure, any previously cached prices remain intact.
    pub async fn refresh_if_stale(
        &self,
        client: &reqwest::Client,
        now_ms: u64,
        force: bool,
    ) -> Result<bool, GatewayError> {
        if !force && !self.is_stale(now_ms) {
            return Ok(false);
        }
        if !crate::providers::is_secure_base_url(&self.models_url) {
            return Err(GatewayError::Network(
                "OpenRouter pricing URL is insecure".to_string(),
            ));
        }
        let response =
            tokio::time::timeout(PRICE_FETCH_TIMEOUT, client.get(&self.models_url).send())
                .await
                .map_err(|_| GatewayError::Timeout)?
                .map_err(|error| GatewayError::from_reqwest(&error))?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let body = tokio::time::timeout(PRICE_FETCH_TIMEOUT, response.bytes())
            .await
            .map_err(|_| GatewayError::Timeout)?
            .map_err(|error| GatewayError::from_reqwest(&error))?;
        if body.len() > MAX_PRICES_RESPONSE_BYTES {
            return Err(GatewayError::Network(
                "OpenRouter pricing response is too large".to_string(),
            ));
        }
        if !(200..300).contains(&status) {
            return Err(GatewayError::from_response(
                status,
                &headers,
                &String::from_utf8_lossy(&body),
            ));
        }
        self.update_from_models_body(&body, now_ms)?;
        Ok(true)
    }

    /// Convenience wrapper using the current wall clock.
    pub async fn refresh_if_stale_now(
        &self,
        client: &reqwest::Client,
        force: bool,
    ) -> Result<bool, GatewayError> {
        self.refresh_if_stale(client, current_unix_ms(), force)
            .await
    }
}

fn write_price_cache(path: &PathBuf, cache: &PersistedPriceCache) -> Result<(), GatewayError> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|error| {
            GatewayError::Network(format!("cannot create price cache dir: {error}"))
        })?;
    }
    let encoded = serde_json::to_string_pretty(cache)
        .map_err(|error| GatewayError::Network(format!("cannot encode price cache: {error}")))?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, encoded)
        .map_err(|error| GatewayError::Network(format!("cannot write price cache: {error}")))?;
    std::fs::rename(&temp, path)
        .map_err(|error| GatewayError::Network(format!("cannot commit price cache: {error}")))?;
    Ok(())
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Persisted reserve/settle rows. Implementations must survive a host restart
/// and drop dangling reservations when reopened.
pub trait BudgetLedger: Send + Sync {
    /// Returns the reservation id, or `None` when the ledger cannot write.
    fn reserve(&self, budget_id: &str, period_key: &str, micros: u64) -> Option<u64>;
    fn settle(&self, reservation: Option<u64>, micros: u64);
    fn release(&self, reservation: Option<u64>);
    /// `(spent, reserved)` for one budget and period.
    fn totals(&self, budget_id: &str, period_key: &str) -> (u64, u64);
}

#[derive(Debug, Default)]
struct MemoryState {
    next_id: u64,
    entries: BTreeMap<u64, MemoryEntry>,
}

#[derive(Debug)]
struct MemoryEntry {
    budget_id: String,
    period_key: String,
    micros: u64,
    settled: bool,
}

/// In-memory ledger for tests and for hosts that run without a store.
#[derive(Debug, Default)]
pub struct MemoryBudgetLedger {
    state: Mutex<MemoryState>,
}

impl BudgetLedger for MemoryBudgetLedger {
    fn reserve(&self, budget_id: &str, period_key: &str, micros: u64) -> Option<u64> {
        let mut state = self.state.lock().ok()?;
        state.next_id = state.next_id.saturating_add(1);
        let id = state.next_id;
        state.entries.insert(
            id,
            MemoryEntry {
                budget_id: budget_id.to_string(),
                period_key: period_key.to_string(),
                micros,
                settled: false,
            },
        );
        Some(id)
    }

    fn settle(&self, reservation: Option<u64>, micros: u64) {
        let Some(id) = reservation else { return };
        if let Ok(mut state) = self.state.lock()
            && let Some(entry) = state.entries.get_mut(&id)
        {
            entry.micros = micros;
            entry.settled = true;
        }
    }

    fn release(&self, reservation: Option<u64>) {
        let Some(id) = reservation else { return };
        if let Ok(mut state) = self.state.lock() {
            state.entries.remove(&id);
        }
    }

    fn totals(&self, budget_id: &str, period_key: &str) -> (u64, u64) {
        let Ok(state) = self.state.lock() else {
            return (0, 0);
        };
        let mut spent = 0u64;
        let mut reserved = 0u64;
        for entry in state.entries.values() {
            if entry.budget_id != budget_id || entry.period_key != period_key {
                continue;
            }
            if entry.settled {
                spent = spent.saturating_add(entry.micros);
            } else {
                reserved = reserved.saturating_add(entry.micros);
            }
        }
        (spent, reserved)
    }
}

/// `YYYY-MM-DD` or `YYYY-MM` in local time.
#[must_use]
pub fn period_key(period: BudgetPeriod) -> String {
    let (year, month, day) = windagent_platform::time::local_today();
    match period {
        BudgetPeriod::Day => format!("{year:04}-{month:02}-{day:02}"),
        BudgetPeriod::Month => format!("{year:04}-{month:02}"),
    }
}

#[must_use]
pub fn budget_applies(budget: &Budget, provider_id: &ProviderId, background: bool) -> bool {
    match budget.scope {
        BudgetScope::Total => true,
        BudgetScope::Provider => budget.provider_id.as_ref() == Some(provider_id),
        // DES-G5-309: only calls carrying the host's background call-context
        // tag charge a Background budget; interactive calls never do.
        BudgetScope::Background => background,
    }
}

#[must_use]
pub fn budget_state(spent: u64, reserved: u64, limit: u64) -> BudgetState {
    let used = spent.saturating_add(reserved);
    if used >= limit {
        BudgetState::Exceeded
    } else if used.saturating_mul(100) >= limit.saturating_mul(80) {
        BudgetState::Warn
    } else {
        BudgetState::Ok
    }
}

/// Builds the `budgets/status` rows from the configured budgets.
#[must_use]
pub fn budget_statuses(budgets: &[Budget], ledger: &dyn BudgetLedger) -> Vec<BudgetStatus> {
    budgets
        .iter()
        .map(|budget| {
            let key = period_key(budget.period);
            let (spent, reserved) = ledger.totals(&budget.id, &key);
            let limit = parse_usd_micros(&budget.limit_usd).unwrap_or(0);
            BudgetStatus {
                id: budget.id.clone(),
                scope: budget.scope,
                provider_id: budget.provider_id.clone(),
                period: budget.period,
                limit_usd: format_usd(limit),
                spent_usd: format_usd(spent),
                reserved_usd: format_usd(reserved),
                state: budget_state(spent, reserved, limit),
            }
        })
        .collect()
}

/// Reservation ids created for one model call, one per applicable budget.
#[derive(Debug, Default)]
pub struct Reservation {
    ids: Vec<u64>,
    micros: u64,
}

impl Reservation {
    pub fn push(&mut self, id: Option<u64>) {
        if let Some(id) = id {
            self.ids.push(id);
        }
    }

    pub fn set_micros(&mut self, micros: u64) {
        self.micros = micros;
    }

    #[must_use]
    pub fn micros(&self) -> u64 {
        self.micros
    }

    pub fn settle(&self, ledger: &dyn BudgetLedger, micros: u64) {
        for id in &self.ids {
            ledger.settle(Some(*id), micros);
        }
    }

    pub fn release(&self, ledger: &dyn BudgetLedger) {
        for id in &self.ids {
            ledger.release(Some(*id));
        }
    }
}

/// Converts token counts into `SafeU64` fields without panicking.
#[must_use]
pub fn safe(value: u64) -> SafeU64 {
    SafeU64::saturating(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decimal_money_round_trips_through_micros() {
        assert_eq!(parse_usd_micros("0"), Some(0));
        assert_eq!(parse_usd_micros("1.5"), Some(1_500_000));
        assert_eq!(parse_usd_micros("0.000001"), Some(1));
        assert_eq!(parse_usd_micros(" 2 "), Some(2_000_000));
        assert_eq!(parse_usd_micros("-1"), None);
        assert_eq!(parse_usd_micros("1.2.3"), None);
        assert_eq!(parse_usd_micros("abc"), None);
        assert_eq!(format_usd(1_500_000), "1.5");
        assert_eq!(format_usd(13), "0.000013");
        assert_eq!(format_usd(0), "0");
    }

    #[test]
    fn price_math_uses_per_million_tokens() {
        let price = Price {
            input_micros_per_mtok: 1_000_000,
            output_micros_per_mtok: 2_000_000,
        };
        assert_eq!(price.cost_micros(3, 5), 13);
        assert_eq!(price.estimate_micros(3, 4096), 8195);
    }

    #[test]
    fn memory_ledger_settles_and_releases() {
        let ledger = MemoryBudgetLedger::default();
        let first = ledger.reserve("daily", "2026-12-08", 100);
        let second = ledger.reserve("daily", "2026-12-08", 50);
        assert_eq!(ledger.totals("daily", "2026-12-08"), (0, 150));
        ledger.settle(first, 30);
        ledger.release(second);
        assert_eq!(ledger.totals("daily", "2026-12-08"), (30, 0));
        assert_eq!(ledger.totals("daily", "2026-12-09"), (0, 0));
    }

    #[test]
    fn budget_states_follow_eighty_and_one_hundred_percent() {
        assert_eq!(budget_state(79, 0, 100), BudgetState::Ok);
        assert_eq!(budget_state(80, 0, 100), BudgetState::Warn);
        assert_eq!(budget_state(99, 0, 100), BudgetState::Warn);
        assert_eq!(budget_state(100, 0, 100), BudgetState::Exceeded);
        assert_eq!(budget_state(0, 0, 0), BudgetState::Exceeded);
    }

    #[test]
    fn background_budget_only_applies_to_tagged_calls() {
        let provider = ProviderId::from("openai");
        let background = Budget {
            id: "bg".to_string(),
            scope: BudgetScope::Background,
            provider_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "1".to_string(),
        };
        let total = Budget {
            id: "all".to_string(),
            scope: BudgetScope::Total,
            provider_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "1".to_string(),
        };
        assert!(budget_applies(&background, &provider, true));
        assert!(!budget_applies(&background, &provider, false));
        assert!(budget_applies(&total, &provider, true));
        assert!(budget_applies(&total, &provider, false));
    }

    #[test]
    fn status_reports_spend_reservations_and_state() {
        let ledger = MemoryBudgetLedger::default();
        let budget = Budget {
            id: "daily".to_string(),
            scope: BudgetScope::Total,
            provider_id: None,
            period: BudgetPeriod::Day,
            limit_usd: "1".to_string(),
        };
        let key = period_key(BudgetPeriod::Day);
        ledger.settle(ledger.reserve("daily", &key, 800_000), 800_000);
        ledger.reserve("daily", &key, 100_000);
        let statuses = budget_statuses(std::slice::from_ref(&budget), &ledger);
        assert_eq!(statuses[0].spent_usd, "0.8");
        assert_eq!(statuses[0].reserved_usd, "0.1");
        assert_eq!(statuses[0].state, BudgetState::Warn);
    }
}
