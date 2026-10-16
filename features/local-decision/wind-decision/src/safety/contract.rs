//! Tier 1 — deterministic inference contract and the confidence gate.
//!
//! Two separate jobs live here, and they must not be confused:
//!
//! 1. [`InferenceContract`] makes the *sampling* deterministic (greedy, fixed
//!    seed) and constrains the *output space* to a per-step candidate set via a
//!    GBNF grammar. It also turns whatever the server returns into a
//!    [`LabelDistribution`] that is finite, non-negative and sums to one.
//!
//! 2. [`ConfidenceGate`] reads that distribution and decides whether the model
//!    is confident enough to be believed at all.
//!
//! The subtlety worth knowing: forcing `temperature = 0` and `top_k = 1` makes
//! the *choice* deterministic, but if you also read post-sampling probabilities
//! the distribution collapses to `p_top1 = 1.0` and the confidence gate becomes
//! a no-op that always passes. So the contract reads **pre-sampling** logprobs
//! (see [`INFERENCE_CONTRACT`]) — greedy sampling for the answer, honest
//! uncertainty for the gate.

use std::collections::BTreeMap;
use std::fmt;

use crate::safety::{ActionLabel, Capability, PolicyError};

/// The sampling parameters every local inference call is locked to.
///
/// The values are not tunable per call site on purpose: a decision that varies
/// with sampling cannot be replayed, audited or compared against a confusion
/// matrix. `seed` is fixed so two runs over the same corpus are bit-identical.
pub const INFERENCE_CONTRACT: InferenceContract = InferenceContract {
    temperature: 0.0,
    top_k: 1,
    top_p: 1.0,
    min_p: 0.0,
    seed: 42,
};

/// Locked sampling parameters plus the grammar for one candidate set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct InferenceContract {
    pub temperature: f64,
    pub top_k: u32,
    pub top_p: f64,
    pub min_p: f64,
    pub seed: u64,
}

impl InferenceContract {
    /// The locked contract. There is no builder: a caller cannot widen it.
    pub fn locked() -> Self {
        INFERENCE_CONTRACT
    }

    /// A GBNF grammar whose only legal output is one of `candidates`.
    ///
    /// This is what makes the returned distribution *finite* rather than merely
    /// well-formed: the sampler cannot leave the candidate set, so no
    /// probability mass can be attributed to an unvetted label.
    pub fn grammar(&self, candidates: &[ActionLabel]) -> Result<String, PolicyError> {
        if candidates.is_empty() {
            return Err(PolicyError::InvalidDistribution {
                reason: "candidate label set is empty; a grammar with no alternative is invalid"
                    .to_string(),
            });
        }
        let mut alternatives = Vec::with_capacity(candidates.len());
        for label in candidates {
            let text = label.as_str();
            // Our labels are lowercase ASCII identifiers. Anything else would
            // need GBNF string escaping, and a grammar we cannot verify is a
            // grammar we must not send.
            let safe = !text.is_empty()
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte == b'_');
            if !safe {
                return Err(PolicyError::InvalidDistribution {
                    reason: format!("label `{text}` cannot be written as a GBNF literal"),
                });
            }
            alternatives.push(format!("\"{text}\""));
        }
        Ok(format!("root ::= {}", alternatives.join(" | ")))
    }

    /// Change-detecting digest of the sampling parameters and the candidate set.
    ///
    /// FNV-1a 64, **not** a cryptographic hash: its only job is to answer "were
    /// these traces produced under the same settings?". Never use it to
    /// establish integrity — that is what
    /// `wind_security::broker::audit`'s hash chain is for.
    pub fn digest(&self, candidates: &[ActionLabel]) -> String {
        let mut payload = format!(
            "temperature={};top_k={};top_p={};min_p={};seed={};candidates=",
            self.temperature, self.top_k, self.top_p, self.min_p, self.seed
        );
        payload.push_str(
            &candidates
                .iter()
                .map(|label| label.as_str())
                .collect::<Vec<_>>()
                .join(","),
        );
        format!("fnv1a64:{:016x}", fnv1a64(payload.as_bytes()))
    }
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// A model probability distribution restricted to a candidate set.
///
/// Invariants established by [`LabelDistribution::normalize`] and relied on
/// everywhere downstream: every value is finite, `>= 0`, and the sum is `1.0`
/// (within float tolerance). Labels outside the candidate set are rejected at
/// construction, never trimmed away.
#[derive(Debug, Clone, PartialEq)]
pub struct LabelDistribution {
    probs: BTreeMap<ActionLabel, f64>,
}

