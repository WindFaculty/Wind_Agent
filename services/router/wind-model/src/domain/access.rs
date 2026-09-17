//! Model cost class and access policy vocabulary (P36/P37).
//!
//! Canonical, provider-neutral cost/access domain. Routing never infers cost
//! from a model name: provider metadata is normalized by the provider layer
//! into [`ModelCostClass`] plus a timestamped [`ModelCostEvidence`] on the
//! canonical catalog record, and this module only reasons about that
//! classification, its freshness and explicit authorizations.
//!
//! Fail-closed rules: `Paid` needs an explicit provider+model authorization;
//! `Unknown` is denied regardless of mode and regardless of any authorization
//! (a missing price is never treated as free, and stale evidence is never
//! trusted indefinitely).

use serde::{Deserialize, Serialize};
use wind_kernel::Timestamp;

/// Default maximum age of a pricing evidence record (7 days). Configurable via
/// `[routing.cost].pricing_ttl_ms`; an expired evidence record downgrades the
/// model to [`ModelCostClass::Unknown`], which is always denied.
pub const DEFAULT_PRICING_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1_000;

/// Timestamped provenance for a declared [`ModelCostClass`].
///
/// A classification without evidence, or with evidence older than the TTL, is
/// not trusted: it resolves to [`ModelCostClass::Unknown`] and is denied.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelCostEvidence {
    /// Where the classification came from (provider metadata endpoint, report,
    /// observation campaign). Never "assumed".
    pub source: String,
    /// When the provider metadata was observed.
    pub observed_at: Timestamp,
    /// Optional evidence-level TTL in milliseconds; overrides the policy TTL
    /// for this record when set.
    #[serde(default)]
    pub ttl_ms: Option<u64>,
}

impl ModelCostEvidence {
    pub fn new(source: impl Into<String>, observed_at: Timestamp) -> Self {
        Self {
            source: source.into(),
            observed_at,
            ttl_ms: None,
        }
    }

    pub fn with_ttl_ms(mut self, ttl_ms: u64) -> Self {
        self.ttl_ms = Some(ttl_ms);
        self
    }

    /// Effective TTL: the evidence-level value when present (0 means "already
    /// stale"), else the policy TTL. `None` means the evidence never expires.
    pub const fn effective_ttl_ms(&self, policy_ttl_ms: Option<u64>) -> Option<u64> {
        match self.ttl_ms {
            Some(ttl) => Some(ttl),
            None => policy_ttl_ms,
        }
    }

    /// Whether the evidence may still be trusted at `now`.
    pub fn is_fresh(&self, now: Timestamp, policy_ttl_ms: Option<u64>) -> bool {
        let Some(ttl_ms) = self.effective_ttl_ms(policy_ttl_ms) else {
            return true;
        };
        if ttl_ms == 0 {
            return false;
        }
        // Second-resolution timestamps are enough for TTLs measured in
        // minutes/hours; clock skew into the future counts as age zero.
        let age_seconds = now
            .unix_seconds()
            .saturating_sub(self.observed_at.unix_seconds())
            .max(0) as u64;
        age_seconds.saturating_mul(1_000) <= ttl_ms
    }
}

/// Canonical cost class of a model.
///
/// A boolean `is_free` cannot express "metadata unavailable", so absence of
/// verified pricing is a first-class [`ModelCostClass::Unknown`], never
/// [`ModelCostClass::Free`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCostClass {
    /// Verified zero monetary cost (or a provider-declared free tier).
    Free,
    /// Verified positive monetary cost.
    Paid,
    /// Pricing cannot be determined from verified metadata; deny by default.
    Unknown,
}

impl ModelCostClass {
    pub const ALL: [ModelCostClass; 3] = [
        ModelCostClass::Free,
        ModelCostClass::Paid,
        ModelCostClass::Unknown,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ModelCostClass::Free => "free",
            ModelCostClass::Paid => "paid",
            ModelCostClass::Unknown => "unknown",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|class| class.as_str() == value)
    }

    pub const fn is_free(self) -> bool {
        matches!(self, ModelCostClass::Free)
    }
}

impl std::fmt::Display for ModelCostClass {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// How the access policy treats paid models. Only two modes exist so the
/// semantics stay unambiguous:
///
/// * [`CostRoutingMode::FreeOnly`] — only free models may be dispatched.
/// * [`CostRoutingMode::AuthorizedPaidFallback`] — every eligible free
///   candidate is tried first; explicitly authorized paid models are
///   considered only after the free routes are exhausted. A paid model never
///   precedes a free candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostRoutingMode {
    /// Only free models may be dispatched (default). Paid and unknown models
    /// are skipped even when they are listed as fallbacks.
    #[default]
    FreeOnly,
    /// Free models first; explicitly authorized paid models are considered
    /// only after every eligible free candidate was tried.
    AuthorizedPaidFallback,
}

