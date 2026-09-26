//! WP02 model smoke matrix: priority models, capability registry and cost-class
//! safety (`StaticModelCatalog::builtin()`).

use wind_kernel::Timestamp;
use wind_model::catalog::{
    CatalogError, ProviderProtocol, ProviderRecord, StaticModelCatalog, TARGET_MODEL_IDS,
};
use wind_model::domain::{
    AccessDecision, CapabilitySupport, CostEstimate, ModelAccessSkipReason, ModelCapability,
    ModelCostClass, ModelCostEvidence, DEFAULT_PRICING_TTL_MS,
};
use wind_model::routing::ModelAccessPolicy;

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
}

#[test]
fn test_shipped_builtin_catalog_is_dispatchable_under_default_policy() {
    // `builtin()` once stamped every cost-evidence record with the
    // hand-maintained price-snapshot date (`observed`). Once that literal grew
    // older than `DEFAULT_PRICING_TTL_MS`, the only catalog the product ships
    // resolved to `Unknown` for *every* record, so the fail-closed policy
    // denied the whole candidate set and unrelated scripted end-to-end routes
    // died with `MODEL_ACCESS_DENIED` / `unknown_model_cost`. No dynamic
    // catalog exists to re-date the evidence, so the shipped catalog must be
    // dispatchable under the default policy at the current wall clock.
    let catalog = StaticModelCatalog::builtin();
    let now = Timestamp::now_utc();
    let policy = ModelAccessPolicy::free_only();
    assert_eq!(policy.pricing_ttl_ms(), Some(DEFAULT_PRICING_TTL_MS));

    // The whole catalog, not one spot-checked record: the defect expired every
    // record on the same day, so a narrow check would have missed it.
    for model in catalog
        .models()
        .iter()
        .filter(|model| model.cost_evidence.is_some())
    {
        assert_ne!(
            model.effective_cost_class(now, policy.pricing_ttl_ms()),
            ModelCostClass::Unknown,
            "{}: a shipped record that carries cost evidence must not resolve \
             to Unknown under the default policy",
            model.model_id
        );
    }

    // Sharpest observable: the deterministic scripted provider, which every
    // scripted end-to-end route resolves through.
    let scripted = catalog.resolve("scripted/main").unwrap();
    assert_eq!(scripted.model.cost_class, ModelCostClass::Free);
    assert!(
        policy.decide_at(&scripted.model, now).is_eligible(),
        "the shipped scripted route must be dispatchable under the default policy"
    );
}

#[test]
fn test_pricing_evidence_ttl_still_denies_a_stale_record() {
    let catalog = StaticModelCatalog::builtin();
    let policy = ModelAccessPolicy::free_only();
    let observed = Timestamp::parse("2026-09-11T00:00:00Z").unwrap();
    let after_ttl = observed
        .plus_seconds((DEFAULT_PRICING_TTL_MS / 1_000 + 1) as i64)
        .unwrap();

    // The price snapshot keeps its own truthful observation date. Only the cost
    // evidence is dated by the build that ships the record.
    let priced = catalog.model("openrouter/openai/gpt-4o-mini").unwrap();
    assert_eq!(priced.pricing.as_ref().unwrap().observed_at, observed);

    // The TTL must stay live for evidence that really was observed in the past
    // -- what a dynamically fetched catalog (G08) produces. The built-in
    // catalog is build-dated, not exempt: the policy still ages evidence.
    let mut model = catalog
        .model("openrouter/thinkingmachines/inkling:free")
        .unwrap()
        .clone();
    model.cost_evidence = Some(ModelCostEvidence::new("dynamic-catalog-fetch", observed));
    assert!(policy
        .decide_at(&model, observed.plus_seconds(1).unwrap())
        .is_eligible());
    assert_eq!(
        policy.decide_at(&model, after_ttl),
        AccessDecision::Denied(ModelAccessSkipReason::UnknownModelCost),
        "evidence older than the policy TTL must deny, not be trusted"
    );
}