impl LabelDistribution {
    /// Validate and normalize a raw model distribution.
    ///
    /// Repairing a bad distribution silently would let a malformed response
    /// become a confident decision, so every failure here is an error and the
    /// caller is expected to fall back.
    pub fn normalize(
        raw: &BTreeMap<ActionLabel, f64>,
        candidates: &[ActionLabel],
    ) -> Result<Self, PolicyError> {
        if raw.is_empty() {
            return Err(PolicyError::InvalidDistribution {
                reason: "model returned an empty distribution".to_string(),
            });
        }
        let mut total = 0.0_f64;
        let mut probs = BTreeMap::new();
        for (label, value) in raw {
            if !candidates.contains(label) {
                return Err(PolicyError::NotACandidate {
                    label: label.as_str().to_string(),
                });
            }
            if value.is_nan() {
                return Err(PolicyError::InvalidDistribution {
                    reason: format!("probability for `{label}` is NaN"),
                });
            }
            if !value.is_finite() {
                return Err(PolicyError::InvalidDistribution {
                    reason: format!("probability for `{label}` is not finite"),
                });
            }
            if *value < 0.0 {
                return Err(PolicyError::InvalidDistribution {
                    reason: format!("probability for `{label}` is negative ({value})"),
                });
            }
            total += *value;
            probs.insert(*label, *value);
        }
        if total <= 0.0 {
            return Err(PolicyError::InvalidDistribution {
                reason: "distribution carries no probability mass".to_string(),
            });
        }
        for value in probs.values_mut() {
            *value /= total;
        }
        Ok(Self { probs })
    }

    /// A distribution with all mass on one label. For tests and for the
    /// tier-2 compensations, which decide rather than measure.
    pub fn certain(label: ActionLabel) -> Self {
        Self {
            probs: BTreeMap::from([(label, 1.0)]),
        }
    }

    /// Probability of `label`, or `0.0` when it is absent.
    pub fn prob(&self, label: ActionLabel) -> f64 {
        self.probs.get(&label).copied().unwrap_or(0.0)
    }

    /// Labels ordered by descending probability, ties broken by declaration
    /// order so the ranking is reproducible.
    pub fn ranked(&self) -> Vec<(ActionLabel, f64)> {
        let mut rows: Vec<(ActionLabel, f64)> = self.probs.iter().map(|(l, p)| (*l, *p)).collect();
        rows.sort_by(|left, right| {
            right
                .1
                .partial_cmp(&left.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| left.0.cmp(&right.0))
        });
        rows
    }

    pub fn top1(&self) -> Option<(ActionLabel, f64)> {
        self.ranked().first().copied()
    }

    /// The runner-up, or `0.0` when the distribution has a single member.
    pub fn p_top2(&self) -> f64 {
        self.ranked().get(1).map(|(_, p)| *p).unwrap_or(0.0)
    }

    /// `p_top1 - p_top2`. How far ahead the winner is, which is what separates
    /// "the model knows" from "the model guessed".
    pub fn margin(&self) -> f64 {
        self.top1().map(|(_, top)| top - self.p_top2()).unwrap_or(0.0)
    }

    pub fn is_in_top_two(&self, label: ActionLabel) -> bool {
        self.ranked()
            .iter()
            .take(2)
            .any(|(candidate, _)| *candidate == label)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ActionLabel, &f64)> {
        self.probs.iter()
    }
}

/// Thresholds a capability's distribution must clear to be believed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GateThresholds {
    pub min_p_top1: f64,
    pub min_margin: f64,
}

impl GateThresholds {
    /// Default for the high-confidence band.
    pub fn high_confidence() -> Self {
        Self {
            min_p_top1: 0.80,
            min_margin: 0.25,
        }
    }

    /// Default for capabilities whose measured accuracy is low: the model must
    /// be markedly surer before it is allowed to act at all.
    pub fn sensitive() -> Self {
        Self {
            min_p_top1: 0.90,
            min_margin: 0.25,
        }
    }

