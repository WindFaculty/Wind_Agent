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
//! per key+model  cooldown_until_utc, backoff_level
//! per key        active_in_flight, auth quarantine, probe lease
//! per quota group cooldown_until_utc, active_in_flight, probe lease
//! ```
//!
//! A cooldown is keyed by `(key, model)`: a 429 for one model parks that model,
//! not the whole key, because a sibling model on the same key is usually inside
//! its own quota. A caller that does not know the model records a whole-key
//! cooldown ([`MODEL_ANY`]) plus the shared group's, the conservative reading.
//!
//! Selection is the seven-step algorithm from `docs/adr/ADR-016-model-cost-access-policy.md` §5:
//!
//! 1. filter by provider/model constraint and `allowed_models`
//! 2. drop keys that are disabled, auth-quarantined or **out of quota window**
//! 3. drop keys whose `(key, model)` or quota group is still inside a cooldown
//! 4. enforce per-key and per-quota-group concurrency
//! 5. order available keys by ascending `priority`
//! 6. most headroom first (quota window, then quota unit, then key), round-robin
//!    over what is tied
//! 7. otherwise report the earliest `next_eligible_at_utc` or a concrete error
//!
//! Step 2's quota-window drop is a *prediction*, not a reaction (Phase 5 §6.4):
//! a group whose declared window has no tokens left is removed before any state
//! is touched, so it costs no dispatch, no audit row and no attempt budget. When
//! it is the only reason nothing is available the pool says so with
//! [`PoolError::QuotaExhausted`], which carries the reset instant so the CLI can
//! print "quota resets after 2h 30m" instead of a bare rate-limit sentence.
//!
//! A concurrency skip carries no deadline of its own: a slot frees as an
//! **event** ([`CredentialPool::notify_handle`]), not at a known time. The
//! reported wake-up moment is therefore the earliest real deadline among the
//! skipped candidates (cooldown / probe lease) and never `now` — reporting
//! `now` would let one concurrency-capped key hide a 10-minute cooldown and
//! turn the wait into a re-acquire loop as fast as the caller polls.
//!
//! A key (or quota group) that just left a cooldown hands out exactly one
//! **half-open probe lease**; the lease carries `probe_lease_expires_at_utc`, so
//! a probe that crashes or a router that restarts cannot stay "in flight"
//! forever — after the timeout a new probe is granted.
//!
//! Security: the pool only ever logs/records `credential_id` and `quota_group`.
//! The `secret_ref` and any resolved credential never enter an audit event.
//!
//! The audit history is a bounded ring of the most recent
//! [`AUDIT_CAPACITY`](audit::AUDIT_CAPACITY) events; [`CredentialPool::audit_dropped`]
//! tells a reader that the tail is all it gets.

mod audit;
mod glob;
mod select;
mod window;

use std::collections::HashMap;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, MutexGuard};

use tokio::sync::Notify;

use wind_model::domain::{ProviderError, ProviderErrorKind, Timestamp};

pub use crate::credential_config::{CredentialConfig, QuotaPolicy};
use crate::persistence::QuotaWindowStore;
pub use crate::quota_scope::{QuotaScope, QuotaScopeError};
use audit::AuditLog;
pub use audit::{CredentialAction, CredentialAuditEvent, AUDIT_CAPACITY};
pub use glob::model_allowed;
pub use select::BACKOFF_MAX_COOLDOWN_MS;
use select::{
    active_cooldown, choose_candidate, far_future, group_limits, reclaim_expired_probe,
    record_quota_reset, record_wait, Candidate, ModelCooldown, CONCURRENCY_RECHECK_MS, MODEL_ANY,
};
pub use window::QuotaWindow;
use window::QuotaWindowBook;

/// Why a credential could not be handed out right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PoolWaitReason {
    /// A key and/or its quota group is inside a cooldown.
    Cooldown,
    /// A half-open probe lease is still held for the scope.
    ProbeLease,
    /// Every candidate is at its key/group concurrency limit. This reason has no
    /// deadline of its own, so the reported `next_eligible_at_utc` is a bounded
    /// re-check moment (see [`AcquireOutcome::Wait`]), never `now`.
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
    /// Every candidate is inside a declared quota window with no tokens left.
    ///
    /// Deliberately **not** [`Self::RateLimitExhausted`]: a cooldown is a
    /// reaction to a refusal and its deadline is a retry hint, while a window is
    /// a declared ceiling the router knew about before it spent an attempt. Only
    /// this variant carries a reset instant, so "quota resets after 2h 30m" can
    /// be printed without guessing whether the wait is a backoff or a window.
    #[error("every quota window is exhausted; the earliest reset is at {resets_at}")]
    QuotaExhausted { resets_at: Timestamp },
}

