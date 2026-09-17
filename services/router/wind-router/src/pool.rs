//! Credential pool and centralized quota coordination (ADR-017 Phase 3).
//!
//! Many API keys are managed as one shared resource of the router service. Each
//! [`CredentialConfig`] names a secret reference (never the secret itself), a
//! provider, a `quota_group`, a priority, a per-key concurrency limit and the
//! models it may serve.
//!
//! The pool owns the *health* of every key and quota group:
//!
//! ```text
//! per key         cooldown_until_utc, active_in_flight, auth quarantine, probe lease
//! per quota group cooldown_until_utc, active_in_flight, probe lease
//! ```
//!
//! Selection is the seven-step algorithm from `wind_agnet_v2.md` §5:
//!
//! 1. filter by provider/model constraint and `allowed_models`
//! 2. drop keys that are disabled or auth-quarantined
//! 3. drop keys/quota groups still inside a cooldown
//! 4. enforce per-key and per-quota-group concurrency
//! 5. order available keys by ascending `priority`
//! 6. round-robin (least-in-flight first) across equal priority
//! 7. otherwise report the earliest `next_eligible_at_utc` or a concrete error
//!
//! A key (or quota group) that just left a cooldown hands out exactly one
//! **half-open probe lease**; the lease carries `probe_lease_expires_at_utc`, so
//! a probe that crashes or a router that restarts cannot stay "in flight"
//! forever — after the timeout a new probe is granted.
//!
//! Security: the pool only ever logs/records `credential_id` and `quota_group`.
//! The `secret_ref` and any resolved credential never enter an audit event.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

use wind_model::domain::{ProviderError, ProviderErrorKind, Timestamp};

/// One pooled credential. `secret_ref` is a reference (`env://NAME`,
/// `secret://name` or a bare name); the value is resolved elsewhere and is never
/// stored here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialConfig {
    /// Stable identifier used in events, attempts and logs (for example
    /// `cred_kira_01`).
    pub credential_id: String,
    /// Environment variable name or secret reference (never the secret value).
    pub secret_ref: String,
    /// `kira`, `google`, `openrouter`, `scripted`, ...
    pub provider_id: String,
    /// Shared quota scope. Keys in one group receive a common cooldown; distinct
    /// groups are independent (`kira:shared`, `gcp:project_a`, ...).
    pub quota_group: String,
    /// Lower number = higher priority.
    pub priority: u32,
    /// Maximum concurrent requests that may hold this key.
    pub concurrency_limit: u32,
    /// Model allow-list. Empty means "every model"; entries support `*`/`?`
    /// globs (for example `gpt-*`).
    pub allowed_models: Vec<String>,
    pub enabled: bool,
}

impl CredentialConfig {
    /// Convenience constructor for the common case (enabled, single limit).
    pub fn new(
        credential_id: impl Into<String>,
        secret_ref: impl Into<String>,
        provider_id: impl Into<String>,
        quota_group: impl Into<String>,
    ) -> Self {
        Self {
            credential_id: credential_id.into(),
            secret_ref: secret_ref.into(),
            provider_id: provider_id.into(),
            quota_group: quota_group.into(),
            priority: 0,
            concurrency_limit: 1,
            allowed_models: Vec::new(),
            enabled: true,
        }
    }

    pub fn with_priority(mut self, priority: u32) -> Self {
        self.priority = priority;
        self
    }

    pub fn with_concurrency_limit(mut self, limit: u32) -> Self {
        self.concurrency_limit = limit;
        self
    }

    pub fn with_allowed_models(
        mut self,
        models: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.allowed_models = models.into_iter().map(Into::into).collect();
        self
    }

    pub fn with_enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }
}

/// Cooldown / lease / quarantine knobs. One policy per pool.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QuotaPolicy {
    /// Cooldown after a rate limit that carries no `Retry-After` hint.
    pub default_rate_limit_cooldown_ms: u64,
    /// Upper bound applied to a provider `Retry-After` hint.
    pub max_rate_limit_cooldown_ms: u64,
    /// How long an auth-failed key stays quarantined; `0` means "until cleared".
    pub auth_quarantine_ms: u64,
    /// Lifetime of a half-open probe lease. A crashed probe is auto-revoked
    /// after this timeout.
    pub probe_lease_ms: u64,
}