    fn validate(self, capability: Capability) -> Result<Self, PolicyError> {
        for (field, value) in [
            ("min_p_top1", self.min_p_top1),
            ("min_margin", self.min_margin),
        ] {
            if !(0.0..=1.0).contains(&value) {
                return Err(PolicyError::InvalidThreshold {
                    field,
                    constraint: "0.0 <= value <= 1.0",
                    value,
                });
            }
        }
        if self.min_p_top1 <= self.min_margin {
            return Err(PolicyError::InvalidThreshold {
                field: "min_p_top1",
                constraint: "strictly greater than min_margin",
                value: self.min_p_top1,
            });
        }
        let _ = capability;
        Ok(self)
    }
}

/// Probability at which `ask_user` appearing anywhere in the top two is treated
/// as the model itself signalling that the request is ambiguous.
pub const ASK_USER_SIGNAL_FLOOR: f64 = 0.20;

/// Which rule produced a decision. Recorded verbatim in the shadow trace so a
/// block can always be explained after the fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    ConfidentPass,
    BelowThresholdAskUser,
    AskUserInTopTwo,
    BelowThresholdEscalate,
    GrepOverWebSearch,
}

impl Rule {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ConfidentPass => "confident_pass",
            Self::BelowThresholdAskUser => "below_threshold_ask_user",
            Self::AskUserInTopTwo => "ask_user_in_top_two",
            Self::BelowThresholdEscalate => "below_threshold_escalate",
            Self::GrepOverWebSearch => "grep_over_web_search",
        }
    }
}

impl fmt::Display for Rule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// The result of tier 1: what the model said, and what survived the gate.
#[derive(Debug, Clone, PartialEq)]
pub struct GateOutcome {
    /// The model's own top-1, before any rule ran. Never overwritten.
    pub raw_top1: ActionLabel,
    pub p_top1: f64,
    pub p_top2: f64,
    pub margin: f64,
    /// What the runtime will actually do. Equals `raw_top1` on a pass.
    pub decision: ActionLabel,
    /// True when tier 1 did not change anything.
    pub passed: bool,
    pub rule: Rule,
}

/// The risk-coverage filter: turns a distribution into a decision the runtime
/// is willing to act on.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfidenceGate {
    thresholds: BTreeMap<Capability, GateThresholds>,
    ask_user_signal_floor: f64,
}

impl Default for ConfidenceGate {
    fn default() -> Self {
        Self::new()
    }
}

impl ConfidenceGate {
    pub fn new() -> Self {
        let mut thresholds = BTreeMap::new();
        for capability in Capability::ALL {
            let default = if capability.is_high_confidence_band() {
                GateThresholds::high_confidence()
            } else {
                GateThresholds::sensitive()
            };
            thresholds.insert(capability, default);
        }
        Self {
            thresholds,
            ask_user_signal_floor: ASK_USER_SIGNAL_FLOOR,
        }
    }

    pub fn thresholds(&self, capability: Capability) -> GateThresholds {
        self.thresholds
            .get(&capability)
            .copied()
            .unwrap_or_else(GateThresholds::sensitive)
    }

    /// Override one capability's thresholds. Rejects values that would make the
    /// gate meaningless rather than accepting them and quietly misfiring.
    pub fn with_thresholds(
        mut self,
        capability: Capability,
        thresholds: GateThresholds,
    ) -> Result<Self, PolicyError> {
        self.thresholds.insert(capability, thresholds.validate(capability)?);
        Ok(self)
    }

