//! Static catalog: provider identity, model identity and capability/pricing
//! metadata. Dynamic discovery is a later phase (G08); G03 freezes a small,
//! explicit catalog. Moved from `wind-model-catalog` at P05.
//!
//! This module owns the catalog *types* and the invariants `validate` enforces.
//! The compiled-in provider and model records live in the `builtin` submodule,
//! split out to keep this file under the architecture file-size ceiling.

mod builtin;

use crate::domain::access::{ModelCostClass, ModelCostEvidence};
use crate::domain::capability::{ModelCapability, ModelCapabilitySet};
use crate::domain::error::ProviderError;
use crate::domain::pricing::{pricing_cost_class, CostEstimate, Pricing};
use wind_kernel::Timestamp;

use super::error::CatalogError;

/// Provider protocol family. Determines the adapter and the set of
/// schema-validated provider options. Protocol names are catalog/configuration
/// data; core logic never matches on a specific provider brand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderProtocol {
    OpenRouter,
    Scripted,
    /// Google's own protocol. Declared so Google-profile models can carry an
    /// honest protocol identity instead of pretending the Google API is
    /// OpenRouter-compatible (WP02 plan §3). The native/compatible wire path is
    /// not implemented yet: dispatch is rejected until a probe locks it down.
    Google,
}

impl ProviderProtocol {
    pub const ALL: [ProviderProtocol; 3] = [
        ProviderProtocol::OpenRouter,
        ProviderProtocol::Scripted,
        ProviderProtocol::Google,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderProtocol::OpenRouter => "openrouter",
            ProviderProtocol::Scripted => "scripted",
            ProviderProtocol::Google => "google",
        }
    }

    #[allow(clippy::should_implement_trait)]
    pub fn from_str(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.as_str() == value)
    }
}

/// Provider identity. A provider is not an account, endpoint or credential;
/// those belong to a `ProviderInstance` configured by the application.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderRecord {
    pub provider_id: String,
    pub protocol: ProviderProtocol,
    pub display_name: String,
    pub default_endpoint: Option<String>,
}

/// Model identity plus capability and pricing metadata.
#[derive(Debug, Clone, PartialEq)]
pub struct ModelRecord {
    /// Internal catalog id (stable; used in persisted metadata).
    pub model_id: String,
    pub provider_id: String,
    /// Provider-facing model id.
    pub provider_model_id: String,
    pub display_name: String,
    pub aliases: Vec<String>,
    pub capabilities: ModelCapabilitySet,
    /// `None` means the limit is unknown, not unlimited.
    pub context_limit: Option<u64>,
    pub max_output_tokens: Option<u64>,
    pub pricing: Option<Pricing>,
    /// Canonical cost class normalized by the provider layer (P36). Verified
    /// USD pricing (when present) must agree with it; a provider-declared free
    /// tier may set `Free` without USD prices, but a missing price never
    /// defaults to `Free`.
    pub cost_class: ModelCostClass,
    /// P37 provenance for `cost_class`: where and when the classification was
    /// observed, with an optional evidence-level TTL. A non-`Unknown` class
    /// without evidence is rejected by catalog validation, and evidence older
    /// than the policy TTL downgrades the model to `Unknown` (always denied).
    pub cost_evidence: Option<ModelCostEvidence>,
}

impl ModelRecord {
    pub fn matches(&self, needle: &str) -> bool {
        self.model_id == needle
            || self.provider_model_id == needle
            || self.aliases.iter().any(|alias| alias == needle)
    }

    /// Cost class implied by the verified price snapshot, when it can be
    /// determined from metadata alone.
    pub fn pricing_cost_class(&self) -> Option<ModelCostClass> {
        self.pricing.as_ref().and_then(pricing_cost_class)
    }

    /// Cost class the access policy may trust at `now`.
    ///
    /// Fail-closed:
    /// * `Unknown` stays `Unknown`;
    /// * a non-`Unknown` class needs fresh
    ///   [`ModelCostEvidence`](crate::domain::access::ModelCostEvidence) —
    ///   missing, unparsable or stale evidence resolves to `Unknown`;
    /// * evidence older than the effective TTL (evidence-level override, else
    ///   the policy TTL) is stale.
    pub fn effective_cost_class(
        &self,
        now: Timestamp,
        policy_ttl_ms: Option<u64>,
    ) -> ModelCostClass {
        if self.cost_class == ModelCostClass::Unknown {
            return ModelCostClass::Unknown;
        }
        match &self.cost_evidence {
            Some(evidence) if evidence.is_fresh(now, policy_ttl_ms) => self.cost_class,
            _ => ModelCostClass::Unknown,
        }
    }

