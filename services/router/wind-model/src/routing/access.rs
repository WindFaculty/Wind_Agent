//! Model cost / access policy (P36).
//!
//! Decides *which* routes may be used; the P35 reliability loop decides *how*
//! eligible routes retry and fall back. The policy is pure: it reads canonical
//! [`ModelRecord`] metadata (never provider payloads, never model-name
//! suffixes) and the explicit provider+model authorizations.
//!
//! Every logical request takes one [`PolicySnapshot`] at the start. A config or
//! UI change while the request is in flight (a new revision) cannot alter the
//! eligibility of retries/fallbacks inside that request; the next request sees
//! the new revision.

use crate::catalog::ModelRecord;
use crate::domain::{
    AccessDecision, CostRoutingMode, ModelAccessSkipReason, ModelCostClass, PaidModelAuthorization,
    UnknownCostPolicy, DEFAULT_PRICING_TTL_MS,
};
use std::sync::{Arc, PoisonError, RwLock};
use wind_kernel::Timestamp;

/// Revision of the policy built from the initial configuration.
pub const INITIAL_POLICY_REVISION: u64 = 1;

/// Immutable cost/access policy. Cheap to clone through [`PolicySnapshot`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelAccessPolicy {
    revision: u64,
    mode: CostRoutingMode,
    unknown_cost_policy: UnknownCostPolicy,
    authorized_paid_models: Vec<PaidModelAuthorization>,
    /// Maximum age of pricing evidence. `None` means "never expires" and is
    /// only reachable through explicit `with_pricing_ttl_ms(None)`; the default
    /// is [`DEFAULT_PRICING_TTL_MS`], so static cost classes are never trusted
    /// indefinitely (P37).
    pricing_ttl_ms: Option<u64>,
}

impl Default for ModelAccessPolicy {
    fn default() -> Self {
        Self::free_only()
    }
}

impl ModelAccessPolicy {
    /// The fail-closed default: free only, unknown denied, nothing authorized.
    pub fn free_only() -> Self {
        Self {
            revision: INITIAL_POLICY_REVISION,
            mode: CostRoutingMode::FreeOnly,
            unknown_cost_policy: UnknownCostPolicy::Deny,
            authorized_paid_models: Vec::new(),
            pricing_ttl_ms: Some(DEFAULT_PRICING_TTL_MS),
        }
    }

