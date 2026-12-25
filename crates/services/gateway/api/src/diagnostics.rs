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