impl Default for QuotaPolicy {
    fn default() -> Self {
        Self {
            default_rate_limit_cooldown_ms: 30_000,
            max_rate_limit_cooldown_ms: 300_000,
            auth_quarantine_ms: 300_000,
            probe_lease_ms: 30_000,
        }
    }
}

/// Why a credential could not be handed out right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolWaitReason {
    /// A key and/or its quota group is inside a cooldown.
    Cooldown,
    /// A half-open probe lease is still held for the scope.
    ProbeLease,
    /// Every candidate is at its key/group concurrency limit.
    Concurrency,
}

/// Concrete pool failure when no credential can ever serve the request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PoolError {
    #[error("no credential matches model {model_id:?} (provider {provider_id:?})")]
    NoEligibleCredential {
        model_id: String,
        provider_id: Option<String>,
    },
    #[error(
        "all credentials are rate limited or quarantined; next eligible at {next_eligible_at_utc}"
    )]
    RateLimitExhausted { next_eligible_at_utc: Timestamp },
}

/// Result of one selection attempt.
#[derive(Debug)]
pub enum AcquireOutcome {
    /// A credential was reserved; the [`CredentialLease`] releases it on drop.
    Acquired(CredentialLease),
    /// No credential is available yet; retry at/after `next_eligible_at_utc`.
    Wait {
        next_eligible_at_utc: Timestamp,
        reason: PoolWaitReason,
    },
    /// No credential can serve this request under the configured constraints.
    Unavailable { error: PoolError },
}

/// A credential selection, held for the duration of one dispatch. Dropping the
/// lease returns the concurrency slot (and clears a probe lease).
pub struct CredentialLease {
    pool: Arc<PoolInner>,
    credential_id: String,
    quota_group: String,
    probe: bool,
    released: bool,
}

impl CredentialLease {
    pub fn credential_id(&self) -> &str {
        &self.credential_id
    }

    pub fn quota_group(&self) -> &str {
        &self.quota_group
    }

    /// True when this lease is the single half-open probe for its scope.
    pub fn is_probe(&self) -> bool {
        self.probe
    }

    /// Release the lease explicitly (idempotent; `Drop` does the same).
    pub fn release(mut self) {
        self.release_inner();
    }

    fn release_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        self.pool
            .release(&self.credential_id, &self.quota_group, self.probe);
    }
}

impl Drop for CredentialLease {
    fn drop(&mut self) {
        self.release_inner();
    }
}

impl std::fmt::Debug for CredentialLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CredentialLease")
            .field("credential_id", &self.credential_id)
            .field("quota_group", &self.quota_group)
            .field("probe", &self.probe)
            .finish()
    }
}

/// Audit action recorded for a credential (never a secret).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialAction {
    Selected,
    ProbeSelected,
    Released,
    RateLimited,
    AuthQuarantined,
    Recovered,
}

impl CredentialAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            CredentialAction::Selected => "selected",
            CredentialAction::ProbeSelected => "probe_selected",
            CredentialAction::Released => "released",
            CredentialAction::RateLimited => "rate_limited",
            CredentialAction::AuthQuarantined => "auth_quarantined",
            CredentialAction::Recovered => "recovered",
        }
    }
}

/// One append-only audit row. Contains only safe identifiers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialAuditEvent {
    pub credential_id: String,
    pub quota_group: String,
    pub provider_id: String,
    pub action: CredentialAction,
    pub at_utc: Timestamp,
}

/// Read-only view of one key's health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSnapshot {
    pub credential_id: String,
    pub quota_group: String,
    pub cooldown_until_utc: Option<Timestamp>,
    pub active_in_flight: u32,
    pub quarantined_auth_failure: bool,
    pub probe_in_flight: bool,
    pub probe_lease_expires_at_utc: Option<Timestamp>,
}

/// Read-only view of one quota group's health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuotaGroupSnapshot {
    pub quota_group: String,
    pub limit: u32,
    pub active_in_flight: u32,
    pub cooldown_until_utc: Option<Timestamp>,
    pub probe_in_flight: bool,
    pub probe_lease_expires_at_utc: Option<Timestamp>,
}

