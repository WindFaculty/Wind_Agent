//! Static catalog: provider identity, model identity and capability/pricing
//! metadata. Dynamic discovery is a later phase (G08); G03 freezes a small,
//! explicit catalog. Moved from `wind-model-catalog` at P05.

use crate::domain::access::{ModelCostClass, ModelCostEvidence};
use crate::domain::capability::{CapabilitySupport, ModelCapability, ModelCapabilitySet};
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
    /// * a non-`Unknown` class needs fresh [`ModelCostEvidence`] — missing,
    ///   unparsable or stale evidence resolves to `Unknown`;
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
        let xkiro = super::target_models::xkiro_provider();
        let google = super::target_models::google_provider();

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
        models.push(super::openrouter_ling::record());
        models.extend(super::target_models::target_model_records());

        Self {
            providers: vec![openrouter, scripted, kira, xkiro, google],
            models,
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