    pub fn new(
        mode: CostRoutingMode,
        unknown_cost_policy: UnknownCostPolicy,
        authorized_paid_models: Vec<PaidModelAuthorization>,
    ) -> Self {
        Self {
            revision: INITIAL_POLICY_REVISION,
            mode,
            unknown_cost_policy,
            authorized_paid_models: canonicalize(authorized_paid_models),
            pricing_ttl_ms: Some(DEFAULT_PRICING_TTL_MS),
        }
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn mode(&self) -> CostRoutingMode {
        self.mode
    }

    pub fn unknown_cost_policy(&self) -> UnknownCostPolicy {
        self.unknown_cost_policy
    }

    pub fn authorized_paid_models(&self) -> &[PaidModelAuthorization] {
        &self.authorized_paid_models
    }

    pub fn pricing_ttl_ms(&self) -> Option<u64> {
        self.pricing_ttl_ms
    }

    /// Override the pricing-evidence TTL (`None` = never expires). The config
    /// layer maps `[routing.cost].pricing_ttl_ms` here; the fail-closed
    /// default is [`DEFAULT_PRICING_TTL_MS`].
    pub fn with_pricing_ttl_ms(mut self, pricing_ttl_ms: Option<u64>) -> Self {
        self.pricing_ttl_ms = pricing_ttl_ms;
        self
    }

    /// Whether an explicit, enabled authorization covers this model.
    pub fn is_authorized(&self, model: &ModelRecord) -> bool {
        self.authorized_paid_models
            .iter()
            .any(|authorization| model.authorized_by(authorization))
    }

    /// Access decision for one candidate model at `now`. Fail-closed:
    ///
    /// ```text
    /// Free                        -> eligible
    /// Paid + FreeOnly             -> denied paid_not_authorized
    /// Paid + authorized (mode)    -> eligible
    /// Paid without authorization  -> denied paid_not_authorized
    /// Unknown (stale/no evidence) -> denied unknown_model_cost
    /// ```
    ///
    /// The class is re-derived from timestamped evidence at `now`: a model that
    /// was Free when the catalog was built is denied once its evidence is stale
    /// or missing, and authorization never rescues an unknown price (P37).
    pub fn decide_at(&self, model: &ModelRecord, now: Timestamp) -> AccessDecision {
        match model.effective_cost_class(now, self.pricing_ttl_ms) {
            ModelCostClass::Free => AccessDecision::Eligible,
            ModelCostClass::Paid => {
                let authorized = self.is_authorized(model);
                if self.mode == CostRoutingMode::FreeOnly || !authorized {
                    AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized)
                } else {
                    AccessDecision::Eligible
                }
            }
            ModelCostClass::Unknown => match self.unknown_cost_policy {
                UnknownCostPolicy::Deny => {
                    AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost)
                }
            },
        }
    }

    /// [`Self::decide_at`] evaluated against the current wall clock. Prefer a
    /// [`PolicySnapshot`] so every retry/fallback of one logical request sees
    /// the same instant.
    pub fn decide(&self, model: &ModelRecord) -> AccessDecision {
        self.decide_at(model, Timestamp::now_utc())
    }

    /// Same policy with a different revision (owned by the handle).
    pub fn with_revision(mut self, revision: u64) -> Self {
        self.revision = revision;
        self
    }

    /// Authorize one paid model (provider+model scoped). The revision is owned
    /// by [`ModelAccessPolicyHandle`].
    pub fn with_authorization(
        &self,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        let mut authorized = self.authorized_paid_models.clone();
        authorized.push(PaidModelAuthorization::new(provider, model));
        Self {
            authorized_paid_models: canonicalize(authorized),
            ..self.clone()
        }
    }

    /// Revoke the authorization(s) of one provider+model pair. Disabled
    /// entries are dropped so `authorized_paid_models()` stays inspectable.
    pub fn without_authorization(&self, provider: &str, model: &str) -> Self {
        let authorized = self
            .authorized_paid_models
            .iter()
            .filter(|authorization| {
                !(authorization.provider == provider && authorization.model == model)
            })
            .cloned()
            .collect();
        Self {
            authorized_paid_models: authorized,
            ..self.clone()
        }
    }
}

/// Deterministic order and no duplicate (provider, model) pairs.
fn canonicalize(mut entries: Vec<PaidModelAuthorization>) -> Vec<PaidModelAuthorization> {
    entries.sort_by(|left, right| {
        (left.provider.as_str(), left.model.as_str())
            .cmp(&(right.provider.as_str(), right.model.as_str()))
    });
    entries.dedup_by(|left, right| left.provider == right.provider && left.model == right.model);
    entries
}

/// One immutable policy revision captured for one logical request.
///
/// `evaluated_at` freezes the pricing-freshness instant: every retry and
/// fallback inside the request sees the same evidence age, exactly like the
/// policy revision itself.
#[derive(Debug, Clone)]
pub struct PolicySnapshot {
    policy: Arc<ModelAccessPolicy>,
    evaluated_at: Timestamp,
}

impl PolicySnapshot {
    /// Snapshot a policy without a handle (tests, stateless callers) at the
    /// current wall clock.
    pub fn new(policy: ModelAccessPolicy) -> Self {
        Self::new_at(policy, Timestamp::now_utc())
    }

    /// Snapshot a policy at an explicit instant (deterministic tests).
    pub fn new_at(policy: ModelAccessPolicy, evaluated_at: Timestamp) -> Self {
        Self {
            policy: Arc::new(policy),
            evaluated_at,
        }
    }

    pub fn revision(&self) -> u64 {
        self.policy.revision
    }

    pub fn mode(&self) -> CostRoutingMode {
        self.policy.mode
    }

    pub fn unknown_cost_policy(&self) -> UnknownCostPolicy {
        self.policy.unknown_cost_policy
    }

    pub fn pricing_ttl_ms(&self) -> Option<u64> {
        self.policy.pricing_ttl_ms
    }

    /// Instant the pricing freshness of this snapshot is evaluated at.
    pub fn evaluated_at(&self) -> Timestamp {
        self.evaluated_at
    }

    pub fn is_authorized(&self, model: &ModelRecord) -> bool {
        self.policy.is_authorized(model)
    }