impl CostRoutingMode {
    pub const ALL: [CostRoutingMode; 2] = [
        CostRoutingMode::FreeOnly,
        CostRoutingMode::AuthorizedPaidFallback,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            CostRoutingMode::FreeOnly => "free_only",
            CostRoutingMode::AuthorizedPaidFallback => "authorized_paid_fallback",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == value)
    }
}

/// How models whose pricing cannot be determined are treated. Only the
/// fail-closed variant exists: there is no "assume free" policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnknownCostPolicy {
    #[default]
    Deny,
}

impl UnknownCostPolicy {
    pub const ALL: [UnknownCostPolicy; 1] = [UnknownCostPolicy::Deny];

    pub const fn as_str(self) -> &'static str {
        match self {
            UnknownCostPolicy::Deny => "deny",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|policy| policy.as_str() == value)
    }
}

fn authorization_enabled_default() -> bool {
    true
}

/// Explicit user authorization for one paid model of one provider.
///
/// Authorization is always provider+model scoped; there is no `allow_all`
/// switch. Declaring the entry is the authorizing act; `enabled = false`
/// persists a revoked authorization without silently dropping its history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PaidModelAuthorization {
    pub provider: String,
    pub model: String,
    #[serde(default = "authorization_enabled_default")]
    pub enabled: bool,
}

impl PaidModelAuthorization {
    pub fn new(provider: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            provider: provider.into(),
            model: model.into(),
            enabled: true,
        }
    }

    /// Whether this authorization covers the resolved model. The key is
    /// provider identity plus any canonical model identifier (internal id,
    /// provider-facing id or alias) so operator configuration may use the
    /// name visible in the provider catalog/UI.
    pub fn matches(
        &self,
        provider_id: &str,
        model_id: &str,
        provider_model_id: &str,
        aliases: &[String],
    ) -> bool {
        self.enabled
            && self.provider == provider_id
            && (self.model == model_id
                || self.model == provider_model_id
                || aliases.iter().any(|alias| alias == &self.model))
    }
}

/// Why the access policy skipped a candidate. Typed on purpose: diagnostics
/// and exhaustion summaries are machine-readable, not free text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelAccessSkipReason {
    /// The model is paid and has no (or a disabled) explicit authorization.
    PaidNotAuthorized,
    /// Pricing metadata is missing/unparsable; deny by default.
    UnknownModelCost,
    /// An authorized paid model was ranked behind free candidates that the
    /// logical request never finished exhausting.
    PaidDeferredUntilFreeExhausted,
    /// The whole candidate set was denied by the access policy.
    ModelAccessDenied,
}

impl ModelAccessSkipReason {
    pub const ALL: [ModelAccessSkipReason; 4] = [
        ModelAccessSkipReason::PaidNotAuthorized,
        ModelAccessSkipReason::UnknownModelCost,
        ModelAccessSkipReason::PaidDeferredUntilFreeExhausted,
        ModelAccessSkipReason::ModelAccessDenied,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ModelAccessSkipReason::PaidNotAuthorized => "paid_not_authorized",
            ModelAccessSkipReason::UnknownModelCost => "unknown_model_cost",
            ModelAccessSkipReason::PaidDeferredUntilFreeExhausted => {
                "paid_deferred_until_free_exhausted"
            }
            ModelAccessSkipReason::ModelAccessDenied => "model_access_denied",
        }
    }
}

impl std::fmt::Display for ModelAccessSkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Decision of the access policy for one candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessDecision {
    Eligible,
    Denied(ModelAccessSkipReason),
}

impl AccessDecision {
    pub const fn is_eligible(self) -> bool {
        matches!(self, AccessDecision::Eligible)
    }