#[derive(Debug, Clone, Default)]
struct KeyState {
    active_in_flight: u32,
    cooldown_until_utc: Option<Timestamp>,
    recovering: bool,
    probe_in_flight: bool,
    probe_lease_expires_at_utc: Option<Timestamp>,
    quarantined_auth_failure: bool,
    quarantine_until_utc: Option<Timestamp>,
}

#[derive(Debug, Clone, Default)]
struct GroupState {
    active_in_flight: u32,
    cooldown_until_utc: Option<Timestamp>,
    recovering: bool,
    probe_in_flight: bool,
    probe_lease_expires_at_utc: Option<Timestamp>,
}

#[derive(Debug, Default)]
struct PoolState {
    keys: HashMap<String, KeyState>,
    groups: HashMap<String, GroupState>,
}

#[derive(Debug)]
struct PoolInner {
    configs: Vec<CredentialConfig>,
    policy: QuotaPolicy,
    state: Mutex<PoolState>,
    audit: Mutex<Vec<CredentialAuditEvent>>,
    notify: Arc<Notify>,
    rr: AtomicU64,
}

impl PoolInner {
    fn lock_state(&self) -> MutexGuard<'_, PoolState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_audit(&self) -> MutexGuard<'_, Vec<CredentialAuditEvent>> {
        self.audit
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn provider_of(&self, credential_id: &str) -> Option<&str> {
        self.configs
            .iter()
            .find(|config| config.credential_id == credential_id)
            .map(|config| config.provider_id.as_str())
    }

    fn group_of(&self, credential_id: &str) -> Option<&str> {
        self.configs
            .iter()
            .find(|config| config.credential_id == credential_id)
            .map(|config| config.quota_group.as_str())
    }

    fn push_audit(
        &self,
        action: CredentialAction,
        credential_id: &str,
        quota_group: &str,
        provider_id: &str,
        at: Timestamp,
    ) {
        self.lock_audit().push(CredentialAuditEvent {
            credential_id: credential_id.to_string(),
            quota_group: quota_group.to_string(),
            provider_id: provider_id.to_string(),
            action,
            at_utc: at,
        });
    }

    fn release(&self, credential_id: &str, quota_group: &str, probe: bool) {
        {
            let mut state = self.lock_state();
            if let Some(key) = state.keys.get_mut(credential_id) {
                if !probe || key.probe_in_flight {
                    key.active_in_flight = key.active_in_flight.saturating_sub(1);
                }
                if probe {
                    key.probe_in_flight = false;
                    key.probe_lease_expires_at_utc = None;
                }
            }
            if let Some(group) = state.groups.get_mut(quota_group) {
                if !probe || group.probe_in_flight {
                    group.active_in_flight = group.active_in_flight.saturating_sub(1);
                }
                if probe {
                    group.probe_in_flight = false;
                    group.probe_lease_expires_at_utc = None;
                }
            }
        }
        self.notify.notify_waiters();
    }
}

/// Shared credential pool. Cheap to clone (one `Arc`), safe across threads and
/// async tasks.
#[derive(Clone)]
pub struct CredentialPool {
    inner: Arc<PoolInner>,
}

impl CredentialPool {
    /// Pool over `configs` with the default [`QuotaPolicy`].
    pub fn new(configs: Vec<CredentialConfig>) -> Self {
        Self::with_policy(configs, QuotaPolicy::default())
    }

    pub fn with_policy(configs: Vec<CredentialConfig>, policy: QuotaPolicy) -> Self {
        Self {
            inner: Arc::new(PoolInner {
                configs,
                policy,
                state: Mutex::new(PoolState::default()),
                audit: Mutex::new(Vec::new()),
                notify: Arc::new(Notify::new()),
                rr: AtomicU64::new(0),
            }),
        }
    }

    pub fn policy(&self) -> QuotaPolicy {
        self.inner.policy
    }

    pub fn configs(&self) -> &[CredentialConfig] {
        &self.inner.configs
    }

    pub fn credential(&self, credential_id: &str) -> Option<&CredentialConfig> {
        self.inner
            .configs
            .iter()
            .find(|config| config.credential_id == credential_id)
    }

    /// Wake-up handle used by waiters when a slot/cooldown changes.
    pub fn notify_handle(&self) -> Arc<Notify> {
        Arc::clone(&self.inner.notify)
    }

    /// Append-only audit log (safe identifiers only).
    pub fn audit_events(&self) -> Vec<CredentialAuditEvent> {
        self.inner.lock_audit().clone()
    }

