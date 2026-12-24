//! Model catalogue, providers, keys, local models and the automatic model choice.

use windagent_api_macros::dto;

use crate::ns::usage::UsageCall;
use crate::value::{Empty, JobAccepted, ModelId, ModelRef, ProviderId, SafeU64, Watermark};

crate::methods! {
    group A;
    /// Lists the model catalogue, of one provider when `provider_id` is set.
    query "model.list" ModelList(ModelListParams) -> ModelListResult, v3 ["models/list"];
    /// Refreshes the catalogue from the providers; `Job.result` has `{ "models": count }`.
    job "model.refresh" ModelRefresh(ModelRefreshParams) -> JobAccepted => ModelRefreshResult, v3 ["models/refresh"];
    /// Turns models of one provider on or off; returns the provider's models afterwards.
    command "model.enabled.set" ModelEnabledSet(ModelEnabledSetParams) -> ModelEnabledSetResult, v3 [];
    /// Reads how `auto` chooses a model.
    query "model.auto.get" ModelAutoGet(Empty) -> AutoModel, v3 [];
    /// Replaces how `auto` chooses a model; fails with `conflict` when `expected_revision` is stale.
    command "model.auto.set" ModelAutoSet(ModelAutoSetParams) -> AutoModel, v3 [];
    /// Lists the providers with their state, latency and reported limits.
    query "provider.list" ProviderList(Empty) -> ProviderListResult, v3 ["providers/list"];
    /// Creates or updates a provider; fails with `conflict` when `expected_revision` is stale.
    command "provider.upsert" ProviderUpsert(ProviderUpsertParams) -> Provider, v3 ["providers/upsert"];
    /// Removes a custom provider and its stored key.
    command "provider.remove" ProviderRemove(ProviderRemoveParams) -> Empty, v3 ["providers/remove"];
    /// Turns a provider on or off; a disabled provider's models are not used.
    command "provider.enabled.set" ProviderEnabledSet(ProviderEnabledSetParams) -> Provider, v3 [];
    /// Sends one test request to the provider and measures the latency.
    command "provider.test" ProviderTest(ProviderTestParams) -> ProviderTestResult, v3 ["providers/test"];
    /// Says which providers have a stored key; the key itself is never returned.
    query "credential.status" CredentialStatusGet(Empty) -> CredentialStatusResult, v3 ["credentials/status"];
    /// Opens the operating system dialog to enter a key; the key never passes through this API.
    /// A provider with `auth` `account` opens its sign-in page in the browser instead.
    command "credential.prompt" CredentialPrompt(CredentialPromptParams) -> CredentialPromptResult, v3 ["credentials/prompt"], timeout_ms 300_000;
    /// Deletes the stored key of a provider, or signs its account out.
    command "credential.delete" CredentialDelete(CredentialDeleteParams) -> CredentialStatus, v3 ["credentials/delete"];
    /// Reports whether the local runtime runs and which models are loaded.
    query "model.local.status" ModelLocalStatus(Empty) -> LocalModelStatus, v3 ["ollama/status"];
    /// Downloads a model into the local runtime; `Job.result` is empty.
    job "model.local.pull" ModelLocalPull(ModelLocalPullParams) -> JobAccepted => Empty, v3 ["ollama/pull"];
}

crate::topics! {
    /// Model catalogue, providers and keys, limits, automatic model settings and usage cost.
    single "model" ModelTopic => ModelEvent;
}

#[dto]
pub enum Protocol {
    OpenaiChat,
    OpenaiResponses,
    AnthropicMessages,
    GeminiGenerateContent,
    GeminiLive,
    GeminiDecisions,
    Ollama,
}

#[dto]
pub enum AuthKind {
    Bearer,
    XApiKey,
    XGoogApiKey,
    /// A subscription account signed in through the browser, such as ChatGPT for
    /// Codex; `credential.prompt` signs in. Only built-in providers use it.
    Account,
    /// The provider needs no key, such as a local runtime.
    None,
}

#[dto]
pub enum HealthState {
    Healthy,
    Degraded,
    Open,
    Unknown,
}

/// Health of a model or a provider.
#[dto]
pub struct Health {
    pub state: HealthState,
    /// Epoch milliseconds when an open breaker or quarantine ends.
    pub retry_at_ms: Option<SafeU64>,
    /// Why it is not healthy, in Vietnamese.
    pub reason: Option<String>,
}

