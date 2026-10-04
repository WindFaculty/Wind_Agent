//! Per-model regression telemetry: latency EMA, error-rate EMA and the
//! tool-argument rejection rate, keyed by `model_id` (P3.3/P3.4/P3.5).
//!
//! Scope discipline: this module is **not** the provider health circuit breaker.
//! [`super::health`] keys its records by provider identity plus credential
//! account ([`super::provider_health_key`]) because a rate limit says something
//! about the *account*, not the model. A model profile answers a different
//! question — "is this specific model getting slower, flakier, or worse at
//! emitting valid tool arguments?" — so it is keyed by `model_id` and kept in a
//! separate store. Two providers serving the same model id share one profile;
//! one provider serving three models keeps three.
//!
//! # Zero versus empty (P3.5)
//!
//! Every rate here is an [`Option<f64>`] and never a bare `f64` defaulting to
//! zero. `None` means *no sample was ever collected*; `Some(0.0)` means *samples
//! were collected and the measured value is zero*. Those are different claims
//! about the world and the type keeps them apart, so no caller can render
//! "0% tool-arg errors" for a model that was never exercised.
//!
//! Three separate gates exist because three separate populations exist:
//!
//! | Reader | `None` until | Gate field |
//! |---|---|---|
//! | [`ModelProfileTracker::latency_ema`] | one call carried a measured latency | `latency_samples` |
//! | [`ModelProfileTracker::error_rate_ema`] | one call produced a verdict | `sample_count` |
//! | [`ModelProfileTracker::invalid_tool_arg_rate`] | one call reached tool emission | `tool_call_samples` |
//!
//! `latency_ema` stays `None` even after ten calls if every one of them passed
//! `latency_ms: None`. Substituting `Some(0)` for "not measured" would be
//! fabricated data, so the type refuses it.
//!
//! # Tool-argument rejections (P3.4)
//!
//! `invalid_tool_arg_rate` counts only calls whose tool arguments the runtime
//! actually rejected *as malformed* — the schema/shape faults. Policy denials,
//! sandbox unavailability, missing files, timeouts and every other failure are
//! [`ModelOutcome::Failure`] and land in the error-rate EMA instead. Folding
//! them in here would make this number meaningless, because a hardened sandbox
//! denies more tools than any model writes badly.
//!
//! # Sampling
//!
//! A sample exists only because [`ModelProfileTracker::record`] was called, so
//! the caller owns the "is this a real measurement" decision: call `record` once
//! per model call that produced a parseable verdict, and never for a call that
//! died before a verdict existed.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

/// Smoothing factor for the exponential moving averages, in `(0, 1]`.
///
/// `1.0` makes the average the latest sample (no smoothing); small values make
/// it slow-moving. Configured here rather than hardcoded so a deployment can
/// trade responsiveness against noise without a code change — mirroring how
/// [`super::HealthPolicy`] carries the circuit-breaker knobs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ProfilePolicy {
    /// Weight given to the newest sample. See the type docs for the range.
    pub alpha: f64,
}

impl ProfilePolicy {
    /// Weight used when a configured alpha cannot be honored (non-finite or
    /// non-positive). Fail closed: a frozen average would read as a real
    /// measurement of a model that was never re-observed.
    pub const FALLBACK_ALPHA: f64 = 0.2;

    /// Alpha actually used by the tracker.
    ///
    /// A value above `1.0` is clamped rather than discarded: `1.0` is the
    /// well-defined "the newest sample is the whole average" reading, so an
    /// over-large factor degrades to no smoothing instead of silently applying
    /// heavy smoothing to a caller who asked for responsiveness. A non-positive
    /// or non-finite value is discarded — it would freeze the average or
    /// poison it with `NaN`, and a frozen average reads as a real measurement
    /// of a model that was never re-observed.
    pub fn effective_alpha(self) -> f64 {
        if self.alpha.is_finite() && self.alpha > 0.0 {
            self.alpha.min(1.0)
        } else {
            Self::FALLBACK_ALPHA
        }
    }
}

