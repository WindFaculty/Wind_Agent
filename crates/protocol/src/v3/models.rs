//! API-G3-007 · Model catalogue and provider configuration.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::v3::common::*;

pub const MODELS_LIST: &str = "models/list";
pub const MODELS_REFRESH: &str = "models/refresh";
pub const PROVIDERS_LIST: &str = "providers/list";
pub const PROVIDERS_UPSERT: &str = "providers/upsert";
pub const PROVIDERS_REMOVE: &str = "providers/remove";
pub const PROVIDERS_TEST: &str = "providers/test";
pub const OLLAMA_STATUS: &str = "ollama/status";
pub const OLLAMA_PULL: &str = "ollama/pull";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Healthy,
    Degraded,
    Open,
    Unknown,
}

/// Decimal strings avoid floating-point drift in prices.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelPrice {
    pub input_usd_per_mtok: String,
    pub output_usd_per_mtok: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitSource {
    /// Learned directly from upstream API (`google.rpc.QuotaFailure` or rate-limit headers).
    Api,
    /// Inferred from the live sliding-window counter when an HTTP 429 occurred.
    Observed,
    /// Legacy manual setting kept only for backwards protocol compatibility.
    Manual,
}

const fn default_zero() -> SafeU64 {
    SafeU64::new(0)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelRateLimit {
    /// Requests sent in the rolling 60-second window.
    #[serde(default = "default_zero")]
    pub rpm_used: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rpm_limit: Option<SafeU64>,
    /// Tokens consumed in the rolling 60-second window.
    #[serde(default = "default_zero")]
    pub tpm_used: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tpm_limit: Option<SafeU64>,
    /// Requests sent in the current quota day (Pacific Time for Google Gemini).
    #[serde(default = "default_zero")]
    pub rpd_used: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rpd_limit: Option<SafeU64>,
    /// Tokens consumed in the current quota day.
    #[serde(default = "default_zero")]
    pub tpd_used: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tpd_limit: Option<SafeU64>,
    /// Epoch milliseconds when the daily quota resets (midnight America/Los_Angeles for Google).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rpd_reset_at_ms: Option<SafeU64>,
    /// Epoch milliseconds until the active 429 cooldown expires (if any).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub cooldown_until_ms: Option<SafeU64>,
    /// True when the upstream API reported daily quota exhaustion (or quota limit 0).
    #[serde(default)]
    pub daily_exhausted: bool,
    /// Detected quota tier (e.g. "Free Tier", "Paid Tier") from Google `quotaId`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub tier: Option<String>,
    /// Source of the active limit ceilings (`api` or `observed`).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub source: Option<RateLimitSource>,
    /// Most recent 429 quota metric / ID reported by the upstream API.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub last_quota_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelHealth {
    pub state: HealthState,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub retry_at_ms: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelCatalogEntry {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub display_name: String,
    pub protocol: Protocol,
    /// Absent when unknown (thresholds then assume 128K until the user sets it).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub context_window: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub max_output_tokens: Option<SafeU64>,
    pub supports_tools: bool,
    pub supports_reasoning: bool,
    pub has_key: bool,
    #[serde(default)]
    pub free: bool,
    #[serde(default)]
    pub local: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub price: Option<ModelPrice>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub health: Option<ModelHealth>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub vram_mib: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub rate_limit: Option<ModelRateLimit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelsListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelsListResult {
    pub models: Vec<ModelCatalogEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelsRefreshParams {
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub provider_id: Option<ProviderId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ModelsRefreshResult {
    pub models: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProviderInfo {
    pub id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    /// Ordered list of all protocols supported by this provider (primary first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<Protocol>,
    pub base_url: String,
    pub auth: AuthKind,
    pub builtin: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersListParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersListResult {
    pub providers: Vec<ProviderInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersUpsertParams {
    pub id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    /// Additional or ordered protocols supported by this provider; primary `protocol` is always kept first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<Protocol>,
    pub base_url: String,
    pub auth: AuthKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersUpsertResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersRemoveParams {
    pub id: ProviderId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersRemoveResult {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersTestParams {
    pub provider_id: ProviderId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProvidersTestResult {
    pub ok: bool,
    /// Only for the ChatGPT-backed Codex provider. No account or token data.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub codex_limits: Vec<CodexLimitWindow>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub latency_ms: Option<SafeU64>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub error_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct CodexLimitWindow {
    pub used_percent: u8,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_s: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OllamaStatusParams {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct GpuInfo {
    pub name: String,
    pub vram_total_mib: SafeU64,
    pub vram_used_mib: SafeU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OllamaLoaded {
    pub model: String,
    pub size_vram_mib: SafeU64,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub until_ms: Option<SafeU64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OllamaStatusResult {
    pub running: bool,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub version: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "optional::deserialize"
    )]
    pub gpu: Option<GpuInfo>,
    pub loaded: Vec<OllamaLoaded>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OllamaPullParams {
    pub model: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct OllamaPullResult {}
