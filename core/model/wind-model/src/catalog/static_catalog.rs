//! Static catalog: provider identity, model identity and capability/pricing
//! metadata. Dynamic discovery is a later phase (G08); G03 freezes a small,
//! explicit catalog. Moved from `wind-model-catalog` at P05.

use crate::domain::capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};
use crate::domain::error::ProviderError;
use crate::domain::pricing::{CostEstimate, Pricing};
use wind_kernel::Timestamp;

use super::error::CatalogError;

/// Provider protocol family. Determines the adapter and the set of
/// schema-validated provider options. Protocol names are catalog/configuration
/// data; core logic never matches on a specific provider brand.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProviderProtocol {
    OpenRouter,
    Scripted,
}

impl ProviderProtocol {
    pub const ALL: [ProviderProtocol; 2] =
        [ProviderProtocol::OpenRouter, ProviderProtocol::Scripted];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderProtocol::OpenRouter => "openrouter",
            ProviderProtocol::Scripted => "scripted",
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
}

impl ModelRecord {
    pub fn matches(&self, needle: &str) -> bool {
        self.model_id == needle
            || self.provider_model_id == needle
            || self.aliases.iter().any(|alias| alias == needle)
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
        let openrouter = ProviderRecord {
            provider_id: "openrouter".to_string(),
            protocol: ProviderProtocol::OpenRouter,
            display_name: "OpenRouter".to_string(),
            default_endpoint: Some("https://openrouter.ai/api/v1".to_string()),
        };
        let scripted = ProviderRecord {
            provider_id: "scripted".to_string(),
            protocol: ProviderProtocol::Scripted,
            display_name: "Scripted (deterministic)".to_string(),
            default_endpoint: None,
        };
        let kira = ProviderRecord {
            provider_id: "kira".to_string(),
            protocol: ProviderProtocol::OpenRouter,
            display_name: "KiraAI (Chat Completions)".to_string(),
            default_endpoint: Some("https://kiraai.vn/api/v1".to_string()),
        };

        let observed = Timestamp::parse("2026-09-11T00:00:00Z")
            .expect("catalog observation timestamp is canonical");
        let openrouter_pricing = |input: f64, output: f64| Pricing {
            input_per_million_usd: Some(input),
            output_per_million_usd: Some(output),
            cache_read_per_million_usd: None,
            cache_write_per_million_usd: None,
            source: "sp-06-openrouter-models-endpoint".to_string(),
            version: Some("2026-09-11".to_string()),
            observed_at: observed,
        };

        let text_tool_stream = ModelCapabilitySet::new()
            .supported(ModelCapability::Text)
            .supported(ModelCapability::Streaming)
            .supported(ModelCapability::Tools);

        let models = vec![
            ModelRecord {
                model_id: "kira/glm-5.3-flash".to_string(),
                provider_id: "kira".to_string(),
                provider_model_id: "glm-5.3-flash".to_string(),
                display_name: "GLM 5.3 Flash (KiraAI)".to_string(),
                aliases: vec!["glm-5.3-flash".to_string()],
                capabilities: text_tool_stream.clone(),
                // KiraAI /api/v1/models, observed 2026-09-12. Provider-reported
                // limits; do not infer USD pricing from the VND price fields.
                context_limit: Some(1_000_000),
                max_output_tokens: Some(131_000),
                pricing: None,
            },
            ModelRecord {
                model_id: "kira/glm-5.3-free".to_string(),
                provider_id: "kira".to_string(),
                provider_model_id: "glm-5.3-free".to_string(),
                display_name: "GLM 5.3 Free (KiraAI)".to_string(),
                aliases: vec!["glm-5.3-free".to_string()],
                capabilities: text_tool_stream.clone(),
                // KiraAI /api/v1/models, observed 2026-09-13. Free tier; no
                // verified USD pricing source (VND fields are not converted).
                context_limit: Some(1_000_000),
                max_output_tokens: Some(128_000),
                pricing: None,
            },
            ModelRecord {
                model_id: "kira/deepseek-v4-flash-free".to_string(),
                provider_id: "kira".to_string(),
                provider_model_id: "deepseek-v4-flash-free".to_string(),
                display_name: "DeepSeek V4 Flash Free (KiraAI)".to_string(),
                aliases: vec!["deepseek-v4-flash-free".to_string()],
                capabilities: text_tool_stream.clone(),
                // KiraAI /api/v1/models does not report limits or pricing;
                // unknown values must stay unknown (G03 §22), not guessed.
                context_limit: None,
                max_output_tokens: None,
                pricing: None,
            },
            ModelRecord {
                model_id: "kira/nex-agi/nex-n2.5-mini:free".to_string(),
                provider_id: "kira".to_string(),
                provider_model_id: "nex-agi/nex-n2.5-mini:free".to_string(),
                display_name: "Nex-N2.5-Mini free (OpenRouter)".to_string(),
                aliases: vec!["nex-agi/nex-n2.5-mini:free".to_string()],
                capabilities: text_tool_stream.clone(),
                // OpenRouter /api/v1/models, observed 2026-09-14: context
                // 262,144 / max completion 235,929; prompt/completion USD 0.
                context_limit: Some(262_144),
                max_output_tokens: Some(235_929),
                pricing: Some(openrouter_pricing(0.0, 0.0)),
            },
            ModelRecord {
                model_id: "openrouter/openai/gpt-4o-mini".to_string(),
                provider_id: "openrouter".to_string(),
                provider_model_id: "openai/gpt-4o-mini".to_string(),
                display_name: "GPT-4o mini (OpenRouter)".to_string(),
                aliases: vec!["gpt-4o-mini".to_string(), "mvp-smoke".to_string()],
                capabilities: text_tool_stream.clone(),
                context_limit: Some(128_000),
                max_output_tokens: Some(16_384),
                pricing: Some(openrouter_pricing(0.15, 0.60)),
            },
            ModelRecord {
                model_id: "openrouter/anthropic/claude-sonnet-5".to_string(),
                provider_id: "openrouter".to_string(),
                provider_model_id: "anthropic/claude-sonnet-5".to_string(),
                display_name: "Claude Sonnet 5 (OpenRouter)".to_string(),
                aliases: vec!["claude-sonnet-5".to_string(), "mvp-primary".to_string()],
                capabilities: text_tool_stream.clone(),
                context_limit: Some(1_000_000),
                max_output_tokens: Some(64_000),
                pricing: Some(openrouter_pricing(2.0, 10.0)),
            },
            ModelRecord {
                model_id: "openrouter/openai/gpt-5.1".to_string(),
                provider_id: "openrouter".to_string(),
                provider_model_id: "openai/gpt-5.1".to_string(),
                display_name: "GPT-5.1 (OpenRouter)".to_string(),
                aliases: vec!["gpt-5.1".to_string(), "mvp-fallback".to_string()],
                capabilities: text_tool_stream.clone(),
                context_limit: Some(400_000),
                max_output_tokens: Some(128_000),
                pricing: Some(openrouter_pricing(1.25, 10.0)),
            },
            ModelRecord {
                model_id: "openrouter/poolside/laguna-s-2.1:free".to_string(),
                provider_id: "openrouter".to_string(),
                provider_model_id: "poolside/laguna-s-2.1:free".to_string(),
                display_name: "Poolside Laguna S 2.1 (free, OpenRouter)".to_string(),
                aliases: vec!["laguna-s-2.1:free".to_string()],
                capabilities: text_tool_stream.clone(),
                // OpenRouter /api/v1/models, observed 2026-09-16: context
                // 262,144 / max completion 32,768; prompt/completion USD 0.
                context_limit: Some(262_144),
                max_output_tokens: Some(32_768),
                pricing: Some(openrouter_pricing(0.0, 0.0)),
            },
            ModelRecord {
                model_id: "openrouter/thinkingmachines/inkling:free".to_string(),
                provider_id: "openrouter".to_string(),
                provider_model_id: "thinkingmachines/inkling:free".to_string(),
                display_name: "Thinking Machines Inkling (free, OpenRouter)".to_string(),
                aliases: vec!["thinkingmachines/inkling:free".to_string()],
                capabilities: text_tool_stream.clone(),
                // OpenRouter /api/v1/models, observed 2026-09-16: context
                // 1,048,576 / max completion 262,144; prompt/completion USD 0.
                context_limit: Some(1_048_576),
                max_output_tokens: Some(262_144),
                pricing: Some(openrouter_pricing(0.0, 0.0)),
            },
            ModelRecord {
                model_id: "scripted/main".to_string(),
                provider_id: "scripted".to_string(),
                provider_model_id: "scripted/v1".to_string(),
                display_name: "Scripted model".to_string(),
                aliases: vec!["scripted".to_string(), "scripted/echo".to_string()],
                capabilities: ModelCapabilitySet::new()
                    .supported(ModelCapability::Text)
                    .supported(ModelCapability::Streaming)
                    .supported(ModelCapability::Tools),
                context_limit: Some(8_192),
                max_output_tokens: Some(2_048),
                // Scripted provider consumes no paid quota; pricing is still
                // UNKNOWN because there is no verified price source.
                pricing: None,
            },
            ModelRecord {
                model_id: "scripted/fallback".to_string(),
                provider_id: "scripted".to_string(),
                provider_model_id: "scripted/fallback-v1".to_string(),
                display_name: "Scripted fallback model".to_string(),
                aliases: vec!["scripted-fallback".to_string()],
                capabilities: ModelCapabilitySet::new()
                    .supported(ModelCapability::Text)
                    .supported(ModelCapability::Streaming),
                context_limit: Some(8_192),
                max_output_tokens: Some(2_048),
                pricing: None,
            },
            ModelRecord {
                model_id: "scripted/text-only".to_string(),
                provider_id: "scripted".to_string(),
                provider_model_id: "scripted/text-only-v1".to_string(),
                display_name: "Scripted text-only model".to_string(),
                aliases: vec!["scripted/text-only".to_string()],
                capabilities: ModelCapabilitySet::new()
                    .supported(ModelCapability::Text)
                    .supported(ModelCapability::Streaming)
                    .with(ModelCapability::Vision, CapabilitySupport::Unsupported)
                    .with(ModelCapability::Tools, CapabilitySupport::Unsupported),
                context_limit: Some(4_096),
                max_output_tokens: Some(1_024),
                pricing: None,
            },
            ModelRecord {
                model_id: "scripted/unknown-limits".to_string(),
                provider_id: "scripted".to_string(),
                provider_model_id: "scripted/unknown-limits-v1".to_string(),
                display_name: "Scripted model without verified limits".to_string(),
                aliases: vec!["scripted/unknown-limits".to_string()],
                capabilities: ModelCapabilitySet::new().supported(ModelCapability::Text),
                // Unknown context limit must not be guessed (G03 §22).
                context_limit: None,
                max_output_tokens: None,
                pricing: None,
            },
        ];

        Self {
            providers: vec![openrouter, scripted, kira],
            models,
        }
    }

    pub fn providers(&self) -> &[ProviderRecord] {
        &self.providers
    }

    pub fn models(&self) -> &[ModelRecord] {
        &self.models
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
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