/// B3 — the anti-time-bomb gate.
///
/// Every compiled-in artifact that carries a timestamp and is consumed by a
/// fail-closed gate must still be valid AT RUN TIME. The 2026-09-26 campaign
/// shipped a catalog whose cost evidence was stamped with the hand-written
/// price-snapshot date `2026-09-11`; the 7-day `DEFAULT_PRICING_TTL_MS` then
/// expired on 2026-09-18 and every route in the only catalog the product ships
/// resolved to `Unknown`, so the access policy denied the entire candidate set
/// with `MODEL_ACCESS_DENIED / unknown_model_cost` — on a calendar date nobody
/// was notified about.
///
/// This test is the class gate, not a one-off: a hand-written date re-introduced
/// anywhere in the catalog fails here the day it expires, printing the record
/// and the date so whoever hits it knows exactly what to re-verify.
#[test]
fn test_every_compiled_in_cost_evidence_is_fresh_at_run_time() {
    let catalog = StaticModelCatalog::builtin();
    let now = Timestamp::now_utc();
    let policy = ModelAccessPolicy::free_only();
    let mut checked = 0_usize;
    let mut stale: Vec<String> = Vec::new();

    for model in catalog.models() {
        // A compiled-in price snapshot must never claim a future observation:
        // that is a typo'd date, and it silently re-arms the same class of bug
        // in the opposite direction.
        if let Some(pricing) = model.pricing.as_ref() {
            assert!(
                pricing.observed_at.unix_seconds() <= now.unix_seconds(),
                "{}: compiled-in price snapshot claims observed_at {} (unix {}), which is in the \
                 future; fix the date literal in StaticModelCatalog::builtin",
                model.model_id,
                pricing.observed_at,
                pricing.observed_at.unix_seconds()
            );
        }
        let Some(evidence) = model.cost_evidence.as_ref() else {
            continue;
        };
        checked += 1;
        let ttl_ms = evidence
            .effective_ttl_ms(policy.pricing_ttl_ms())
            .expect("the default policy must carry a pricing TTL");
        let age_days = now
            .unix_seconds()
            .saturating_sub(evidence.observed_at.unix_seconds())
            .max(0) as f64
            / 86_400.0;
        let stale_after = evidence.observed_at.plus_seconds((ttl_ms / 1_000) as i64);
        if !evidence.is_fresh(now, policy.pricing_ttl_ms())
            || model.effective_cost_class(now, policy.pricing_ttl_ms()) == ModelCostClass::Unknown
        {
            stale.push(format!(
                "{model_id} [source={source}, observed_at={observed} (unix {unix}), age {age:.1}d \
                 of {ttl_ms} ms, went stale {stale_after}]: cost_class {class} resolves to \
                 Unknown, so the access policy denies it as unknown_model_cost; re-verify the \
                 classification against {source} and re-stamp the evidence",
                model_id = model.model_id,
                source = evidence.source,
                observed = evidence.observed_at,
                unix = evidence.observed_at.unix_seconds(),
                age = age_days,
                ttl_ms = ttl_ms,
                stale_after = stale_after
                    .map(|at| at.to_string())
                    .unwrap_or_else(|| "<overflow>".to_string()),
                class = model.cost_class.as_str()
            ));
        }
    }

    assert!(
        checked > 0,
        "the builtin catalog must carry cost evidence at all"
    );
    assert!(
        stale.is_empty(),
        "compiled-in cost evidence went stale at run time (now {now}):\n  {}",
        stale.join("\n  ")
    );
}

#[test]
fn test_duplicate_provider_model_id_is_rejected() {
    let builtin = StaticModelCatalog::builtin();
    assert!(
        StaticModelCatalog::new(builtin.providers().to_vec(), builtin.models().to_vec()).is_ok(),
        "the catalog the product ships must contain no duplicate provider_model_id"
    );

    let mut providers = builtin.providers().to_vec();
    providers.push(ProviderRecord {
        provider_id: "acme".to_string(),
        protocol: ProviderProtocol::OpenRouter,
        display_name: "Acme".to_string(),
        default_endpoint: None,
    });
    // `ModelRecord::matches` resolves by `provider_model_id`, so two providers
    // declaring the same upstream id would both survive and `resolve()` would
    // return them in `Vec` order.
    let shared = |model_id: &str, provider_id: &str| {
        let mut model = builtin.model(model_id).unwrap().clone();
        model.model_id = format!("{provider_id}/upstream-alias");
        model.provider_id = provider_id.to_string();
        model.provider_model_id = "shared-upstream-v1".to_string();
        model.aliases = vec![format!("{provider_id}-upstream-alias")];
        model
    };

    let error = StaticModelCatalog::new(
        providers,
        vec![
            shared("openrouter/openai/gpt-4o-mini", "openrouter"),
            shared("scripted/main", "acme"),
        ],
    )
    .expect_err("a duplicated provider_model_id makes the chosen provider an accident of order");
    assert_eq!(
        error,
        CatalogError::DuplicateId("shared-upstream-v1".to_string())
    );
}
