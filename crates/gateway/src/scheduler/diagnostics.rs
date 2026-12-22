//! Snapshot và chẩn đoán trạng thái routing (breaker, quarantine, rate-limit,
//! bộ đếm và ring-buffer sự kiện). Không chứa khóa hay body upstream.

use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

use super::health::monotonic_now;
use super::usage::unix_ms;
use super::*;

const DIAGNOSTIC_EVENT_CAP: usize = 200;
const RECENT_EVENT_LIMIT: usize = 50;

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
pub trait DiagnosticEventSink: Send + Sync {
    fn on_event(&self, event: &DiagnosticEvent);
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayDiagnostics {
    pub uptime_ms: u64,
    pub policy: GatewayPolicySnapshot,
    pub counters: GatewayCounters,
    pub models: Vec<ModelBreakerSnapshot>,
    pub providers: Vec<ProviderQuarantineSnapshot>,
    pub rate_limits: Vec<RateLimitSnapshot>,
    pub recent_events: Vec<DiagnosticEvent>,
}

/// Atomic counters updated on the hot path; read as a plain snapshot.
#[derive(Default)]
pub(super) struct DiagnosticCounters {
    pub(super) calls_total: AtomicU64,
    pub(super) calls_ok: AtomicU64,
    pub(super) calls_error: AtomicU64,
    pub(super) attempts_total: AtomicU64,
    pub(super) retries_total: AtomicU64,
    pub(super) reroutes_failover: AtomicU64,
    pub(super) reroutes_budget_downgrade: AtomicU64,
    pub(super) breaker_opens_total: AtomicU64,
    pub(super) provider_quarantines_total: AtomicU64,
    pub(super) provider_quarantine_clears_total: AtomicU64,
    pub(super) all_blocked_total: AtomicU64,
    pub(super) all_blocked_waits_total: AtomicU64,
}

impl DiagnosticCounters {
    pub(super) fn bump(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    fn snapshot(&self) -> GatewayCounters {
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        GatewayCounters {
            calls_total: load(&self.calls_total),
            calls_ok: load(&self.calls_ok),
            calls_error: load(&self.calls_error),
            attempts_total: load(&self.attempts_total),
            retries_total: load(&self.retries_total),
            reroutes_failover: load(&self.reroutes_failover),
            reroutes_budget_downgrade: load(&self.reroutes_budget_downgrade),
            breaker_opens_total: load(&self.breaker_opens_total),
            provider_quarantines_total: load(&self.provider_quarantines_total),
            provider_quarantine_clears_total: load(&self.provider_quarantine_clears_total),
            all_blocked_total: load(&self.all_blocked_total),
            all_blocked_waits_total: load(&self.all_blocked_waits_total),
        }
    }
}

fn duration_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn error_class(error: &GatewayError) -> Option<String> {
    match error {
        GatewayError::Auth => Some("auth".to_string()),
        GatewayError::AccountQuota { .. } => Some("account_quota".to_string()),
        _ => None,
    }
}

impl Inner {
    /// Appends one diagnostic event, evicting the oldest once the 200-item ring
    /// is full. `detail` must stay short and never include bodies or secrets.
    pub(super) fn push_event(
        &self,
        kind: &str,
        provider_id: Option<&ProviderId>,
        model_id: Option<&ModelId>,
        detail: impl Into<String>,
    ) {
        let raw_detail: String = detail.into();
        let (detail, _) = windagent_protocol::redaction::redact_secrets(&raw_detail);
        let event = DiagnosticEvent {
            ts_ms: unix_ms(),
            event_id: format!("gw.{kind}"),
            kind: kind.to_string(),
            provider_id: provider_id.map(|id| id.as_str().to_string()),
            model_id: model_id.map(|id| id.as_str().to_string()),
            detail,
        };
        {
            let mut events = self
                .diagnostic_events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if events.len() >= DIAGNOSTIC_EVENT_CAP {
                events.pop_front();
            }
            events.push_back(event.clone());
        }
        if let Some(sink) = &self.event_sink {
            sink.on_event(&event);
        }
    }

    fn policy_snapshot(&self) -> GatewayPolicySnapshot {
        let policy = self.policy();
        GatewayPolicySnapshot {
            max_derived_candidates: policy.max_derived_candidates,
            all_blocked_wait_ms: duration_ms(policy.all_blocked_wait),
            adaptive_pacing: policy.adaptive_pacing,
            pacing_interval_ms: duration_ms(policy.pacing_interval),
            max_inflight_per_provider: policy.max_inflight_per_provider,
            quality_guard: policy.quality_guard,
            auth_quarantine_cooldown_ms: duration_ms(policy.auth_quarantine_cooldown),
            quota_quarantine_cooldown_ms: duration_ms(policy.quota_quarantine_cooldown),
        }
    }

    fn models_snapshot(&self) -> Vec<ModelBreakerSnapshot> {
        let routing = self.routing();
        let now = monotonic_now();
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut models = Vec::new();
        for ((provider_id, model_id), breaker) in breakers.iter_mut() {
            let (state, failures, retry_after_ms) = breaker.diagnostic(now, &routing);
            if state == "healthy" && failures == 0 {
                continue;
            }
            models.push(ModelBreakerSnapshot {
                provider_id: provider_id.as_str().to_string(),
                model_id: model_id.as_str().to_string(),
                state,
                failures,
                retry_after_ms,
            });
        }
        models
    }

    fn providers_snapshot(&self) -> Vec<ProviderQuarantineSnapshot> {
        let now = monotonic_now();
        let breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut providers = Vec::new();
        for (provider_id, entry) in breakers.iter() {
            let retry_after_ms = entry.breaker.open_remaining(now).map(duration_ms);
            let quarantined = retry_after_ms.is_some();
            if !quarantined && entry.error.is_none() {
                continue;
            }
            providers.push(ProviderQuarantineSnapshot {
                provider_id: provider_id.as_str().to_string(),
                quarantined,
                error_class: entry.error.as_ref().and_then(error_class),
                retry_after_ms,
            });
        }
        providers
    }

    fn rate_limits_snapshot(&self) -> Vec<RateLimitSnapshot> {
        self.rate_limits
            .diagnostics(unix_ms())
            .into_iter()
            .map(|diagnostic| RateLimitSnapshot {
                provider_id: diagnostic.provider_id.as_str().to_string(),
                model_id: diagnostic.model_id.as_str().to_string(),
                cooldown_remaining_ms: diagnostic.cooldown_remaining_ms,
                daily_exhausted: diagnostic.daily_exhausted,
            })
            .collect()
    }

    fn recent_events(&self) -> Vec<DiagnosticEvent> {
        let events = self
            .diagnostic_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let skip = events.len().saturating_sub(RECENT_EVENT_LIMIT);
        events.iter().skip(skip).cloned().collect()
    }
}

impl Gateway {
    /// Snapshot of all routing-relevant state for diagnostics and RPC.
    #[must_use]
    pub fn diagnostics(&self) -> GatewayDiagnostics {
        let inner = &self.inner;
        GatewayDiagnostics {
            uptime_ms: duration_ms(inner.started.elapsed()),
            policy: inner.policy_snapshot(),
            counters: inner.counters.snapshot(),
            models: inner.models_snapshot(),
            providers: inner.providers_snapshot(),
            rate_limits: inner.rate_limits_snapshot(),
            recent_events: inner.recent_events(),
        }
    }

    /// Full diagnostic event ring, oldest to newest (at most 200 items).
    #[must_use]
    pub fn diagnostic_events(&self) -> Vec<DiagnosticEvent> {
        self.inner
            .diagnostic_events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }
}
