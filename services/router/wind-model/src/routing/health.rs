//! Provider health state, a lightweight circuit breaker and the shared health
//! store abstraction (P35/P37).
//!
//! The tracker is shared process-wide by the gateway (one instance per
//! [`crate::application::ModelGatewayService`]) and, when composed with a
//! shared [`ProviderHealthStore`], across every Wind process/worker that opens
//! the same local store. A rate limit observed by one worker therefore steers
//! every other worker away from the affected provider account before dispatch
//! (spec §17/§43).
//!
//! Scope discipline: only provider-scoped transient failures degrade health.
//! A rate limit sets a cooldown; a credential failure sets an auth cooldown; a
//! model-scoped or request-scoped failure never touches provider health
//! (spec §19/§22/§28).
//!
//! All methods take an explicit `now_ms` so transitions are deterministic in
//! tests.

mod store;

pub use store::{
    now_ms, provider_health_key, HealthRecord, InMemoryProviderHealthStore, ProviderHealthStore,
};

use crate::domain::{FailureScope, ProviderErrorKind};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Health state of one provider scope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Healthy,
    Degraded,
    RateLimited,
    /// Reserved for out-of-band unavailability reports; the circuit breaker
    /// uses [`HealthState::CircuitOpen`].
    Unavailable,
    AuthFailed,
    CircuitOpen,
}

impl HealthState {
    pub const fn as_str(self) -> &'static str {
        match self {
            HealthState::Healthy => "healthy",
            HealthState::Degraded => "degraded",
            HealthState::RateLimited => "rate_limited",
            HealthState::Unavailable => "unavailable",
            HealthState::AuthFailed => "auth_failed",
            HealthState::CircuitOpen => "circuit_open",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        match value {
            "healthy" => Some(HealthState::Healthy),
            "degraded" => Some(HealthState::Degraded),
            "rate_limited" => Some(HealthState::RateLimited),
            "unavailable" => Some(HealthState::Unavailable),
            "auth_failed" => Some(HealthState::AuthFailed),
            "circuit_open" => Some(HealthState::CircuitOpen),
            _ => None,
        }
    }

    /// States that force the router to skip the instance until its cooldown
    /// elapses (after which a half-open probe is allowed).
    pub const fn is_cooling(self) -> bool {
        matches!(
            self,
            HealthState::RateLimited
                | HealthState::Unavailable
                | HealthState::AuthFailed
                | HealthState::CircuitOpen
        )
    }
}

/// Circuit breaker / cooldown knobs. One policy per gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthPolicy {
    pub circuit_breaker_enabled: bool,
    /// Consecutive provider-scope failures within the window that open the
    /// circuit.
    pub failure_threshold: u32,
    pub failure_window_ms: u64,
    /// How long an open circuit rejects dispatch.
    pub cooldown_ms: u64,
    /// Concurrent half-open probes allowed after the cooldown elapsed.
    pub half_open_probes: u32,
    /// Cooldown after a rate limit when the provider sends no `Retry-After`.
    pub rate_limit_cooldown_ms: u64,
    /// Upper bound applied to a provider `Retry-After` hint and to the
    /// adaptive rate-limit escalation.
    pub rate_limit_cooldown_max_ms: u64,
    /// Cooldown after an authentication/authorization failure.
    pub auth_cooldown_ms: u64,
}

impl Default for HealthPolicy {
    fn default() -> Self {
        Self {
            circuit_breaker_enabled: true,
            failure_threshold: 3,
            failure_window_ms: 30_000,
            cooldown_ms: 30_000,
            half_open_probes: 1,
            rate_limit_cooldown_ms: 30_000,
            rate_limit_cooldown_max_ms: 300_000,
            auth_cooldown_ms: 300_000,
        }
    }
}