    /// Evaluate the policy at the snapshot instant (not "now"): retries and
    /// fallbacks never re-evaluate pricing freshness mid-request.
    pub fn decide(&self, model: &ModelRecord) -> AccessDecision {
        self.policy.decide_at(model, self.evaluated_at)
    }

    /// Evaluate the policy at an explicit instant.
    pub fn decide_at(&self, model: &ModelRecord, now: Timestamp) -> AccessDecision {
        self.policy.decide_at(model, now)
    }

    pub fn policy(&self) -> &ModelAccessPolicy {
        &self.policy
    }
}

/// Shared, replaceable policy holder. `replace`/`authorize_paid`/`revoke_paid`
/// publish a new revision; in-flight snapshots are unaffected.
#[derive(Debug)]
pub struct ModelAccessPolicyHandle {
    current: RwLock<PolicySnapshot>,
}

impl ModelAccessPolicyHandle {
    pub fn new(policy: ModelAccessPolicy) -> Self {
        Self {
            current: RwLock::new(PolicySnapshot::new(policy)),
        }
    }

    /// Capture the current revision; the returned snapshot is immutable.
    pub fn snapshot(&self) -> PolicySnapshot {
        self.current
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub fn revision(&self) -> u64 {
        self.snapshot().revision()
    }

    /// Publish a new policy revision.
    pub fn replace(&self, policy: ModelAccessPolicy) -> PolicySnapshot {
        let mut current = self.current.write().unwrap_or_else(PoisonError::into_inner);
        let revision = current.revision() + 1;
        *current = PolicySnapshot::new(policy.with_revision(revision));
        current.clone()
    }

    /// Publish a revision that authorizes one paid provider+model pair.
    pub fn authorize_paid(
        &self,
        provider: impl Into<String>,
        model: impl Into<String>,
    ) -> PolicySnapshot {
        let next = self.snapshot().policy().with_authorization(provider, model);
        self.replace(next)
    }

    /// Publish a revision that revokes one provider+model authorization.
    pub fn revoke_paid(&self, provider: &str, model: &str) -> PolicySnapshot {
        let next = self
            .snapshot()
            .policy()
            .without_authorization(provider, model);
        self.replace(next)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ProviderProtocol, ProviderRecord, StaticModelCatalog};
    use crate::domain::capability::{ModelCapability, ModelCapabilitySet};

    fn model(provider: &str, model_id: &str, cost_class: ModelCostClass) -> ModelRecord {
        ModelRecord {
            model_id: format!("{provider}/{model_id}"),
            provider_id: provider.to_string(),
            provider_model_id: model_id.to_string(),
            display_name: model_id.to_string(),
            aliases: vec![model_id.to_string()],
            capabilities: ModelCapabilitySet::new().supported(ModelCapability::Text),
            context_limit: Some(8_192),
            max_output_tokens: Some(1_024),
            pricing: None,
            cost_class,
            cost_evidence: Some(crate::domain::ModelCostEvidence::new(
                "access-policy-test-fixture",
                wind_kernel::Timestamp::now_utc(),
            )),
        }
    }

    fn free_model() -> ModelRecord {
        model("acme", "free-a", ModelCostClass::Free)
    }

    fn paid_model() -> ModelRecord {
        model("acme", "paid-b", ModelCostClass::Paid)
    }

    fn unknown_model() -> ModelRecord {
        model("acme", "mystery-c", ModelCostClass::Unknown)
    }

    #[test]
    fn default_policy_denies_paid_and_unknown() {
        let policy = ModelAccessPolicy::default();
        assert_eq!(policy.mode(), CostRoutingMode::FreeOnly);
        assert_eq!(policy.revision(), INITIAL_POLICY_REVISION);
        assert_eq!(policy.decide(&free_model()), AccessDecision::Eligible);
        assert_eq!(
            policy.decide(&paid_model()),
            AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized)
        );
        assert_eq!(
            policy.decide(&unknown_model()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost)
        );
    }