    /// Whether an explicit authorization covers this record.
    pub fn authorized_by(&self, authorization: &crate::domain::PaidModelAuthorization) -> bool {
        authorization.matches(
            &self.provider_id,
            &self.model_id,
            &self.provider_model_id,
            &self.aliases,
        )
    }
}

/// A resolved model together with its provider identity.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedModel {
    pub model: ModelRecord,
    pub provider: ProviderRecord,
}

/// Static catalog.
#[derive(Debug, Clone, Default)]
pub struct StaticModelCatalog {
    providers: Vec<ProviderRecord>,
    models: Vec<ModelRecord>,
}

impl StaticModelCatalog {
    pub fn new(
        providers: Vec<ProviderRecord>,
        models: Vec<ModelRecord>,
    ) -> Result<Self, CatalogError> {
        let catalog = Self { providers, models };
        catalog.validate()?;
        Ok(catalog)
    }

    /// Catalog shipped for the G03 MVP: one real provider (OpenRouter) and the
    /// deterministic scripted provider used by CI.
    pub fn builtin() -> Self {
        Self {
            providers: builtin::providers(),
            models: builtin::models(),
        }
    }

    pub fn providers(&self) -> &[ProviderRecord] {
        &self.providers
    }

    pub fn models(&self) -> &[ModelRecord] {
        &self.models
    }

    /// WP02 checklist: every target role model present in this catalog, in
    /// `TARGET_MODEL_IDS` order. Missing entries are skipped; use
    /// [`StaticModelCatalog::target_model_checklist`] to detect gaps.
    pub fn target_models(&self) -> Vec<&ModelRecord> {
        super::target_models::TARGET_MODEL_IDS
            .iter()
            .filter_map(|model_id| self.model(model_id))
            .collect()
    }

    /// WP02 checklist as `(model_id, present, capability_set)` triples, so a
    /// caller can report both gaps and the fail-closed capability status.
    pub fn target_model_checklist(&self) -> Vec<(&'static str, bool, Option<ModelCapabilitySet>)> {
        super::target_models::TARGET_MODEL_IDS
            .iter()
            .map(|model_id| {
                let record = self.model(model_id);
                (
                    *model_id,
                    record.is_some(),
                    record.map(|record| record.capabilities.clone()),
                )
            })
            .collect()
    }

    pub fn provider(&self, provider_id: &str) -> Option<&ProviderRecord> {
        self.providers
            .iter()
            .find(|provider| provider.provider_id == provider_id)
    }

    pub fn model(&self, model_id_or_alias: &str) -> Option<&ModelRecord> {
        self.models
            .iter()
            .find(|model| model.matches(model_id_or_alias))
    }

    /// Resolve a model together with its provider; fails when the model or its
    /// provider reference is unknown.
    pub fn resolve(&self, model_id_or_alias: &str) -> Result<ResolvedModel, CatalogError> {
        let model = self
            .model(model_id_or_alias)
            .ok_or_else(|| CatalogError::UnknownModel(model_id_or_alias.to_string()))?
            .clone();
        let provider = self
            .provider(&model.provider_id)
            .ok_or_else(|| {
                CatalogError::DanglingProvider(model.model_id.clone(), model.provider_id.clone())
            })?
            .clone();
        Ok(ResolvedModel { model, provider })
    }

    /// Capability gate. Called before any credential resolution or dispatch.
    pub fn capability_check(
        &self,
        model_id_or_alias: &str,
        required: &[ModelCapability],
    ) -> Result<ResolvedModel, ProviderError> {
        let resolved = self.resolve(model_id_or_alias).map_err(|error| {
            ProviderError::new(
                crate::domain::error::ProviderErrorKind::CapabilityUnsupported,
                error.to_string(),
            )
        })?;
        resolved.model.capabilities.require(required)?;
        Ok(resolved)
    }

    /// Cost estimate for a request. Unknown pricing yields
    /// [`CostEstimate::Unknown`]; the caller must not silently substitute 0.
    pub fn estimate_cost(
        &self,
        model_id_or_alias: &str,
        input_tokens: u64,
        output_tokens: u64,
    ) -> CostEstimate {
        match self
            .model(model_id_or_alias)
            .and_then(|model| model.pricing.as_ref())
        {
            Some(pricing) => pricing.estimate(input_tokens, output_tokens),
            None => CostEstimate::Unknown,
        }
    }

