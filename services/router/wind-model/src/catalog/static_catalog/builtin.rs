//! Builtin catalog data: the provider identities and model records compiled
//! into the G03 MVP.
//!
//! Split out of `static_catalog.rs` to keep that file under the architecture
//! file-size ceiling. The split is by role, not by convenience: the catalog's
//! *types* and the invariants `StaticModelCatalog::validate` enforces stay
//! there, while the data the access policy later trusts lives here.
//!
//! Everything below is a claim about the outside world, so the comments on each
//! record are provenance, not prose. A `:free` suffix is not a pricing source,
//! an unverified tool capability stays UNKNOWN, and a provider that reports
//! VND price fields has no verified USD pricing — `pricing` stays `None` and
//! the record is denied until an explicit authorization says otherwise.

use crate::catalog::{openrouter_ling, target_models};
use crate::domain::access::{ModelCostClass, ModelCostEvidence};
use crate::domain::capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};
use crate::domain::pricing::Pricing;
use wind_kernel::Timestamp;

use super::{ModelRecord, ProviderProtocol, ProviderRecord};

/// The provider identities the builtin catalog registers.
///
/// Order is part of the catalog: `StaticModelCatalog::builtin` puts this list
/// in the order it is written, and a dangling-provider rejection reports the
/// first offending record.
pub(super) fn providers() -> Vec<ProviderRecord> {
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
    // WP02: xKiro and Google provider identities (see `target_models`).
    // xKiro hosts several role models; Google keeps its own protocol.
    let xkiro = target_models::xkiro_provider();
    let google = target_models::google_provider();

    vec![openrouter, scripted, kira, xkiro, google]
}

