//! Per-model regression telemetry: latency EMA, error-rate EMA and the
//! tool-argument rejection rate (P3.3/P3.4/P3.5).
//!
//! Scope discipline: this module is **not** the provider health circuit breaker.
//! [`super::health`] keys its records by provider identity plus credential
//! account ([`super::provider_health_key`]) because a rate limit says something
//! about the *account*, not the model. A model profile answers a different
//! question — "is this specific model getting slower, flakier, or worse at
//! emitting valid tool arguments?" — so it is kept in a separate store.
//!
//! # Two keying modes (P3.4)
//!
//! `model_id` alone is **not** a sufficient identity. The same model id served
//! by two providers, pinned to two revisions, reached through two endpoints, or
//! driven by two agent/tool-schema versions is two different populations, and
//! pooling them produces a number that looks measured while describing no real
//! model. [`SampleIdentity`] is therefore the full key:
//!
//! | Component | Notes |
//! |---|---|
//! | `provider` | who served the call |
//! | `model_id` | which model |
//! | `model_revision` | [`UNKNOWN_REVISION`] when the provider did not report one — never inferred |
//! | `endpoint_profile` | the endpoint/profile the call went through |
//! | `agent_version` | the agent build that issued it |
//! | `tool_schema_version` | the tool contract it was issued under |
//! | `time_window` | observation bucket; `None` = unbounded record |
//!
//! The identity-keyed path ([`ModelProfileTracker::record_identified`]) and the
//! legacy `model_id` path ([`ModelProfileTracker::record`]) are both kept, and
//! they do **not** alias: identity keys carry a reserved prefix and are stored
//! under their encoded form, so a legacy bare `model_id` and an identity record
//! are two separate rows even when the strings look related.
//!
//! # Sample confidence (P3.4)
//!
//! Every derived number is reported with the sample count behind it, the
//! confidence that count earns against a configured floor, and — for rates and
//! latency — a **conservative** value to defer to when the confidence is not
//! [`StatsConfidence::High`]. See [`MetricReading`] and [`ConfidencePolicy`].
//! The floors and the staleness bound live in [`ConfidencePolicy`], not in this
//! code, so a deployment tunes them without a source change.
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
//! The `u64` accessors ([`ModelProfileTracker::sample_count`] and friends)
//! predate that discipline and do collapse "never observed" into `0`. They are
//! kept because their signature is load-bearing for callers that only branch on
//! "is there anything here". New code that must tell the two apart should read
//! [`ModelProfileTracker::reading`], whose `samples` field is always a real
//! count, or [`ModelProfileTracker::observed_sample_count`], which returns
//! `None` for a key the store has never held.
//!
//! # Tool-argument rejections (P3.5)
//!
//! `invalid_tool_arg_rate` counts only calls whose tool arguments the runtime
//! actually rejected *as malformed* — the schema/shape faults. Policy denials,
//! sandbox unavailability, missing files, timeouts and every other failure are
//! [`ModelOutcome::Failure`] and land in the error-rate EMA instead. Folding
//! them in here would make this number meaningless, because a hardened sandbox
//! denies more tools than any model writes badly.
//!
//! The denominator is **eligible emissions, not responses** (P3.5). A response
//! that contained no tool call at all is not evidence that the model writes
//! valid arguments, and counting it as such dilutes the rate toward zero —
//! the same fabrication the `Option` discipline exists to prevent. The caller
//! therefore states what it observed, and the two facts are kept apart: the
//! [`ToolEmission`] decides the denominator, the [`ModelOutcome`] decides the
//! numerator.
//!
//! | Observed | Denominator | Numerator |
//! |---|---|---|
//! | no tool call in the response | not incremented | not incremented |
//! | tool call, arguments well-formed | incremented | not incremented |
//! | tool call, arguments malformed | incremented | incremented |
//! | tool call denied by policy / sandbox / missing file / timeout | incremented | not incremented |
//! | call failed before any response | not incremented | not incremented |
//!
//! A policy denial sits in the denominator on purpose: the emission was real
//! and the runtime did judge it, so dropping it would hide the very traffic a
//! hardened sandbox produces. What it must never do is enter the *numerator* —
//! that is what "policy deny separated from malformed arg" means.
//!
//! [`ModelProfileTracker::record`] predates this and *infers* emission from a
//! delivered success (see [`ToolEmission::inferred_from`]). That inference is
//! the very defect P3.5 names, so it is confined to the legacy entry point and
//! documented as such; new wiring must call
//! [`ModelProfileTracker::record_observation`].
//!
//! # Sampling
//!
//! A sample exists only because a `record*` method was called, so the caller
//! owns the "is this a real measurement" decision: record once per model call
//! that produced a parseable verdict, and never for a call that died before a
//! verdict existed.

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

