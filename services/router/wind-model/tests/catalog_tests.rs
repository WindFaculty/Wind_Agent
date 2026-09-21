//! WP02 model smoke matrix: priority models, capability registry, cost-class
//! safety and Google quota alignment (`StaticModelCatalog::builtin()`).

use wind_model::catalog::{
    google_quota_snapshot, ProviderProtocol, StaticModelCatalog, TARGET_MODEL_IDS,
};
use wind_model::domain::{CapabilitySupport, CostEstimate, ModelCapability, ModelCostClass};

/// `(model_id, primary alias)` for the five WP02 target role models.
const PRIMARY_ALIASES: [(&str, &str); 5] = [
    ("xkiro/deepseek-v4.1-flash", "deepseek/deepseek-v4.1-flash"),
    ("xkiro/glm-5.3-flash", "z-ai/glm-5.3-flash"),
    (
        "xkiro/qwen3.8-omni-flash:free",
        "qwen/qwen3.8-omni-flash:free",
    ),
    ("xkiro/qwen3.8-max:free", "qwen/qwen3.8-max:free"),
    ("google/gemini", "gemini"),
];

#[test]
fn test_priority_models_registered_and_resolvable() {
    let catalog = StaticModelCatalog::builtin();
    assert_eq!(
        TARGET_MODEL_IDS.len(),
        5,
        "the WP02 target set is frozen at five"
    );

    for (model_id, alias) in PRIMARY_ALIASES {
        assert!(
            TARGET_MODEL_IDS.contains(&model_id),
            "{model_id} must be part of TARGET_MODEL_IDS"
        );

        let by_id = catalog
            .resolve(model_id)
            .unwrap_or_else(|error| panic!("{model_id} is not resolvable: {error}"));
        assert_eq!(by_id.model.model_id, model_id);
        assert_eq!(
            by_id.model.aliases.first().map(String::as_str),
            Some(alias),
            "{model_id} must declare {alias} as its primary alias"
        );

        let by_alias = catalog.resolve(alias).unwrap_or_else(|error| {
            panic!("{model_id} primary alias {alias} did not resolve: {error}")
        });
        assert_eq!(by_alias.model.model_id, model_id);
        assert_eq!(
            by_alias.model.provider_model_id,
            by_id.model.provider_model_id
        );
        assert_eq!(by_alias.provider.provider_id, by_id.provider.provider_id);
    }
}

#[test]
fn test_capability_matrix_fail_closed_modality() {
    let catalog = StaticModelCatalog::builtin();

    for model_id in TARGET_MODEL_IDS {
        let model = catalog
            .model(model_id)
            .unwrap_or_else(|| panic!("{model_id} missing from the builtin catalog"));

        assert_eq!(
            model.capabilities.support(ModelCapability::Text),
            CapabilitySupport::Supported,
            "{model_id} must declare TEXT (the definitional chat capability)"
        );

        for capability in [
            ModelCapability::Tools,
            ModelCapability::Vision,
            ModelCapability::Streaming,
            ModelCapability::StructuredOutput,
        ] {
            assert_eq!(
                model.capabilities.support(capability),
                CapabilitySupport::Unknown,
                "{model_id}: {capability} was never probed and must stay UNKNOWN"
            );
            assert_ne!(
                model.capabilities.support(capability),
                CapabilitySupport::Supported,
                "{model_id}: an unverified capability must never claim support"
            );
        }

        assert!(
            catalog
                .capability_check(model_id, &[ModelCapability::Text])
                .is_ok(),
            "{model_id}: TEXT is dispatchable"
        );
        for capability in [
            ModelCapability::Tools,
            ModelCapability::Vision,
            ModelCapability::Streaming,
            ModelCapability::StructuredOutput,
        ] {
            assert!(
                catalog.capability_check(model_id, &[capability]).is_err(),
                "{model_id}: the gate must reject unverified {capability}"
            );
        }
    }
}

#[test]
fn test_cost_class_safety_and_pricing_isolation() {
    let catalog = StaticModelCatalog::builtin();

    for model_id in TARGET_MODEL_IDS {
        let model = catalog
            .model(model_id)
            .unwrap_or_else(|| panic!("{model_id} missing from the builtin catalog"));

        assert!(
            model.pricing.is_none(),
            "{model_id}: no verified USD pricing source exists offline"
        );
        assert_eq!(
            model.cost_class,
            ModelCostClass::Unknown,
            "{model_id}: unverified pricing must not coerce to Free"
        );
        assert!(!model.cost_class.is_free());
        assert!(
            model.cost_evidence.is_none(),
            "{model_id}: an Unknown class must not carry fabricated provenance"
        );

        assert_eq!(
            catalog.estimate_cost(model_id, 1_000_000, 1_000_000),
            CostEstimate::Unknown,
            "{model_id}: unknown pricing is not a 0 USD estimate"
        );
        assert_eq!(catalog.estimate_cost(model_id, 0, 0).usd(), None);
        assert!(!catalog.estimate_cost(model_id, 0, 0).is_known());

        assert_eq!(
            model.effective_cost_class(wind_kernel::Timestamp::now_utc(), Some(86_400_000)),
            ModelCostClass::Unknown,
            "{model_id}: Unknown stays denied even with a policy TTL"
        );
    }

    // A `:free` name suffix is naming, not verified pricing evidence.
    for model_id in ["xkiro/qwen3.8-omni-flash:free", "xkiro/qwen3.8-max:free"] {
        let model = catalog.model(model_id).unwrap();
        assert!(model.model_id.ends_with(":free"));
        assert!(model.aliases.iter().any(|alias| alias.ends_with(":free")));
        assert!(
            model.pricing.is_none(),
            "{model_id}: a `:free` suffix is not a pricing snapshot"
        );
        assert!(model.cost_evidence.is_none());
        assert_eq!(model.cost_class, ModelCostClass::Unknown);
        assert!(!model.cost_class.is_free());
    }

    // Control: verified pricing is still known, so the UNKNOWN results above
    // are not an artifact of the estimator.
    let paid = catalog.estimate_cost("openrouter/openai/gpt-4o-mini", 1_000, 1_000);
    assert!(paid.is_known() && paid.usd().unwrap() > 0.0);
}

#[test]
fn test_provider_protocol_and_quota_alignment() {
    let catalog = StaticModelCatalog::builtin();

    assert_eq!(
        catalog.provider("xkiro").unwrap().protocol,
        ProviderProtocol::OpenRouter,
        "xKiro speaks the OpenRouter-compatible protocol"
    );
    assert_eq!(
        catalog.provider("google").unwrap().protocol,
        ProviderProtocol::Google,
        "Google is never silently OpenRouter"
    );

    let gemini = catalog.resolve("google/gemini").unwrap();
    assert_eq!(gemini.model.provider_id, "google");
    assert_eq!(gemini.provider.protocol, ProviderProtocol::Google);

    let snapshot = google_quota_snapshot();
    assert_eq!(snapshot.provider, "google");
    assert!(
        !snapshot.models.is_empty(),
        "quota snapshot must carry rows"
    );
    assert!(
        snapshot
            .models
            .iter()
            .all(|record| record.api_model_id.is_none()),
        "dashboard labels are quota evidence, not invented API model ids"
    );
    assert!(snapshot
        .models
        .iter()
        .all(|record| !record.dashboard_model.trim().is_empty()));

    let flash_lite = snapshot
        .model("Gemini 3.1 Flash Lite")
        .expect("dashboard row is recorded under its dashboard label");
    assert!(flash_lite.has_request_capacity());
}