/// Result of one selection attempt.
#[derive(Debug)]
pub enum AcquireOutcome {
    /// A credential was reserved; the [`CredentialLease`] releases it on drop.
    Acquired(CredentialLease),
    /// No credential is available yet; retry at/after `next_eligible_at_utc`.
    ///
    /// `next_eligible_at_utc` is the earliest *deadline* among the skipped
    /// candidates. It is never `now` (or in the past): a wait whose only blocker
    /// is concurrency gets the bounded re-check [`CONCURRENCY_RECHECK_MS`]
    /// instead, and the actual slot release arrives as a pool notification.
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
    /// The model this lease was acquired for, so a caller can report a rate
    /// limit or a success against exactly `(key, model)`.
    model_id: String,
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

    /// The model this lease was acquired for.
    pub fn model_id(&self) -> &str {
        &self.model_id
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
            .field("model_id", &self.model_id)
            .field("probe", &self.probe)
            .finish()
    }
}

/// Read-only view of one key's health.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CredentialSnapshot {
    pub credential_id: String,
    pub quota_group: String,
    /// The key is parked until at least this moment: the latest deadline still
    /// held by any of its models, or `None` once every deadline has been swept.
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
    /// One entry per model the key was actually refused for (plus the
    /// whole-key one), so it never grows with traffic.
    models: HashMap<String, ModelCooldown>,
    probe_in_flight: bool,
    probe_lease_expires_at_utc: Option<Timestamp>,
    quarantined_auth_failure: bool,
    quarantine_until_utc: Option<Timestamp>,
}

#[derive(Debug, Clone, Default)]
struct GroupState {
    active_in_flight: u32,
    cooldown_until_utc: Option<Timestamp>,
    /// Per-model cooldowns. Keys in a quota group share one upstream quota, and
    /// a provider's quota is per (account, model) — so a 429 on model X is
    /// evidence about X for the WHOLE group, and says nothing about the group's
    /// other models. Keying the group's cooldown by model is what lets a sibling
    /// model keep serving while still stopping the group from hammering the
    /// model that just refused us.
    models: HashMap<String, ModelCooldown>,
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
    /// Reloadable quota knobs (P02 item 8): a config reload replaces the
    /// policy for future rate-limit observations; existing cooldown deadlines
    /// are untouched, so an in-flight request keeps the policy revision it
    /// started under.
    policy: Mutex<QuotaPolicy>,
    /// Declared quota windows and the usage observed against them (Phase 5
    /// §6.4). Its own lock, not part of [`PoolState`], so a window read on the
    /// selection path cannot be held hostage by a cooldown sweep.
    windows: Mutex<QuotaWindowBook>,
    /// Durable mirror of the book. `None` when the service was built without a
    /// window store: the gate still works, the numbers just do not survive a
    /// restart.
    window_store: Mutex<Option<Arc<QuotaWindowStore>>>,
    state: Mutex<PoolState>,
    audit: Mutex<AuditLog>,
    notify: Arc<Notify>,
    rr: AtomicU64,
}

