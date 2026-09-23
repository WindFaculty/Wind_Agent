//! WP02 target role-model metadata (plan §8 WP02).
//!
//! Offline-first: no live probe ran, so every capability that was not verified
//! is declared UNKNOWN explicitly instead of being inferred from a name suffix
//! such as `:free` or `max`. TEXT is the definitional chat capability;
//! streaming/tools/vision stay unverified until the WP02 probe records
//! evidence. Cost class stays UNKNOWN too: a target model without verified USD
//! pricing is denied by default, and a `:free` suffix is not a pricing source.
//!
//! Split from `static_catalog.rs` to keep the catalog file under the
//! architecture file-size ceiling.

use crate::domain::access::ModelCostClass;
use crate::domain::capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};

use super::static_catalog::{ModelRecord, ProviderProtocol, ProviderRecord};

/// WP02 role models the plan targets for real provider routing. Kept as a
/// stable list so configuration validation and the checklist can assert the
/// catalog carries every target and that its capabilities stay fail-closed.
pub const TARGET_MODEL_IDS: [&str; 5] = [
    "xkiro/deepseek-v4.1-flash",
    "xkiro/glm-5.3-flash",
    "xkiro/qwen3.8-omni-flash:free",
    "xkiro/qwen3.8-max:free",
    "google/gemini",
];

/// Capability set for a model that has NOT been probed yet: TEXT is the
/// definitional chat capability, everything else is explicitly UNKNOWN. The
/// capability gate rejects an unknown requirement before any network call, so
/// no dispatch is possible on an unverified claim.
pub fn unverified_role_capabilities() -> ModelCapabilitySet {
    ModelCapabilitySet::new()
        .supported(ModelCapability::Text)
        .with(ModelCapability::Streaming, CapabilitySupport::Unknown)
        .with(ModelCapability::Tools, CapabilitySupport::Unknown)
        .with(ModelCapability::Vision, CapabilitySupport::Unknown)
        .with(
            ModelCapability::StructuredOutput,
            CapabilitySupport::Unknown,
        )
}

/// The xKiro provider identity. Its endpoint is left unset: no live endpoint is
/// verified offline.
pub fn xkiro_provider() -> ProviderRecord {
    ProviderRecord {
        provider_id: "xkiro".to_string(),
        protocol: ProviderProtocol::OpenRouter,
        display_name: "xKiro (Chat Completions)".to_string(),
        default_endpoint: None,
    }
}

/// The Google provider identity, on its own protocol (never silently
/// OpenRouter).
pub fn google_provider() -> ProviderRecord {
    ProviderRecord {
        provider_id: "google".to_string(),
        protocol: ProviderProtocol::Google,
        display_name: "Google (Gemini)".to_string(),
        default_endpoint: None,
    }
}

/// The five target role-model records appended to the builtin catalog.
pub fn target_model_records() -> Vec<ModelRecord> {
    let record = |model_id: &str,
                  provider_id: &str,
                  provider_model_id: &str,
                  display_name: &str,
                  alias: &str| {
        ModelRecord {
            model_id: model_id.to_string(),
            provider_id: provider_id.to_string(),
            provider_model_id: provider_model_id.to_string(),
            display_name: display_name.to_string(),
            aliases: vec![alias.to_string()],
            capabilities: unverified_role_capabilities(),
            context_limit: None,
            max_output_tokens: None,
            pricing: None,
            cost_class: ModelCostClass::Unknown,
            cost_evidence: None,
        }
    };
    vec![
        record(
            "xkiro/deepseek-v4.1-flash",
            "xkiro",
            "deepseek/deepseek-v4.1-flash",
            "DeepSeek V4.1 Flash (xKiro, agent/coder)",
            "deepseek/deepseek-v4.1-flash",
        ),
        record(
            "xkiro/glm-5.3-flash",
            "xkiro",
            "z-ai/glm-5.3-flash",
            "GLM 5.3 Flash (xKiro, reviewer)",
            "z-ai/glm-5.3-flash",
        ),
        record(
            "xkiro/qwen3.8-omni-flash:free",
            "xkiro",
            "qwen/qwen3.8-omni-flash:free",
            "Qwen3.8 Omni Flash (xKiro, vision candidate)",
            "qwen/qwen3.8-omni-flash:free",
        ),
        record(
            "xkiro/qwen3.8-max:free",
            "xkiro",
            "qwen/qwen3.8-max:free",
            "Qwen3.8 Max (xKiro, scene check candidate)",
            "qwen/qwen3.8-max:free",
        ),
        record(
            "google/gemini",
            "google",
            "gemini",
            "Gemini (Google profile, unverified wire path)",
            "gemini",
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::StaticModelCatalog;

    #[test]
    fn target_models_are_present_with_fail_closed_capabilities() {
        let catalog = StaticModelCatalog::builtin();
        let checklist = catalog.target_model_checklist();
        assert_eq!(checklist.len(), TARGET_MODEL_IDS.len());
        for (model_id, present, capabilities) in checklist {
            assert!(
                present,
                "target model {model_id} missing from the builtin catalog"
            );
            let capabilities = capabilities.expect("present target model has capabilities");
            assert_eq!(
                capabilities.support(ModelCapability::Text),
                CapabilitySupport::Supported,
                "{model_id} must declare TEXT"
            );
            for capability in [
                ModelCapability::Tools,
                ModelCapability::Vision,
                ModelCapability::Streaming,
                ModelCapability::StructuredOutput,
            ] {
                assert_eq!(
                    capabilities.support(capability),
                    CapabilitySupport::Unknown,
                    "{model_id}: {capability} was never probed and must stay UNKNOWN"
                );
            }
            assert_eq!(
                catalog.model(model_id).unwrap().cost_class,
                ModelCostClass::Unknown,
                "{model_id}: a `:free`/`max` name is not verified pricing"
            );
        }
    }

    #[test]
    fn many_models_can_share_one_provider_identity() {
        let catalog = StaticModelCatalog::builtin();
        let xkiro_models = catalog
            .models()
            .iter()
            .filter(|model| model.provider_id == "xkiro")
            .count();
        assert!(
            xkiro_models >= 4,
            "xKiro must host the four role models, found {xkiro_models}"
        );
        assert_eq!(
            catalog.provider("xkiro").unwrap().protocol,
            ProviderProtocol::OpenRouter
        );
        // The Google profile is its own protocol, never silently OpenRouter.
        assert_eq!(
            catalog.provider("google").unwrap().protocol,
            ProviderProtocol::Google
        );
    }
}