    /// Seven-step selection. See the module docs.
    pub fn acquire(
        &self,
        model_id: &str,
        provider_id: Option<&str>,
        now: Timestamp,
    ) -> AcquireOutcome {
        self.acquire_excluding(model_id, provider_id, &[], now)
    }

    /// Seven-step selection that additionally skips every `credential_id` in
    /// `excluded`. Phase 4 uses this to enforce the per-key attempt budget: once
    /// a key has spent its attempts it is excluded, so the dispatcher moves to
    /// another key or terminates instead of looping on one unstable provider.
    pub fn acquire_excluding(
        &self,
        model_id: &str,
        provider_id: Option<&str>,
        excluded: &[String],
        now: Timestamp,
    ) -> AcquireOutcome {
        let mut state = self.inner.lock_state();
        let configs = &self.inner.configs;
        let policy = self.inner.policy;
        let group_limits = group_limits(configs);

        let mut waiting: Option<(Timestamp, PoolWaitReason)> = None;
        let mut candidates: Vec<Candidate> = Vec::new();

        for config in configs {
            if !config.enabled {
                continue;
            }
            if excluded.iter().any(|id| id == &config.credential_id) {
                continue;
            }
            if let Some(provider) = provider_id {
                if config.provider_id != provider {
                    continue;
                }
            }
            if !model_allowed(&config.allowed_models, model_id) {
                continue;
            }

            let PoolState { keys, groups } = &mut *state;
            let key = keys.entry(config.credential_id.clone()).or_default();
            let group = groups.entry(config.quota_group.clone()).or_default();
            reclaim_expired_probe(key, group, now);

            if key.quarantined_auth_failure {
                match key.quarantine_until_utc {
                    Some(until) if now < until => continue,
                    Some(_) => {
                        key.quarantined_auth_failure = false;
                        key.quarantine_until_utc = None;
                    }
                    None => continue,
                }
            }

            if let Some(until) =
                active_cooldown(key.cooldown_until_utc, group.cooldown_until_utc, now)
            {
                record_wait(&mut waiting, until, PoolWaitReason::Cooldown);
                continue;
            }
            if key.cooldown_until_utc.is_some_and(|until| now >= until) {
                key.cooldown_until_utc = None;
            }
            if group.cooldown_until_utc.is_some_and(|until| now >= until) {
                group.cooldown_until_utc = None;
            }

            let probe = key.recovering || group.recovering;
            if probe {
                let key_probe = key
                    .probe_lease_expires_at_utc
                    .filter(|expires| now < *expires);
                let group_probe = group
                    .probe_lease_expires_at_utc
                    .filter(|expires| now < *expires);
                if let Some(until) = key_probe.or(group_probe) {
                    record_wait(&mut waiting, until, PoolWaitReason::ProbeLease);
                    continue;
                }
            }

            let key_limit = config.concurrency_limit.max(1);
            if key.active_in_flight >= key_limit {
                record_wait(&mut waiting, now, PoolWaitReason::Concurrency);
                continue;
            }
            let group_limit = group_limits
                .get(&config.quota_group)
                .copied()
                .unwrap_or(key_limit)
                .max(1);
            if group.active_in_flight >= group_limit {
                record_wait(&mut waiting, now, PoolWaitReason::Concurrency);
                continue;
            }

            candidates.push(Candidate {
                credential_id: config.credential_id.clone(),
                quota_group: config.quota_group.clone(),
                priority: config.priority,
                in_flight: key.active_in_flight,
                probe,
            });
        }

        if candidates.is_empty() {
            return match waiting {
                Some((next_eligible_at_utc, reason)) => AcquireOutcome::Wait {
                    next_eligible_at_utc,
                    reason,
                },
                None => AcquireOutcome::Unavailable {
                    error: PoolError::NoEligibleCredential {
                        model_id: model_id.to_string(),
                        provider_id: provider_id.map(str::to_string),
                    },
                },
            };
        }

        let chosen = choose_candidate(&candidates, &self.inner.rr);

        let key = state.keys.entry(chosen.credential_id.clone()).or_default();
        key.active_in_flight = key.active_in_flight.saturating_add(1);
        if chosen.probe {
            key.probe_in_flight = true;
            key.probe_lease_expires_at_utc = now.plus_millis(policy.probe_lease_ms as i64);
        }
        let group = state.groups.entry(chosen.quota_group.clone()).or_default();
        group.active_in_flight = group.active_in_flight.saturating_add(1);
        if chosen.probe {
            group.probe_in_flight = true;
            group.probe_lease_expires_at_utc = now.plus_millis(policy.probe_lease_ms as i64);
        }

        let provider_id = self
            .inner
            .provider_of(&chosen.credential_id)
            .unwrap_or_default()
            .to_string();
        let action = if chosen.probe {
            CredentialAction::ProbeSelected
        } else {
            CredentialAction::Selected
        };
        self.inner.push_audit(
            action,
            &chosen.credential_id,
            &chosen.quota_group,
            &provider_id,
            now,
        );

        AcquireOutcome::Acquired(CredentialLease {
            pool: Arc::clone(&self.inner),
            credential_id: chosen.credential_id,
            quota_group: chosen.quota_group,
            probe: chosen.probe,
            released: false,
        })
    }