/// Placeholder written into [`SampleIdentity::model_revision`] when the
/// provider did not report a revision.
///
/// Deliberately a literal string rather than an [`Option`]: a store that keys on
/// identity must still group every un-revisioned observation of the same model
/// into one row, and `Option` would either split them across two keys or push
/// the "no revision" decision onto every caller. Nothing ever infers a revision
/// from a model id — an unpinned `latest` alias genuinely does not have one, and
/// guessing a date from a model name would silently pin a moving target.
pub const UNKNOWN_REVISION: &str = "UNKNOWN";

/// Reserved prefix on every identity-encoded store key.
///
/// Keeps the identity rows from ever aliasing a legacy bare `model_id` row: a
/// `model_id` string that happens to contain `/` or `|` still cannot match the
/// prefix, so the two populations cannot collide in one `BTreeMap`.
const IDENTITY_KEY_PREFIX: &str = "profile-identity/v1";

/// Full identity of the population a sample belongs to (P3.4).
///
/// Two requests that differ in **any** component are two different populations
/// and never share a record. This is the difference between a number that
/// describes a model and a number that averages unrelated traffic into
/// something that looks measured.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SampleIdentity {
    /// Who served the call.
    pub provider: String,
    /// Which model was called.
    pub model_id: String,
    /// Revision pinned by the provider, or [`UNKNOWN_REVISION`].
    pub model_revision: String,
    /// Endpoint / provider profile the call was routed through.
    pub endpoint_profile: String,
    /// Agent build that issued the call.
    pub agent_version: String,
    /// Tool schema (contract) version in force for the call.
    pub tool_schema_version: String,
    /// Length in milliseconds of the observation window this row buckets into,
    /// or [`None`] for an unbounded record.
    ///
    /// `None` is a statement about the *bucket*, not a missing measurement: it
    /// says "every observation since this record was created lives here". It
    /// never stands in for an unknown duration — a caller that wants a window
    /// supplies a number, and a caller that does not wants an unbounded row.
    pub time_window_ms: Option<u64>,
}