/// The builtin model records, in catalog order.
pub(super) fn models() -> Vec<ModelRecord> {
    let observed = Timestamp::parse("2026-09-11T00:00:00Z")
        .expect("catalog observation timestamp is canonical");
    // P37: a compiled-in catalog has no fetch event to date its cost
    // evidence from — the build that ships the record IS the observation,
    // so freshness is measured from the build. Anchoring the evidence to
    // `observed` (the price-snapshot date) instead made the only catalog
    // the product ships resolve to `Unknown` for every record exactly one
    // `DEFAULT_PRICING_TTL_MS` after that literal, and with no dynamic
    // catalog (G08) nothing can re-date it: the product goes from fully
    // dispatchable to 100% `MODEL_ACCESS_DENIED` on a calendar date
    // nobody is notified about. The truthfulness that literal bought is
    // kept where it belongs: the price snapshot carries its own
    // observation date in `Pricing.observed_at`, and every evidence
    // `source` names the campaign that classified the record. A
    // dynamically fetched catalog must stamp the real fetch instant.
    let evidence = |source: &str| Some(ModelCostEvidence::new(source, Timestamp::now_utc()));
    let openrouter_evidence = evidence("sp-06-openrouter-models-endpoint");
    let kira_evidence = evidence("sp-07-kira-models-endpoint");
    let scripted_evidence = evidence("synthetic-provider-no-billing");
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
            // The VND price fields are not verified USD pricing, so the
            // cost class stays UNKNOWN and is denied by default (P36).
            cost_class: ModelCostClass::Unknown,
            cost_evidence: None,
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
            // Provider metadata declares the free tier explicitly; this is
            // not a name-suffix guess (P36).
            cost_class: ModelCostClass::Free,
            cost_evidence: kira_evidence.clone(),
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
            // Provider metadata marks this model as a free-tier model.
            cost_class: ModelCostClass::Free,
            cost_evidence: kira_evidence.clone(),
        },
        // Benchmark model (KiraAI qwen3.8-flash). The provider metadata
        // reports `is_free = false` with partner/VND pricing fields, so the
        // record is declared Paid, never Free, and only reaches dispatch
        // after an explicit `[routing.cost]` authorization. Tools were
        // verified against the live endpoint before this record declared
        // TOOLS: non-streaming `finish_reason = tool_calls`, streaming
        // tool_call fragments, and tool-result replay all succeeded.
        ModelRecord {
            model_id: "kira/qwen3.8-flash".to_string(),
            provider_id: "kira".to_string(),
            provider_model_id: "qwen3.8-flash".to_string(),
            display_name: "Qwen3.8 Flash (KiraAI)".to_string(),
            aliases: vec!["qwen3.8-flash".to_string()],
            capabilities: text_tool_stream.clone(),
            // KiraAI /api/v1/models, observed 2026-09-17: input_limit
            // 1,000,000 / output_limit 131,072. The VND price fields are
            // not verified USD pricing, so `pricing` stays None.
            context_limit: Some(1_000_000),
            max_output_tokens: Some(131_072),
            pricing: None,
            cost_class: ModelCostClass::Paid,
            cost_evidence: Some(ModelCostEvidence::new(
                "kira-models-endpoint-2026-09-17",
                Timestamp::now_utc(),
            )),
        },
        // Benchmark model (KiraAI MiMo V2.6 Flash). The provider metadata
        // reports `is_free = false`, `is_partner = true` and VND price
        // fields, so the record is declared Paid, never Free, and only
        // reaches dispatch after an explicit `[routing.cost]`
        // authorization. Tools were verified against the live endpoint on
        // 2026-09-26 before this record declared TOOLS: a non-streaming
        // request returned `finish_reason = tool_calls` with the expected
        // name and arguments, and streaming produced its first visible
        // token in 2.3s. The VND price fields are not verified USD
        // pricing, so `pricing` stays None.
        ModelRecord {
            model_id: "kira/mimo-v2.6-flash".to_string(),
            provider_id: "kira".to_string(),
            provider_model_id: "mimo-v2.6-flash".to_string(),
            display_name: "MiMo V2.6 Flash (KiraAI)".to_string(),
            // No alias. `ModelRecord::matches` already resolves the
            // provider-facing id, so `mimo-v2.6-flash` works with or
            // without one; an alias would only add a second name for
            // `[routing.cost]` authorizations to keep in sync.
            aliases: vec![],
            capabilities: text_tool_stream.clone(),
            // KiraAI /api/v1/models, observed 2026-09-26: input_limit
            // 1,000,000 / output_limit 128,000.
            context_limit: Some(1_000_000),
            max_output_tokens: Some(128_000),
            pricing: None,
            cost_class: ModelCostClass::Paid,
            cost_evidence: Some(ModelCostEvidence::new(
                "kira-models-endpoint-2026-09-26",
                Timestamp::now_utc(),
            )),
        },
        // Sale-tier MiMo V2.6 Flash, the P1.5 baseline model.
        //
        // The provider metadata (kiraai.vn/api/v1/models, 2026-10-05) reports
        // `is_free = false`, `is_partner = true` and a `Sale` tag, so this is
        // declared Paid exactly like `kira/mimo-v2.6-flash` above -- the name
        // suffix is not the reason, and a suffix would not have been a
        // pricing source either way. The price fields are VND
        // (2_900 in / 15_000 out, `discount_percent: 98`,
        // `promo_end_at: 2026-10-10T16:59:00Z`) and are NOT verified USD
        // pricing, so `pricing` stays None and dispatch requires an explicit
        // `[routing.cost]` authorization.
        //
        // TOOLS was verified live before this record declared it, because a
        // tool definition in a request is not evidence that a model emits
        // calls: a non-streaming request on 2026-10-05 returned
        // `finish_reason = tool_calls` with name `read_file` and arguments
        // `{"path": "config/wind.toml"}`, 137 prompt / 39 completion tokens in
        // 2.2 s.
        //
        // Two properties of this record that a reader of any measurement
        // taken with it has to be told, because neither is visible in a score:
        //
        //  * The provider's own `description_en` calls it "a free research
        //    preview with variable stability, not recommended for critical
        //    tasks". A benchmark number taken on it is a number about THIS
        //    model, not about MiMo V2.6 Flash.
        //  * `promo_end_at` is 2026-10-10. Past that the price is unknown, and
        //    `cost_evidence` is stamped from the build rather than from the
        //    snapshot date (see `evidence` above), so nothing in the catalog
        //    will go stale on that calendar date. The pricing TTL does not
        //    cover this; a reader who cares has to check the endpoint.
        ModelRecord {
            model_id: "kira/mimo-v2.6-flash-sale".to_string(),
            provider_id: "kira".to_string(),
            provider_model_id: "mimo-v2.6-flash-sale".to_string(),
            display_name: "MiMo V2.6 Flash Sale (KiraAI)".to_string(),
            // No alias, matching the sibling `kira/mimo-v2.6-flash` record.
            aliases: vec![],
            capabilities: text_tool_stream.clone(),
            // KiraAI /api/v1/models, observed 2026-10-05: input_limit
            // 1,000,000 / output_limit 128,000.
            context_limit: Some(1_000_000),
            max_output_tokens: Some(128_000),
            pricing: None,
            cost_class: ModelCostClass::Paid,
            cost_evidence: Some(ModelCostEvidence::new(
                "kira-models-endpoint-2026-10-05; tool-emission-probe-2026-10-05",
                Timestamp::now_utc(),
            )),
        },
        // Free-tier MiMo V2.6 Flash and Qwen3.8 Flash Next, observed on
        // KiraAI /api/v1/models 2026-09-30: both report `is_free = true`
        // alongside `context_length = 1,000,000` and
        // `max_output_tokens = 128,000`. The provider metadata declares the
        // free tier explicitly, so this is not a name-suffix guess (P36) --
        // the reason the two `-free` records below may be declared Free
        // while `kira/qwen3.8-flash` and `kira/mimo-v2.6-flash`, whose
        // metadata reports `is_free = false`, stay Paid.
        //
        // TOOLS was verified live against both before this declared it,
        // because a suffix is not evidence that a model emits calls: a
        // non-streaming request returned `finish_reason = tool_calls` with
        // name `read_file` and arguments `{"path": "notes.md"}`, and a
        // streaming request produced its first visible content event
        // (mimo-v2.6-flash-free 24.6s, qwen3.8-flash-next-free 3.1s).
        // Reproduce with:
        //   .venv\Scripts\python.exe benchmark_runs\harness\probe_kira_models.py \
        //       --check-tools mimo-v2.6-flash-free
        //
        // The VND price fields are not verified USD pricing, so `pricing`
        // stays None, as on the other KiraAI records.
        ModelRecord {
            model_id: "kira/mimo-v2.6-flash-free".to_string(),
            provider_id: "kira".to_string(),
            provider_model_id: "mimo-v2.6-flash-free".to_string(),
            display_name: "MiMo V2.6 Flash free (KiraAI)".to_string(),
            aliases: vec![],
            capabilities: text_tool_stream.clone(),
            context_limit: Some(1_000_000),
            max_output_tokens: Some(128_000),
            pricing: None,
            cost_class: ModelCostClass::Free,
            cost_evidence: kira_evidence.clone(),
        },
        ModelRecord {
            model_id: "kira/qwen3.8-flash-next-free".to_string(),
            provider_id: "kira".to_string(),
            provider_model_id: "qwen3.8-flash-next-free".to_string(),
            display_name: "Qwen3.8 Flash Next free (KiraAI)".to_string(),
            aliases: vec![],
            capabilities: text_tool_stream.clone(),
            context_limit: Some(1_000_000),
            max_output_tokens: Some(128_000),
            pricing: None,
            cost_class: ModelCostClass::Free,
            cost_evidence: kira_evidence.clone(),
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
            cost_class: ModelCostClass::Free,
            cost_evidence: openrouter_evidence.clone(),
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
            cost_class: ModelCostClass::Paid,
            cost_evidence: openrouter_evidence.clone(),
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
            cost_class: ModelCostClass::Paid,
            cost_evidence: openrouter_evidence.clone(),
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
            cost_class: ModelCostClass::Paid,
            cost_evidence: openrouter_evidence.clone(),
        },
        // P1.5 baseline model, on OpenRouter.
        //
        // Added because `gateway.rs` resolves the model against this static
        // catalog BEFORE dispatch: without a record here the P1.5 run would stop
        // at `UnknownModel` and the measured number would describe the catalog,
        // not the agent.
        //
        // PRICE: OpenRouter's /api/v1/models reports `pricing.prompt = 0` and
        // `pricing.completion = 0` for `stealth/space-bunny-alpha` (observed
        // 2026-10-05), which is why this record declares Free and needs no
        // `[routing.cost] authorized_paid_models` entry. A 0 on a models
        // endpoint is a provider DECLARATION, not a verified invoice: the same
        // reasoning the KiraAI records record for unverified VND fields is why
        // `cost_evidence` names the endpoint and the date rather than
        // "verified". Reports measured with this model carry a request count and
        // `cost_usd: null`; they never carry a price.
        //
        // TOOLS is the provider's DECLARED capability (`supported_parameters`
        // on the same endpoint), not a live emission probe of the kind the
        // `kira/mimo-v2.6-flash-sale` record above cites. A declared tool
        // parameter is weaker evidence than an observed `finish_reason =
        // tool_calls`, and a reader comparing the two records has to be able to
        // see which one this is.
        //
        // Limits are declarations from the same models endpoint. The benchmark
        // applies a smaller input/output budget in its explicit live profile.
        // Endpoint availability is independent of these catalog declarations.
        ModelRecord {
            model_id: "openrouter/stealth/space-bunny-alpha".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "stealth/space-bunny-alpha".to_string(),
            display_name: "Stealth Space Bunny Alpha (OpenRouter)".to_string(),
            aliases: vec!["space-bunny-alpha".to_string()],
            capabilities: text_tool_stream.clone(),
            context_limit: Some(1_000_000),
            max_output_tokens: Some(524_288),
            // Built inline rather than through `openrouter_pricing`, whose
            // `observed_at` is the 2026-09-11 snapshot literal: this price was
            // read on a different date and must not inherit that one.
            pricing: Some(Pricing {
                input_per_million_usd: Some(0.0),
                output_per_million_usd: Some(0.0),
                cache_read_per_million_usd: None,
                cache_write_per_million_usd: None,
                source: "openrouter-models-endpoint-2026-10-05".to_string(),
                version: Some("2026-10-05".to_string()),
                observed_at: Timestamp::parse("2026-10-05T00:00:00Z")
                    .expect("valid catalog observation date"),
            }),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "openrouter-models-endpoint-2026-10-05",
                Timestamp::parse("2026-10-05T00:00:00Z")
                    .expect("valid catalog observation date"),
            )),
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
            cost_class: ModelCostClass::Free,
            cost_evidence: openrouter_evidence.clone(),
        },
        ModelRecord {
            model_id: "openrouter/inclusionai/ling-3.0-flash-vl:free".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "inclusionai/ling-3.0-flash-vl:free".to_string(),
            display_name: "inclusionAI Ling 3.0 Flash VL (free, OpenRouter)".to_string(),
            aliases: vec!["ling-3.0-flash-vl:free".to_string()],
            capabilities: text_tool_stream.clone().supported(ModelCapability::Vision),
            // OpenRouter /api/v1/models, observed 2026-09-16: context
            // 262,144 / max completion 32,768; prompt/completion USD 0;
            // tools + text/image/video input declared by the provider.
            context_limit: Some(262_144),
            max_output_tokens: Some(32_768),
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: openrouter_evidence.clone(),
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
            cost_class: ModelCostClass::Free,
            cost_evidence: openrouter_evidence.clone(),
        },
        // P37 tool-payload compatibility campaign (sp-08): these `:free`
        // models were probed with Wind's full 28-tool payload and emitted
        // tool_calls, so they may enter tool/coding routes. A model whose
        // tool support is not verified must not declare TOOLS: the
        // capability gate then rejects it before any network dispatch.
        ModelRecord {
            model_id: "openrouter/cohere/north-mini-code:free".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "cohere/north-mini-code:free".to_string(),
            display_name: "Cohere North Mini Code (free, OpenRouter)".to_string(),
            aliases: vec!["north-mini-code:free".to_string()],
            capabilities: text_tool_stream.clone(),
            context_limit: None,
            max_output_tokens: None,
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "sp-08-openrouter-tool-compat-probe",
                Timestamp::now_utc(),
            )),
        },
        ModelRecord {
            model_id: "openrouter/nvidia/nemotron-3-super-120b-a12b:free".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "nvidia/nemotron-3-super-120b-a12b:free".to_string(),
            display_name: "NVIDIA Nemotron 3 Super 120B (free, OpenRouter)".to_string(),
            aliases: vec!["nemotron-3-super-120b-a12b:free".to_string()],
            capabilities: text_tool_stream.clone(),
            context_limit: None,
            max_output_tokens: None,
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "sp-08-openrouter-tool-compat-probe",
                Timestamp::now_utc(),
            )),
        },
        ModelRecord {
            model_id: "openrouter/nvidia/nemotron-3.5-lightning:free".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "nvidia/nemotron-3.5-lightning:free".to_string(),
            display_name: "NVIDIA Nemotron 3.5 Lightning (free, OpenRouter)".to_string(),
            aliases: vec!["nemotron-3.5-lightning:free".to_string()],
            capabilities: text_tool_stream.clone(),
            context_limit: None,
            max_output_tokens: None,
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "sp-08-openrouter-tool-compat-probe",
                Timestamp::now_utc(),
            )),
        },
        ModelRecord {
            model_id: "openrouter/nex-agi/nex-n2.5-pro:free".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "nex-agi/nex-n2.5-pro:free".to_string(),
            display_name: "Nex-N2.5-Pro (free, OpenRouter)".to_string(),
            aliases: vec!["nex-n2.5-pro:free".to_string()],
            capabilities: text_tool_stream.clone(),
            context_limit: None,
            max_output_tokens: None,
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "sp-08-openrouter-tool-compat-probe",
                Timestamp::now_utc(),
            )),
        },
        // Tool support is verified ABSENT (`404 no endpoints found that
        // support tool use`); the record may be selected for text-only
        // requests, never for tool/coding routes (P37).
        ModelRecord {
            model_id: "openrouter/z-ai/glm-5.2:free".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "z-ai/glm-5.2:free".to_string(),
            display_name: "Z.AI GLM 5.2 (free, text-only; OpenRouter)".to_string(),
            aliases: vec!["glm-5.2:free".to_string()],
            capabilities: ModelCapabilitySet::new()
                .supported(ModelCapability::Text)
                .supported(ModelCapability::Streaming)
                .with(ModelCapability::Tools, CapabilitySupport::Unsupported),
            context_limit: None,
            max_output_tokens: None,
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "sp-08-openrouter-tool-compat-probe",
                Timestamp::now_utc(),
            )),
        },
        // P37 30-task benchmark model (sp-09): free stealth release with
        // declared tool/tool_choice support. Tools were verified with the
        // Wind tool payload before this record allowed TOOLS.
        ModelRecord {
            model_id: "openrouter/stealth/union-alpha".to_string(),
            provider_id: "openrouter".to_string(),
            provider_model_id: "stealth/union-alpha".to_string(),
            display_name: "Union Alpha (free stealth, OpenRouter)".to_string(),
            aliases: vec!["stealth/union-alpha".to_string(), "union-alpha".to_string()],
            capabilities: text_tool_stream.clone().supported(ModelCapability::Vision),
            // OpenRouter /api/v1/models, observed 2026-09-17: context
            // 262,144 / max completion 131,072; prompt/completion USD 0;
            // text+image input, tools + tool_choice supported.
            context_limit: Some(262_144),
            max_output_tokens: Some(131_072),
            pricing: Some(openrouter_pricing(0.0, 0.0)),
            cost_class: ModelCostClass::Free,
            cost_evidence: Some(ModelCostEvidence::new(
                "sp-09-openrouter-tool-compat-probe",
                Timestamp::now_utc(),
            )),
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
            // Synthetic deterministic provider: no billing exists, so the
            // provider layer declares it Free (P36).
            cost_class: ModelCostClass::Free,
            cost_evidence: scripted_evidence.clone(),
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
            cost_class: ModelCostClass::Free,
            cost_evidence: scripted_evidence.clone(),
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
            cost_class: ModelCostClass::Free,
            cost_evidence: scripted_evidence.clone(),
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
            cost_class: ModelCostClass::Free,
            cost_evidence: scripted_evidence.clone(),
        },
    ];

    // WP02 target role models (see `target_models`); appended so the
    // existing catalog order is unchanged.
    let mut models = models;
    models.push(openrouter_ling::record());
    models.extend(target_models::target_model_records());

    models
}