    /// Record a rate limit (429/quota/overload) for `credential_id`. The whole
    /// quota group receives the cooldown: keys sharing a project GCP quota are
    /// all cooling together, independent groups are unaffected.
    pub fn record_rate_limit(
        &self,
        credential_id: &str,
        retry_after_ms: Option<u64>,
        now: Timestamp,
    ) {
        let policy = self.inner.policy;
        let cooldown_ms = match retry_after_ms {
            Some(hint) => hint.clamp(1, policy.max_rate_limit_cooldown_ms.max(1)),
            None => policy.default_rate_limit_cooldown_ms.max(1),
        };
        let until = now
            .plus_millis(cooldown_ms.min(i64::MAX as u64) as i64)
            .unwrap_or_else(far_future);
        let Some(quota_group) = self.inner.group_of(credential_id).map(str::to_string) else {
            return;
        };
        {
            let mut state = self.inner.lock_state();
            let key = state.keys.entry(credential_id.to_string()).or_default();
            key.cooldown_until_utc = Some(until);
            key.recovering = true;
            let group = state.groups.entry(quota_group.clone()).or_default();
            group.cooldown_until_utc = Some(until);
            group.recovering = true;
        }
        let provider_id = self
            .inner
            .provider_of(credential_id)
            .unwrap_or_default()
            .to_string();
        self.inner.push_audit(
            CredentialAction::RateLimited,
            credential_id,
            &quota_group,
            &provider_id,
            now,
        );
        self.inner.notify.notify_waiters();
    }

    /// Quarantine a key after an auth failure (401/403). Only the key is
    /// isolated; the provider and every other key stay usable.
    pub fn record_auth_failure(&self, credential_id: &str, now: Timestamp) {
        let policy = self.inner.policy;
        let Some(quota_group) = self.inner.group_of(credential_id).map(str::to_string) else {
            return;
        };
        let quarantine_until = if policy.auth_quarantine_ms == 0 {
            None
        } else {
            now.plus_millis(policy.auth_quarantine_ms.min(i64::MAX as u64) as i64)
        };
        {
            let mut state = self.inner.lock_state();
            let key = state.keys.entry(credential_id.to_string()).or_default();
            key.quarantined_auth_failure = true;
            key.quarantine_until_utc = quarantine_until;
            key.cooldown_until_utc = None;
            key.recovering = false;
        }
        let provider_id = self
            .inner
            .provider_of(credential_id)
            .unwrap_or_default()
            .to_string();
        self.inner.push_audit(
            CredentialAction::AuthQuarantined,
            credential_id,
            &quota_group,
            &provider_id,
            now,
        );
        self.inner.notify.notify_waiters();
    }

    /// Record a successful dispatch: the key and its quota group recovered.
    pub fn record_success(&self, credential_id: &str, now: Timestamp) {
        let Some(quota_group) = self.inner.group_of(credential_id).map(str::to_string) else {
            return;
        };
        {
            let mut state = self.inner.lock_state();
            if let Some(key) = state.keys.get_mut(credential_id) {
                key.cooldown_until_utc = None;
                key.recovering = false;
            }
            if let Some(group) = state.groups.get_mut(&quota_group) {
                group.cooldown_until_utc = None;
                group.recovering = false;
            }
        }
        let provider_id = self
            .inner
            .provider_of(credential_id)
            .unwrap_or_default()
            .to_string();
        self.inner.push_audit(
            CredentialAction::Recovered,
            credential_id,
            &quota_group,
            &provider_id,
            now,
        );
        self.inner.notify.notify_waiters();
    }