    #[test]
    fn free_only_ignores_authorization() {
        let policy = ModelAccessPolicy::free_only().with_authorization("acme", "paid-b");
        assert_eq!(
            policy.decide(&paid_model()),
            AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized),
            "authorization must never widen FREE_ONLY"
        );
    }

    #[test]
    fn authorized_paid_fallback_allows_only_authorized_models() {
        let policy = ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![PaidModelAuthorization::new("acme", "paid-b")],
        );
        assert_eq!(policy.decide(&paid_model()), AccessDecision::Eligible);
        assert_eq!(
            policy.decide(&model("acme", "paid-z", ModelCostClass::Paid)),
            AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized)
        );
        assert_eq!(
            policy.decide(&unknown_model()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost),
            "authorization never rescues unknown pricing"
        );
    }

    #[test]
    fn authorization_is_provider_scoped() {
        let policy = ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![PaidModelAuthorization::new("openrouter", "model-x")],
        );
        let openrouter = model("openrouter", "model-x", ModelCostClass::Paid);
        let kira = model("kira", "model-x", ModelCostClass::Paid);
        assert_eq!(policy.decide(&openrouter), AccessDecision::Eligible);
        assert_eq!(
            policy.decide(&kira),
            AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized)
        );
    }

    #[test]
    fn handle_publishes_monotonic_revisions_and_snapshots_are_stable() {
        let handle = ModelAccessPolicyHandle::new(ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            Vec::new(),
        ));
        let first = handle.snapshot();
        assert_eq!(first.revision(), INITIAL_POLICY_REVISION);
        assert!(!first.decide(&paid_model()).is_eligible());

        let second = handle.authorize_paid("acme", "paid-b");
        assert_eq!(second.revision(), INITIAL_POLICY_REVISION + 1);
        assert!(second.decide(&paid_model()).is_eligible());
        assert!(
            !first.decide(&paid_model()).is_eligible(),
            "an in-flight snapshot must not observe a later revision"
        );

        let third = handle.revoke_paid("acme", "paid-b");
        assert_eq!(third.revision(), INITIAL_POLICY_REVISION + 2);
        assert!(!third.decide(&paid_model()).is_eligible());
        assert_eq!(handle.revision(), INITIAL_POLICY_REVISION + 2);
    }

    #[test]
    fn authorization_entries_are_canonical_and_deduplicated() {
        let policy = ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![
                PaidModelAuthorization::new("openrouter", "b"),
                PaidModelAuthorization::new("kira", "a"),
                PaidModelAuthorization::new("openrouter", "b"),
            ],
        );
        let entries = policy.authorized_paid_models();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].provider, "kira");
        assert_eq!(entries[1].provider, "openrouter");
    }

    fn model_with_evidence(
        provider: &str,
        model_id: &str,
        cost_class: ModelCostClass,
        observed_at: Timestamp,
        ttl_ms: Option<u64>,
    ) -> ModelRecord {
        let mut record = model(provider, model_id, cost_class);
        record.cost_evidence = Some(match ttl_ms {
            Some(ttl) => crate::domain::ModelCostEvidence::new("test-observation", observed_at)
                .with_ttl_ms(ttl),
            None => crate::domain::ModelCostEvidence::new("test-observation", observed_at),
        });
        record
    }

    #[test]
    fn fresh_free_evidence_is_eligible() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let record = model_with_evidence(
            "acme",
            "fresh-free",
            ModelCostClass::Free,
            observed,
            Some(60_000),
        );
        assert_eq!(
            ModelAccessPolicy::free_only().decide_at(&record, observed.plus_seconds(30).unwrap()),
            AccessDecision::Eligible
        );
    }

    #[test]
    fn stale_free_evidence_downgrades_to_unknown_and_denies() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let record = model_with_evidence(
            "acme",
            "stale-free",
            ModelCostClass::Free,
            observed,
            Some(60_000),
        );
        assert_eq!(
            ModelAccessPolicy::free_only().decide_at(&record, observed.plus_seconds(61).unwrap()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost),
            "a stale Free classification must never dispatch"
        );
    }

    #[test]
    fn missing_evidence_is_unknown_for_a_declared_free_class() {
        let mut record = model("acme", "no-evidence", ModelCostClass::Free);
        record.cost_evidence = None;
        assert_eq!(
            ModelAccessPolicy::free_only().decide_at(&record, Timestamp::now_utc()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost)
        );
    }

    #[test]
    fn policy_ttl_applies_when_evidence_declares_none() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let record =
            model_with_evidence("acme", "policy-ttl", ModelCostClass::Free, observed, None);
        let short = ModelAccessPolicy::free_only().with_pricing_ttl_ms(Some(60_000));
        assert_eq!(
            short.decide_at(&record, observed.plus_seconds(60).unwrap()),
            AccessDecision::Eligible
        );
        assert_eq!(
            short.decide_at(&record, observed.plus_seconds(61).unwrap()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost)
        );
        let unbounded = ModelAccessPolicy::free_only().with_pricing_ttl_ms(None);
        assert_eq!(
            unbounded.decide_at(&record, observed.plus_seconds(10_000_000).unwrap()),
            AccessDecision::Eligible,
            "explicit None means the operator disabled expiry"
        );
        assert_eq!(short.pricing_ttl_ms(), Some(60_000));
        assert_eq!(unbounded.pricing_ttl_ms(), None);
    }

    #[test]
    fn unknown_cost_is_denied_even_with_authorization() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let record = model_with_evidence("acme", "paid-b", ModelCostClass::Unknown, observed, None);
        let policy = ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![PaidModelAuthorization::new("acme", "paid-b")],
        );
        assert_eq!(
            policy.decide_at(&record, observed),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost),
            "authorization never rescues an unknown price"
        );
    }

    #[test]
    fn stale_paid_evidence_denies_even_when_authorized() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let record = model_with_evidence(
            "acme",
            "paid-b",
            ModelCostClass::Paid,
            observed,
            Some(60_000),
        );
        let policy = ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![PaidModelAuthorization::new("acme", "paid-b")],
        );
        assert_eq!(
            policy.decide_at(&record, observed.plus_seconds(30).unwrap()),
            AccessDecision::Eligible
        );
        assert_eq!(
            policy.decide_at(&record, observed.plus_seconds(61).unwrap()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost),
            "freshness applies to paid models too"
        );
    }

    #[test]
    fn free_to_paid_refresh_is_denied_until_authorized() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let free = model_with_evidence("acme", "model-x", ModelCostClass::Free, observed, None);
        let paid = model_with_evidence("acme", "model-x", ModelCostClass::Paid, observed, None);
        let policy = ModelAccessPolicy::free_only();
        assert_eq!(policy.decide_at(&free, observed), AccessDecision::Eligible);
        assert_eq!(
            policy.decide_at(&paid, observed),
            AccessDecision::Denied(ModelAccessSkipReason::PaidNotAuthorized),
            "a FREE->PAID catalog refresh must deny without explicit authorization"
        );

        let authorized = ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![PaidModelAuthorization::new("acme", "model-x")],
        );
        assert_eq!(
            authorized.decide_at(&paid, observed),
            AccessDecision::Eligible
        );
    }

    #[test]
    fn snapshot_freezes_freshness_at_the_request_instant() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let record = model_with_evidence(
            "acme",
            "snapshot-free",
            ModelCostClass::Free,
            observed,
            Some(60_000),
        );
        let policy = ModelAccessPolicy::free_only().with_pricing_ttl_ms(Some(60_000));
        let snapshot = PolicySnapshot::new_at(policy, observed.plus_seconds(30).unwrap());
        assert_eq!(snapshot.evaluated_at(), observed.plus_seconds(30).unwrap());
        assert_eq!(
            snapshot.decide(&record),
            AccessDecision::Eligible,
            "the snapshot instant governs, not a later wall clock"
        );
        assert_eq!(
            snapshot.decide_at(&record, observed.plus_seconds(61).unwrap()),
            AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost)
        );
    }

    #[test]
    fn catalog_records_are_the_only_input() {
        // The policy only sees canonical descriptors: a catalog whose record
        // declares Free is eligible even if its display name contains "paid".
        let catalog = StaticModelCatalog::new(
            vec![ProviderRecord {
                provider_id: "acme".to_string(),
                protocol: ProviderProtocol::Scripted,
                display_name: "Acme".to_string(),
                default_endpoint: None,
            }],
            vec![model("acme", "definitely-paid-name", ModelCostClass::Free)],
        )
        .unwrap();
        let record = catalog.model("acme/definitely-paid-name").unwrap();
        assert!(ModelAccessPolicy::default().decide(record).is_eligible());
    }
}