impl Default for ProfilePolicy {
    fn default() -> Self {
        Self { alpha: 0.2 }
    }
}

/// How one model call ended, as the only fact the tool-argument rate is
/// allowed to branch on.
///
/// The `tool_args_invalid` flag means "a tool call in this response was
/// rejected by the tool runtime because its arguments were malformed". It is
/// deliberately a field on the success arm rather than a third outcome: a
/// rejected argument is still a delivered model response, and folding it into
/// [`ModelOutcome::Failure`] would double-count it in the error-rate EMA.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelOutcome {
    /// The model produced a usable response.
    Success {
        /// True only for an argument-shape fault (schema violation, arguments
        /// not a JSON object). False for every other rejection — policy denial,
        /// sandbox unavailable, missing file, timeout — because none of those
        /// say anything about how well the model writes tool arguments.
        tool_args_invalid: bool,
    },
    /// The call failed. Contributes to the error rate and to latency when
    /// measured; never contributes a tool-argument sample.
    Failure,
}

/// Accumulated state for one `model_id`.
///
/// Deliberately **not** `Copy`: the exponential averages are mutable state, and
/// handing out copies of a partially updated record is how a smoothed average
/// silently stops being the one the tracker will persist. Clone the record out
/// of the store, mutate the clone, store it back.
///
/// Every `Option` field here is a real "never observed" marker; none of them
/// ever holds a zero standing in for missing data.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileRecord {
    /// Smoothing weight this record was last advanced with.
    pub alpha: f64,
    /// Exponential moving average of call latency in milliseconds.
    pub latency_ema_ms: Option<f64>,
    /// Number of calls whose latency was actually measured.
    pub latency_samples: u64,
    /// Exponential moving average of the failure ratio.
    pub error_rate_ema: Option<f64>,
    /// Calls that produced a verdict, successful or not. The denominator of
    /// `error_rate_ema`.
    pub sample_count: u64,
    /// Calls that reached tool emission, i.e. could have produced an argument
    /// rejection. The denominator of `invalid_tool_arg_rate`.
    pub tool_call_samples: u64,
    /// Calls whose tool arguments were rejected as malformed. The numerator of
    /// `invalid_tool_arg_rate`; never exceeds `tool_call_samples`.
    pub invalid_tool_arg_calls: u64,
    /// First and last observation in Unix milliseconds, for staleness checks
    /// after a restart.
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
}

impl ProfileRecord {
    fn new(now_ms: u64, alpha: f64) -> Self {
        Self {
            alpha,
            latency_ema_ms: None,
            latency_samples: 0,
            error_rate_ema: None,
            sample_count: 0,
            tool_call_samples: 0,
            invalid_tool_arg_calls: 0,
            first_seen_ms: now_ms,
            last_seen_ms: now_ms,
        }
    }

    /// Latency average, or `None` when no call ever carried a measurement.
    pub fn latency_ema_ms(&self) -> Option<f64> {
        self.latency_ema_ms.filter(|_| self.latency_samples > 0)
    }

    /// Failure ratio, or `None` when no call produced a verdict.
    pub fn error_rate_ema(&self) -> Option<f64> {
        self.error_rate_ema.filter(|_| self.sample_count > 0)
    }

    /// Tool-argument rejection ratio, or `None` when no call reached tool
    /// emission.
    pub fn invalid_tool_arg_rate(&self) -> Option<f64> {
        if self.tool_call_samples == 0 {
            return None;
        }
        Some(self.invalid_tool_arg_calls as f64 / self.tool_call_samples as f64)
    }
}

/// Persistence for per-model profile records.
///
/// Mirrors [`super::ProviderHealthStore`] deliberately, including the atomicity
/// contract on [`ProfileStore::update`]: two workers must not both read the same
/// pre-update average and each write back a value computed from it, which would
/// lose one of the two samples.
pub trait ProfileStore: Send + Sync + std::fmt::Debug {
    fn load(&self, model_id: &str) -> Option<ProfileRecord>;
    fn store(&self, model_id: &str, record: &ProfileRecord);
    fn remove(&self, model_id: &str);
    fn keys(&self) -> Vec<String>;