impl PoolInner {
    fn lock_state(&self) -> MutexGuard<'_, PoolState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_windows(&self) -> MutexGuard<'_, QuotaWindowBook> {
        self.windows
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn lock_window_store(&self) -> MutexGuard<'_, Option<Arc<QuotaWindowStore>>> {
        self.window_store
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Mirror one window into the durable table. A store that cannot be opened is
    /// reported, never fatal: the in-memory gate is the decision, and a pool that
    /// stopped selecting because a side table was locked out would be a worse
    /// failure than usage that is only as durable as the process.
    fn persist_window(&self, window: &QuotaWindow) {
        let Some(store) = self.lock_window_store().clone() else {
            return;
        };
        if let Err(error) = store.upsert(window) {
            tracing::warn!(
                component = "wind-router",
                event = "quota_window.persist_failed",
                quota_group = %window.group_id,
                error = %error,
                "quota window usage could not be written; selection is unaffected"
            );
        }
    }

    fn lock_audit(&self) -> MutexGuard<'_, AuditLog> {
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
                policy: Mutex::new(policy),
                windows: Mutex::new(QuotaWindowBook::default()),
                window_store: Mutex::new(None),
                state: Mutex::new(PoolState::default()),
                audit: Mutex::new(AuditLog::default()),
                notify: Arc::new(Notify::new()),
                rr: AtomicU64::new(0),
            }),
        }
    }

    pub fn policy(&self) -> QuotaPolicy {
        *self
            .inner
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Replace the quota policy for future observations (config reload). The
    /// scope identities themselves are fixed at construction: reloading never
    /// splits or merges an existing quota scope underneath a live request.
    pub fn apply_policy(&self, policy: QuotaPolicy) {
        *self
            .inner
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
        self.inner.notify.notify_waiters();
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

    /// The most recent audit events (safe identifiers only), oldest first.
    /// Truncated to [`AUDIT_CAPACITY`]; see [`Self::audit_dropped`].
    pub fn audit_events(&self) -> Vec<CredentialAuditEvent> {
        self.inner.lock_audit().events().cloned().collect()
    }

    /// Events the ring discarded: non-zero means [`Self::audit_events`] is truncated.
    pub fn audit_dropped(&self) -> u64 {
        self.inner.lock_audit().dropped()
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
        let policy = *self
            .inner
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let group_limits = group_limits(configs);
        // One pass over the windows per selection: roll every expired one and
        // snapshot the per-group facts. Rolling here is what makes expiry need no
        // restart and no background task — the clock is `now`, and the next
        // selection after the boundary is the thing that notices it.
        let (windows, rolled) = self.inner.lock_windows().view(now);
        for window in &rolled {
            self.inner.persist_window(window);
        }

        let mut waiting: Option<(Timestamp, PoolWaitReason)> = None;
        let mut quota_reset: Option<Timestamp> = None;
        let mut blocked_by_concurrency = false;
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
            // Step 2: an exhausted quota window removes the key before any state
            // is touched, so it opens no attempt, spends no attempt budget and
            // leaves no cooldown/probe state behind for a key that was never
            // dispatched to.
            let window = windows.get(&config.quota_group);
            if let Some(window) = window.filter(|window| window.exhausted) {
                record_quota_reset(&mut quota_reset, window.resets_at_utc);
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

            // Every deadline that governs this request: the model it asked for,
            // the key-wide cooldown, and the quota group it shares — for both the
            // same model and the group as a whole. Copied out (they are `Copy`)
            // so the key and group can be mutated right below.
            let model = key.models.get(model_id).copied().unwrap_or_default();
            let key_wide = key.models.get(MODEL_ANY).copied().unwrap_or_default();
            let group_model = group.models.get(model_id).copied().unwrap_or_default();
            let group_wide = group.models.get(MODEL_ANY).copied().unwrap_or_default();
            let deadlines = [
                model.until_utc,
                key_wide.until_utc,
                group_model.until_utc,
                group_wide.until_utc,
                group.cooldown_until_utc,
            ];
            if let Some(until) = active_cooldown(deadlines, now) {
                record_wait(&mut waiting, until, PoolWaitReason::Cooldown);
                continue;
            }
            // A deadline elapsed: drop it but keep `recovering`, so the first
            // dispatch after it is still the key's single half-open probe.
            for entry in key.models.values_mut() {
                if entry.until_utc.is_some_and(|deadline| now >= deadline) {
                    entry.until_utc = None;
                }
            }
            for entry in group.models.values_mut() {
                if entry.until_utc.is_some_and(|deadline| now >= deadline) {
                    entry.until_utc = None;
                }
            }
            if group.cooldown_until_utc.is_some_and(|until| now >= until) {
                // The shared cooldown elapsed: this sweep is the only path that
                // may lift a group cooldown, so it also releases the group-level
                // `recovering` flag. Otherwise a group that once saw a 429 would
                // stay half-open forever and every later dispatch would be
                // serialized behind a fresh probe lease. The key that reported
                // the 429 still holds its own `recovering` flag, so the
                // single post-cooldown probe lease is unchanged.
                group.cooldown_until_utc = None;
                group.recovering = false;
            }
            if !group.models.values().any(|entry| entry.recovering) {
                // No model in the group is still half-open, so the group is out
                // of probe state entirely. Same reasoning as the sweep above.
                group.recovering = false;
            }

            let probe = model.recovering
                || key_wide.recovering
                || group_model.recovering
                || group_wide.recovering
                || group.recovering;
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
                blocked_by_concurrency = true;
                continue;
            }
            let group_limit = group_limits
                .get(&config.quota_group)
                .copied()
                .unwrap_or(key_limit)
                .max(1);
            if group.active_in_flight >= group_limit {
                blocked_by_concurrency = true;
                continue;
            }

            candidates.push(Candidate {
                credential_id: config.credential_id.clone(),
                quota_group: config.quota_group.clone(),
                priority: config.priority,
                in_flight: key.active_in_flight,
                group_in_flight: group.active_in_flight,
                window_scarcity: window.map_or(0, |window| window.scarcity),
                probe,
            });

            // The group mirror's `recovering` is a ONE-SHOT, consumed here. It
            // means "the next dispatch of this model in this group is the single
            // half-open probe", and this candidate is that dispatch. It cannot be
            // cleared by a success — that is the Phase 1 B5 rule, a success on
            // key A must not lift what key B's 429 said about the shared quota —
            // and nothing else cleared it either, so one 429 left the model
            // probe-gated for the life of the process: every later dispatch
            // serialised behind a fresh probe lease. Only entries whose deadline
            // has already elapsed are consumed, so an entry still cooling is
            // never touched. The KEY's own `recovering` deliberately stays: it is
            // cleared by this attempt's outcome, which is attributable.
            for (id, entry) in group.models.iter_mut() {
                if entry.recovering && entry.until_utc.is_none() && id == model_id {
                    entry.recovering = false;
                }
            }
        }

        if candidates.is_empty() {
            // The quota reset is the answer only when the window is the *sole*
            // reason nothing is left: a real cooldown deadline earlier than the
            // reset, or a slot that may free up at any moment, is a better
            // answer than a window that says "2h 30m". Concurrency has no
            // deadline of its own, so it outranks the reset here — the slot it
            // waits for could be free before the window rolls.
            let quota_only = quota_reset.filter(|resets_at| {
                !blocked_by_concurrency && waiting.as_ref().is_none_or(|(next, _)| next > resets_at)
            });
            if let Some(resets_at) = quota_only {
                // There is no attempt to refuse and no attempt budget to spend on
                // trying, so the answer names the reset instant instead of a
                // retry hint the caller would poll against.
                return AcquireOutcome::Unavailable {
                    error: PoolError::QuotaExhausted { resets_at },
                };
            }
            return match waiting {
                // A real deadline always wins: it is the earliest moment a retry
                // can possibly succeed, and a concurrency skip must never pull it
                // down to `now`.
                Some((next_eligible_at_utc, reason)) => AcquireOutcome::Wait {
                    next_eligible_at_utc,
                    reason,
                },
                // Concurrency only: there is no deadline at all, so hand out the
                // bounded re-check instead of `now`. A slot release wakes the
                // waiter through `notify_handle()`; this only bounds how long a
                // lost wake-up can park the request.
                None if blocked_by_concurrency => AcquireOutcome::Wait {
                    next_eligible_at_utc: now
                        .plus_millis(CONCURRENCY_RECHECK_MS)
                        .unwrap_or_else(far_future),
                    reason: PoolWaitReason::Concurrency,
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
            model_id: model_id.to_string(),
            probe: chosen.probe,
            released: false,
        })
    }

    /// Record a rate limit (429/quota/overload) for `credential_id` when the
    /// caller does not know which model was refused. The conservative reading:
    /// the whole key *and* its quota group cool together, because keys sharing a
    /// project GCP quota are all cooling and no model can be blamed. A caller
    /// that knows the model should use [`Self::record_rate_limit_for_model`].
    pub fn record_rate_limit(
        &self,
        credential_id: &str,
        retry_after_ms: Option<u64>,
        now: Timestamp,
    ) {
        self.apply_rate_limit(credential_id, None, retry_after_ms, now);
    }

    /// Record a rate limit for `(credential_id, model_id)`: only that model is
    /// parked. A model-scoped 429 is evidence about that model — a sibling model
    /// on the same key has its own quota, and the quota group the key merely
    /// shares is left alone, or this would be a whole-key cooldown with extra
    /// steps.
    pub fn record_rate_limit_for_model(
        &self,
        credential_id: &str,
        model_id: &str,
        retry_after_ms: Option<u64>,
        now: Timestamp,
    ) {
        self.apply_rate_limit(credential_id, Some(model_id), retry_after_ms, now);
    }

    fn apply_rate_limit(
        &self,
        credential_id: &str,
        model_id: Option<&str>,
        retry_after_ms: Option<u64>,
        now: Timestamp,
    ) {
        let policy = *self
            .inner
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(quota_group) = self.inner.group_of(credential_id).map(str::to_string) else {
            return;
        };
        let until = {
            let mut state = self.inner.lock_state();
            let key = state.keys.entry(credential_id.to_string()).or_default();
            let entry = key
                .models
                .entry(model_id.unwrap_or(MODEL_ANY).to_string())
                .or_default();
            // Every consecutive rate limit on this `(key, model)` doubles the
            // wait: `base * 2^(level-1)`, clamped. The level lives in the entry,
            // so it survives the whole cooldown episode; a success resets it.
            entry.backoff_level = entry.backoff_level.saturating_add(1);
            let base = match retry_after_ms {
                Some(hint) => hint.clamp(1, policy.max_rate_limit_cooldown_ms.max(1)),
                None => policy.default_rate_limit_cooldown_ms.max(1),
            };
            let factor = 1u64.checked_shl(u32::from(entry.backoff_level - 1));
            let ceiling = BACKOFF_MAX_COOLDOWN_MS.min(policy.max_rate_limit_cooldown_ms.max(1));
            let cooldown_ms = base
                .saturating_mul(factor.unwrap_or(u64::MAX))
                .min(ceiling)
                .max(1);
            let until = now
                .plus_millis(cooldown_ms.min(i64::MAX as u64) as i64)
                .unwrap_or_else(far_future);
            entry.until_utc = Some(until);
            entry.recovering = true;
            until
        };
        // The shared quota is per (account, model), so the group's cooldown is
        // scoped the same way the key's is. A model-less rate limit says nothing
        // about which model was refused, so it takes the whole group (`*`).
        {
            let mut state = self.inner.lock_state();
            let group = state.groups.entry(quota_group.clone()).or_default();
            let slot = model_id.unwrap_or(MODEL_ANY);
            if slot == MODEL_ANY {
                group.cooldown_until_utc = Some(until);
                group.recovering = true;
            }
            let entry = group.models.entry(slot.to_string()).or_default();
            entry.backoff_level = entry.backoff_level.saturating_add(1);
            entry.until_utc = Some(until);
            entry.recovering = true;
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
        let policy = *self
            .inner
            .policy
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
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
            // A 401 is not a 429: only the quarantine moves, never the cooldowns.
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

    /// Record a successful dispatch that did not name a model: the key's
    /// whole-key cooldown is lifted, and its escalation level with it. Its quota
    /// group does not recover, and a model-scoped cooldown recorded by a caller
    /// that did know the model is not this caller's evidence to erase.
    ///
    /// Keys of one quota group share a single upstream quota, which is why
    /// [`Self::record_rate_limit`] deliberately cools the whole group. A
    /// success on key A therefore proves nothing about the 429 key B just
    /// reported, so clearing the group cooldown here would push B straight back
    /// into the request it was just refused for. The shared cooldown is lifted
    /// only by the expiry sweep in [`Self::acquire`].
    pub fn record_success(&self, credential_id: &str, now: Timestamp) {
        self.apply_success(credential_id, None, now);
    }

    /// Record a success for `(credential_id, model_id)`: clears exactly that
    /// model's cooldown and resets its backoff level. A sibling model's cooldown
    /// and the quota group's shared cooldown are untouched.
    pub fn record_success_for_model(&self, credential_id: &str, model_id: &str, now: Timestamp) {
        self.apply_success(credential_id, Some(model_id), now);
    }

    fn apply_success(&self, credential_id: &str, model_id: Option<&str>, now: Timestamp) {
        let Some(quota_group) = self.inner.group_of(credential_id).map(str::to_string) else {
            return;
        };
        {
            let mut state = self.inner.lock_state();
            if let Some(key) = state.keys.get_mut(credential_id) {
                // Dropping the entry drops its deadline, its escalation level and
                // its half-open flag together: they are one piece of state.
                key.models.remove(model_id.unwrap_or(MODEL_ANY));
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

    pub fn snapshot(&self, credential_id: &str) -> Option<CredentialSnapshot> {
        let group_name = self.inner.group_of(credential_id)?;
        let state = self.inner.lock_state();
        let key = state.keys.get(credential_id)?;
        Some(CredentialSnapshot {
            credential_id: credential_id.to_string(),
            quota_group: group_name.to_string(),
            cooldown_until_utc: key
                .models
                .values()
                .filter_map(|entry| entry.until_utc)
                .max(),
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