/// Result of asking the tracker whether a route may be dispatched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteAvailability {
    /// Dispatch normally.
    Allowed,
    /// The cooldown elapsed while the instance was unhealthy; this caller holds
    /// the single half-open probe.
    Probe,
    /// Skip: the instance is inside a cooldown.
    Cooling,
    /// Skip: the circuit is open and no probe slot is available.
    CircuitOpen,
}

impl RouteAvailability {
    pub const fn is_allowed(self) -> bool {
        matches!(self, RouteAvailability::Allowed | RouteAvailability::Probe)
    }
}

/// Observable transition produced by a health update.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthEvent {
    None,
    Degraded {
        failures: u32,
    },
    RateLimited {
        cooldown_ms: u64,
    },
    AuthFailed {
        cooldown_ms: u64,
    },
    CircuitOpened {
        failures: u32,
        cooldown_ms: u64,
    },
    /// A half-open probe failed and the circuit stayed open.
    ProbeFailed,
}

/// Read-only health view for diagnostics and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HealthSnapshot {
    pub state: HealthState,
    pub consecutive_failures: u32,
    pub cooldown_remaining_ms: Option<u64>,
    pub probes_in_flight: u32,
}

fn release_probe(record: &mut HealthRecord) -> bool {
    if record.probes_in_flight > 0 {
        record.probes_in_flight -= 1;
        true
    } else {
        false
    }
}

/// Shared provider health registry over a [`ProviderHealthStore`].
#[derive(Debug, Clone)]
pub struct ProviderHealthTracker {
    policy: HealthPolicy,
    store: Arc<dyn ProviderHealthStore>,
}

impl ProviderHealthTracker {
    /// Process-local tracker (default): state is shared by every worker inside
    /// this process, not across processes.
    pub fn new(policy: HealthPolicy) -> Self {
        Self::with_store(policy, Arc::new(InMemoryProviderHealthStore::new()))
    }

    /// Tracker over a shared store (for example the SQLite store under
    /// `.wind/state/`), so cooldowns are visible to every Wind process that
    /// opens the same store.
    pub fn with_store(policy: HealthPolicy, store: Arc<dyn ProviderHealthStore>) -> Self {
        Self { policy, store }
    }

    pub fn policy(&self) -> &HealthPolicy {
        &self.policy
    }

    pub fn store(&self) -> &Arc<dyn ProviderHealthStore> {
        &self.store
    }

    /// Whether the scope may be dispatched right now.
    pub fn acquire(&self, key: &str, now_ms: u64) -> RouteAvailability {
        let policy = self.policy;
        let mut availability = RouteAvailability::Allowed;
        self.store.update(key, &mut |current| {
            let Some(record) = current else {
                availability = RouteAvailability::Allowed;
                return None;
            };
            let mut record = *record;
            if let Some(until) = record.cooldown_until_ms {
                if now_ms < until {
                    availability = RouteAvailability::Cooling;
                    return Some(record);
                }
            }
            if record.state.is_cooling() {
                // Cooldown elapsed: hand out a bounded half-open probe.
                let limit = policy.half_open_probes.max(1);
                if record.probes_in_flight < limit {
                    record.probes_in_flight += 1;
                    availability = RouteAvailability::Probe;
                    return Some(record);
                }
                availability = RouteAvailability::CircuitOpen;
                return Some(record);
            }
            availability = RouteAvailability::Allowed;
            Some(record)
        });
        availability
    }

    /// Give back a half-open probe slot taken by [`Self::acquire`].
    ///
    /// An `acquire` that returned [`RouteAvailability::Probe`] holds a borrowed
    /// slot and must be paired with a `record_*` call or with this release. A
    /// slot that is never returned is lost for the lifetime of the record, so
    /// with `half_open_probes: 1` one abandoned probe makes the scope read as
    /// [`RouteAvailability::CircuitOpen`] forever. Callers use this when the
    /// dispatch is abandoned before any outcome can be recorded (for example
    /// the routing budget refused the attempt).
    pub fn release_probe(&self, key: &str) -> bool {
        let mut released = false;
        self.store.update(key, &mut |current| {
            let record = current?;
            let mut record = *record;
            released = release_probe(&mut record);
            Some(record)
        });
        released
    }