/// Decimal strings avoid floating-point drift in prices.
#[dto]
pub struct ModelPrice {
    /// US dollars per million input tokens.
    pub input_usd_per_mtok: String,
    /// US dollars per million output tokens.
    pub output_usd_per_mtok: String,
}

#[dto]
pub enum RateLimitSource {
    /// Read from the provider's responses, such as quota headers.
    Api,
    /// Inferred by the host from its counter after a rate-limit response.
    Observed,
}

/// Provider limits and what has been used so far.
#[dto]
pub struct RateLimit {
    /// Requests in the rolling 60-second window.
    pub rpm_used: SafeU64,
    pub rpm_limit: Option<SafeU64>,
    /// Tokens in the rolling 60-second window.
    pub tpm_used: SafeU64,
    pub tpm_limit: Option<SafeU64>,
    /// Requests in the current quota day.
    pub rpd_used: SafeU64,
    pub rpd_limit: Option<SafeU64>,
    /// Tokens in the current quota day.
    pub tpd_used: SafeU64,
    pub tpd_limit: Option<SafeU64>,
    /// Epoch milliseconds when the daily quota resets.
    pub rpd_reset_ms: Option<SafeU64>,
    /// Epoch milliseconds when the active rate-limit cooldown ends.
    pub cooldown_until_ms: Option<SafeU64>,
    /// `true` when the provider reported that the daily quota is used up.
    pub daily_exhausted: bool,
    /// Quota tier reported by the provider, such as `Free Tier`.
    pub tier: Option<String>,
    pub source: Option<RateLimitSource>,
    /// Last quota metric or id reported by the provider.
    pub last_quota_id: Option<String>,
}

#[dto]
pub enum ModelTier {
    Light,
    Standard,
    Strong,
    /// Speech-to-speech models that are not chosen for text turns.
    Voice,
}

/// One model the host can call.
#[dto]
pub struct Model {
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub display_name: String,
    pub protocol: Protocol,
    /// Context window in tokens; omitted when unknown.
    pub context_window: Option<SafeU64>,
    pub max_output_tokens: Option<SafeU64>,
    pub supports_tools: bool,
    pub supports_reasoning: bool,
    pub free: bool,
    pub local: bool,
    /// `true` when the model may be used; paid models start off until turned on.
    pub enabled: bool,
    /// Strength class; omitted when unknown.
    pub tier: Option<ModelTier>,
    pub price: Option<ModelPrice>,
    /// Omitted until the model has been called or tested.
    pub health: Option<Health>,
    /// Video memory used when loaded locally, in MiB.
    pub vram_mib: Option<SafeU64>,
    pub rate_limit: Option<RateLimit>,
}

#[dto]
pub struct ModelListParams {
    pub provider_id: Option<ProviderId>,
}

#[dto]
pub struct ModelListResult {
    pub items: Vec<Model>,
    /// Position in topic `model`.
    pub watermark: Watermark,
}

#[dto]
pub struct ModelRefreshParams {
    pub provider_id: Option<ProviderId>,
}

#[dto]
pub struct ModelRefreshResult {
    /// Models in the refreshed catalogue.
    pub models: u32,
}

#[dto]
pub struct ModelEnabledChange {
    pub model_id: ModelId,
    pub enabled: bool,
}

#[dto]
pub struct ModelEnabledSetParams {
    pub provider_id: ProviderId,
    pub models: Vec<ModelEnabledChange>,
}

#[dto]
pub struct ModelEnabledSetResult {
    /// Models of the provider after the change.
    pub items: Vec<Model>,
    /// Position in topic `model`.
    pub watermark: Watermark,
}

#[dto]
pub enum QuotaWindow {
    Day,
    Week,
    Month,
}

/// Limit reported by the provider itself.
#[dto]
pub struct ProviderQuota {
    /// Part of the limit already used, 0 to 1.
    pub used_ratio: f64,
    pub window: QuotaWindow,
    /// Epoch milliseconds when the limit resets.
    pub resets_ms: SafeU64,
}

