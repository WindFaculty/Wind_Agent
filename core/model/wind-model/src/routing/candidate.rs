//! Route candidates: the unit the router selects and falls back through.
//!
//! A candidate is one configured provider instance pinned to one catalog model,
//! plus the resolved capability metadata. Candidate construction enforces every
//! pre-dispatch gate (access/cost, capability, budget, provider-option
//! protocol agreement) so the dispatch loop only sees routes that are legal to
//! call. Denied candidates stay in the list marked [`CandidateAccess::Denied`]
//! so the exhaustion summary can explain *why* they were never dispatched.

use crate::application::config::ProviderInstanceConfig;
use crate::catalog::{ResolvedModel, StaticModelCatalog};
use crate::domain::{CostRoutingMode, ModelAccessSkipReason, ModelCostClass, ProviderError};
use crate::routing::access::PolicySnapshot;
use crate::routing::budget::RouteKey;
use crate::routing::instance::select_instance;
use crate::routing::options::provider_options_protocol;
use std::collections::BTreeMap;

/// Access-policy verdict for one candidate, computed once per logical request
/// against that request's [`PolicySnapshot`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateAccess {
    Eligible,
    Denied(ModelAccessSkipReason),
}

impl CandidateAccess {
    pub const fn is_eligible(self) -> bool {
        matches!(self, CandidateAccess::Eligible)
    }
}

/// One dispatchable route. `preflight_error` marks a candidate that must not be
/// dispatched (for example a fallback speaking another protocol than the
/// request's provider options); it is recorded in attempt diagnostics instead.
#[derive(Debug, Clone)]
pub struct RouteCandidate {
    pub instance: ProviderInstanceConfig,
    pub resolved: ResolvedModel,
    pub is_fallback: bool,
    pub preflight_error: Option<ProviderError>,
    /// Cost/access verdict from the request's policy snapshot.
    pub access: CandidateAccess,
    /// Canonical cost class of the resolved model (diagnostics).
    pub cost_class: ModelCostClass,
}

impl RouteCandidate {
    pub fn instance_id(&self) -> &str {
        self.instance.instance_id.as_str()
    }

    pub fn provider_id(&self) -> &str {
        &self.instance.provider_id
    }

    pub fn model_id(&self) -> &str {
        &self.instance.model_id
    }

    pub fn key(&self) -> RouteKey {
        RouteKey::new(self.instance_id(), self.provider_id(), self.model_id())
    }

    /// Capability gate for this candidate, evaluated against the request's
    /// required capabilities.
    pub fn capability_ok(&self, required: &[crate::domain::ModelCapability]) -> bool {
        self.resolved.model.capabilities.require(required).is_ok()
    }
}

/// Build the ordered candidate list: primary first, then the configured
/// fallback models (only when fallback is enabled). Fallbacks that fail the
/// capability gate or the budget gate are skipped; fallbacks whose provider
/// options do not match the request protocol are kept with a
/// [`RouteCandidate::preflight_error`] so the rejection is still visible in
/// attempt diagnostics.
///
/// Access/cost ranking (P36/P37): eligible free candidates always rank ahead
/// of eligible paid candidates, in every routing mode. In
/// `AuthorizedPaidFallback` an authorized paid route is only considered after
/// every eligible free candidate; there is no mode in which a paid route
/// precedes a free one. Denied candidates keep their configured relative order
/// and are always last (they are never dispatched). The sort is stable, so the
/// configured model preference and fallback order are preserved inside each
/// rank.
#[allow(clippy::too_many_arguments)]
pub fn build_candidates(
    instances: &BTreeMap<String, ProviderInstanceConfig>,
    catalog: &StaticModelCatalog,
    access: &PolicySnapshot,
    request_options: Option<&crate::domain::ProviderOptions>,
    requested_model: &str,
    resolved: &ResolvedModel,
    required_capabilities: &[crate::domain::ModelCapability],
    fallback_enabled: bool,
    mut budget_check: impl FnMut(&ResolvedModel) -> Result<(), ProviderError>,
) -> Vec<RouteCandidate> {
    let Some(primary) = select_instance(instances, catalog, requested_model, resolved) else {
        return Vec::new();
    };
    let mut candidates = vec![candidate_for(
        primary.clone(),
        resolved.clone(),
        false,
        None,
        access,
    )];
    if fallback_enabled {
        for fallback_model in &primary.fallback_model_ids {
            let Ok(fallback) = catalog.resolve(fallback_model) else {
                continue;
            };
            let Some(instance) = select_instance(instances, catalog, fallback_model, &fallback)
            else {
                continue;
            };
            if candidates
                .iter()
                .any(|existing| existing.instance_id() == instance.instance_id.as_str())
            {
                continue;
            }
            if fallback
                .model
                .capabilities
                .require(required_capabilities)
                .is_err()
            {
                continue;
            }
            if budget_check(&fallback).is_err() {
                continue;
            }
            let resolved_for_instance = catalog
                .resolve(&instance.model_id)
                .unwrap_or_else(|_| fallback.clone());
            let preflight_error = provider_options_protocol(request_options, instance).err();
            candidates.push(candidate_for(
                instance.clone(),
                resolved_for_instance,
                true,
                preflight_error,
                access,
            ));
        }
    }
    candidates.sort_by_key(|candidate| access_rank(candidate, access.mode()));
    candidates
}