impl SampleIdentity {
    /// Identity with only the two mandatory components set; revision starts as
    /// [`UNKNOWN_REVISION`] and the window as unbounded.
    pub fn new(provider: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model_id: model_id.into(),
            model_revision: UNKNOWN_REVISION.to_string(),
            endpoint_profile: String::new(),
            agent_version: String::new(),
            tool_schema_version: String::new(),
            time_window_ms: None,
        }
    }

    /// Pin a revision. `None` — and an empty string, which is not a revision
    /// either — leaves the field at [`UNKNOWN_REVISION`] rather than storing a
    /// value that would read as a real pin.
    pub fn with_revision(mut self, revision: Option<&str>) -> Self {
        self.model_revision = match revision {
            Some(value) if !value.is_empty() => value.to_string(),
            _ => UNKNOWN_REVISION.to_string(),
        };
        self
    }

    pub fn with_endpoint_profile(mut self, endpoint_profile: impl Into<String>) -> Self {
        self.endpoint_profile = endpoint_profile.into();
        self
    }

    pub fn with_agent_version(mut self, agent_version: impl Into<String>) -> Self {
        self.agent_version = agent_version.into();
        self
    }

    pub fn with_tool_schema_version(mut self, tool_schema_version: impl Into<String>) -> Self {
        self.tool_schema_version = tool_schema_version.into();
        self
    }

    /// Bucket observations into windows of `window_ms`. `None` keeps the record
    /// unbounded.
    pub fn with_time_window_ms(mut self, window_ms: Option<u64>) -> Self {
        self.time_window_ms = window_ms;
        self
    }

    /// Whether the revision was reported or defaulted to [`UNKNOWN_REVISION`].
    pub fn revision_is_unknown(&self) -> bool {
        self.model_revision == UNKNOWN_REVISION
    }

    /// Stable, reversible store key.
    ///
    /// Component values are escaped rather than joined raw, so an identity
    /// containing the separator still round-trips through
    /// [`SampleIdentity::from_storage_key`] instead of decoding into a
    /// different identity that shares its key.
    pub fn storage_key(&self) -> String {
        let window = match self.time_window_ms {
            Some(ms) => ms.to_string(),
            None => "unbounded".to_string(),
        };
        format!(
            "{IDENTITY_KEY_PREFIX}|{}|{}|{}|{}|{}|{}|{}",
            escape_key_component(&self.provider),
            escape_key_component(&self.model_id),
            escape_key_component(&self.model_revision),
            escape_key_component(&self.endpoint_profile),
            escape_key_component(&self.agent_version),
            escape_key_component(&self.tool_schema_version),
            escape_key_component(&window),
        )
    }

    /// Recover an identity from [`SampleIdentity::storage_key`]. `None` when the
    /// key is a legacy bare `model_id` or is otherwise not an identity key.
    pub fn from_storage_key(key: &str) -> Option<Self> {
        let body = key.strip_prefix(IDENTITY_KEY_PREFIX)?.strip_prefix('|')?;
        let mut parts = split_key_components(body).into_iter();
        let mut next = || parts.next();
        let (
            Some(provider),
            Some(model_id),
            Some(revision),
            Some(endpoint),
            Some(agent),
            Some(tool_schema),
            Some(window),
            None,
        ) = (
            next(),
            next(),
            next(),
            next(),
            next(),
            next(),
            next(),
            next(),
        )
        else {
            return None;
        };
        // A window this module did not write is rejected outright rather than
        // coerced: falling back to `None` would turn a corrupted window into an
        // unbounded record and silently merge two buckets.
        let time_window_ms = match window.as_str() {
            "unbounded" => None,
            other => Some(other.parse().ok()?),
        };
        Some(Self {
            provider,
            model_id,
            model_revision: revision,
            endpoint_profile: endpoint,
            agent_version: agent,
            tool_schema_version: tool_schema,
            time_window_ms,
        })
    }
}

/// Escape the two characters that would otherwise be able to forge a key
/// boundary.
fn escape_key_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '|' => out.push_str("\\p"),
            other => out.push(other),
        }
    }
    out
}

/// Split an encoded body on unescaped `|`, unescaping each component exactly
/// once.
///
/// Splitting and unescaping share one pass on purpose: unescaping twice would
/// collapse an escaped backslash pair back into one, so a provider literally
/// named `a\\b` would decode to `a\b` and land on the key of a different
/// provider. Only reachable for keys this module did not write, a malformed
/// escape is passed through verbatim rather than silently repaired.
fn split_key_components(body: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut chars = body.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.peek() {
                Some('\\') => {
                    chars.next();
                    current.push('\\');
                }
                Some('p') => {
                    chars.next();
                    current.push('|');
                }
                _ => current.push('\\'),
            },
            '|' => parts.push(std::mem::take(&mut current)),
            other => current.push(other),
        }
    }
    parts.push(current);
    parts
}