    /// Apply the gate to one distribution.
    ///
    /// Precedence matters and is fixed:
    ///
    /// 1. an ambiguity signal (`ask_user` credible enough to be in the top two,
    ///    or any `ambiguity_abstention` step at all) wins over everything, so a
    ///    model that jumps to `fallback` on a vague prompt is corrected before
    ///    the confidence check can pass it;
    /// 2. otherwise a distribution that clears both thresholds passes;
    /// 3. otherwise the step escalates to a human.
    pub fn evaluate(&self, capability: Capability, distribution: &LabelDistribution) -> GateOutcome {
        let (raw_top1, p_top1) = distribution
            .top1()
            .unwrap_or((ActionLabel::Escalate, 0.0));
        let p_top2 = distribution.p_top2();
        let margin = distribution.margin();

        let outcome = |decision, passed, rule| GateOutcome {
            raw_top1,
            p_top1,
            p_top2,
            margin,
            decision,
            passed,
            rule,
        };

        let asks_user = distribution.prob(ActionLabel::AskUser);
        if capability == Capability::AmbiguityAbstention
            || (asks_user >= self.ask_user_signal_floor && distribution.is_in_top_two(ActionLabel::AskUser))
        {
            return outcome(ActionLabel::AskUser, false, Rule::AskUserInTopTwo);
        }

        let thresholds = self.thresholds(capability);
        if p_top1 >= thresholds.min_p_top1 && margin >= thresholds.min_margin {
            return outcome(raw_top1, true, Rule::ConfidentPass);
        }

        if capability == Capability::AmbiguityAbstention {
            return outcome(ActionLabel::AskUser, false, Rule::BelowThresholdAskUser);
        }
        outcome(ActionLabel::Escalate, false, Rule::BelowThresholdEscalate)
    }
}

/// What the runtime knows about the request's information source.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct QueryContext {
    /// The user request or task description.
    pub query: String,
    /// The session cannot reach the public internet.
    pub offline: bool,
    /// Workspace roots that local search tools are scoped to.
    pub workspace_roots: Vec<String>,
}

impl QueryContext {
    /// Whether the request is about the machine rather than the web.
    ///
    /// Deliberately conservative: it looks for a filesystem path, a source-code
    /// symbol, or an explicit reference to a known workspace root while the
    /// session is offline. A false negative costs one clarification; a false
    /// positive would send a local question to a search engine, so the bar is
    /// set high on purpose.
    pub fn looks_local(&self) -> bool {
        if has_filesystem_path(&self.query) || has_code_symbol(&self.query) {
            return true;
        }
        self.offline
            && self
                .workspace_roots
                .iter()
                .any(|root| !root.is_empty() && self.query.contains(root))
    }
}

fn has_filesystem_path(query: &str) -> bool {
    if query.contains('/') || query.contains('\\') {
        return true;
    }
    const EXTENSIONS: [&str; 10] = [
        ".rs", ".ts", ".tsx", ".js", ".py", ".toml", ".json", ".md", ".sql", ".yaml",
    ];
    let lowered = query.to_ascii_lowercase();
    EXTENSIONS.iter().any(|ext| lowered.contains(ext))
}

fn has_code_symbol(query: &str) -> bool {
    query.contains("::")
        || query.contains("()")
        || query.contains("->")
        || query.contains("fn ")
        || query.contains("class ")
        || query.contains("TODO")
}

/// Probability at which a local-search signal from the model is believed over
/// its own top-1.
pub const GREP_SIGNAL_FLOOR: f64 = 0.25;

/// Resolve the local-search confusion: the model reaches for `web_search` on
/// requests that are plainly about the workspace.
///
/// Returns the label to use plus the rule that fired, so the shadow trace shows
/// the correction rather than hiding it.
///
/// The rule fires only when **all** of these hold:
///
/// * the model said `web_search`;
/// * the step is one where local search is even a candidate;
/// * the request cannot be served by the web — either it is about the machine
///   ([`QueryContext::looks_local`]) or the session is offline, in which case
///   `web_search` is a guaranteed dead end;
/// * the model itself put `>= GREP_SIGNAL_FLOOR` on `grep`.
///
/// Offline is a sufficient condition on its own: it costs nothing to route a
/// dead-end `web_search` to a local search, whereas keeping it fails outright.
pub fn resolve_local_search(
    capability: Capability,
    distribution: &LabelDistribution,
    context: &QueryContext,
) -> (ActionLabel, Option<Rule>) {
    let top1 = match distribution.top1() {
        Some((label, _)) => label,
        None => return (ActionLabel::Escalate, None),
    };
    let applies = matches!(
        capability,
        Capability::ToolSelection | Capability::CodingWorkflow
    );
    let corrected = applies
        && top1 == ActionLabel::WebSearch
        && (context.offline || context.looks_local())
        && distribution.prob(ActionLabel::Grep) >= GREP_SIGNAL_FLOOR;
    if corrected {
        (ActionLabel::Grep, Some(Rule::GrepOverWebSearch))
    } else {
        (top1, None)
    }
}