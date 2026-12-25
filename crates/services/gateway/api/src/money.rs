//! Budget identity and USD conversion.

use crate::{Budget, BudgetPeriod, BudgetScope};

/// Parses USD to micros, truncating beyond six decimal places.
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

pub const MICROS_PER_USD: u64 = 1_000_000;

fn budget_scope_str(scope: BudgetScope) -> &'static str {
    match scope {
        BudgetScope::Total => "total",
        BudgetScope::Provider => "provider",
        BudgetScope::Background => "background",
        BudgetScope::Department => "department",
        BudgetScope::Project => "project",
        BudgetScope::Employee => "employee",
        BudgetScope::Task => "task",
    }
}

fn budget_period_str(period: BudgetPeriod) -> &'static str {
    match period {
        BudgetPeriod::Day => "day",
        BudgetPeriod::Month => "month",
    }
}

pub fn budget_identity_at(budget: &Budget, period_key: &str) -> String {
    format!(
        "budget:{}:{}:{}|{}|{}|{}|{}",
        budget.id,
        budget_scope_str(budget.scope),
        budget.scope_id.as_deref().unwrap_or(""),
        budget
            .provider_id
            .as_ref()
            .map_or("", |provider| provider.as_str()),
        budget_period_str(budget.period),
        period_key,
        budget.limit_usd
    )
}

/// Budget period for a date in the caller's local calendar.
#[must_use]
pub fn budget_period_key(period: BudgetPeriod, (year, month, day): (i32, u32, u32)) -> String {
    match period {
        BudgetPeriod::Day => format!("{year:04}-{month:02}-{day:02}"),
        BudgetPeriod::Month => format!("{year:04}-{month:02}"),
    }
}