    /// Read-modify-write one record. The closure returns the replacement, or
    /// `None` to delete the key.
    fn update(
        &self,
        model_id: &str,
        apply: &mut dyn FnMut(Option<&ProfileRecord>) -> Option<ProfileRecord>,
    ) -> Option<ProfileRecord> {
        let current = self.load(model_id);
        match apply(current.as_ref()) {
            Some(record) => {
                self.store(model_id, &record);
                Some(record)
            }
            None => {
                self.remove(model_id);
                None
            }
        }
    }
}

/// Process-local store; the default when no shared store is injected.
#[derive(Debug, Default)]
pub struct InMemoryProfileStore {
    entries: Mutex<BTreeMap<String, ProfileRecord>>,
}

impl InMemoryProfileStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, ProfileRecord>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl ProfileStore for InMemoryProfileStore {
    fn load(&self, model_id: &str) -> Option<ProfileRecord> {
        self.lock().get(model_id).cloned()
    }

    fn store(&self, model_id: &str, record: &ProfileRecord) {
        self.lock().insert(model_id.to_string(), record.clone());
    }

    fn remove(&self, model_id: &str) {
        self.lock().remove(model_id);
    }

    fn keys(&self) -> Vec<String> {
        self.lock().keys().cloned().collect()
    }

    fn update(
        &self,
        model_id: &str,
        apply: &mut dyn FnMut(Option<&ProfileRecord>) -> Option<ProfileRecord>,
    ) -> Option<ProfileRecord> {
        let mut entries = self.lock();
        let next = apply(entries.get(model_id));
        match next {
            Some(record) => {
                // Cloned, not moved: the caller receives this record back and
                // the map needs its own copy. `ProfileRecord` is deliberately
                // not `Copy`, so this aliasing is caught here rather than
                // silently handing out two owners of one smoothed average.
                entries.insert(model_id.to_string(), record.clone());
                Some(record)
            }
            None => {
                entries.remove(model_id);
                None
            }
        }
    }
}

/// Persistable view of one model's regression profile.
///
/// Every rate is an [`Option`] so the `None`/`0.0` distinction survives
/// serialization: a row written for a model with one successful call carries
/// `Some(0.0)`, and a row for a model with no samples carries `None`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProfileSnapshot {
    pub model_id: String,
    pub latency_ema: Option<f64>,
    pub error_rate_ema: Option<f64>,
    pub invalid_tool_arg_rate: Option<f64>,
    pub sample_count: u64,
}

impl ProfileSnapshot {
    /// Snapshots that have never observed a call.
    pub fn is_unmeasured(&self) -> bool {
        self.sample_count == 0
    }
}

/// Per-model regression tracker, shared through a [`ProfileStore`].
#[derive(Debug, Clone)]
pub struct ModelProfileTracker {
    policy: ProfilePolicy,
    store: Arc<dyn ProfileStore>,
}

impl ModelProfileTracker {
    /// Process-local tracker: state is shared by every worker in this process,
    /// not across processes.
    pub fn new(policy: ProfilePolicy) -> Self {
        Self::with_store(policy, Arc::new(InMemoryProfileStore::new()))
    }

    /// Tracker over a shared store, so smoothing survives a restart and is
    /// visible to every worker reading it.
    pub fn with_store(policy: ProfilePolicy, store: Arc<dyn ProfileStore>) -> Self {
        Self { policy, store }
    }

    pub fn policy(&self) -> &ProfilePolicy {
        &self.policy
    }

    pub fn store(&self) -> &Arc<dyn ProfileStore> {
        &self.store
    }