/// Floors and bounds that decide how much trust a sample count has earned
/// (P3.4).
///
/// These live in config rather than in the accumulator so a deployment can move
/// them without a source change, mirroring how [`super::HealthPolicy`] carries
/// the circuit-breaker knobs. Nothing in this module compares against a literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ConfidencePolicy {
    /// Samples a metric needs before its reading stops being
    /// [`StatsConfidence::Low`].
    pub min_samples_low: u64,
    /// Samples a metric needs before its reading reaches
    /// [`StatsConfidence::High`].
    pub min_samples_high: u64,
    /// `now_ms - last_seen_ms` above which a reading is stale.
    pub stale_after_ms: u64,
    /// Latency a [`MetricReading::conservative`] defers to when the latency
    /// sample is thin or stale. A rate defers to `1.0` instead; see
    /// [`MetricReading`].
    pub pessimistic_latency_ms: u64,
}

impl Default for ConfidencePolicy {
    fn default() -> Self {
        Self {
            min_samples_low: 5,
            min_samples_high: 20,
            stale_after_ms: 3_600_000,
            pessimistic_latency_ms: 60_000,
        }
    }
}

impl ConfidencePolicy {
    /// High-confidence floor, normalized against the low floor.
    ///
    /// A config that sets `min_samples_high` below `min_samples_low` would make
    /// the two thresholds unreachable in that order, so the high floor is lifted
    /// to the low one instead of the low one being dropped — the reading stays
    /// pessimistic rather than being promoted on a small `n`.
    pub fn effective_min_samples_high(self) -> u64 {
        self.min_samples_high.max(self.min_samples_low)
    }

    /// Whether a record last seen at `last_seen_ms` has gone stale at `now_ms`.
    pub fn is_stale(self, last_seen_ms: u64, now_ms: u64) -> bool {
        now_ms.saturating_sub(last_seen_ms) > self.stale_after_ms
    }

    /// Confidence earned by `samples` observations.
    ///
    /// `min_samples_low` is the floor for leaving `Low`; `min_samples_high` is
    /// the floor for reaching `High`. Clearing a floor counts as clearing it, so
    /// a sample count sitting exactly on the low floor is no longer `Low`.
    ///
    /// When the two floors collapse onto each other the `Medium` band is empty
    /// and a reading steps straight from `Low` to `High`; see
    /// [`Self::effective_min_samples_high`].
    pub fn level(self, samples: u64) -> StatsConfidence {
        if samples < self.min_samples_low {
            StatsConfidence::Low
        } else if samples < self.effective_min_samples_high() {
            StatsConfidence::Medium
        } else {
            StatsConfidence::High
        }
    }
}

/// How much a derived number can be trusted (P3.4).
///
/// Ordered from least to most trusted; [`StatsConfidence::Low`] is the floor and
/// is also what a never-observed metric reads as. Absence itself is *not* encoded
/// here — it stays in [`MetricReading::value`] and
/// [`MetricReading::conservative`], which are `None`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatsConfidence {
    /// Below `min_samples_low`, or backed by a stale record.
    Low,
    /// Above the low floor, below the high one.
    Medium,
    /// At or above the high floor, on a record that is not stale.
    High,
}

impl StatsConfidence {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

/// One derived metric together with the sample count behind it (P3.4).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct MetricReading {
    /// The measured value, or [`None`] when no sample exists at all. A
    /// `Some(0.0)` here is a real measured zero; a `None` is a real absence.
    pub value: Option<f64>,
    /// Observations behind `value` — the denominator the rate was drawn from,
    /// not the count of every observation the record has seen.
    pub samples: u64,
    /// What `samples` earns against [`ConfidencePolicy`].
    pub confidence: StatsConfidence,
    /// Whether the underlying record is older than
    /// [`ConfidencePolicy::stale_after_ms`].
    pub stale: bool,
    /// The value a decision should use when `confidence` is not
    /// [`StatsConfidence::High`].
    ///
    /// A rate defers to `1.0` — every observed call was bad. Latency defers to
    /// [`ConfidencePolicy::pessimistic_latency_ms`]. Both are pessimistic on
    /// purpose: the cheap mistake on a thin sample is to trust a flattering
    /// average, and the failure mode of trusting one is routing to a model whose
    /// faults have barely been observed.
    ///
    /// [`None`] when `samples` is zero. With no observation there is nothing to
    /// be pessimistic *about*, and filling this field with a bound would be the
    /// same fabrication as filling `value` with `0.0`.
    pub conservative: Option<f64>,
}