    /// Record a successful dispatch. Returns true when the scope left a
    /// cooling state (callers emit `provider.circuit.closed`).
    pub fn record_success(&self, key: &str, _now_ms: u64) -> bool {
        let mut was_unhealthy = false;
        self.store.update(key, &mut |current| {
            was_unhealthy = current
                .map(|record| record.state != HealthState::Healthy)
                .unwrap_or(false);
            Some(HealthRecord::healthy())
        });
        was_unhealthy
    }

    /// Record a failed dispatch and apply the kind's health semantics.
    pub fn record_failure(
        &self,
        key: &str,
        kind: ProviderErrorKind,
        retry_after_ms: Option<u64>,
        now_ms: u64,
    ) -> HealthEvent {
        let policy = self.policy;
        let affects_health = match kind.failure_scope() {
            FailureScope::Credential => true,
            FailureScope::Provider => {
                kind == ProviderErrorKind::RateLimit || kind.counts_toward_circuit_breaker()
            }
            FailureScope::Model | FailureScope::Request | FailureScope::Global => false,
        };
        let mut event = HealthEvent::None;
        self.store.update(key, &mut |current| {
            if !affects_health {
                // Model/request/unknown failures say nothing about the provider
                // scope as a whole (spec §22/§28); only release a probe slot,
                // and never create a record for a scope that has none.
                let record = current?;
                let mut record = *record;
                if release_probe(&mut record) {
                    event = HealthEvent::ProbeFailed;
                }
                return Some(record);
            }
            let mut record = current.copied().unwrap_or_default();
            let probe_was_in_flight = release_probe(&mut record);
            match kind.failure_scope() {
                FailureScope::Provider => {
                    if kind == ProviderErrorKind::RateLimit {
                        // P37 adaptive escalation: a provider hint wins and
                        // resets the streak; with no metadata, consecutive
                        // 429s double the cooldown up to the configured cap.
                        let streak = match retry_after_ms {
                            Some(_) => 0,
                            None => record.rate_limit_streak.saturating_add(1),
                        };
                        let cooldown_ms = rate_limit_cooldown_ms(policy, retry_after_ms, streak);
                        record.state = HealthState::RateLimited;
                        record.rate_limit_streak = streak;
                        record.cooldown_until_ms = Some(now_ms.saturating_add(cooldown_ms));
                        event = HealthEvent::RateLimited { cooldown_ms };
                        return Some(record);
                    }
                    let window_expired = record.window_started_ms.is_none_or(|started| {
                        now_ms.saturating_sub(started) > policy.failure_window_ms
                    });
                    if window_expired {
                        record.window_started_ms = Some(now_ms);
                        record.consecutive_failures = 0;
                    }
                    record.consecutive_failures = record.consecutive_failures.saturating_add(1);
                    record.last_failure_at_ms = Some(now_ms);
                    if policy.circuit_breaker_enabled
                        && record.consecutive_failures >= policy.failure_threshold.max(1)
                    {
                        record.state = HealthState::CircuitOpen;
                        record.cooldown_until_ms = Some(now_ms.saturating_add(policy.cooldown_ms));
                        if probe_was_in_flight {
                            event = HealthEvent::ProbeFailed;
                        } else {
                            event = HealthEvent::CircuitOpened {
                                failures: record.consecutive_failures,
                                cooldown_ms: policy.cooldown_ms,
                            };
                        }
                        return Some(record);
                    }
                    record.state = HealthState::Degraded;
                    if probe_was_in_flight {
                        event = HealthEvent::ProbeFailed;
                    } else {
                        event = HealthEvent::Degraded {
                            failures: record.consecutive_failures,
                        };
                    }
                    Some(record)
                }
                FailureScope::Credential => {
                    record.state = HealthState::AuthFailed;
                    record.cooldown_until_ms = Some(now_ms.saturating_add(policy.auth_cooldown_ms));
                    event = HealthEvent::AuthFailed {
                        cooldown_ms: policy.auth_cooldown_ms,
                    };
                    Some(record)
                }
                FailureScope::Model | FailureScope::Request | FailureScope::Global => {
                    unreachable!("non-affecting failures return before the transition")
                }
            }
        });
        event
    }

