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
use std::sync::Mutex;

use serde::Deserialize;
use windagent_protocol::v3::{
    Budget, BudgetPeriod, BudgetScope, BudgetState, BudgetStatus, ProviderId, SafeU64,
};

const BUNDLED_PRICES: &str = include_str!("prices.json");
/// Amounts are tracked in micro-USD so no float ever touches money.
pub const MICROS_PER_USD: u64 = 1_000_000;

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

#[derive(Debug, Deserialize)]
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
pub fn budget_applies(budget: &Budget, provider_id: &ProviderId) -> bool {
    match budget.scope {
        BudgetScope::Total => true,
        BudgetScope::Provider => budget.provider_id.as_ref() == Some(provider_id),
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
