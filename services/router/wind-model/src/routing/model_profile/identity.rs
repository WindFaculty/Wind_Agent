//! Identity keys and sample-confidence policy for model profiles.

use serde::{Deserialize, Serialize};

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