impl MetricReading {
    /// The reading for a key the store has never held.
    pub const fn unobserved() -> Self {
        Self {
            value: None,
            samples: 0,
            confidence: StatsConfidence::Low,
            stale: false,
            conservative: None,
        }
    }

    /// `value`, but only when the sample count earned
    /// [`StatsConfidence::High`] on a fresh record. `None` otherwise — including
    /// `None` for a genuinely missing measurement, so a caller cannot tell a
    /// withheld number from an absent one.
    pub fn trusted_value(&self) -> Option<f64> {
        match self.confidence {
            StatsConfidence::High if !self.stale => self.value,
            _ => None,
        }
    }

    /// The number to act on: `trusted_value` when it is available, otherwise the
    /// conservative bound, otherwise nothing.
    pub fn decision_value(&self) -> Option<f64> {
        self.trusted_value().or(self.conservative)
    }
}

/// Which derived metric a [`MetricReading`] describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProfileMetric {
    Latency,
    ErrorRate,
    InvalidToolArgRate,
}

/// What the runtime actually observed in a response with respect to tool calls
/// (P3.5).
///
/// This exists because "a response was delivered" is not "a tool call was
/// emitted". A chat turn that answers in prose delivers a response, produces no
/// arguments, and says nothing whatsoever about how well the model writes tool
/// arguments — counting it in the denominator turns the rate into a measure of
/// how often the agent happened to want a tool.
///
/// Deliberately carries no "were the arguments malformed" flag. That fact
/// already lives on [`ModelOutcome::Success::tool_args_invalid`], and a second
/// copy here would let the same observation be recorded two different ways in
/// one call. Emission decides the denominator; the outcome decides the
/// numerator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolEmission {
    /// No tool call in the response. Not eligible for the denominator.
    NoToolCall,
    /// At least one tool call was emitted, so the runtime actually got as far
    /// as judging its arguments. Eligible for the denominator whether or not
    /// the arguments then passed — a policy denial is an emission that was not
    /// an argument fault.
    ToolCallEmitted,
}

impl ToolEmission {
    /// The emission an older, emission-blind caller would have implied.
    ///
    /// Reproduces the pre-P3.5 behaviour exactly so
    /// [`ModelProfileTracker::record`] keeps its documented semantics: a
    /// delivered success counts as an eligible emission. This is the inference
    /// P3.5 names as a defect, which is why it is confined to that one entry
    /// point rather than being the default of the observation API.
    pub const fn inferred_from(outcome: ModelOutcome) -> Self {
        match outcome {
            ModelOutcome::Success { .. } => Self::ToolCallEmitted,
            ModelOutcome::Failure => Self::NoToolCall,
        }
    }
}

/// Everything one model call contributed to a record.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelObservation {
    /// Did the call produce a verdict.
    pub outcome: ModelOutcome,
    /// What the response actually contained with respect to tool calls.
    pub emission: ToolEmission,
    /// `None` when latency could not be measured. It never becomes `0`.
    pub latency_ms: Option<u64>,
    /// Observation instant, Unix milliseconds.
    pub now_ms: u64,
}

