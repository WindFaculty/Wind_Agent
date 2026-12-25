//! Sức khỏe provider/model: breaker, quarantine và probe.

use super::attempt::*;
use super::candidates::*;
use super::usage::*;
use super::*;
use crate::error::{from_reqwest, from_response};

#[derive(Default)]
pub(super) struct ProviderQuarantine {
    pub(super) breaker: Breaker,
    pub(super) error: Option<GatewayError>,
}

#[derive(Default)]
pub(super) struct Breaker {
    failures: Vec<tokio::time::Instant>,
    consecutive_timeouts: u32,
    open_until: Option<tokio::time::Instant>,
    half_open_in_flight: bool,
}

pub(super) const MAX_BREAKERS: usize = 512;

pub(super) enum Permit {
    Call,
    Probe,
    Open(Duration),
}

impl Breaker {
    pub(super) fn open_remaining(&self, now: tokio::time::Instant) -> Option<Duration> {
        let until = self.open_until?;
        if now < until {
            Some(until.saturating_duration_since(now))
        } else if self.half_open_in_flight {
            Some(Duration::from_millis(100))
        } else {
            None
        }
    }

    pub(super) fn acquire(&mut self, now: tokio::time::Instant, routing: &RoutingConfig) -> Permit {
        if let Some(until) = self.open_until {
            if now < until {
                return Permit::Open(until.saturating_duration_since(now));
            }
            if self.half_open_in_flight {
                return Permit::Open(Duration::from_millis(100));
            }
            self.half_open_in_flight = true;
            return Permit::Probe;
        }
        self.prune(now, routing.window);
        if self.failures.len() as u32 >= routing.failures {
            self.open_until = Some(now + routing.cooldown);
            return Permit::Open(routing.cooldown);
        }
        Permit::Call
    }

    pub(super) fn is_open(&mut self, now: tokio::time::Instant, routing: &RoutingConfig) -> bool {
        if let Some(until) = self.open_until {
            return now < until || self.half_open_in_flight;
        }
        self.prune(now, routing.window);
        self.failures.len() as u32 >= routing.failures
            || self.consecutive_timeouts >= CONSECUTIVE_TIMEOUTS
    }

    pub(super) fn success(
        &mut self,
        probe: bool,
        now: tokio::time::Instant,
        routing: &RoutingConfig,
    ) {
        self.consecutive_timeouts = 0;
        if probe {
            self.half_open_in_flight = false;
            self.open_until = None;
            self.failures.clear();
            return;
        }
        self.prune(now, routing.window);
    }

    /// Returns `true` when the breaker is now open.
    pub(super) fn failure(
        &mut self,
        timeout: bool,
        probe: bool,
        now: tokio::time::Instant,
        routing: &RoutingConfig,
    ) -> bool {
        if probe {
            self.half_open_in_flight = false;
        }
        if timeout {
            self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
        } else {
            self.consecutive_timeouts = 0;
        }
        self.failures.push(now);
        self.prune(now, routing.window);
        let opened = self.failures.len() as u32 >= routing.failures
            || self.consecutive_timeouts >= CONSECUTIVE_TIMEOUTS;
        if opened || self.open_until.is_some() {
            self.open_until = Some(now + routing.cooldown);
            return true;
        }
        false
    }

    pub(super) fn force_open(&mut self, now: tokio::time::Instant, cooldown: Duration) {
        self.open_until = Some(now + cooldown);
        self.half_open_in_flight = false;
        self.failures.clear();
        self.consecutive_timeouts = 0;
    }

    pub(super) fn neutral(&mut self, probe: bool) {
        self.consecutive_timeouts = 0;
        if probe {
            self.half_open_in_flight = false;
        }
    }

    pub(super) fn health(
        &mut self,
        now: tokio::time::Instant,
        now_ms: u64,
        routing: &RoutingConfig,
    ) -> Option<ModelHealth> {
        self.prune(now, routing.window);
        if let Some(until) = self.open_until {
            let retry_ms = if now < until {
                now_ms.saturating_add(elapsed_ms(until.saturating_duration_since(now)))
            } else {
                now_ms
            };
            return Some(ModelHealth {
                state: HealthState::Open,
                retry_at_ms: Some(SafeU64::saturating(retry_ms)),
            });
        }
        if !self.failures.is_empty() || self.consecutive_timeouts > 0 {
            return Some(ModelHealth {
                state: HealthState::Degraded,
                retry_at_ms: None,
            });
        }
        Some(ModelHealth {
            state: HealthState::Healthy,
            retry_at_ms: None,
        })
    }

