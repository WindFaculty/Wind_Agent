//! Gateway diagnostics exchanged with the host.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayPolicySnapshot {
    pub max_derived_candidates: usize,
    pub all_blocked_wait_ms: u64,
    pub adaptive_pacing: bool,
    pub pacing_interval_ms: u64,
    pub max_inflight_per_provider: usize,
    pub quality_guard: bool,
    pub auth_quarantine_cooldown_ms: u64,
    pub quota_quarantine_cooldown_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayCounters {
    pub calls_total: u64,
    pub calls_ok: u64,
    pub calls_error: u64,
    pub attempts_total: u64,
    pub retries_total: u64,
    pub reroutes_failover: u64,
    pub reroutes_budget_downgrade: u64,
    pub breaker_opens_total: u64,
    pub provider_quarantines_total: u64,
    pub provider_quarantine_clears_total: u64,
    pub all_blocked_total: u64,
    pub all_blocked_waits_total: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelBreakerSnapshot {
    pub provider_id: String,
    pub model_id: String,
    pub state: String,
    pub failures: u32,
    pub retry_after_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderQuarantineSnapshot {
    pub provider_id: String,
    pub quarantined: bool,
    pub error_class: Option<String>,
    pub retry_after_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitSnapshot {
    pub provider_id: String,
    pub model_id: String,
    pub cooldown_remaining_ms: Option<u64>,
    pub daily_exhausted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiagnosticEvent {
    pub ts_ms: u64,
    #[serde(default)]
    pub event_id: String,
    pub kind: String,
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
    pub detail: String,
}

/// Callback sink invoked for every redacted diagnostic event (`gw.*`), used by
/// the host to emit structured logs without coupling the gateway to a logger.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayDiagnostics {
    pub uptime_ms: u64,
    pub policy: GatewayPolicySnapshot,
    pub counters: GatewayCounters,
    pub models: Vec<ModelBreakerSnapshot>,
    pub providers: Vec<ProviderQuarantineSnapshot>,
    pub rate_limits: Vec<RateLimitSnapshot>,
    pub recent_events: Vec<DiagnosticEvent>,
}

impl GatewayDiagnostics {
    /// The same diagnostics `age_ms` later, when nothing else happened: waits
    /// are shorter, and those that ran out are over.
    #[must_use]
    pub fn aged(mut self, age_ms: u64) -> Self {
        let left =
            |wait: Option<u64>| wait.and_then(|ms| ms.checked_sub(age_ms).filter(|ms| *ms > 0));
        self.uptime_ms = self.uptime_ms.saturating_add(age_ms);
        for model in &mut self.models {
            let was_open = model.retry_after_ms.is_some();
            model.retry_after_ms = left(model.retry_after_ms);
            if was_open && model.retry_after_ms.is_none() {
                model.state = "degraded".to_owned();
            }
        }
        for provider in &mut self.providers {
            provider.retry_after_ms = left(provider.retry_after_ms);
            provider.quarantined = provider.retry_after_ms.is_some();
        }
        for limit in &mut self.rate_limits {
            limit.cooldown_remaining_ms = left(limit.cooldown_remaining_ms);
        }
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarantine_seen_later_has_less_time_left_and_then_ends() {
        let diagnostics = GatewayDiagnostics {
            providers: vec![ProviderQuarantineSnapshot {
                provider_id: "mock".into(),
                quarantined: true,
                error_class: Some("auth".into()),
                retry_after_ms: Some(300_000),
            }],
            ..GatewayDiagnostics::default()
        };
        let soon = diagnostics.clone().aged(100_000);
        assert!(soon.providers[0].quarantined);
        assert_eq!(soon.providers[0].retry_after_ms, Some(200_000));
        let late = diagnostics.aged(300_000);
        assert!(!late.providers[0].quarantined);
        assert_eq!(late.providers[0].retry_after_ms, None);
    }
}