    /// Operator override: lift an auth quarantine immediately.
    pub fn clear_quarantine(&self, credential_id: &str) {
        let mut state = self.inner.lock_state();
        if let Some(key) = state.keys.get_mut(credential_id) {
            key.quarantined_auth_failure = false;
            key.quarantine_until_utc = None;
        }
    }

    /// Earliest moment a credential could serve this request, or `None` when no
    /// credential matches the constraints at all.
    pub fn next_eligible_at(
        &self,
        model_id: &str,
        provider_id: Option<&str>,
        now: Timestamp,
    ) -> Option<Timestamp> {
        match self.acquire(model_id, provider_id, now) {
            AcquireOutcome::Acquired(lease) => {
                let at = now;
                drop(lease);
                Some(at)
            }
            AcquireOutcome::Wait {
                next_eligible_at_utc,
                ..
            } => Some(next_eligible_at_utc),
            AcquireOutcome::Unavailable { .. } => None,
        }
    }

    pub fn snapshot(&self, credential_id: &str) -> Option<CredentialSnapshot> {
        let group_name = self.inner.group_of(credential_id)?;
        let state = self.inner.lock_state();
        let key = state.keys.get(credential_id)?;
        Some(CredentialSnapshot {
            credential_id: credential_id.to_string(),
            quota_group: group_name.to_string(),
            cooldown_until_utc: key.cooldown_until_utc,
            active_in_flight: key.active_in_flight,
            quarantined_auth_failure: key.quarantined_auth_failure,
            probe_in_flight: key.probe_in_flight,
            probe_lease_expires_at_utc: key.probe_lease_expires_at_utc,
        })
    }

    pub fn group_snapshot(&self, quota_group: &str) -> Option<QuotaGroupSnapshot> {
        let limits = group_limits(&self.inner.configs);
        let limit = limits.get(quota_group).copied()?;
        let state = self.inner.lock_state();
        let group = state.groups.get(quota_group)?;
        Some(QuotaGroupSnapshot {
            quota_group: quota_group.to_string(),
            limit,
            active_in_flight: group.active_in_flight,
            cooldown_until_utc: group.cooldown_until_utc,
            probe_in_flight: group.probe_in_flight,
            probe_lease_expires_at_utc: group.probe_lease_expires_at_utc,
        })
    }

    /// Concrete `RateLimitExhausted` failure: every key is rate
    /// limited/quarantined and the request has no budget left to wait until
    /// `next_eligible_at_utc`.
    pub fn exhausted_error(next_eligible_at_utc: Timestamp, model_id: &str) -> ProviderError {
        ProviderError::new(
            ProviderErrorKind::RateLimit,
            format!(
                "RateLimitExhausted: no credential available for {model_id}; \
                 next eligible at {next_eligible_at_utc}"
            ),
        )
    }
}

#[derive(Debug, Clone)]
struct Candidate {
    credential_id: String,
    quota_group: String,
    priority: u32,
    in_flight: u32,
    probe: bool,
}

fn record_wait(
    waiting: &mut Option<(Timestamp, PoolWaitReason)>,
    at: Timestamp,
    reason: PoolWaitReason,
) {
    match waiting {
        Some((current, _)) if *current <= at => {}
        _ => *waiting = Some((at, reason)),
    }
}

fn active_cooldown(
    key: Option<Timestamp>,
    group: Option<Timestamp>,
    now: Timestamp,
) -> Option<Timestamp> {
    let key = key.filter(|until| now < *until);
    let group = group.filter(|until| now < *until);
    match (key, group) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }
}

fn reclaim_expired_probe(key: &mut KeyState, group: &mut GroupState, now: Timestamp) {
    if key.probe_in_flight
        && key
            .probe_lease_expires_at_utc
            .is_none_or(|expires| now >= expires)
    {
        key.probe_in_flight = false;
        key.probe_lease_expires_at_utc = None;
        key.active_in_flight = key.active_in_flight.saturating_sub(1);
    }
    if group.probe_in_flight
        && group
            .probe_lease_expires_at_utc
            .is_none_or(|expires| now >= expires)
    {
        group.probe_in_flight = false;
        group.probe_lease_expires_at_utc = None;
        group.active_in_flight = group.active_in_flight.saturating_sub(1);
    }
}