    /// Snapshot cho chẩn đoán: `(state, failures, retry_after_ms)`.
    pub(super) fn diagnostic(
        &mut self,
        now: tokio::time::Instant,
        routing: &RoutingConfig,
    ) -> (String, u32, Option<u64>) {
        self.prune(now, routing.window);
        let failures = u32::try_from(self.failures.len()).unwrap_or(u32::MAX);
        if let Some(remaining) = self.open_remaining(now) {
            let ms = u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX);
            return ("open".to_string(), failures, Some(ms));
        }
        if failures > 0 || self.consecutive_timeouts > 0 {
            ("degraded".to_string(), failures, None)
        } else {
            ("healthy".to_string(), failures, None)
        }
    }

    pub(super) fn prune(&mut self, now: tokio::time::Instant, window: Duration) {
        while let Some(first) = self.failures.first() {
            if now.saturating_duration_since(*first) > window {
                self.failures.remove(0);
            } else {
                break;
            }
        }
    }

    /// Entry không còn lỗi/khoá/mở thì có thể bỏ khi bản đồ vượt trần.
    pub(super) fn is_healthy(&mut self, now: tokio::time::Instant, window: Duration) -> bool {
        self.prune(now, window);
        self.open_until.is_none()
            && self.failures.is_empty()
            && self.consecutive_timeouts == 0
            && !self.half_open_in_flight
    }
}

/// Khi bản đồ breaker vượt trần, chỉ giữ entry đang mở/degraded.
pub(super) fn prune_breakers(
    breakers: &mut HashMap<(ProviderId, ModelId), Breaker>,
    now: tokio::time::Instant,
    routing: &RoutingConfig,
) {
    if breakers.len() <= MAX_BREAKERS {
        return;
    }
    breakers.retain(|_, breaker| !breaker.is_healthy(now, routing.window));
}

impl Inner {
    pub(super) fn acquire_breaker(&self, reference: &ModelRef, routing: &RoutingConfig) -> Permit {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let now = monotonic_now();
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let permit = breakers.entry(key).or_default().acquire(now, routing);
        prune_breakers(&mut breakers, now, routing);
        permit
    }

    pub(super) fn breaker_open_remaining(&self, reference: &ModelRef) -> Option<Duration> {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let now = monotonic_now();
        let breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .get(&key)
            .and_then(|breaker| breaker.open_remaining(now))
    }

    pub(super) fn breaker_open(&self, reference: &ModelRef) -> bool {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let routing = self.routing();
        let now = monotonic_now();
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .get_mut(&key)
            .is_some_and(|breaker| breaker.is_open(now, &routing))
    }

    pub(super) fn record_success(
        &self,
        reference: &ModelRef,
        probe: bool,
        routing: &RoutingConfig,
    ) {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let now = monotonic_now();
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(breaker) = breakers.get_mut(&key) {
            breaker.success(probe, now, routing);
        }
        prune_breakers(&mut breakers, now, routing);
    }

    /// Returns `true` when the failure opened the breaker.
    pub(super) fn record_failure(
        &self,
        reference: &ModelRef,
        timeout: bool,
        probe: bool,
        routing: &RoutingConfig,
    ) -> bool {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let now = monotonic_now();
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let breaker = breakers.entry(key).or_default();
        // Chỉ đếm/sự kiện khi chuyển từ đóng (hoặc probe) sang mở, không đếm
        // lại mỗi lỗi trong lúc breaker đang mở.
        let was_open = breaker.open_until.is_some_and(|until| now < until);
        let opened = breaker.failure(timeout, probe, now, routing);
        if opened && !was_open {
            let failures = u32::try_from(breaker.failures.len()).unwrap_or(u32::MAX);
            DiagnosticCounters::bump(&self.counters.breaker_opens_total);
            self.push_event(
                "breaker_open",
                Some(&reference.provider_id),
                Some(&reference.model_id),
                format!("breaker mở sau {failures} lỗi"),
            );
        }
        prune_breakers(&mut breakers, now, routing);
        opened
    }

    pub(super) fn record_neutral(&self, reference: &ModelRef, probe: bool) {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(breaker) = breakers.get_mut(&key) {
            breaker.neutral(probe);
        }
    }

    pub(super) fn acquire_provider(
        &self,
        provider: &ProviderId,
        routing: &RoutingConfig,
    ) -> Permit {
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .entry(provider.clone())
            .or_default()
            .breaker
            .acquire(monotonic_now(), routing)
    }

    pub(super) fn provider_open_remaining(&self, provider: &ProviderId) -> Option<Duration> {
        let now = monotonic_now();
        let breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .get(provider)
            .and_then(|entry| entry.breaker.open_remaining(now))
    }