    /// Fold one model call into its profile.
    ///
    /// `latency_ms` is `None` when latency could not actually be measured; that
    /// call still counts as a sample for the error rate, but it must never
    /// contribute `0` to the latency average.
    ///
    /// Returns `true` when this call created the model's first record, so a
    /// caller can announce a new profile once instead of on every call.
    pub fn record(
        &self,
        model_id: &str,
        outcome: ModelOutcome,
        latency_ms: Option<u64>,
        now_ms: u64,
    ) -> bool {
        let alpha = self.policy.effective_alpha();
        let mut created = false;
        self.store.update(model_id, &mut |current| {
            let mut record = match current {
                Some(record) => record.clone(),
                None => {
                    created = true;
                    ProfileRecord::new(now_ms, alpha)
                }
            };
            if record.first_seen_ms == 0 || now_ms < record.first_seen_ms {
                record.first_seen_ms = now_ms;
            }
            record.last_seen_ms = now_ms;
            record.alpha = alpha;

            // A verdict exists, so this call is a sample of the error rate.
            let failed = matches!(outcome, ModelOutcome::Failure);
            record.error_rate_ema = Some(ema(
                alpha,
                record.error_rate_ema,
                if failed { 1.0 } else { 0.0 },
            ));
            record.sample_count = record.sample_count.saturating_add(1);

            // Only tool emission can produce an argument rejection, so the
            // tool-argument denominator counts successful calls alone. A failed
            // call emitted no arguments and would otherwise dilute the rate.
            if let ModelOutcome::Success { tool_args_invalid } = outcome {
                record.tool_call_samples = record.tool_call_samples.saturating_add(1);
                if tool_args_invalid {
                    record.invalid_tool_arg_calls = record.invalid_tool_arg_calls.saturating_add(1);
                }
            }

            // Latency advances only for a measured call.
            if let Some(latency) = latency_ms {
                let sample = latency as f64;
                record.latency_ema_ms = Some(ema(alpha, record.latency_ema_ms, sample));
                record.latency_samples = record.latency_samples.saturating_add(1);
            }

            Some(record)
        });
        created
    }

    /// Smoothed latency in milliseconds; `None` until a call carried a
    /// measurement.
    pub fn latency_ema(&self, model_id: &str) -> Option<f64> {
        self.store.load(model_id)?.latency_ema_ms()
    }

    /// Smoothed failure ratio; `None` until a call produced a verdict.
    pub fn error_rate_ema(&self, model_id: &str) -> Option<f64> {
        self.store.load(model_id)?.error_rate_ema()
    }

    /// Smoothed tool-argument rejection ratio; `None` until a call reached tool
    /// emission. Deliberately computed as a cumulative ratio rather than an EMA
    /// so a single early malformed call cannot decay into invisibility.
    pub fn invalid_tool_arg_rate(&self, model_id: &str) -> Option<f64> {
        self.store.load(model_id)?.invalid_tool_arg_rate()
    }

    /// Calls that produced a verdict for this model.
    pub fn sample_count(&self, model_id: &str) -> u64 {
        self.store
            .load(model_id)
            .map_or(0, |record| record.sample_count)
    }

    /// Calls whose latency was actually measured.
    pub fn latency_sample_count(&self, model_id: &str) -> u64 {
        self.store
            .load(model_id)
            .map_or(0, |record| record.latency_samples)
    }

    /// Snapshot for one model, or `None` when the model was never observed.
    pub fn snapshot(&self, model_id: &str) -> Option<ProfileSnapshot> {
        let record = self.store.load(model_id)?;
        Some(ProfileSnapshot {
            model_id: model_id.to_string(),
            latency_ema: record.latency_ema_ms(),
            error_rate_ema: record.error_rate_ema(),
            invalid_tool_arg_rate: record.invalid_tool_arg_rate(),
            sample_count: record.sample_count,
        })
    }

    /// Snapshots for every observed model, in deterministic `model_id` order.
    pub fn snapshots(&self) -> Vec<ProfileSnapshot> {
        self.store
            .keys()
            .iter()
            .filter_map(|model_id| self.snapshot(model_id))
            .collect()
    }
}

/// One exponential-average step.
///
/// The first sample seeds the average rather than being weighted against a
/// zero baseline: after a single measurement the average must read back exactly
/// that measurement, not `alpha` of it.
fn ema(alpha: f64, previous: Option<f64>, sample: f64) -> f64 {
    match previous {
        None => sample,
        Some(previous) => alpha * sample + (1.0 - alpha) * previous,
    }
}