fn candidate_for(
    instance: ProviderInstanceConfig,
    resolved: ResolvedModel,
    is_fallback: bool,
    preflight_error: Option<ProviderError>,
    access: &PolicySnapshot,
) -> RouteCandidate {
    // Diagnostics/ranking use the *effective* class at the snapshot instant:
    // stale evidence means Unknown, never a free pass.
    let cost_class = resolved
        .model
        .effective_cost_class(access.evaluated_at(), access.pricing_ttl_ms());
    let access = match access.decide(&resolved.model) {
        crate::domain::AccessDecision::Eligible => CandidateAccess::Eligible,
        crate::domain::AccessDecision::Denied(reason) => CandidateAccess::Denied(reason),
    };
    RouteCandidate {
        instance,
        resolved,
        is_fallback,
        preflight_error,
        access,
        cost_class,
    }
}

fn access_rank(candidate: &RouteCandidate, _mode: CostRoutingMode) -> u8 {
    match candidate.access {
        CandidateAccess::Denied(_) => 2,
        CandidateAccess::Eligible => match candidate.cost_class {
            ModelCostClass::Paid => 1,
            ModelCostClass::Free | ModelCostClass::Unknown => 0,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{ModelRecord, ProviderProtocol, ProviderRecord};
    use crate::domain::capability::{ModelCapability, ModelCapabilitySet};
    use crate::domain::{PaidModelAuthorization, UnknownCostPolicy};
    use crate::routing::ModelAccessPolicy;

    fn provider(id: &str) -> ProviderRecord {
        ProviderRecord {
            provider_id: id.to_string(),
            protocol: ProviderProtocol::Scripted,
            display_name: id.to_string(),
            default_endpoint: None,
        }
    }

    fn model(provider_id: &str, id: &str, cost_class: ModelCostClass) -> ModelRecord {
        ModelRecord {
            model_id: format!("{provider_id}/{id}"),
            provider_id: provider_id.to_string(),
            provider_model_id: id.to_string(),
            display_name: id.to_string(),
            aliases: vec![id.to_string()],
            capabilities: ModelCapabilitySet::new().supported(ModelCapability::Text),
            context_limit: Some(8_192),
            max_output_tokens: Some(1_024),
            pricing: None,
            cost_class,
            cost_evidence: Some(crate::domain::ModelCostEvidence::new(
                "candidate-test-fixture",
                wind_kernel::Timestamp::now_utc(),
            )),
        }
    }

    fn instance(
        id: &str,
        provider: &str,
        model_id: &str,
        fallbacks: Vec<&str>,
    ) -> ProviderInstanceConfig {
        ProviderInstanceConfig {
            instance_id: crate::domain::ProviderInstanceId::new(id),
            provider_id: provider.to_string(),
            protocol: ProviderProtocol::Scripted,
            endpoint: None,
            credential_ref: None,
            model_id: model_id.to_string(),
            fallback_model_ids: fallbacks.into_iter().map(str::to_string).collect(),
            timeouts: crate::domain::RequestTimeouts::default(),
            max_output_tokens: None,
        }
    }

    #[test]
    fn configured_order_is_kept_within_the_same_access_rank() {
        let catalog = StaticModelCatalog::new(
            vec![provider("acme")],
            vec![
                model("acme", "primary", ModelCostClass::Free),
                model("acme", "fallback", ModelCostClass::Free),
            ],
        )
        .unwrap();
        let instances: BTreeMap<String, ProviderInstanceConfig> = vec![
            instance("primary", "acme", "acme/primary", vec!["acme/fallback"]),
            instance("fallback", "acme", "acme/fallback", vec![]),
        ]
        .into_iter()
        .map(|instance| (instance.instance_id.to_string(), instance))
        .collect();
        let access = PolicySnapshot::new(ModelAccessPolicy::default());
        let candidates = build_candidates(
            &instances,
            &catalog,
            &access,
            None,
            "acme/primary",
            &catalog.resolve("acme/primary").unwrap(),
            &[ModelCapability::Text],
            true,
            |_| Ok(()),
        );
        let order: Vec<&str> = candidates.iter().map(RouteCandidate::instance_id).collect();
        assert_eq!(order, vec!["primary", "fallback"]);
    }

    #[test]
    fn authorized_paid_is_ranked_behind_free_and_denied_is_last() {
        let catalog = StaticModelCatalog::new(
            vec![provider("acme")],
            vec![
                model("acme", "paid", ModelCostClass::Paid),
                model("acme", "free", ModelCostClass::Free),
                model("acme", "mystery", ModelCostClass::Unknown),
            ],
        )
        .unwrap();
        let instances: BTreeMap<String, ProviderInstanceConfig> = vec![
            instance(
                "paid",
                "acme",
                "acme/paid",
                vec!["acme/free", "acme/mystery"],
            ),
            instance("free", "acme", "acme/free", vec![]),
            instance("mystery", "acme", "acme/mystery", vec![]),
        ]
        .into_iter()
        .map(|instance| (instance.instance_id.to_string(), instance))
        .collect();
        let access = PolicySnapshot::new(ModelAccessPolicy::new(
            CostRoutingMode::AuthorizedPaidFallback,
            UnknownCostPolicy::Deny,
            vec![PaidModelAuthorization::new("acme", "paid")],
        ));
        let candidates = build_candidates(
            &instances,
            &catalog,
            &access,
            None,
            "acme/paid",
            &catalog.resolve("acme/paid").unwrap(),
            &[ModelCapability::Text],
            true,
            |_| Ok(()),
        );
        let order: Vec<(&str, CandidateAccess)> = candidates
            .iter()
            .map(|candidate| (candidate.instance_id(), candidate.access))
            .collect();
        assert_eq!(
            order,
            vec![
                ("free", CandidateAccess::Eligible),
                ("paid", CandidateAccess::Eligible),
                (
                    "mystery",
                    CandidateAccess::Denied(ModelAccessSkipReason::UnknownModelCost)
                ),
            ]
        );
    }

    #[test]
    fn free_only_marks_paid_and_unknown_denied() {
        let catalog = StaticModelCatalog::new(
            vec![provider("acme")],
            vec![
                model("acme", "paid", ModelCostClass::Paid),
                model("acme", "free", ModelCostClass::Free),
            ],
        )
        .unwrap();
        let instances: BTreeMap<String, ProviderInstanceConfig> = vec![
            instance("paid", "acme", "acme/paid", vec!["acme/free"]),
            instance("free", "acme", "acme/free", vec![]),
        ]
        .into_iter()
        .map(|instance| (instance.instance_id.to_string(), instance))
        .collect();
        let access = PolicySnapshot::new(ModelAccessPolicy::default());
        let candidates = build_candidates(
            &instances,
            &catalog,
            &access,
            None,
            "acme/paid",
            &catalog.resolve("acme/paid").unwrap(),
            &[ModelCapability::Text],
            true,
            |_| Ok(()),
        );
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].instance_id(), "free");
        assert_eq!(
            candidates[1].access,
            CandidateAccess::Denied(ModelAccessSkipReason::PaidNotAuthorized)
        );
    }
}