    pub(super) fn provider_quarantine_error(&self, provider: &ProviderId) -> Option<GatewayError> {
        self.provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider)
            .and_then(|entry| entry.error.clone())
    }

    pub(super) fn record_provider_success(
        &self,
        provider: &ProviderId,
        probe: bool,
        routing: &RoutingConfig,
    ) {
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = breakers.get_mut(provider) {
            entry.breaker.success(probe, monotonic_now(), routing);
            if probe {
                entry.error = None;
            }
        }
    }

    pub(super) fn record_provider_failure(
        &self,
        provider: &ProviderId,
        error: &GatewayError,
        probe: bool,
        routing: &RoutingConfig,
    ) {
        let now = monotonic_now();
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = breakers.entry(provider.clone()).or_default();
        entry.error = Some(error.clone());
        if error.is_immediate_provider_quarantine() {
            let policy = self.policy();
            let (cooldown, class) = match error {
                GatewayError::Auth => (
                    routing.cooldown.max(policy.auth_quarantine_cooldown),
                    "auth",
                ),
                _ => (
                    routing.cooldown.max(policy.quota_quarantine_cooldown),
                    "account_quota",
                ),
            };
            entry.breaker.force_open(now, cooldown);
            DiagnosticCounters::bump(&self.counters.provider_quarantines_total);
            self.push_event(
                "quarantine_open",
                Some(provider),
                None,
                format!("cách ly provider ({class})"),
            );
        } else {
            let _ = entry.breaker.failure(false, probe, now, routing);
        }
    }

    pub(super) fn record_provider_neutral(&self, provider: &ProviderId, probe: bool) {
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = breakers.get_mut(provider) {
            entry.breaker.neutral(probe);
        }
    }

    /// Releases the half-open probe slot when a candidate fails locally before
    /// any provider attempt (client construction, credential read).
    pub(super) fn release_probe_on_early_error(
        &self,
        candidate: &Candidate,
        probe: bool,
        error: GatewayError,
    ) -> GatewayError {
        if probe {
            self.record_neutral(&candidate.reference, true);
        }
        error
    }
}

impl Gateway {
    pub(super) async fn probe(&self, provider_id: &ProviderId) -> Result<(), GatewayError> {
        let provider = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.provider(provider_id).cloned()
        };
        if provider_id.as_str() == "exa" {
            let key = self
                .inner
                .credentials
                .read(provider_id)?
                .ok_or(GatewayError::Auth)?;
            register_secret(key.as_str());
            let base = self
                .inner
                .probe_bases
                .get("exa")
                .map_or(EXA_PROBE_BASE, String::as_str);
            let request = probe_client()?
                .post(format!("{}/search", base.trim_end_matches('/')))
                .header("x-api-key", key.as_str())
                .json(&serde_json::json!({ "query": "test", "numResults": 1 }));
            return send_probe(request).await;
        }
        if provider_id.as_str() == "gemini"
            && let Some(base) = self.inner.probe_bases.get("gemini")
        {
            let key = self
                .inner
                .credentials
                .read(provider_id)?
                .ok_or(GatewayError::Auth)?;
            register_secret(key.as_str());
            let request = probe_client()?
                .get(format!(
                    "{}/v1beta/models?pageSize=1",
                    base.trim_end_matches('/')
                ))
                .header("x-goog-api-key", key.as_str());
            return send_probe(request).await;
        }
        let provider = provider.ok_or_else(|| GatewayError::Client {
            status: 404,
            body: format!("unknown provider {provider_id}"),
        })?;
        let key = if provider.auth == AuthKind::None {
            None
        } else {
            let key = self
                .inner
                .credentials
                .read(provider_id)?
                .ok_or(GatewayError::Auth)?;
            register_secret(key.as_str());
            Some(key)
        };
        let client = provider.http_client()?;
        let mut seen_urls = HashSet::new();
        let protocols: Vec<Protocol> = provider
            .supported_protocols()
            .into_iter()
            .filter(|&protocol| seen_urls.insert(provider.probe_url_for(protocol)))
            .collect();
        let mut last_error: Option<GatewayError> = None;
        for (idx, protocol) in protocols.iter().copied().enumerate() {
            let mut request = client.get(provider.probe_url_for(protocol));
            if let Some(key) = &key {
                request = provider.apply_auth_headers(request, protocol, key.as_str());
                if protocol == Protocol::AnthropicMessages {
                    request = request.header("anthropic-version", "2023-06-01");
                }
            }
            match send_probe(request).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let has_next = idx + 1 < protocols.len();
                    if has_next && is_protocol_unsupported_error(&error) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| GatewayError::Network("probe failed".into())))
    }
}

pub(super) async fn send_probe(request: reqwest::RequestBuilder) -> Result<(), GatewayError> {
    let response = tokio::time::timeout(PROBE_TIMEOUT, request.send())
        .await
        .map_err(|_| GatewayError::Timeout)?
        .map_err(|error| from_reqwest(&error))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let headers = response.headers().clone();
        let body = tokio::time::timeout(Duration::from_secs(2), response.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        return Err(from_response(status, &headers, &body));
    }
    Ok(())
}

pub(super) fn probe_error_code(error: &GatewayError) -> &'static str {
    match error {
        GatewayError::Auth => "auth",
        GatewayError::AccountQuota { .. }
        | GatewayError::RateLimited { .. }
        | GatewayError::QuotaExceeded { .. } => "rate_limited",
        GatewayError::Timeout => "timeout",
        GatewayError::Service(_) => "service",
        GatewayError::Network(_) => "network",
        GatewayError::Overloaded { .. } | GatewayError::Server { .. } => "server",
        GatewayError::Client { .. }
        | GatewayError::Cancelled
        | GatewayError::BudgetExhausted { .. } => "unexpected",
    }
}

pub(super) fn probe_client() -> Result<reqwest::Client, GatewayError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| GatewayError::Network(error.to_string()))
}

pub(super) fn monotonic_now() -> tokio::time::Instant {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::time::Instant::now()
    } else {
        tokio::time::Instant::from_std(Instant::now())
    }
}