#[dto]
pub struct Provider {
    pub provider_id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    /// Every protocol the provider supports, primary first.
    pub protocols: Vec<Protocol>,
    pub base_url: String,
    pub auth: AuthKind,
    /// `true` for providers shipped with the app.
    pub builtin: bool,
    pub enabled: bool,
    pub health: Health,
    /// Last probe round trip in milliseconds; omitted until tested.
    pub latency_ms: Option<SafeU64>,
    /// `true` when a key is stored, the account is signed in, or the provider needs neither.
    pub credential_saved: bool,
    /// Omitted when the provider reports no limit.
    pub quota: Option<ProviderQuota>,
    pub revision: SafeU64,
}

#[dto]
pub struct ProviderListResult {
    pub items: Vec<Provider>,
    /// Position in topic `model`.
    pub watermark: Watermark,
}

#[dto]
pub struct ProviderUpsertParams {
    pub provider_id: ProviderId,
    pub name: String,
    pub protocol: Protocol,
    /// Extra protocols besides `protocol`; `protocol` always stays first.
    pub protocols: Option<Vec<Protocol>>,
    pub base_url: String,
    pub auth: AuthKind,
    /// Current revision when editing; omitted when creating.
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ProviderRemoveParams {
    pub provider_id: ProviderId,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ProviderEnabledSetParams {
    pub provider_id: ProviderId,
    pub enabled: bool,
    pub expected_revision: Option<SafeU64>,
}

#[dto]
pub struct ProviderTestParams {
    pub provider_id: ProviderId,
}

#[dto]
pub enum ProviderTestError {
    Auth,
    RateLimited,
    Timeout,
    Network,
    Server,
    Unexpected,
}

#[dto]
pub struct CodexLimitWindow {
    /// Part of the window already used, 0 to 100.
    pub used_percent: u32,
    pub window_minutes: Option<u32>,
    /// Epoch milliseconds when the window resets.
    pub resets_at_ms: Option<SafeU64>,
}

#[dto]
pub struct ProviderTestResult {
    pub ok: bool,
    pub latency_ms: Option<SafeU64>,
    /// Why the test failed, in Vietnamese.
    pub error: Option<String>,
    pub error_code: Option<ProviderTestError>,
    /// Usage windows of the ChatGPT-backed Codex provider; empty for other providers.
    pub codex_limits: Vec<CodexLimitWindow>,
}

#[dto]
pub struct CredentialStatus {
    pub provider_id: ProviderId,
    /// `true` when a key is stored, the account is signed in, or the provider needs neither.
    pub has_key: bool,
}

#[dto]
pub struct CredentialStatusResult {
    pub items: Vec<CredentialStatus>,
    /// Position in topic `model`.
    pub watermark: Watermark,
}

#[dto]
pub struct CredentialPromptParams {
    pub provider_id: ProviderId,
    /// Native window handle that owns the dialog; the dialog is not modal without it.
    pub parent_hwnd: Option<SafeU64>,
}

#[dto]
pub enum CredentialPromptError {
    /// The same value was pasted twice; nothing was stored.
    DoubledPaste,
    /// The value is not a key for this provider; nothing was stored.
    BadFormat,
    /// The account sign-in was refused or left unfinished.
    SignInFailed,
    /// The program that signs the account in is not installed.
    SignInMissing,
    /// The program that signs the account in did not start.
    SignInStart,
    /// The browser page was not completed in time.
    SignInTimeout,
    /// Another sign-in of this provider is still open.
    SignInBusy,
    /// The browser could not be opened.
    SignInBrowser,
    /// Signed in, but the account's model list could not be read; `stored` is `true`.
    CatalogUnavailable,
}

#[dto]
pub struct CredentialPromptResult {
    pub stored: bool,
    /// Why the key was rejected and removed, or the sign-in did not finish;
    /// omitted when it worked or the user cancelled.
    pub error_code: Option<CredentialPromptError>,
}

#[dto]
pub struct CredentialDeleteParams {
    pub provider_id: ProviderId,
}

#[dto]
pub struct GpuInfo {
    pub name: String,
    pub vram_total_mib: SafeU64,
    pub vram_used_mib: SafeU64,
}

#[dto]
pub struct LocalModelLoaded {
    pub model: String,
    pub size_vram_mib: SafeU64,
    /// Epoch milliseconds when the model leaves memory.
    pub until_ms: Option<SafeU64>,
}

#[dto]
pub struct LocalModelStatus {
    /// `true` when the local runtime answers.
    pub running: bool,
    pub version: Option<String>,
    pub gpu: Option<GpuInfo>,
    pub loaded: Vec<LocalModelLoaded>,
}

#[dto]
pub struct ModelLocalPullParams {
    /// Model name as the local runtime knows it, such as `qwen3:8b`.
    pub model: String,
}

#[dto]
pub enum DecisionBackend {
    Ollama,
    Openrouter,
    Gemini,
}

/// Backend model that can classify or decide; only these backends answer decision requests.
#[dto]
pub struct DecisionBackendRef {
    pub backend: DecisionBackend,
    pub model: String,
}

/// Kind of work a turn is doing, as classified for the automatic model.
#[dto]
pub enum TaskKind {
    Chat,
    Code,
    Edit,
    Research,
    Browse,
}

/// Who calls the model, for the rules of the automatic model.
#[dto]
pub enum CallerKind {
    Main,
    Worker,
    Assistant,
}

#[dto]
pub enum AutoModelMode {
    /// Classify the turn into a strength tier and use the first model of that tier.
    Tiers,
    /// Check the rules from top to bottom and use the first match.
    Rules,
}

#[dto]
pub struct AutoModelTiers {
    pub light: Vec<ModelRef>,
    pub standard: Vec<ModelRef>,
    pub strong: Vec<ModelRef>,
    /// Used when every model of the chosen tier fails.
    pub fallback: Vec<ModelRef>,
}

/// One fact about a turn that a rule matches.
#[dto(tag = "kind")]
pub enum AutoModelCondition {
    /// Who calls the model.
    Caller { caller: CallerKind },
    /// Kind of task the turn is classified as.
    TaskKind { task_kind: TaskKind },
    /// The prompt or context contains this text, ignoring case.
    Contains { text: String },
    /// The turn is estimated to read more than this many tokens.
    TokensOver { tokens: SafeU64 },
}

#[dto]
pub struct AutoModelRule {
    /// `false` rules are skipped.
    pub enabled: bool,
    pub when: AutoModelCondition,
    pub model_ref: ModelRef,
}

/// What `auto` uses when no rule matches.
#[dto(tag = "kind")]
pub enum AutoModelOtherwise {
    /// Pick by strength from the tiers.
    Tiers,
    /// Always use this model.
    Model { model_ref: ModelRef },
}

/// How `auto` chooses a model. The revision guards against two windows overwriting each other.
#[dto]
pub struct AutoModel {
    pub revision: SafeU64,
    pub enabled: bool,
    pub mode: AutoModelMode,
    /// Tier lists for `tiers` mode and for when `otherwise` is `tiers`.
    pub tiers: AutoModelTiers,
    /// Ordered rules for `rules` mode.
    pub rules: Vec<AutoModelRule>,
    /// Used in `rules` mode when no rule matches.
    pub otherwise: AutoModelOtherwise,
    /// Model that rates task kind and difficulty; the built-in quick classifier when omitted.
    pub classifier: Option<DecisionBackendRef>,
    /// How long the classifier may take before the built-in quick classifier decides.
    pub deadline_ms: SafeU64,
}

#[dto]
pub struct ModelAutoSetParams {
    /// Current revision; omitted to save without checking.
    pub expected_revision: Option<SafeU64>,
    pub enabled: bool,
    pub mode: AutoModelMode,
    pub tiers: AutoModelTiers,
    pub rules: Vec<AutoModelRule>,
    pub otherwise: AutoModelOtherwise,
    pub classifier: Option<DecisionBackendRef>,
    pub deadline_ms: SafeU64,
}

/// Events on topic `model`.
#[dto(tag = "type", content = "data")]
pub enum ModelEvent {
    /// One model was added or changed, such as its enabled state, health or limits.
    #[serde(rename = "model.updated")]
    ModelUpdated(Model),
    #[serde(rename = "model.removed")]
    ModelRemoved {
        provider_id: ProviderId,
        model_id: ModelId,
    },
    #[serde(rename = "provider.updated")]
    ProviderUpdated(Provider),
    #[serde(rename = "provider.removed")]
    ProviderRemoved { provider_id: ProviderId },
    #[serde(rename = "credential.changed")]
    CredentialChanged(CredentialStatus),
    #[serde(rename = "auto_model.updated")]
    AutoModelUpdated(AutoModel),
    /// A model call ended and was recorded; the dashboard and the log read it.
    #[serde(rename = "usage.recorded")]
    UsageRecorded(UsageCall),
}