    /// Health snapshot for diagnostics; `None` when the scope was never
    /// observed.
    pub fn snapshot(&self, key: &str, now_ms: u64) -> Option<HealthSnapshot> {
        let record = self.store.load(key)?;
        Some(HealthSnapshot {
            state: record.state,
            consecutive_failures: record.consecutive_failures,
            cooldown_remaining_ms: record
                .cooldown_until_ms
                .map(|until| until.saturating_sub(now_ms))
                .filter(|remaining| *remaining > 0),
            probes_in_flight: record.probes_in_flight,
        })
    }

    /// Scopes currently cooling down, in deterministic order.
    pub fn cooling_instances(&self, now_ms: u64) -> Vec<(String, HealthState, u64)> {
        let mut cooling = Vec::new();
        for key in self.store.keys() {
            let Some(record) = self.store.load(&key) else {
                continue;
            };
            let Some(until) = record.cooldown_until_ms else {
                continue;
            };
            let remaining = until.saturating_sub(now_ms);
            if remaining > 0 {
                cooling.push((key, record.state, remaining));
            }
        }
        cooling
    }
}

/// Cooldown for one rate-limit observation. A provider hint is respected
/// (bounded); without one the configured base cooldown escalates with the
/// consecutive-429 streak: base, 2x, 4x, ... up to the configured cap.
fn rate_limit_cooldown_ms(policy: HealthPolicy, retry_after_ms: Option<u64>, streak: u32) -> u64 {
    let cap = policy.rate_limit_cooldown_max_ms.max(1);
    match retry_after_ms {
        Some(hint) => hint.clamp(1, cap),
        None => {
            let base = policy.rate_limit_cooldown_ms.max(1);
            let shift = streak.saturating_sub(1).min(16);
            base.saturating_mul(1u64 << shift).clamp(1, cap)
        }
    }
}

/// Structured health transition events. This is the observability surface for
/// cooldowns and the circuit breaker; one helper keeps event names consistent.
pub fn trace_health_event(key: &str, provider_id: &str, event: HealthEvent) {
    match event {
        HealthEvent::None => {}
        HealthEvent::Degraded { failures } => {
            tracing::info!(
                component = "wind-model",
                event = "provider.health.degraded",
                health_key = key,
                provider_id,
                failures,
                "provider scope degraded"
            );
        }
        HealthEvent::RateLimited { cooldown_ms } => {
            tracing::warn!(
                component = "wind-model",
                event = "provider.cooldown.started",
                reason = "rate_limit",
                health_key = key,
                provider_id,
                cooldown_ms,
                "provider scope rate limited; cooling down"
            );
        }
        HealthEvent::AuthFailed { cooldown_ms } => {
            tracing::warn!(
                component = "wind-model",
                event = "provider.cooldown.started",
                reason = "authentication",
                health_key = key,
                provider_id,
                cooldown_ms,
                "provider credential failed; cooling down"
            );
        }
        HealthEvent::CircuitOpened {
            failures,
            cooldown_ms,
        } => {
            tracing::warn!(
                component = "wind-model",
                event = "provider.circuit.open",
                health_key = key,
                provider_id,
                failures,
                cooldown_ms,
                "provider circuit opened"
            );
        }
        HealthEvent::ProbeFailed => {
            tracing::warn!(
                component = "wind-model",
                event = "provider.circuit.half_open_failed",
                health_key = key,
                provider_id,
                "half-open probe failed; circuit stays open"
            );
        }
    }
}