    pub const fn denial(self) -> Option<ModelAccessSkipReason> {
        match self {
            AccessDecision::Eligible => None,
            AccessDecision::Denied(reason) => Some(reason),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_class_roundtrips_as_snake_case() {
        for class in ModelCostClass::ALL {
            let raw = serde_json::to_string(&class).unwrap();
            assert_eq!(raw, format!("\"{}\"", class.as_str()));
            let parsed: ModelCostClass = serde_json::from_str(&raw).unwrap();
            assert_eq!(parsed, class);
        }
    }

    #[test]
    fn unknown_is_a_distinct_class_not_free() {
        assert_ne!(ModelCostClass::Unknown, ModelCostClass::Free);
        assert!(!ModelCostClass::Unknown.is_free());
        assert!(!ModelCostClass::Paid.is_free());
        assert!(ModelCostClass::Free.is_free());
    }

    #[test]
    fn routing_mode_and_unknown_policy_roundtrip() {
        for mode in CostRoutingMode::ALL {
            let raw = serde_json::to_string(&mode).unwrap();
            assert_eq!(raw, format!("\"{}\"", mode.as_str()));
            assert_eq!(CostRoutingMode::from_str(mode.as_str()), Some(mode));
            let parsed: CostRoutingMode = serde_json::from_str(&raw).unwrap();
            assert_eq!(parsed, mode);
        }
        assert_eq!(CostRoutingMode::default(), CostRoutingMode::FreeOnly);
        assert_eq!(UnknownCostPolicy::default(), UnknownCostPolicy::Deny);
        assert_eq!(UnknownCostPolicy::from_str("allow"), None);
        assert_eq!(
            serde_json::to_string(&UnknownCostPolicy::Deny).unwrap(),
            "\"deny\""
        );
    }

    #[test]
    fn authorization_is_provider_and_model_scoped() {
        let authorization = PaidModelAuthorization::new("openrouter", "model-x");
        let aliases = Vec::new();
        assert!(authorization.matches("openrouter", "openrouter/model-x", "model-x", &aliases));
        assert!(!authorization.matches("kira", "kira/model-x", "model-x", &aliases));
        assert!(!authorization.matches("openrouter", "openrouter/other", "other", &aliases));
        let revoked = PaidModelAuthorization {
            provider: "openrouter".to_string(),
            model: "model-x".to_string(),
            enabled: false,
        };
        assert!(!revoked.matches("openrouter", "openrouter/model-x", "model-x", &aliases));
    }

    #[test]
    fn authorization_defaults_to_enabled_when_omitted() {
        let parsed: PaidModelAuthorization =
            serde_json::from_str(r#"{"provider":"openrouter","model":"m"}"#).unwrap();
        assert!(parsed.enabled);
        let parsed: PaidModelAuthorization =
            serde_json::from_str(r#"{"provider":"openrouter","model":"m","enabled":false}"#)
                .unwrap();
        assert!(!parsed.enabled);
        assert!(serde_json::from_str::<PaidModelAuthorization>(
            r#"{"provider":"openrouter","model":"m","allow_all":true}"#
        )
        .is_err());
    }

    #[test]
    fn skip_reasons_are_stable_strings() {
        for reason in ModelAccessSkipReason::ALL {
            assert_eq!(reason.to_string(), reason.as_str());
            let raw = serde_json::to_string(&reason).unwrap();
            let parsed: ModelAccessSkipReason = serde_json::from_str(&raw).unwrap();
            assert_eq!(parsed, reason);
        }
    }

    #[test]
    fn cost_evidence_freshness_is_fail_closed() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let evidence = ModelCostEvidence::new("openrouter-models-endpoint", observed);
        // No TTL anywhere: legacy/unbounded evidence stays fresh.
        assert!(evidence.is_fresh(observed.plus_seconds(10_000_000).unwrap(), None));
        // Policy TTL applies when evidence declares none.
        assert!(evidence.is_fresh(observed.plus_seconds(60).unwrap(), Some(60_000)));
        assert!(!evidence.is_fresh(observed.plus_seconds(61).unwrap(), Some(60_000)));
        // Evidence-level TTL overrides the policy TTL.
        let short =
            ModelCostEvidence::new("provider-declared-free-tier", observed).with_ttl_ms(1_000);
        assert!(short.is_fresh(observed.plus_seconds(1).unwrap(), Some(86_400_000)));
        assert!(!short.is_fresh(observed.plus_seconds(2).unwrap(), Some(86_400_000)));
        // A zero TTL is always stale.
        let expired =
            ModelCostEvidence::new("provider-declared-free-tier", observed).with_ttl_ms(0);
        assert!(!expired.is_fresh(observed, None));
        // Clock skew into the future counts as age zero, never negative age.
        assert!(evidence.is_fresh(observed.plus_seconds(-100).unwrap(), Some(60_000)));
    }

    #[test]
    fn cost_evidence_roundtrips_with_timestamp() {
        let evidence = ModelCostEvidence::new(
            "sp-06-openrouter-models-endpoint",
            Timestamp::parse("2026-09-16T00:00:00Z").unwrap(),
        )
        .with_ttl_ms(3_600_000);
        let raw = serde_json::to_string(&evidence).unwrap();
        assert!(raw.contains("2026-09-16T00:00:00Z"));
        let parsed: ModelCostEvidence = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed, evidence);
        assert!(serde_json::from_str::<ModelCostEvidence>(r#"{"source":"x"}"#).is_err());
    }
}