impl ModelObservation {
    /// An observation with emission stated explicitly.
    pub fn new(
        outcome: ModelOutcome,
        emission: ToolEmission,
        latency_ms: Option<u64>,
        now_ms: u64,
    ) -> Self {
        Self {
            outcome,
            emission,
            latency_ms,
            now_ms,
        }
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

/// Accumulated state for one storage key.
///
/// The key is a bare `model_id` on the legacy path and an encoded
/// [`SampleIdentity`] on the identity path (P3.4); the record itself does not
/// know which, because the two are the same accumulated shape over different
/// populations.
///
/// Deliberately **not** `Copy`: the exponential averages are mutable state, and
/// handing out copies of a partially updated record is how a smoothed average
/// silently stops being the one the tracker will persist. Clone the record out
/// of the store, mutate the clone, store it back.
///
/// Every `Option` field here is a real "never observed" marker; none of them
/// ever holds a zero standing in for missing data. The `u64` counters, by
/// contrast, are real counts of things that happened — they read `0` because
/// nothing happened yet, not because the measurement is missing.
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
    /// Calls that actually emitted a tool call, i.e. could have produced an
    /// argument rejection. The denominator of `invalid_tool_arg_rate`.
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

/// Identity + confidence view of one identity record (P3.4).
///
/// Kept separate from [`ProfileSnapshot`] rather than extending it: the latter's
/// fields are public and it is constructed by callers, so adding identity and
/// per-metric confidence to it would break every construction site. This type is
/// additive — the legacy snapshot keeps its exact shape.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct IdentitySnapshot {
    /// The population this record describes.
    pub identity: SampleIdentity,
    /// Smoothing weight the record was last advanced with.
    pub alpha: f64,
    /// Calls that produced a verdict for this identity.
    pub sample_count: u64,
    pub first_seen_ms: u64,
    pub last_seen_ms: u64,
    pub latency: MetricReading,
    pub error_rate: MetricReading,
    pub invalid_tool_arg_rate: MetricReading,
    /// Worst confidence of the three metrics — the grade for the record as a
    /// whole.
    ///
    /// Taken as the minimum rather than the average: a model with a thousand
    /// clean latency samples and three tool-argument samples is not a
    /// well-characterized model, and averaging the two grades would let the
    /// thousand speak for the three.
    pub overall_confidence: StatsConfidence,
}

impl IdentitySnapshot {
    /// Whether the revision behind this record was actually reported.
    pub fn revision_is_unknown(&self) -> bool {
        self.identity.revision_is_unknown()
    }
}

/// Per-model regression tracker, shared through a [`ProfileStore`].
#[derive(Debug, Clone)]
pub struct ModelProfileTracker {
    policy: ProfilePolicy,
    confidence: ConfidencePolicy,
    store: Arc<dyn ProfileStore>,
}

impl ModelProfileTracker {
    /// Process-local tracker: state is shared by every worker in this process,
    /// not across processes.
    ///
    /// Uses [`ConfidencePolicy::default`] for the sample-confidence floors.
    pub fn new(policy: ProfilePolicy) -> Self {
        Self::with_store(policy, Arc::new(InMemoryProfileStore::new()))
    }

    /// Tracker over a shared store, so smoothing survives a restart and is
    /// visible to every worker reading it.
    ///
    /// Uses [`ConfidencePolicy::default`] for the sample-confidence floors.
    pub fn with_store(policy: ProfilePolicy, store: Arc<dyn ProfileStore>) -> Self {
        Self::with_store_and_confidence(policy, ConfidencePolicy::default(), store)
    }

    /// Process-local tracker with explicit sample-confidence floors (P3.4).
    pub fn new_with_confidence(policy: ProfilePolicy, confidence: ConfidencePolicy) -> Self {
        Self::with_store_and_confidence(policy, confidence, Arc::new(InMemoryProfileStore::new()))
    }

    /// Tracker over a shared store with explicit sample-confidence floors.
    ///
    /// A separate constructor rather than new fields on [`ProfilePolicy`]: that
    /// struct is constructed with a literal elsewhere, so growing it would break
    /// every such call site, and the confidence floors are a separate decision
    /// from the smoothing factor.
    pub fn with_store_and_confidence(
        policy: ProfilePolicy,
        confidence: ConfidencePolicy,
        store: Arc<dyn ProfileStore>,
    ) -> Self {
        Self {
            policy,
            confidence,
            store,
        }
    }

    pub fn policy(&self) -> &ProfilePolicy {
        &self.policy
    }

    /// Sample-confidence floors and staleness bound in force (P3.4).
    pub fn confidence_policy(&self) -> &ConfidencePolicy {
        &self.confidence
    }

    pub fn store(&self) -> &Arc<dyn ProfileStore> {
        &self.store
    }