/// A cooldown ended and a half-open probe was handed out.
pub fn trace_probe(key: &str, provider_id: &str) {
    tracing::info!(
        component = "wind-model",
        event = "provider.cooldown.ended",
        health_key = key,
        provider_id,
        "provider cooldown elapsed"
    );
    tracing::info!(
        component = "wind-model",
        event = "provider.circuit.half_open",
        health_key = key,
        provider_id,
        "cooldown ended; probing provider scope"
    );
}

/// A successful dispatch closed an open/degraded scope.
pub fn trace_closed(key: &str, provider_id: &str) {
    tracing::info!(
        component = "wind-model",
        event = "provider.circuit.closed",
        health_key = key,
        provider_id,
        "provider scope recovered"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tracker() -> ProviderHealthTracker {
        ProviderHealthTracker::new(HealthPolicy {
            failure_threshold: 3,
            failure_window_ms: 1_000,
            cooldown_ms: 500,
            half_open_probes: 1,
            rate_limit_cooldown_ms: 200,
            rate_limit_cooldown_max_ms: 2_000,
            auth_cooldown_ms: 900,
            ..HealthPolicy::default()
        })
    }

    #[test]
    fn healthy_instance_is_allowed() {
        let tracker = tracker();
        let now = now_ms();
        assert_eq!(tracker.acquire("a", now), RouteAvailability::Allowed);
        assert!(tracker.snapshot("a", now).is_none());
    }

    #[test]
    fn rate_limit_sets_cooldown_and_blocks_other_workers() {
        let tracker = tracker();
        let now = now_ms();
        let event = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now);
        assert_eq!(
            event,
            HealthEvent::RateLimited { cooldown_ms: 200 },
            "the default cooldown applies when the provider sends no hint"
        );
        assert_eq!(tracker.acquire("a", now), RouteAvailability::Cooling);
        assert_eq!(tracker.acquire("a", now + 100), RouteAvailability::Cooling);
        assert_eq!(
            tracker.snapshot("a", now).unwrap().state,
            HealthState::RateLimited
        );
    }

    #[test]
    fn worker_a_rate_limit_is_visible_to_worker_b_through_the_shared_store() {
        // Two tracker instances over one shared store model two Wind workers
        // (and, with the SQLite store, two processes) using the same account.
        let store: Arc<dyn ProviderHealthStore> = Arc::new(InMemoryProviderHealthStore::new());
        let policy = HealthPolicy {
            rate_limit_cooldown_ms: 200,
            rate_limit_cooldown_max_ms: 2_000,
            ..HealthPolicy::default()
        };
        let worker_a = ProviderHealthTracker::with_store(policy, Arc::clone(&store));
        let worker_b = ProviderHealthTracker::with_store(policy, Arc::clone(&store));
        let key = "openrouter|credential:SHARED";
        let now = now_ms();

        worker_a.record_failure(key, ProviderErrorKind::RateLimit, Some(150), now);
        assert_eq!(
            worker_b.acquire(key, now + 100),
            RouteAvailability::Cooling,
            "worker B must skip the account worker A just rate limited"
        );
        assert_eq!(
            worker_b.acquire(key, now + 151),
            RouteAvailability::Probe,
            "after the shared cooldown a single half-open probe is allowed"
        );
        assert_eq!(
            worker_a.acquire(key, now + 151),
            RouteAvailability::CircuitOpen,
            "both workers contend for the one probe slot"
        );
    }

    #[test]
    fn adaptive_rate_limit_cooldown_escalates_without_a_hint_and_is_capped() {
        let tracker = tracker();
        let now = now_ms();
        let first = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now);
        assert_eq!(first, HealthEvent::RateLimited { cooldown_ms: 200 });
        let second = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now + 1);
        assert_eq!(
            second,
            HealthEvent::RateLimited { cooldown_ms: 400 },
            "a second consecutive 429 doubles the cooldown"
        );
        let third = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now + 2);
        assert_eq!(third, HealthEvent::RateLimited { cooldown_ms: 800 });
        let fourth = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now + 3);
        assert_eq!(fourth, HealthEvent::RateLimited { cooldown_ms: 1_600 });
        let fifth = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now + 4);
        assert_eq!(
            fifth,
            HealthEvent::RateLimited { cooldown_ms: 2_000 },
            "escalation never exceeds the configured cap"
        );

        // A provider hint resets the escalation streak and is respected.
        let hinted = tracker.record_failure("a", ProviderErrorKind::RateLimit, Some(150), now + 5);
        assert_eq!(hinted, HealthEvent::RateLimited { cooldown_ms: 150 });
        let hinted_again = tracker.record_failure("a", ProviderErrorKind::RateLimit, None, now + 6);
        assert_eq!(
            hinted_again,
            HealthEvent::RateLimited { cooldown_ms: 200 },
            "a hint restarts the escalation at the base cooldown"
        );
    }

    #[test]
    fn provider_retry_after_hint_is_respected_and_bounded() {
        let tracker = tracker();
        let now = now_ms();
        tracker.record_failure("a", ProviderErrorKind::RateLimit, Some(150), now);
        assert_eq!(tracker.acquire("a", now + 100), RouteAvailability::Cooling);
        assert_eq!(tracker.acquire("a", now + 151), RouteAvailability::Probe);

        tracker.record_failure("b", ProviderErrorKind::RateLimit, Some(10_000_000), now);
        assert_eq!(
            tracker.acquire("b", now + 2_001),
            RouteAvailability::Probe,
            "a provider hint is never allowed to exceed the configured cap"
        );
    }

    #[test]
    fn cooldown_elapsed_allows_exactly_one_probe() {
        let tracker = tracker();
        let now = now_ms();
        tracker.record_failure("a", ProviderErrorKind::RateLimit, Some(100), now);
        let later = now + 101;
        assert_eq!(tracker.acquire("a", later), RouteAvailability::Probe);
        assert_eq!(
            tracker.acquire("a", later),
            RouteAvailability::CircuitOpen,
            "only the configured number of probes may run concurrently"
        );
    }

    #[test]
    fn probe_success_closes_the_circuit() {
        let tracker = tracker();
        let now = now_ms();
        for offset in 0..3 {
            tracker.record_failure(
                "a",
                ProviderErrorKind::ServiceUnavailable,
                None,
                now + offset,
            );
        }
        assert_eq!(tracker.acquire("a", now), RouteAvailability::Cooling);
        let later = now + 510;
        assert_eq!(tracker.acquire("a", later), RouteAvailability::Probe);
        assert!(tracker.record_success("a", later));
        assert_eq!(tracker.acquire("a", later), RouteAvailability::Allowed);
        let snapshot = tracker.snapshot("a", later).unwrap();
        assert_eq!(snapshot.state, HealthState::Healthy);
        assert_eq!(snapshot.consecutive_failures, 0);
    }

    #[test]
    fn probe_failure_reopens_the_circuit() {
        let tracker = tracker();
        let now = now_ms();
        for offset in 0..3 {
            tracker.record_failure("a", ProviderErrorKind::Connection, None, now + offset);
        }
        let later = now + 510;
        assert_eq!(tracker.acquire("a", later), RouteAvailability::Probe);
        let event = tracker.record_failure("a", ProviderErrorKind::Timeout, None, later);
        assert_eq!(event, HealthEvent::ProbeFailed);
        assert_eq!(
            tracker.acquire("a", later + 1),
            RouteAvailability::Cooling,
            "a failed probe must not hand out another probe"
        );
        assert_eq!(
            tracker.snapshot("a", later + 1).unwrap().state,
            HealthState::CircuitOpen
        );
    }

    #[test]
    fn threshold_outage_opens_the_circuit() {
        let tracker = tracker();
        let now = now_ms();
        let first = tracker.record_failure("a", ProviderErrorKind::ServiceUnavailable, None, now);
        assert_eq!(first, HealthEvent::Degraded { failures: 1 });
        let second =
            tracker.record_failure("a", ProviderErrorKind::ServiceUnavailable, None, now + 1);
        assert_eq!(second, HealthEvent::Degraded { failures: 2 });
        let third =
            tracker.record_failure("a", ProviderErrorKind::ServiceUnavailable, None, now + 2);
        assert_eq!(
            third,
            HealthEvent::CircuitOpened {
                failures: 3,
                cooldown_ms: 500
            }
        );
        assert_eq!(tracker.acquire("a", now), RouteAvailability::Cooling);
    }

    #[test]
    fn failure_window_expiry_resets_the_count() {
        let tracker = tracker();
        let now = now_ms();
        tracker.record_failure("a", ProviderErrorKind::Timeout, None, now);
        tracker.record_failure("a", ProviderErrorKind::Timeout, None, now + 1);
        let event = tracker.record_failure("a", ProviderErrorKind::Timeout, None, now + 1_100);
        assert_eq!(
            event,
            HealthEvent::Degraded { failures: 1 },
            "failures outside the window do not accumulate"
        );
    }

    #[test]
    fn auth_failure_sets_auth_state_not_circuit_state() {
        let tracker = tracker();
        let now = now_ms();
        let event = tracker.record_failure("a", ProviderErrorKind::Authentication, None, now);
        assert_eq!(event, HealthEvent::AuthFailed { cooldown_ms: 900 });
        let snapshot = tracker.snapshot("a", now).unwrap();
        assert_eq!(snapshot.state, HealthState::AuthFailed);
        assert_eq!(snapshot.consecutive_failures, 0);
        assert_eq!(tracker.acquire("a", now), RouteAvailability::Cooling);
    }

    #[test]
    fn request_and_model_failures_do_not_degrade_provider_health() {
        let tracker = tracker();
        let now = now_ms();
        for kind in [
            ProviderErrorKind::InvalidRequest,
            ProviderErrorKind::ContextOverflow,
            ProviderErrorKind::ContentFiltered,
            ProviderErrorKind::ModelUnavailable,
            ProviderErrorKind::ModelNotFound,
            ProviderErrorKind::ProtocolViolation,
            ProviderErrorKind::Unknown,
        ] {
            let event = tracker.record_failure(kind_name(kind), kind, None, now);
            assert_eq!(event, HealthEvent::None, "{kind:?} must not degrade health");
            assert!(tracker.snapshot(kind_name(kind), now).is_none());
            assert_eq!(
                tracker.acquire(kind_name(kind), now),
                RouteAvailability::Allowed
            );
        }
    }

    fn kind_name(kind: ProviderErrorKind) -> &'static str {
        kind.as_str()
    }

    #[test]
    fn circuit_can_be_disabled() {
        let tracker = ProviderHealthTracker::new(HealthPolicy {
            circuit_breaker_enabled: false,
            ..HealthPolicy::default()
        });
        let now = now_ms();
        for offset in 0..10 {
            tracker.record_failure(
                "a",
                ProviderErrorKind::ServiceUnavailable,
                None,
                now + offset,
            );
        }
        assert_eq!(tracker.acquire("a", now), RouteAvailability::Allowed);
    }

    #[test]
    fn cooling_instances_lists_shared_scopes_with_remaining_time() {
        let tracker = tracker();
        let now = now_ms();
        tracker.record_failure("a", ProviderErrorKind::RateLimit, Some(100), now);
        tracker.record_failure("b", ProviderErrorKind::Authentication, None, now);
        let cooling = tracker.cooling_instances(now + 10);
        assert_eq!(
            cooling,
            vec![
                ("a".to_string(), HealthState::RateLimited, 90),
                ("b".to_string(), HealthState::AuthFailed, 890),
            ]
        );
        assert!(tracker.cooling_instances(now + 1_000).is_empty());
    }
}