    fn validate(&self) -> Result<(), CatalogError> {
        let mut seen = std::collections::BTreeSet::new();
        for provider in &self.providers {
            if provider.provider_id.trim().is_empty() {
                return Err(CatalogError::InvalidEntry(
                    provider.provider_id.clone(),
                    "provider id must be non-empty".to_string(),
                ));
            }
            if !seen.insert(format!("provider:{}", provider.provider_id)) {
                return Err(CatalogError::DuplicateId(provider.provider_id.clone()));
            }
        }
        seen.clear();
        for model in &self.models {
            if model.model_id.trim().is_empty() {
                return Err(CatalogError::InvalidEntry(
                    model.model_id.clone(),
                    "model id must be non-empty".to_string(),
                ));
            }
            if !seen.insert(format!("model:{}", model.model_id)) {
                return Err(CatalogError::DuplicateId(model.model_id.clone()));
            }
            // `ModelRecord::matches` resolves a record by its provider-facing
            // id, so two records sharing one `provider_model_id` make the
            // selected provider an accident of `resolve()` ordering. Own
            // namespace: a record's upstream id may legitimately equal one of
            // its own aliases.
            if !seen.insert(format!("provider_model:{}", model.provider_model_id)) {
                return Err(CatalogError::DuplicateId(model.provider_model_id.clone()));
            }
            for alias in &model.aliases {
                if !seen.insert(format!("alias:{alias}")) {
                    return Err(CatalogError::DuplicateId(alias.clone()));
                }
            }
            if self.provider(&model.provider_id).is_none() {
                return Err(CatalogError::DanglingProvider(
                    model.model_id.clone(),
                    model.provider_id.clone(),
                ));
            }
            if model.capabilities.is_empty() {
                return Err(CatalogError::InvalidEntry(
                    model.model_id.clone(),
                    "model must declare at least TEXT".to_string(),
                ));
            }
            // P36: a declared cost class must never contradict verified
            // pricing. A catalog cannot mark a positive-price model Free (or
            // vice versa) by mistake, so the access policy can trust it.
            if let Some(derived) = model.pricing_cost_class() {
                if derived != model.cost_class {
                    return Err(CatalogError::InvalidEntry(
                        model.model_id.clone(),
                        format!(
                            "cost_class {} contradicts verified pricing ({derived})",
                            model.cost_class
                        ),
                    ));
                }
            }
            // P37: a non-Unknown class is a claim that must carry provenance;
            // without evidence it would be trusted indefinitely.
            match &model.cost_evidence {
                None if model.cost_class != ModelCostClass::Unknown => {
                    return Err(CatalogError::InvalidEntry(
                        model.model_id.clone(),
                        format!(
                            "cost_class {} requires pricing evidence (source + observed_at)",
                            model.cost_class
                        ),
                    ));
                }
                Some(evidence) if evidence.source.trim().is_empty() => {
                    return Err(CatalogError::InvalidEntry(
                        model.model_id.clone(),
                        "pricing evidence source must not be empty".to_string(),
                    ));
                }
                Some(_) => {}
                None => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    // Needed by the assertions below only, so they are imported here rather
    // than at module level: a non-test build would flag them as unused.
    use crate::domain::access::ModelCostEvidence;
    use crate::domain::capability::CapabilitySupport;

    #[test]
    fn builtin_catalog_is_valid_and_resolves_aliases() {
        let catalog = StaticModelCatalog::builtin();
        let resolved = catalog.resolve("mvp-smoke").unwrap();
        assert_eq!(resolved.model.provider_model_id, "openai/gpt-4o-mini");
        assert_eq!(resolved.provider.protocol, ProviderProtocol::OpenRouter);
        assert!(catalog.resolve("does-not-exist").is_err());
    }

    #[test]
    fn unknown_price_is_unknown_not_zero() {
        let catalog = StaticModelCatalog::builtin();
        assert_eq!(
            catalog.estimate_cost("scripted", 100, 100),
            CostEstimate::Unknown
        );
        assert!(catalog.estimate_cost("mvp-smoke", 1_000, 1_000).is_known());
    }

    #[test]
    fn capability_gate_blocks_text_only_model() {
        let catalog = StaticModelCatalog::builtin();
        assert!(catalog
            .capability_check("scripted/text-only", &[ModelCapability::Text])
            .is_ok());
        let error = catalog
            .capability_check("scripted/text-only", &[ModelCapability::Vision])
            .unwrap_err();
        assert_eq!(
            error.kind,
            crate::domain::error::ProviderErrorKind::CapabilityUnsupported
        );
        // Unknown capability (VISION on gpt-4o-mini was never verified) is
        // rejected too.
        let model = catalog.model("gpt-4o-mini").unwrap();
        assert_eq!(
            model.capabilities.support(ModelCapability::Vision),
            CapabilitySupport::Unknown
        );
        assert!(catalog
            .capability_check("gpt-4o-mini", &[ModelCapability::Vision])
            .is_err());
    }

    #[test]
    fn unknown_context_limit_is_none() {
        let catalog = StaticModelCatalog::builtin();
        let model = catalog.model("scripted/unknown-limits").unwrap();
        assert_eq!(model.context_limit, None);
    }

    #[test]
    fn builtin_cost_classes_are_explicit() {
        let catalog = StaticModelCatalog::builtin();
        let class = |needle: &str| catalog.model(needle).unwrap().cost_class;
        assert_eq!(class("kira/glm-5.3-free"), ModelCostClass::Free);
        assert_eq!(class("kira/deepseek-v4-flash-free"), ModelCostClass::Free);
        assert_eq!(class("kira/glm-5.3-flash"), ModelCostClass::Unknown);
        assert_eq!(class("openrouter/openai/gpt-4o-mini"), ModelCostClass::Paid);
        assert_eq!(
            class("openrouter/thinkingmachines/inkling:free"),
            ModelCostClass::Free
        );
        assert_eq!(class("scripted/main"), ModelCostClass::Free);
    }

    #[test]
    fn declared_cost_class_must_agree_with_verified_pricing() {
        let catalog = StaticModelCatalog::builtin();
        let providers = catalog.providers().to_vec();
        let mut model = catalog.model("scripted/main").unwrap().clone();
        model.pricing = Some(Pricing {
            input_per_million_usd: Some(1.0),
            output_per_million_usd: Some(2.0),
            cache_read_per_million_usd: None,
            cache_write_per_million_usd: None,
            source: "test".to_string(),
            version: None,
            observed_at: Timestamp::from_unix_seconds(0).unwrap(),
        });
        // Declared Free, but verified pricing is positive: rejected.
        assert!(StaticModelCatalog::new(providers.clone(), vec![model.clone()]).is_err());
        model.cost_class = ModelCostClass::Paid;
        assert!(StaticModelCatalog::new(providers, vec![model]).is_ok());
    }

    #[test]
    fn declared_cost_class_requires_pricing_evidence() {
        let catalog = StaticModelCatalog::builtin();
        let providers = catalog.providers().to_vec();
        let mut model = catalog.model("scripted/main").unwrap().clone();
        model.cost_evidence = None;
        assert!(
            StaticModelCatalog::new(providers.clone(), vec![model.clone()]).is_err(),
            "a non-Unknown class without evidence would be trusted indefinitely"
        );
        model.cost_evidence = Some(ModelCostEvidence::new("", Timestamp::now_utc()));
        assert!(
            StaticModelCatalog::new(providers.clone(), vec![model.clone()]).is_err(),
            "an empty evidence source is not provenance"
        );
        model.cost_evidence = Some(ModelCostEvidence::new(
            "test-observation",
            Timestamp::now_utc(),
        ));
        assert!(StaticModelCatalog::new(providers, vec![model]).is_ok());
    }

    #[test]
    fn effective_cost_class_is_fail_closed_on_age() {
        let observed = Timestamp::from_unix_seconds(1_800_000_000).unwrap();
        let mut model = ModelRecord {
            model_id: "acme/fresh".to_string(),
            provider_id: "acme".to_string(),
            provider_model_id: "fresh".to_string(),
            display_name: "Fresh".to_string(),
            aliases: Vec::new(),
            capabilities: ModelCapabilitySet::new().supported(ModelCapability::Text),
            context_limit: None,
            max_output_tokens: None,
            pricing: None,
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(
                ModelCostEvidence::new("provider-declared-free-tier", observed).with_ttl_ms(1_000),
            ),
        };
        assert_eq!(
            model.effective_cost_class(observed.plus_seconds(1).unwrap(), Some(86_400_000)),
            ModelCostClass::Free
        );
        assert_eq!(
            model.effective_cost_class(observed.plus_seconds(2).unwrap(), Some(86_400_000)),
            ModelCostClass::Unknown,
            "evidence-level TTL overrides the policy TTL"
        );
        model.cost_evidence = None;
        assert_eq!(
            model.effective_cost_class(observed, None),
            ModelCostClass::Unknown,
            "missing evidence is never trusted"
        );
    }
}
