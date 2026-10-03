//! Ling metadata verified against OpenRouter's models API and a streamed tool probe.

use crate::domain::access::{ModelCostClass, ModelCostEvidence};
use crate::domain::capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};
use crate::domain::pricing::Pricing;
use wind_kernel::Timestamp;

use super::ModelRecord;

pub(super) fn record() -> ModelRecord {
    let observed = Timestamp::parse("2026-10-02T17:29:30Z")
        .expect("Ling metadata observation timestamp is canonical");
    ModelRecord {
        model_id: "openrouter/inclusionai/ling-3.1-flash".into(),
        provider_id: "openrouter".into(),
        provider_model_id: "inclusionai/ling-3.1-flash".into(),
        display_name: "Ling 3.1 Flash (OpenRouter)".into(),
        aliases: vec!["ling-3.1-flash".into()],
        capabilities: ModelCapabilitySet::new()
            .supported(ModelCapability::Text)
            .supported(ModelCapability::Streaming)
            .supported(ModelCapability::Tools)
            .with(ModelCapability::Vision, CapabilitySupport::Unsupported),
        context_limit: Some(262_144),
        max_output_tokens: Some(32_768),
        pricing: Some(Pricing {
            input_per_million_usd: Some(0.0),
            output_per_million_usd: Some(0.0),
            cache_read_per_million_usd: None,
            cache_write_per_million_usd: None,
            source: "https://openrouter.ai/api/v1/models".into(),
            version: Some("2026-10-03-ling-tool-stream-probe".into()),
            observed_at: observed,
        }),
        cost_class: ModelCostClass::Free,
        cost_evidence: Some(ModelCostEvidence::new(
            "https://openrouter.ai/api/v1/models; ling-tool-stream-probe-2026-10-03",
            observed,
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::StaticModelCatalog;

    #[test]
    fn requested_model_resolves_with_verified_tool_support_and_pricing() {
        let catalog = StaticModelCatalog::builtin();
        catalog
            .capability_check(
                "inclusionai/ling-3.1-flash",
                &[
                    ModelCapability::Text,
                    ModelCapability::Tools,
                    ModelCapability::Streaming,
                ],
            )
            .unwrap();
        let model = catalog.model("inclusionai/ling-3.1-flash").unwrap();
        assert_eq!(model.provider_id, "openrouter");
        assert_eq!(model.provider_model_id, "inclusionai/ling-3.1-flash");
        assert_eq!(model.context_limit, Some(262_144));
        assert_eq!(model.max_output_tokens, Some(32_768));
        assert_eq!(model.pricing_cost_class(), Some(ModelCostClass::Free));
        for capability in [
            ModelCapability::Text,
            ModelCapability::Tools,
            ModelCapability::Streaming,
        ] {
            assert_eq!(
                model.capabilities.support(capability),
                CapabilitySupport::Supported
            );
        }
        assert_eq!(
            model
                .capabilities
                .support(ModelCapability::StructuredOutput),
            CapabilitySupport::Unknown
        );
        assert_eq!(catalog.model("ling-3.1-flash"), Some(model));
    }
}