fn group_limits(configs: &[CredentialConfig]) -> HashMap<String, u32> {
    let mut limits: HashMap<String, u32> = HashMap::new();
    for config in configs.iter().filter(|config| config.enabled) {
        let entry = limits.entry(config.quota_group.clone()).or_insert(0);
        *entry = entry.saturating_add(config.concurrency_limit.max(1));
    }
    limits
}

fn choose_candidate(candidates: &[Candidate], rr: &AtomicU64) -> Candidate {
    let min_priority = candidates
        .iter()
        .map(|candidate| candidate.priority)
        .min()
        .unwrap_or(0);
    let min_in_flight = candidates
        .iter()
        .filter(|candidate| candidate.priority == min_priority)
        .map(|candidate| candidate.in_flight)
        .min()
        .unwrap_or(0);
    let tied: Vec<&Candidate> = candidates
        .iter()
        .filter(|candidate| {
            candidate.priority == min_priority && candidate.in_flight == min_in_flight
        })
        .collect();
    let rotate = rr.fetch_add(1, Ordering::Relaxed) % tied.len().max(1) as u64;
    tied[rotate as usize].clone()
}

/// Model allow-list match. An empty list allows every model; entries support
/// `*` (any run) and `?` (one character).
pub fn model_allowed(patterns: &[String], model_id: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    patterns.iter().any(|pattern| glob_match(pattern, model_id))
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_text = 0usize;
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            star_text = ti;
            pi += 1;
        } else if let Some(star_index) = star {
            pi = star_index + 1;
            star_text += 1;
            ti = star_text;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}

fn far_future() -> Timestamp {
    Timestamp::parse("9999-12-31T23:59:59Z").expect("sentinel timestamp parses")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(seconds: i64) -> Timestamp {
        Timestamp::from_unix_seconds(seconds).unwrap()
    }

    fn cred(id: &str, provider: &str, group: &str) -> CredentialConfig {
        CredentialConfig::new(id, format!("env://{id}_KEY"), provider, group)
    }

    #[test]
    fn globs_cover_exact_prefix_and_wildcard() {
        assert!(model_allowed(&[], "anything"));
        assert!(model_allowed(&["gpt-*".to_string()], "gpt-4o"));
        assert!(!model_allowed(&["gpt-*".to_string()], "claude-3"));
        assert!(model_allowed(&["claude-?".to_string()], "claude-3"));
        assert!(!model_allowed(&["claude-?".to_string()], "claude-35"));
        assert!(model_allowed(&["*".to_string()], "any/model"));
    }

    #[test]
    fn priority_then_round_robin_balances_equal_keys() {
        let mut a = cred("a", "p", "g");
        a.priority = 1;
        let mut b = cred("b", "p", "g");
        b.priority = 1;
        let mut c = cred("c", "p", "g");
        c.priority = 2;
        let pool = CredentialPool::new(vec![a, b, c]);
        let now = ts(1_000);

        let mut seen = Vec::new();
        for _ in 0..4 {
            if let AcquireOutcome::Acquired(lease) = pool.acquire("m", Some("p"), now) {
                seen.push(lease.credential_id().to_string());
                lease.release();
            }
        }
        assert_eq!(seen, vec!["a", "b", "a", "b"], "priority 1 keys rotate");
    }

    #[test]
    fn provider_and_model_constraints_filter_candidates() {
        let pool = CredentialPool::new(vec![
            cred("google_a", "google", "gcp:p1"),
            cred("kira_a", "kira", "kira:a"),
        ]);
        let now = ts(1_000);
        match pool.acquire("gpt-4o", Some("google"), now) {
            AcquireOutcome::Acquired(lease) => assert_eq!(lease.credential_id(), "google_a"),
            other => panic!("expected google_a, got {other:?}"),
        }
        match pool.acquire("gpt-4o", Some("missing"), now) {
            AcquireOutcome::Unavailable {
                error: PoolError::NoEligibleCredential { .. },
            } => {}
            other => panic!("expected no eligible credential, got {other:?}"),
        }
    }
}