    /// Fold one model call into its profile, keyed by bare `model_id`.
    ///
    /// `latency_ms` is `None` when latency could not actually be measured; that
    /// call still counts as a sample for the error rate, but it must never
    /// contribute `0` to the latency average.
    ///
    /// Tool emission is *inferred* from a delivered success
    /// ([`ToolEmission::inferred_from`]) because this signature carries no
    /// emission fact. Prefer [`Self::record_observation`] once the caller can
    /// tell a no-tool response from a tool-emitting one.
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
        self.record_observation(
            model_id,
            ModelObservation::new(
                outcome,
                ToolEmission::inferred_from(outcome),
                latency_ms,
                now_ms,
            ),
        )
    }

    /// Fold one model call into the profile of its full identity (P3.4).
    ///
    /// Same contract as [`Self::record`], keyed by every component of
    /// `identity` — so two calls that differ in provider, revision, endpoint,
    /// agent version, tool schema version or time window accumulate into two
    /// records rather than one averaged blob.
    pub fn record_identified(
        &self,
        identity: &SampleIdentity,
        observation: ModelObservation,
    ) -> bool {
        self.record_observation(&identity.storage_key(), observation)
    }

    /// Fold one model call into the record stored under `key`, with tool
    /// emission stated explicitly (P3.5).
    ///
    /// Returns `true` when this call created the record, i.e. the key had never
    /// been observed.
    pub fn record_observation(&self, key: &str, observation: ModelObservation) -> bool {
        let alpha = self.policy.effective_alpha();
        let mut created = false;
        self.store.update(key, &mut |current| {
            let mut record = match current {
                Some(record) => record.clone(),
                None => {
                    created = true;
                    ProfileRecord::new(observation.now_ms, alpha)
                }
            };
            if record.first_seen_ms == 0 || observation.now_ms < record.first_seen_ms {
                record.first_seen_ms = observation.now_ms;
            }
            record.last_seen_ms = observation.now_ms;
            record.alpha = alpha;

            // A verdict exists, so this call is a sample of the error rate.
            let failed = matches!(observation.outcome, ModelOutcome::Failure);
            record.error_rate_ema = Some(ema(
                alpha,
                record.error_rate_ema,
                if failed { 1.0 } else { 0.0 },
            ));
            record.sample_count = record.sample_count.saturating_add(1);

            // Only an actual emission can produce an argument rejection. A
            // response with no tool call is not evidence that the model writes
            // valid arguments, so it stays out of the denominator entirely.
            //
            // The numerator is gated on the emission too, so a caller that
            // contradicts itself — `Success { tool_args_invalid: true }` with
            // `NoToolCall` — cannot push the numerator past the denominator and
            // turn the rate above 1.0.
            if observation.emission == ToolEmission::ToolCallEmitted {
                record.tool_call_samples = record.tool_call_samples.saturating_add(1);
                if matches!(
                    observation.outcome,
                    ModelOutcome::Success {
                        tool_args_invalid: true
                    }
                ) {
                    record.invalid_tool_arg_calls = record.invalid_tool_arg_calls.saturating_add(1);
                }
            }

            // Latency advances only for a measured call.
            if let Some(latency) = observation.latency_ms {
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

    /// Tool-argument rejection ratio; `None` until a call actually emitted a
    /// tool call. Deliberately computed as a cumulative ratio rather than an
    /// EMA so a single early malformed call cannot decay into invisibility.
    pub fn invalid_tool_arg_rate(&self, model_id: &str) -> Option<f64> {
        self.store.load(model_id)?.invalid_tool_arg_rate()
    }

    /// Calls that produced a verdict for this model.
    ///
    /// Collapses "never observed" into `0`; see the module note on
    /// [`ModelProfileTracker::reading`] and
    /// [`ModelProfileTracker::observed_sample_count`] for callers that must not.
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

    /// Calls that actually emitted a tool call for this model.
    pub fn tool_call_sample_count(&self, model_id: &str) -> u64 {
        self.store
            .load(model_id)
            .map_or(0, |record| record.tool_call_samples)
    }

    /// Verdict count, or `None` when the key was never observed at all (P3.4).
    ///
    /// Unlike [`Self::sample_count`], a key the store has never held reads as
    /// `None` rather than `0`, so a caller cannot mistake "this model has never
    /// been called" for "this model was called and never failed".
    pub fn observed_sample_count(&self, model_id: &str) -> Option<u64> {
        self.store.load(model_id).map(|record| record.sample_count)
    }

    /// One metric with the sample count, confidence and conservative fallback
    /// behind it (P3.4).
    ///
    /// A key the store has never held reads as [`MetricReading::unobserved`]:
    /// no value, no conservative bound, zero samples.
    pub fn reading(&self, key: &str, now_ms: u64, metric: ProfileMetric) -> MetricReading {
        let Some(record) = self.store.load(key) else {
            return MetricReading::unobserved();
        };
        let (value, samples, conservative) = match metric {
            ProfileMetric::Latency => (
                record.latency_ema_ms(),
                record.latency_samples,
                self.conservative(metric, record.latency_samples),
            ),
            ProfileMetric::ErrorRate => (
                record.error_rate_ema(),
                record.sample_count,
                self.conservative(metric, record.sample_count),
            ),
            ProfileMetric::InvalidToolArgRate => (
                record.invalid_tool_arg_rate(),
                record.tool_call_samples,
                self.conservative(metric, record.tool_call_samples),
            ),
        };
        let stale = self.confidence.is_stale(record.last_seen_ms, now_ms);
        // A stale record keeps its value but never its grade, whatever the count
        // says — a large `n` describes the past, not the model as it is now.
        let confidence = if stale {
            StatsConfidence::Low
        } else {
            self.confidence.level(samples)
        };
        MetricReading {
            value,
            samples,
            confidence,
            stale,
            conservative,
        }
    }

    /// One metric for an identity record (P3.4).
    pub fn identity_reading(
        &self,
        identity: &SampleIdentity,
        now_ms: u64,
        metric: ProfileMetric,
    ) -> MetricReading {
        self.reading(&identity.storage_key(), now_ms, metric)
    }

    /// The pessimistic bound a thin or stale sample defers to, or `None` when
    /// there is no sample to be pessimistic about.
    fn conservative(&self, metric: ProfileMetric, samples: u64) -> Option<f64> {
        if samples == 0 {
            return None;
        }
        match metric {
            ProfileMetric::Latency => Some(self.confidence.pessimistic_latency_ms as f64),
            // Worst case for a rate: every observed call was a fault.
            ProfileMetric::ErrorRate | ProfileMetric::InvalidToolArgRate => Some(1.0),
        }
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

    /// Identity + confidence view of one identity record, or `None` when that
    /// identity was never observed (P3.4).
    pub fn identity_snapshot(
        &self,
        identity: &SampleIdentity,
        now_ms: u64,
    ) -> Option<IdentitySnapshot> {
        let record = self.store.load(&identity.storage_key())?;
        let latency = self.identity_reading(identity, now_ms, ProfileMetric::Latency);
        let error_rate = self.identity_reading(identity, now_ms, ProfileMetric::ErrorRate);
        let invalid_tool_arg_rate =
            self.identity_reading(identity, now_ms, ProfileMetric::InvalidToolArgRate);
        Some(IdentitySnapshot {
            overall_confidence: latency
                .confidence
                .min(error_rate.confidence)
                .min(invalid_tool_arg_rate.confidence),
            identity: identity.clone(),
            alpha: record.alpha,
            sample_count: record.sample_count,
            first_seen_ms: record.first_seen_ms,
            last_seen_ms: record.last_seen_ms,
            latency,
            error_rate,
            invalid_tool_arg_rate,
        })
    }

    /// Every identity record currently in the store, in deterministic key order.
    ///
    /// Legacy bare-`model_id` keys are skipped: they carry no identity to
    /// report and are reachable through [`Self::snapshots`].
    pub fn identity_snapshots(&self, now_ms: u64) -> Vec<IdentitySnapshot> {
        self.store
            .keys()
            .iter()
            .filter_map(|key| SampleIdentity::from_storage_key(key))
            .filter_map(|identity| self.identity_snapshot(&identity, now_ms))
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
