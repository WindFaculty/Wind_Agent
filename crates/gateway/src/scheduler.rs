//! Call scheduling: provider resolution, credentials, retries before the first
//! byte, failover (including mid-stream when no text/tool delta has been
//! emitted yet), the `provider::model` circuit breaker, USD budgets and usage
//! accounting (DES-G4-023..025).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::Stream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;
use windagent_protocol::Profile;
use windagent_protocol::redaction::register_secret;
use windagent_protocol::v3::{
    AuthKind, AutoModelSettings, BrowserSettings, Budget, BudgetStatus, CallId, DecisionBackend,
    DecisionBackendRef, ErrorCode, HealthState, ModelHealth, ModelId, ModelPrice,
    ModelRateLimitConfig, ModelRef, ModelTier, OllamaStatusResult, Protocol, ProviderId,
    ProvidersTestResult, RoutingSettings, SafeU64, SessionId, TurnId,
};
use zeroize::Zeroizing;

use crate::adapters::{self, StreamTimeouts};
use crate::auto::{
    AutoResolution, AutoResolveInput, DEFAULT_AUTO_DEADLINE_MS, EligibleModel, TierPools,
    default_classifier, resolve_with_classifier,
};
use crate::budget::{
    BudgetLedger, MemoryBudgetLedger, OPENROUTER_MODELS_URL, OpenRouterPriceCache, Price,
    PriceTable, Reservation, budget_applies, budget_denied, budget_statuses, format_usd,
    parse_usd_micros, period_key,
};
use crate::catalog::{
    CatalogError, CatalogModel, ModelCatalog, ModelCatalogEntry, ResolvedModel,
    fetch_remote_models_for_protocol, is_free_model_hint, remote_from_ollama,
};
use crate::codex::{self, CODEX_PROVIDER_ID};
use crate::credentials::{CredentialSource, PlatformCredentials};
use crate::decision::{DecisionClient, HttpDecisionClient};
use crate::error::GatewayError;
use crate::ollama::{
    self, OLLAMA_PROVIDER_ID, OllamaDiscoveryCache, OllamaModelInfo, OllamaPullProgress,
    effective_num_ctx, is_decision_model_name, same_ollama_model,
};
use crate::providers::{DEFAULT_IDLE_TIMEOUT, Provider};
use crate::ratelimit::RateLimitTracker;
use crate::types::{
    ModelEvent, ModelGateway, ModelRequest, Part, RerouteCause, Role, SpendScope, Usage,
};

const MAX_ATTEMPTS: u32 = 3;
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
];
const DEFAULT_RETRY_BACKOFF_BASE: Duration = Duration::from_secs(5);
const DEFAULT_RETRY_BACKOFF_CAP: Duration = Duration::from_secs(300);
const DEFAULT_BREAKER_FAILURES: u32 = 5;
const DEFAULT_BREAKER_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_BREAKER_COOLDOWN: Duration = Duration::from_secs(60);
const CONSECUTIVE_TIMEOUTS: u32 = 3;
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 4096;
/// Trần ứng viên suy ra khi danh sách có dưới 3 provider khác nhau: không
/// kéo dài chuỗi cùng provider để tránh tăng latency.
const MULTI_PROVIDER_DERIVED_LIMIT: usize = 8;
/// Từ số provider này trở lên mới nới trần lên `max_derived_candidates`.
const EXTENDED_DERIVED_MIN_PROVIDERS: usize = 3;
const MAX_AUTO_FALLBACK_MODELS: usize = 4;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const EXA_PROBE_BASE: &str = "https://api.exa.ai";

/// Origin of a gateway call for usage accounting and audit (DES-G4-022).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    #[default]
    Internal,
    ExternalAgent,
}

impl UsageSource {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Internal => "internal",
            Self::ExternalAgent => "external_agent",
        }
    }
}

/// Optional attribution attached to a gateway call (used by the loopback
/// gateway to attribute external-agent calls to a child session and turn).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CallMeta {
    pub source: UsageSource,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub call_id: CallId,
    pub source: UsageSource,
    pub session_id: Option<SessionId>,
    pub turn_id: Option<TurnId>,
    pub provider_id: ProviderId,
    pub model_id: ModelId,
    pub protocol: Option<Protocol>,
    pub started_ms: u64,
    pub first_byte_ms: Option<u64>,
    pub ended_ms: u64,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub error: Option<ErrorCode>,
    pub error_detail: Option<String>,
}

/// Receives exactly one record per gateway call, whatever its outcome.
pub trait UsageSink: Send + Sync {
    fn record(&self, record: UsageRecord);

    /// Called immediately when an intermediate attempt fails before the call
    /// finishes (e.g. a pre-first-byte timeout or 429 that triggers a retry or
    /// failover), so live API call logs stay consistent with circuit-breaker
    /// health transitions without duplicating the final `UsageRecord`.
    fn record_attempt(&self, _record: UsageRecord) {}
}

#[derive(Debug, Default)]
pub struct NoopUsageSink;

impl UsageSink for NoopUsageSink {
    fn record(&self, _record: UsageRecord) {}
}

/// Typed gateway policy (P1 defaults tuned for burst load: diversity cap 12,
/// adaptive pacing 50 ms, 4 in-flight per provider, 2 s all-blocked wait and
/// the auto quality guard).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayPolicy {
    pub auth_quarantine_cooldown: Duration,
    pub quota_quarantine_cooldown: Duration,
    pub max_derived_candidates: usize,
    pub all_blocked_wait: Duration,
    pub adaptive_pacing: bool,
    pub pacing_interval: Duration,
    pub max_inflight_per_provider: usize,
    pub quality_guard: bool,
}

impl Default for GatewayPolicy {
    fn default() -> Self {
        Self {
            auth_quarantine_cooldown: Duration::from_secs(300),
            quota_quarantine_cooldown: Duration::from_secs(60),
            max_derived_candidates: 12,
            all_blocked_wait: Duration::from_secs(2),
            adaptive_pacing: true,
            pacing_interval: Duration::from_millis(50),
            max_inflight_per_provider: 4,
            quality_guard: true,
        }
    }
}

impl GatewayPolicy {
    /// Kẹp giá trị về miền hợp lệ: cooldown > 0 và `max_derived_candidates >= 1`.
    #[must_use]
    pub fn validated(mut self) -> Self {
        self.auth_quarantine_cooldown = self.auth_quarantine_cooldown.max(Duration::from_millis(1));
        self.quota_quarantine_cooldown =
            self.quota_quarantine_cooldown.max(Duration::from_millis(1));
        self.max_derived_candidates = self.max_derived_candidates.max(1);
        self
    }
}

#[derive(Clone)]
pub struct GatewayConfig {
    pub catalog_path: PathBuf,
    pub profile: Profile,
    pub idle_timeout: Duration,
    /// Optional separate timeout for the first byte of a streamed response.
    /// When `None`, the first byte uses `idle_timeout` (legacy).
    pub first_byte_timeout: Option<Duration>,
    /// Maximum attempts per candidate when `retry_budget` is `None`.
    pub max_attempts: u32,
    /// Opt-in total retry budget for pre-first-byte retryable errors.
    /// When `None` (or zero), the legacy 3-attempt schedule is used.
    pub retry_budget: Option<Duration>,
    /// Base delay for exponential full-jitter backoff when `retry_budget` is set.
    pub retry_backoff_base: Duration,
    /// Maximum delay for exponential full-jitter backoff when `retry_budget` is set.
    pub retry_backoff_cap: Duration,
    pub routing: Option<RoutingSettings>,
    pub auto_model: Option<AutoModelSettings>,
    pub budgets: Vec<Budget>,
    pub ledger: Arc<dyn BudgetLedger>,
    pub prices: PriceTable,
    /// Optional profile cache path for OpenRouter 24 h pricing cache.
    pub price_cache_path: Option<PathBuf>,
    /// Optional profile path for persisted per-model rate-limit state.
    pub rate_limits_path: Option<PathBuf>,
    /// OpenRouter models URL used for pricing sync (overridable for tests).
    pub openrouter_prices_url: String,
    /// Optional override for the built-in Ollama base URL (tests only).
    pub ollama_base_url: Option<String>,
    /// Optional mock decision backend for auto-model tests.
    pub decision_backend_override: Option<Arc<dyn DecisionClient>>,
    /// Whether `ollama/status` runs `nvidia-smi` to report GPU info.
    pub probe_gpu: bool,
    /// Debug/test-only overrides for key-only providers (`gemini`, `exa`).
    pub probe_bases: HashMap<String, String>,
    /// Cho phép `http://` không phải loopback (chỉ dùng cho guest-runtime gọi
    /// lease loopback của host qua địa chỉ cổng ảo `10.0.0.1`). Mặc định `false`.
    pub allow_insecure_http: bool,
    pub policy: GatewayPolicy,
}

impl GatewayConfig {
    #[must_use]
    pub fn new(catalog_path: impl Into<PathBuf>, profile: Profile) -> Self {
        Self {
            catalog_path: catalog_path.into(),
            profile,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            first_byte_timeout: None,
            max_attempts: MAX_ATTEMPTS,
            retry_budget: None,
            retry_backoff_base: DEFAULT_RETRY_BACKOFF_BASE,
            retry_backoff_cap: DEFAULT_RETRY_BACKOFF_CAP,
            routing: None,
            auto_model: None,
            budgets: Vec::new(),
            ledger: Arc::new(MemoryBudgetLedger::default()),
            prices: PriceTable::bundled(),
            price_cache_path: None,
            rate_limits_path: None,
            openrouter_prices_url: OPENROUTER_MODELS_URL.to_string(),
            ollama_base_url: None,
            decision_backend_override: None,
            probe_gpu: true,
            probe_bases: HashMap::new(),
            allow_insecure_http: false,
            policy: GatewayPolicy::default(),
        }
    }

    #[must_use]
    pub fn with_allow_insecure_http(mut self, allow: bool) -> Self {
        self.allow_insecure_http = allow;
        self
    }

    #[must_use]
    pub fn with_policy(mut self, policy: GatewayPolicy) -> Self {
        self.policy = policy.validated();
        self
    }

    #[must_use]
    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self
    }

    #[must_use]
    pub fn with_first_byte_timeout(mut self, first_byte_timeout: Duration) -> Self {
        self.first_byte_timeout = Some(first_byte_timeout);
        self
    }

    #[must_use]
    pub fn with_max_attempts(mut self, max_attempts: u32) -> Self {
        self.max_attempts = max_attempts.max(1);
        self
    }

    #[must_use]
    pub fn with_retry_budget(mut self, retry_budget: Duration) -> Self {
        self.retry_budget = (!retry_budget.is_zero()).then_some(retry_budget);
        self
    }

    #[must_use]
    pub fn with_retry_backoff(mut self, base: Duration, cap: Duration) -> Self {
        self.retry_backoff_base = base;
        self.retry_backoff_cap = cap.max(base);
        self
    }

    #[must_use]
    pub fn with_ledger(mut self, ledger: Arc<dyn BudgetLedger>) -> Self {
        self.ledger = ledger;
        self
    }

    #[must_use]
    pub fn with_budgets(mut self, budgets: Vec<Budget>) -> Self {
        self.budgets = budgets;
        self
    }

    #[must_use]
    pub fn with_routing(mut self, routing: Option<RoutingSettings>) -> Self {
        self.routing = routing;
        self
    }

    #[must_use]
    pub fn with_auto_model(mut self, auto_model: Option<AutoModelSettings>) -> Self {
        self.auto_model = auto_model;
        self
    }

    #[must_use]
    pub fn with_price_cache_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.price_cache_path = Some(path.into());
        self
    }

    #[must_use]
    pub fn with_rate_limits_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.rate_limits_path = Some(path.into());
        self
    }

    #[must_use]
    pub fn with_openrouter_prices_url(mut self, url: impl Into<String>) -> Self {
        self.openrouter_prices_url = url.into();
        self
    }

    #[must_use]
    pub fn with_ollama_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.ollama_base_url = Some(base_url.into());
        self
    }

    #[must_use]
    pub fn with_decision_backend(mut self, backend: Arc<dyn DecisionClient>) -> Self {
        self.decision_backend_override = Some(backend);
        self
    }

    #[must_use]
    pub fn with_gpu_probe(mut self, enabled: bool) -> Self {
        self.probe_gpu = enabled;
        self
    }

    #[must_use]
    pub fn with_probe_base(mut self, provider_id: &str, base_url: &str) -> Self {
        self.probe_bases.insert(
            provider_id.to_string(),
            base_url.trim_end_matches('/').to_string(),
        );
        self
    }
}

impl std::fmt::Debug for GatewayConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GatewayConfig")
            .field("catalog_path", &self.catalog_path)
            .field("profile", &self.profile)
            .field("idle_timeout", &self.idle_timeout)
            .field("first_byte_timeout", &self.first_byte_timeout)
            .field("retry_budget", &self.retry_budget)
            .field("routing", &self.routing)
            .field("budgets", &self.budgets)
            .field("policy", &self.policy)
            .finish_non_exhaustive()
    }
}

pub struct Gateway {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct ModelSelection {
    disabled: HashSet<(ProviderId, ModelId)>,
    paid: HashSet<(ProviderId, ModelId)>,
}

struct Inner {
    catalog: RwLock<ModelCatalog>,
    codex_home: PathBuf,
    codex_change: tokio::sync::Mutex<()>,
    codex_status: tokio::sync::Mutex<Option<(Instant, bool)>>,
    clients: Mutex<HashMap<ProviderId, reqwest::Client>>,
    credentials: Arc<dyn CredentialSource>,
    usage: Arc<dyn UsageSink>,
    idle_timeout: Duration,
    first_byte_timeout: Duration,
    first_byte_configured: bool,
    max_attempts: u32,
    retry_budget: Option<Duration>,
    retry_backoff_base: Duration,
    retry_backoff_cap: Duration,
    breakers: Mutex<HashMap<(ProviderId, ModelId), Breaker>>,
    provider_breakers: Mutex<HashMap<ProviderId, ProviderQuarantine>>,
    /// Semaphore giới hạn số request đồng thời tới mỗi provider (policy).
    provider_limits: Mutex<HashMap<ProviderId, Arc<Semaphore>>>,
    /// Mốc thời gian sớm nhất cho lần gọi kế tiếp của mỗi provider (pacing).
    pacing_next: Mutex<HashMap<ProviderId, tokio::time::Instant>>,
    learned_protocols: Mutex<HashMap<(ProviderId, ModelId), Protocol>>,
    rate_limits: RateLimitTracker,
    routing: RwLock<RoutingConfig>,
    auto_model: RwLock<Option<AutoModelSettings>>,
    selection: RwLock<Option<ModelSelection>>,
    budgets: RwLock<Vec<Budget>>,
    ledger: Arc<dyn BudgetLedger>,
    /// Serializes budget exceeded-check + reservation so concurrent calls can
    /// never both pass the same remaining budget. Residual overshoot is
    /// bounded by one in-flight reservation per budget (settlement uses the
    /// actual cost).
    admission: Mutex<()>,
    prices: PriceTable,
    openrouter_prices: OpenRouterPriceCache,
    ollama_cache: OllamaDiscoveryCache,
    ollama_base_override: Option<String>,
    active_ollama_pulls: Mutex<HashSet<String>>,
    decision_models: Mutex<HashSet<String>>,
    decision_backend_override: Option<Arc<dyn DecisionClient>>,
    probe_gpu: bool,
    probe_bases: HashMap<String, String>,
    allow_insecure_http: bool,
    policy: GatewayPolicy,
}

#[derive(Debug, Clone)]
struct RoutingConfig {
    free_first: bool,
    failures: u32,
    window: Duration,
    cooldown: Duration,
    fallback_chain: Vec<ModelRef>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
            free_first: true,
            failures: DEFAULT_BREAKER_FAILURES,
            window: DEFAULT_BREAKER_WINDOW,
            cooldown: DEFAULT_BREAKER_COOLDOWN,
            fallback_chain: Vec::new(),
        }
    }
}

impl RoutingConfig {
    fn from_settings(settings: Option<RoutingSettings>) -> Self {
        let Some(settings) = settings else {
            return Self::default();
        };
        Self {
            free_first: settings.free_first,
            failures: u32::try_from(settings.breaker.failures.get())
                .unwrap_or(u32::MAX)
                .max(1),
            window: Duration::from_secs(settings.breaker.window_s.get().max(1)),
            cooldown: Duration::from_secs(settings.breaker.cooldown_s.get().max(1)),
            fallback_chain: settings.fallback_chain,
        }
    }
}

impl Gateway {
    /// Builds a gateway whose catalog lives at `config.catalog_path`.
    pub fn new(
        config: GatewayConfig,
        credentials: Arc<dyn CredentialSource>,
        usage: Arc<dyn UsageSink>,
    ) -> Result<Self, CatalogError> {
        let codex_home =
            windagent_platform::fs::strip_verbatim(&config.catalog_path.with_file_name("codex"));
        let catalog = ModelCatalog::load(config.catalog_path)?;
        let routing = RoutingConfig::from_settings(config.routing);
        let openrouter_prices =
            OpenRouterPriceCache::load(config.price_cache_path, config.openrouter_prices_url);
        let mut decision_models = HashSet::new();
        if let Some(classifier) = config
            .auto_model
            .as_ref()
            .and_then(|auto| auto.classifier.as_ref())
            && classifier.backend == DecisionBackend::Ollama
        {
            decision_models.insert(classifier.model.clone());
        }
        Ok(Self {
            inner: Arc::new(Inner {
                catalog: RwLock::new(catalog),
                codex_home,
                codex_change: tokio::sync::Mutex::new(()),
                codex_status: tokio::sync::Mutex::new(None),
                clients: Mutex::new(HashMap::new()),
                credentials,
                usage,
                idle_timeout: config.idle_timeout,
                first_byte_timeout: config.first_byte_timeout.unwrap_or(config.idle_timeout),
                first_byte_configured: config.first_byte_timeout.is_some(),
                max_attempts: config.max_attempts.max(1),
                retry_budget: config.retry_budget.filter(|budget| !budget.is_zero()),
                retry_backoff_base: config.retry_backoff_base,
                retry_backoff_cap: config.retry_backoff_cap.max(config.retry_backoff_base),
                breakers: Mutex::new(HashMap::new()),
                provider_breakers: Mutex::new(HashMap::new()),
                provider_limits: Mutex::new(HashMap::new()),
                pacing_next: Mutex::new(HashMap::new()),
                learned_protocols: Mutex::new(HashMap::new()),
                rate_limits: RateLimitTracker::new(config.rate_limits_path),
                routing: RwLock::new(routing),
                auto_model: RwLock::new(config.auto_model),
                selection: RwLock::default(),
                budgets: RwLock::new(config.budgets),
                ledger: config.ledger,
                admission: Mutex::new(()),
                prices: config.prices,
                openrouter_prices,
                ollama_cache: OllamaDiscoveryCache::default(),
                ollama_base_override: config.ollama_base_url,
                active_ollama_pulls: Mutex::new(HashSet::new()),
                decision_models: Mutex::new(decision_models),
                decision_backend_override: config.decision_backend_override,
                probe_gpu: config.probe_gpu,
                probe_bases: config.probe_bases,
                allow_insecure_http: config.allow_insecure_http,
                policy: config.policy.validated(),
            }),
        })
    }

    /// Dựng gateway chỉ gồm một provider và một model trong bộ nhớ cho
    /// `windagent-guest-runtime` (không tải provider mặc định hay ghi catalog ra đĩa).
    #[must_use]
    pub fn single_provider(
        provider: Provider,
        model: CatalogModel,
        credentials: Arc<dyn CredentialSource>,
        usage: Arc<dyn UsageSink>,
        allow_insecure_http: bool,
    ) -> Self {
        let catalog = ModelCatalog::single_provider(provider, model);
        Self {
            inner: Arc::new(Inner {
                catalog: RwLock::new(catalog),
                codex_home: PathBuf::new(),
                codex_change: tokio::sync::Mutex::new(()),
                codex_status: tokio::sync::Mutex::new(None),
                clients: Mutex::new(HashMap::new()),
                credentials,
                usage,
                idle_timeout: DEFAULT_IDLE_TIMEOUT,
                first_byte_timeout: DEFAULT_IDLE_TIMEOUT,
                first_byte_configured: false,
                max_attempts: MAX_ATTEMPTS,
                retry_budget: None,
                retry_backoff_base: DEFAULT_RETRY_BACKOFF_BASE,
                retry_backoff_cap: DEFAULT_RETRY_BACKOFF_CAP,
                breakers: Mutex::new(HashMap::new()),
                provider_breakers: Mutex::new(HashMap::new()),
                provider_limits: Mutex::new(HashMap::new()),
                pacing_next: Mutex::new(HashMap::new()),
                learned_protocols: Mutex::new(HashMap::new()),
                rate_limits: RateLimitTracker::new(None),
                routing: RwLock::new(RoutingConfig::default()),
                auto_model: RwLock::new(None),
                selection: RwLock::default(),
                budgets: RwLock::new(Vec::new()),
                ledger: Arc::new(MemoryBudgetLedger::default()),
                admission: Mutex::new(()),
                prices: PriceTable::bundled(),
                openrouter_prices: OpenRouterPriceCache::load(
                    None,
                    OPENROUTER_MODELS_URL.to_string(),
                ),
                ollama_cache: OllamaDiscoveryCache::default(),
                ollama_base_override: None,
                active_ollama_pulls: Mutex::new(HashSet::new()),
                decision_models: Mutex::new(HashSet::new()),
                decision_backend_override: None,
                probe_gpu: false,
                probe_bases: HashMap::new(),
                allow_insecure_http,
                policy: GatewayPolicy::default(),
            }),
        }
    }

    /// Thêm hoặc cập nhật một model vào catalog đang chạy (dùng cho `session/set_model` trong guest).
    pub fn upsert_model(&self, model: CatalogModel) -> Result<(), CatalogError> {
        let mut catalog = self
            .inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        catalog.upsert_model(model)
    }

    /// Builds a gateway reading keys from Windows Credential Manager for the
    /// configured profile.
    pub fn with_platform_credentials(
        config: GatewayConfig,
        usage: Arc<dyn UsageSink>,
    ) -> Result<Self, CatalogError> {
        let credentials = Arc::new(PlatformCredentials::new(config.profile));
        Self::new(config, credentials, usage)
    }

    /// Applies `settings.routing` and `settings.budgets` after an update.
    pub fn configure(&self, routing: Option<RoutingSettings>, budgets: Vec<Budget>) {
        *self
            .inner
            .routing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            RoutingConfig::from_settings(routing);
        *self
            .inner
            .budgets
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = budgets;
    }

    pub fn configure_model_selection(&self, disabled: &[ModelRef], paid: &[ModelRef]) {
        let keys = |models: &[ModelRef]| {
            models
                .iter()
                .map(|m| (m.provider_id.clone(), m.model_id.clone()))
                .collect()
        };
        *self
            .inner
            .selection
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(ModelSelection {
            disabled: keys(disabled),
            paid: keys(paid),
        });
    }

    /// Kept for settings backwards compatibility; runtime rate limits are
    /// measured automatically via sliding-window counters and 429 responses.
    pub fn configure_rate_limits(&self, configs: &[ModelRateLimitConfig]) {
        self.inner.rate_limits.configure_manual(configs);
    }

    /// Reconciles persisted Pacific-day RPD/TPD counts with SQLite `model_calls` at startup.
    pub fn seed_daily_rate_limit_usage(
        &self,
        day_key: &str,
        rows: &[(ProviderId, ModelId, u64, u64)],
    ) {
        self.inner.rate_limits.seed_daily_usage(day_key, rows);
    }

    /// Applies `settings.auto_model` after an update and tracks any Ollama
    /// classifier model for the single-resident VRAM rule.
    pub fn configure_auto_model(&self, auto_model: Option<AutoModelSettings>) {
        if let Some(classifier) = auto_model
            .as_ref()
            .and_then(|auto| auto.classifier.as_ref())
            && classifier.backend == DecisionBackend::Ollama
        {
            self.track_decision_model(&classifier.model);
        }
        *self
            .inner
            .auto_model
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = auto_model;
    }

    /// Registers an Ollama model name as a decision model so it is unloaded
    /// before local chat models run (NFR-M2-005).
    pub fn track_decision_model(&self, model: &str) {
        let trimmed = model.trim();
        if !trimmed.is_empty() {
            self.inner
                .decision_models
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(trimmed.to_string());
        }
    }

    #[must_use]
    pub fn list(&self) -> Vec<ModelCatalogEntry> {
        let mut entries = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.list(self.inner.credentials.as_ref())
        };
        let discovered = self.inner.ollama_cache.snapshot();
        for model in discovered {
            let model_id = ModelId::from(model.name.as_str());
            if let Some(existing) = entries.iter_mut().find(|entry| {
                entry.provider_id.as_str() == OLLAMA_PROVIDER_ID && entry.model_id == model_id
            }) {
                if existing.context_window.is_none() {
                    existing.context_window = model.context_length;
                }
                existing.supports_tools = existing.supports_tools || model.supports_tools;
                existing.supports_reasoning =
                    existing.supports_reasoning || model.supports_thinking;
                existing.vram_mib = model.vram_mib;
            } else {
                entries.push(ModelCatalogEntry {
                    provider_id: ProviderId::from(OLLAMA_PROVIDER_ID),
                    model_id,
                    display_name: model.name,
                    protocol: Protocol::Ollama,
                    context_window: model.context_length,
                    max_output_tokens: None,
                    supports_tools: model.supports_tools,
                    supports_reasoning: model.supports_thinking,
                    has_key: true,
                    free: true,
                    local: true,
                    price: None,
                    health: None,
                    vram_mib: model.vram_mib,
                    rate_limit: None,
                });
            }
        }
        let routing = self.routing();
        let now = monotonic_now();
        let now_ms = unix_ms();
        let google_providers: HashSet<ProviderId> = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog
                .providers()
                .into_iter()
                .filter(Provider::is_google)
                .map(|provider| provider.id)
                .collect()
        };
        let mut breakers = self
            .inner
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in &mut entries {
            let catalog_price = entry.price.clone();
            let (price, free, local) = self.price_flags(
                &entry.provider_id,
                &entry.model_id,
                &entry.display_name,
                Some(entry.protocol),
                catalog_price.as_ref(),
            );
            entry.free = free;
            entry.local = local;
            entry.price = price.map(|price| ModelPrice {
                input_usd_per_mtok: format_usd(price.input_micros_per_mtok),
                output_usd_per_mtok: format_usd(price.output_micros_per_mtok),
            });
            let key = (entry.provider_id.clone(), entry.model_id.clone());
            entry.health = breakers
                .get_mut(&key)
                .and_then(|breaker| breaker.health(now, now_ms, &routing));
            let is_google = google_providers.contains(&entry.provider_id);
            entry.rate_limit = self.inner.rate_limits.snapshot(
                &entry.provider_id,
                &entry.model_id,
                is_google,
                now_ms,
            );
        }
        entries
    }

    /// Async catalogue list that refreshes the 30 s Ollama discovery cache
    /// when stale. Never errors when Ollama is not running.
    pub async fn list_async(&self) -> Vec<ModelCatalogEntry> {
        let _ = self.discover_ollama(false).await;
        let mut entries = self.list();
        if entries
            .iter()
            .any(|e| e.provider_id.as_str() == CODEX_PROVIDER_ID)
            && !self.codex_signed_in().await
        {
            entries.retain(|e| e.provider_id.as_str() != CODEX_PROVIDER_ID);
        }
        entries
    }

    pub async fn codex_signed_in(&self) -> bool {
        // Multiple panels request credentials/status and models/list together.
        // Share one short-lived UI snapshot. Inference always rechecks the CLI.
        let mut status = self.inner.codex_status.lock().await;
        if let Some((checked_at, connected)) = *status
            && checked_at.elapsed() < Duration::from_secs(10)
        {
            return connected;
        }
        let connected = codex::signed_in(&self.inner.codex_home).await;
        *status = Some((Instant::now(), connected));
        connected
    }

    pub async fn codex_login(
        &self,
        open: &(dyn Fn(&str) -> Result<(), String> + Send + Sync),
    ) -> Result<(), &'static str> {
        let _guard = self
            .inner
            .codex_change
            .try_lock()
            .map_err(|_| "codex_busy")?;
        codex::login(&self.inner.codex_home, open).await?;
        *self.inner.codex_status.lock().await = Some((Instant::now(), true));
        self.clear_provider_quarantine(&ProviderId::from(CODEX_PROVIDER_ID));
        // A newly selected account must never inherit the previous catalog.
        self.replace_codex(vec![]).map_err(|_| "codex_catalog")?;
        match self.refresh_codex().await {
            Ok(count) if count > 0 => Ok(()),
            _ => Err("codex_catalog"),
        }
    }

    pub async fn codex_logout(&self) -> Result<(), CatalogError> {
        let _guard = self
            .inner
            .codex_change
            .try_lock()
            .map_err(|_| CatalogError::Invalid("Codex busy".into()))?;
        codex::logout(&self.inner.codex_home)
            .await
            .map_err(CatalogError::Provider)?;
        *self.inner.codex_status.lock().await = Some((Instant::now(), false));
        self.clear_provider_quarantine(&ProviderId::from(CODEX_PROVIDER_ID));
        self.replace_codex(vec![])?;
        Ok(())
    }

    fn replace_codex(&self, models: Vec<CatalogModel>) -> Result<usize, CatalogError> {
        self.inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace_codex(models)
    }

    async fn refresh_codex(&self) -> Result<usize, CatalogError> {
        let models = codex::models(&self.inner.codex_home)
            .await
            .map_err(CatalogError::Provider)?;
        self.replace_codex(models)
    }

    /// Discovers local Ollama models with a 30 s cache. Unreachable Ollama
    /// caches an empty list without failing.
    pub async fn discover_ollama(&self, force: bool) -> Vec<OllamaModelInfo> {
        self.inner.discover_ollama(force).await
    }

    /// Queries `ollama/status` (`/api/version`, `/api/ps`, optional GPU probe).
    pub async fn ollama_status(&self) -> OllamaStatusResult {
        let Some((client, base_url)) = self.inner.ollama_client() else {
            return OllamaStatusResult {
                running: false,
                version: None,
                gpu: None,
                loaded: Vec::new(),
            };
        };
        ollama::status(&client, &base_url, self.inner.probe_gpu).await
    }

    /// Pulls an Ollama model with streaming progress. Only one pull per model
    /// may run at a time; successful pulls invalidate the discovery cache.
    pub async fn ollama_pull<F, Fut>(
        &self,
        model: &str,
        cancel: CancellationToken,
        on_progress: F,
    ) -> Result<(), GatewayError>
    where
        F: FnMut(OllamaPullProgress) -> Fut,
        Fut: Future<Output = ()>,
    {
        let trimmed = model.trim();
        if trimmed.is_empty() {
            return Err(GatewayError::Client {
                status: 400,
                body: "tên model Ollama không được rỗng".to_string(),
            });
        }
        let key = trimmed.to_ascii_lowercase();
        {
            let mut active = self
                .inner
                .active_ollama_pulls
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !active.insert(key.clone()) {
                return Err(GatewayError::Client {
                    status: 409,
                    body: format!("Model {trimmed} đang được tải, vui lòng chờ hoàn tất."),
                });
            }
        }
        let _guard = PullGuard {
            inner: Arc::clone(&self.inner),
            key,
        };
        let (client, base_url) = self.inner.ollama_client().ok_or_else(|| {
            GatewayError::Network("provider ollama chưa được cấu hình".to_string())
        })?;
        ollama::pull(
            &client,
            &base_url,
            trimmed,
            self.inner.idle_timeout,
            &cancel,
            on_progress,
        )
        .await?;
        self.inner.ollama_cache.invalidate();
        Ok(())
    }

    /// Refreshes cached OpenRouter pricing at most once per 24 h (or when `force`).
    /// On failure, any previously cached prices remain intact.
    pub async fn refresh_openrouter_prices(&self, force: bool) -> Result<bool, GatewayError> {
        let client = probe_client()?;
        self.inner
            .openrouter_prices
            .refresh_if_stale_now(&client, force)
            .await
    }

    /// Resolves `ModelRef::auto()` for one user turn (DES-G4-028).
    pub async fn resolve_auto(
        &self,
        input: AutoResolveInput,
    ) -> Result<AutoResolution, GatewayError> {
        self.inner.resolve_auto(input).await
    }

    /// Resolves the decision backend for `browser_task` (DES-G4-055, NFR-M2-005):
    /// `settings.driver_decision`, or Ollama `nimble:9b-q4_K_M` when `/api/tags`
    /// lists it, else an actionable Vietnamese error telling the main agent to
    /// use the step-by-step browser tools. Unloads any other resident Ollama
    /// decision model (such as the auto-model classifier) before returning an
    /// Ollama client.
    pub async fn resolve_browser_decision(
        &self,
        settings: Option<&BrowserSettings>,
    ) -> Result<Arc<dyn DecisionClient>, String> {
        if let Some(override_backend) = &self.inner.decision_backend_override {
            return Ok(Arc::clone(override_backend));
        }

        let configured = settings.and_then(|browser| browser.driver_decision.as_ref());
        let driver = match configured {
            Some(driver) => driver.clone(),
            None => {
                let discovered = self.discover_ollama(false).await;
                let has_nimble = discovered.iter().any(|model| {
                    same_ollama_model(&model.name, ollama::DEFAULT_BROWSER_DECISION_MODEL)
                });
                if !has_nimble {
                    return Err(
                        "Chưa cấu hình decision model cho trình duyệt (và Ollama chưa có model nimble:9b-q4_K_M). Hãy sử dụng các tool trình duyệt từng bước (browser_open, browser_snapshot, browser_click, browser_type, ...)."
                            .to_string(),
                    );
                }
                DecisionBackendRef {
                    backend: DecisionBackend::Ollama,
                    model: ollama::DEFAULT_BROWSER_DECISION_MODEL.to_string(),
                }
            }
        };

        if self.inner.decision_disabled(&driver) {
            return Err("Model điều khiển trình duyệt đã tắt.".to_string());
        }
        match driver.backend {
            DecisionBackend::Ollama => {
                self.track_decision_model(&driver.model);
                let (client, base_url) = self.inner.ollama_client().ok_or_else(|| {
                    "Provider Ollama chưa được cấu hình; hãy sử dụng các tool trình duyệt từng bước."
                        .to_string()
                })?;
                let known = self.inner.known_decision_models();
                let _ = ollama::unload_resident_decision_models(
                    &client,
                    &base_url,
                    Some(&driver.model),
                    &known,
                )
                .await;
                let decision = HttpDecisionClient::ollama(&driver.model, Some(&base_url))
                    .map_err(|error| {
                        format!(
                            "Không khởi tạo được decision model Ollama ({error}); hãy sử dụng các tool trình duyệt từng bước."
                        )
                    })?;
                Ok(Arc::new(decision))
            }
            DecisionBackend::Openrouter => {
                if !self
                    .inner
                    .credentials
                    .exists(&ProviderId::from("openrouter"))
                {
                    return Err(
                        "Chưa có khóa API OpenRouter cho decision model trình duyệt; hãy nhập khóa hoặc dùng các tool trình duyệt từng bước."
                            .to_string(),
                    );
                }
                let decision = HttpDecisionClient::openrouter(
                    &driver.model,
                    Arc::clone(&self.inner.credentials),
                )
                .map_err(|error| {
                    format!("Không khởi tạo được decision model OpenRouter: {error}")
                })?;
                Ok(Arc::new(decision))
            }
            DecisionBackend::Gemini => {
                if !self.inner.credentials.exists(&ProviderId::from("gemini")) {
                    return Err(
                        "Chưa có khóa API Gemini cho decision model trình duyệt; hãy nhập khóa hoặc dùng các tool trình duyệt từng bước."
                            .to_string(),
                    );
                }
                let decision =
                    HttpDecisionClient::gemini(&driver.model, Arc::clone(&self.inner.credentials))
                        .map_err(|error| {
                            format!("Không khởi tạo được decision model Gemini: {error}")
                        })?;
                Ok(Arc::new(decision))
            }
        }
    }

    #[must_use]
    pub fn providers(&self) -> Vec<Provider> {
        let catalog = self
            .inner
            .catalog
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        catalog.providers()
    }

    /// Adds or updates a custom provider and persists the user catalog.
    pub fn upsert_provider(&self, provider: Provider) -> Result<(), CatalogError> {
        let provider_id = provider.id.clone();
        let mut catalog = self
            .inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        catalog.upsert_provider(provider)?;
        drop(catalog);
        self.inner
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&provider_id);
        self.inner
            .learned_protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _), _| id != &provider_id);
        self.clear_provider_quarantine(&provider_id);
        Ok(())
    }

    /// Clears a provider-wide quarantine (e.g. after the owner stores a new
    /// API key or signs in again).
    pub fn clear_provider_quarantine(&self, provider_id: &ProviderId) {
        self.inner
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_id);
    }

    /// Removes a custom provider and its models, then persists.
    pub fn remove_provider(&self, provider_id: &ProviderId) -> Result<(), CatalogError> {
        let mut catalog = self
            .inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        catalog.remove_provider(provider_id)?;
        drop(catalog);
        self.inner
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_id);
        self.inner
            .learned_protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|(id, _), _| id != provider_id);
        self.clear_provider_quarantine(provider_id);
        Ok(())
    }

    /// Refreshes one provider's model list. User action only; never automatic.
    /// When a provider supports multiple protocols, tries the primary protocol
    /// first and falls back to secondary protocols on 404/405/unsupported.
    pub async fn refresh(&self, provider_id: &ProviderId) -> Result<usize, CatalogError> {
        if provider_id.as_str() == CODEX_PROVIDER_ID {
            let _guard = self
                .inner
                .codex_change
                .try_lock()
                .map_err(|_| CatalogError::Invalid("Codex busy".into()))?;
            return self.refresh_codex().await;
        }
        let provider = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.provider(provider_id).cloned()
        }
        .ok_or_else(|| CatalogError::Invalid(format!("unknown provider {provider_id}")))?;
        let client = self
            .inner
            .client_for(&provider)
            .map_err(CatalogError::Provider)?;
        if provider_id.as_str() == OLLAMA_PROVIDER_ID && provider.protocol == Protocol::Ollama {
            let base_url = self
                .inner
                .ollama_base_override
                .as_deref()
                .unwrap_or(&provider.base_url);
            let models = ollama::discover_models(&client, base_url)
                .await
                .map_err(CatalogError::Provider)?;
            let count = models.len();
            self.inner.ollama_cache.update(models, Instant::now());
            return Ok(count);
        }
        let key = if provider.auth == AuthKind::None {
            None
        } else {
            self.inner
                .credentials
                .read(provider_id)
                .map_err(CatalogError::Provider)?
        };
        if let Some(key) = &key {
            register_secret(key);
        }
        let mut seen_urls = HashSet::new();
        let protocols: Vec<Protocol> = provider
            .supported_protocols()
            .into_iter()
            .filter(|&protocol| seen_urls.insert(provider.models_url_for(protocol)))
            .collect();
        let mut last_error: Option<GatewayError> = None;
        let mut remote_models = None;
        for (idx, protocol) in protocols.iter().copied().enumerate() {
            let outcome = if protocol == Protocol::Ollama {
                ollama::discover_models(&client, provider.ollama_base_url())
                    .await
                    .map(|models| remote_from_ollama(&models))
            } else {
                fetch_remote_models_for_protocol(
                    &client,
                    &provider,
                    protocol,
                    key.as_ref().map(|key| key.as_str()),
                    self.inner.idle_timeout,
                )
                .await
            };
            match outcome {
                Ok(remote) => {
                    remote_models = Some(remote);
                    break;
                }
                Err(error) => {
                    let has_next = idx + 1 < protocols.len();
                    if has_next && is_protocol_unsupported_error(&error) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(CatalogError::Provider(error));
                }
            }
        }
        let remote = match remote_models {
            Some(remote) => remote,
            None => {
                return Err(CatalogError::Provider(last_error.unwrap_or(
                    GatewayError::Network("no supported protocol succeeded".into()),
                )));
            }
        };
        let merged = {
            let mut catalog = self
                .inner
                .catalog
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let merged = catalog.merge_remote(provider_id, &remote);
            catalog.save()?;
            merged
        };
        if provider_id.as_str() == "openrouter" {
            let _ = self.refresh_openrouter_prices(false).await;
        }
        Ok(merged)
    }

    /// Real `budgets/status` rows from the reservation ledger.
    #[must_use]
    pub fn budget_status(&self) -> Vec<BudgetStatus> {
        let budgets = self
            .inner
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        budget_statuses(&budgets, self.inner.ledger.as_ref())
    }

    /// USD cost of one usage row, `None` when a paid model has no price.
    #[must_use]
    pub fn model_cost_usd(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        input_tokens: u64,
        output_tokens: u64,
    ) -> Option<String> {
        let reference = ModelRef {
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
        };
        let (catalog_price, display_name, protocol) = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match catalog.resolve(&reference) {
                Ok(resolved) => (
                    resolved.model.price.clone(),
                    resolved.model.display_name,
                    Some(resolved.provider.protocol),
                ),
                Err(_) => (
                    None,
                    String::new(),
                    catalog
                        .provider(provider_id)
                        .map(|provider| provider.protocol),
                ),
            }
        };
        let (price, free, _local) = self.price_flags(
            provider_id,
            model_id,
            &display_name,
            protocol,
            catalog_price.as_ref(),
        );
        if free {
            return Some(format_usd(0));
        }
        price.map(|price| format_usd(price.cost_micros(input_tokens, output_tokens)))
    }

    /// Minimal authenticated key probe for `providers/test` (SEC-G4-013).
    pub async fn test_provider(&self, provider_id: &ProviderId) -> ProvidersTestResult {
        self.test_provider_detailed(provider_id).await.0
    }

    /// Same as [`Self::test_provider`], also returning a detailed redacted
    /// Vietnamese error description when the probe fails (for API call logs).
    pub async fn test_provider_detailed(
        &self,
        provider_id: &ProviderId,
    ) -> (ProvidersTestResult, Option<String>) {
        let started = Instant::now();
        let outcome = if provider_id.as_str() == CODEX_PROVIDER_ID {
            codex::limits(&self.inner.codex_home).await
        } else {
            self.probe(provider_id).await.map(|()| vec![])
        };
        let latency_ms = Some(SafeU64::saturating(elapsed_ms(started.elapsed())));
        match outcome {
            Ok(codex_limits) => (
                ProvidersTestResult {
                    ok: true,
                    codex_limits,
                    latency_ms,
                    error_code: None,
                },
                None,
            ),
            Err(error) => {
                let detail = error.detailed_message_vi();
                (
                    ProvidersTestResult {
                        ok: false,
                        codex_limits: Vec::new(),
                        latency_ms,
                        error_code: Some(probe_error_code(&error).to_string()),
                    },
                    Some(detail),
                )
            }
        }
    }

    /// Starts one model call and returns its event stream. Retries and failover
    /// happen inside the returned stream; a candidate switch after the first
    /// byte is only allowed while nothing but metadata/usage/reasoning has
    /// been emitted (see `CallContext::can_failover_after_error`).
    pub fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.stream_with_meta(req, CallMeta::default(), cancel)
    }

    /// Starts one model call with explicit usage attribution metadata (e.g.
    /// `UsageSource::ExternalAgent` for loopback gateway calls).
    pub fn stream_with_meta(
        &self,
        req: ModelRequest,
        meta: CallMeta,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        let (sender, receiver) = mpsc::unbounded_channel();
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            inner.run(req, meta, cancel, sender).await;
        });
        ChannelStream { receiver }
    }

    /// Returns the credential source owned by this gateway.
    #[must_use]
    pub fn credentials(&self) -> Arc<dyn CredentialSource> {
        Arc::clone(&self.inner.credentials)
    }

    fn routing(&self) -> RoutingConfig {
        self.inner
            .routing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// `(price, free, local)`. Free/local models cost exactly zero.
    fn price_flags(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        display_name: &str,
        protocol: Option<Protocol>,
        catalog_price: Option<&ModelPrice>,
    ) -> (Option<Price>, bool, bool) {
        self.inner
            .price_flags(provider_id, model_id, display_name, protocol, catalog_price)
    }

    async fn probe(&self, provider_id: &ProviderId) -> Result<(), GatewayError> {
        let provider = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.provider(provider_id).cloned()
        };
        if provider_id.as_str() == "exa" {
            let key = self
                .inner
                .credentials
                .read(provider_id)?
                .ok_or(GatewayError::Auth)?;
            register_secret(key.as_str());
            let base = self
                .inner
                .probe_bases
                .get("exa")
                .map_or(EXA_PROBE_BASE, String::as_str);
            let request = probe_client()?
                .post(format!("{}/search", base.trim_end_matches('/')))
                .header("x-api-key", key.as_str())
                .json(&serde_json::json!({ "query": "test", "numResults": 1 }));
            return send_probe(request).await;
        }
        if provider_id.as_str() == "gemini"
            && let Some(base) = self.inner.probe_bases.get("gemini")
        {
            let key = self
                .inner
                .credentials
                .read(provider_id)?
                .ok_or(GatewayError::Auth)?;
            register_secret(key.as_str());
            let request = probe_client()?
                .get(format!(
                    "{}/v1beta/models?pageSize=1",
                    base.trim_end_matches('/')
                ))
                .header("x-goog-api-key", key.as_str());
            return send_probe(request).await;
        }
        let provider = provider.ok_or_else(|| GatewayError::Client {
            status: 404,
            body: format!("unknown provider {provider_id}"),
        })?;
        let key = if provider.auth == AuthKind::None {
            None
        } else {
            let key = self
                .inner
                .credentials
                .read(provider_id)?
                .ok_or(GatewayError::Auth)?;
            register_secret(key.as_str());
            Some(key)
        };
        let client = provider.http_client()?;
        let mut seen_urls = HashSet::new();
        let protocols: Vec<Protocol> = provider
            .supported_protocols()
            .into_iter()
            .filter(|&protocol| seen_urls.insert(provider.probe_url_for(protocol)))
            .collect();
        let mut last_error: Option<GatewayError> = None;
        for (idx, protocol) in protocols.iter().copied().enumerate() {
            let mut request = client.get(provider.probe_url_for(protocol));
            if let Some(key) = &key {
                request = provider.apply_auth_headers(request, protocol, key.as_str());
                if protocol == Protocol::AnthropicMessages {
                    request = request.header("anthropic-version", "2023-06-01");
                }
            }
            match send_probe(request).await {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let has_next = idx + 1 < protocols.len();
                    if has_next && is_protocol_unsupported_error(&error) {
                        last_error = Some(error);
                        continue;
                    }
                    return Err(error);
                }
            }
        }
        Err(last_error.unwrap_or_else(|| GatewayError::Network("probe failed".into())))
    }
}

impl std::fmt::Debug for Gateway {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Gateway").finish_non_exhaustive()
    }
}

impl ModelGateway for Gateway {
    fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        Gateway::stream(self, req, cancel)
    }

    fn stream_with_meta(
        &self,
        req: ModelRequest,
        meta: CallMeta,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        Gateway::stream_with_meta(self, req, meta, cancel)
    }

    fn resolve_auto(
        &self,
        input: AutoResolveInput,
    ) -> impl Future<Output = Result<AutoResolution, GatewayError>> + Send {
        let inner = Arc::clone(&self.inner);
        async move { inner.resolve_auto(input).await }
    }
}

struct PullGuard {
    inner: Arc<Inner>,
    key: String,
}

impl Drop for PullGuard {
    fn drop(&mut self) {
        self.inner
            .active_ollama_pulls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.key);
    }
}

struct ChannelStream {
    receiver: mpsc::UnboundedReceiver<Result<ModelEvent, GatewayError>>,
}

impl Stream for ChannelStream {
    type Item = Result<ModelEvent, GatewayError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().receiver.poll_recv(cx)
    }
}

impl Inner {
    async fn run(
        &self,
        req: ModelRequest,
        meta: CallMeta,
        cancel: CancellationToken,
        sender: mpsc::UnboundedSender<Result<ModelEvent, GatewayError>>,
    ) {
        let started_ms = unix_ms();
        let mut context = CallContext {
            cancel: &cancel,
            sender: &sender,
            meta: meta.clone(),
            attempt_seq: 0,
            usage: UsageAccumulator::default(),
            first_byte_ms: None,
            rate_limit_sample: None,
            emitted_text_tool_or_finish: false,
            started: Instant::now(),
            budget_started: monotonic_now(),
        };
        let mut protocol = None;
        let opencode_session = opencode_session_id(&meta, &req);
        let (outcome, actual) = self
            .call(&req, Some(&opencode_session), &mut context, &mut protocol)
            .await;
        let input = if context.usage.seen {
            context.usage.usage.input
        } else {
            0
        };
        let output = if context.usage.seen {
            context.usage.usage.output
        } else {
            0
        };
        if let Some((provider_id, model_id, sample_id)) = context.rate_limit_sample.take() {
            self.rate_limits.record_call_tokens(
                &provider_id,
                &model_id,
                sample_id,
                unix_ms(),
                input,
                output,
            );
        } else if outcome.is_ok() || context.usage.seen || context.first_byte_ms.is_some() {
            self.rate_limits.record_call(
                &actual.provider_id,
                &actual.model_id,
                unix_ms(),
                input,
                output,
            );
        }
        let record = UsageRecord {
            call_id: req.call_id.clone(),
            source: meta.source,
            session_id: meta.session_id,
            turn_id: meta.turn_id,
            provider_id: actual.provider_id.clone(),
            model_id: actual.model_id.clone(),
            protocol,
            started_ms,
            first_byte_ms: context.first_byte_ms,
            ended_ms: unix_ms(),
            input_tokens: context.usage.seen.then_some(context.usage.usage.input),
            output_tokens: context.usage.seen.then_some(context.usage.usage.output),
            reasoning_tokens: context.usage.usage.reasoning,
            cache_read_tokens: context.usage.usage.cache_read,
            cache_write_tokens: context.usage.usage.cache_write,
            error: outcome.as_ref().err().map(GatewayError::error_code),
            error_detail: outcome
                .as_ref()
                .err()
                .map(GatewayError::detailed_message_vi),
        };
        self.usage.record(record);
        if let Err(error) = outcome {
            let _ = sender.send(Err(error));
        }
    }

    async fn call(
        &self,
        req: &ModelRequest,
        opencode_session: Option<&str>,
        context: &mut CallContext<'_>,
        protocol: &mut Option<Protocol>,
    ) -> (Result<(), GatewayError>, ModelRef) {
        if context.cancel.is_cancelled() {
            return (Err(GatewayError::Cancelled), req.model.clone());
        }
        let mut auto_fallback_models: Vec<ModelRef> = Vec::new();
        let effective_req;
        let req = if req.model.is_auto() {
            let input = auto_input_from_request(req);
            let resolved = match self.resolve_auto(input).await {
                Ok(resolved) => resolved,
                Err(error) => return (Err(error), req.model.clone()),
            };
            auto_fallback_models = resolved.fallback_models;
            let mut cloned = req.clone();
            cloned.model = resolved.chosen;
            effective_req = cloned;
            &effective_req
        } else {
            req
        };
        if req.model.provider_id.as_str() == OLLAMA_PROVIDER_ID
            && self.candidate(&req.model).is_err()
        {
            let _ = self.discover_ollama(false).await;
        }
        let requested = match self.candidate(&req.model) {
            Ok(candidate) => candidate,
            Err(error) => return (Err(error), req.model.clone()),
        };
        *protocol = Some(
            requested
                .resolved
                .model
                .effective_protocol(&requested.resolved.provider),
        );

        let input_tokens = estimate_input_tokens(req);
        let max_output = u64::from(
            req.max_output_tokens
                .unwrap_or(u32::try_from(DEFAULT_MAX_OUTPUT_TOKENS).unwrap_or(u32::MAX)),
        );
        let requested_estimate = requested
            .price
            .map_or(0, |price| price.estimate_micros(input_tokens, max_output));

        // A paid request that would exceed a budget is downgraded before any
        // paid call is reserved.
        let via_codex = req.model.provider_id.as_str() == CODEX_PROVIDER_ID;
        let first = if !via_codex
            && !requested.free
            && let Some(budget) = self.budget_exceeded(
                &requested.reference.provider_id,
                requested_estimate,
                req.background,
                req.spend_scope.as_ref(),
                &req.budget_exemptions,
            ) {
            match self.downgrade_candidate(req, &requested) {
                Some(candidate) => candidate,
                None => {
                    return (
                        Err(GatewayError::BudgetExhausted {
                            budget: Some(Box::new(budget)),
                        }),
                        requested.reference.clone(),
                    );
                }
            }
        } else {
            requested.clone()
        };

        let mut candidates = Vec::new();
        candidates.push(first.clone());
        // A subscription request must never turn into paid API traffic.
        if !via_codex {
            // Quality guard: model cùng tầng auto (đã lọc theo cấu hình và
            // ngân sách) thử trước khi rơi xuống chuỗi suy ra từ catalog.
            if self.policy.quality_guard {
                for reference in &auto_fallback_models {
                    if candidates
                        .iter()
                        .any(|candidate: &Candidate| &candidate.reference == reference)
                    {
                        continue;
                    }
                    if let Some(candidate) = self.eligible_candidate(req, reference) {
                        candidates.push(candidate);
                    }
                }
            }
            for candidate in self.failover_candidates(req, &requested, &first) {
                if candidates
                    .iter()
                    .any(|existing| existing.reference == candidate.reference)
                {
                    continue;
                }
                candidates.push(candidate);
            }
        }
        let mut first_error = None;
        let mut denied_budget = None;
        let mut previous = requested.reference.clone();
        // With a retry budget and a fallback chain, each candidate fails fast
        // so a rate-limited or overloaded model hands the call to the next
        // one at once; only when every candidate failed does the call wait
        // (back-off / Retry-After / shortest breaker cooldown) and start a
        // new round from the first, preferred candidate.
        let has_alternatives = candidates.len() > 1;
        let cycle = self.retry_budget.is_some() && has_alternatives;
        let fail_fast = cycle || has_alternatives;
        let routing = self.routing();
        let mut last_called_error: Option<GatewayError> = None;
        let mut round = 0u32;
        let mut blocked_waits = 0u32;
        let mut all_blocked_remaining: Option<Duration> = None;
        loop {
            let mut round_attempted = false;
            let mut round_has_retryable = false;
            let mut round_delay: Option<Duration> = None;
            let mut cooldown_hint: Option<Duration> = None;
            for (index, candidate) in candidates.iter().enumerate() {
                if context.cancel.is_cancelled() {
                    return (Err(GatewayError::Cancelled), candidate.reference.clone());
                }
                if round > 0
                    && let Some(remaining) = self.rate_limits.cooldown_remaining(
                        &candidate.reference.provider_id,
                        &candidate.reference.model_id,
                        unix_ms(),
                    )
                {
                    round_has_retryable = true;
                    cooldown_hint = Some(cooldown_hint.map_or(remaining, |d| d.min(remaining)));
                    continue;
                }
                let provider_permit =
                    self.acquire_provider(&candidate.reference.provider_id, &routing);
                let provider_probe = match provider_permit {
                    Permit::Open(remaining) => {
                        if first_error.is_none() {
                            first_error = Some(
                                self.provider_quarantine_error(&candidate.reference.provider_id)
                                    .unwrap_or(GatewayError::Overloaded {
                                        retry_after: Some(remaining),
                                    }),
                            );
                        }
                        continue;
                    }
                    Permit::Probe => true,
                    Permit::Call => false,
                };
                let provider_slot = match self
                    .acquire_provider_slot(&candidate.reference.provider_id, context)
                    .await
                {
                    Ok(slot) => slot,
                    Err(error) => {
                        self.record_provider_neutral(
                            &candidate.reference.provider_id,
                            provider_probe,
                        );
                        return (Err(error), candidate.reference.clone());
                    }
                };
                if let Err(error) = self
                    .wait_for_pacing(&candidate.reference.provider_id, context)
                    .await
                {
                    drop(provider_slot);
                    self.record_provider_neutral(&candidate.reference.provider_id, provider_probe);
                    return (Err(error), candidate.reference.clone());
                }
                let reservation =
                    match self.admit_and_reserve(candidate, req, input_tokens, max_output) {
                        Ok(reservation) => reservation,
                        Err(budget) => {
                            self.record_provider_neutral(
                                &candidate.reference.provider_id,
                                provider_probe,
                            );
                            denied_budget.get_or_insert(budget);
                            continue;
                        }
                    };
                let permit = match self
                    .acquire_permit_for_call(&candidate.reference, context, cycle)
                    .await
                {
                    Ok(permit) => permit,
                    Err(GatewayError::Cancelled) => {
                        self.record_provider_neutral(
                            &candidate.reference.provider_id,
                            provider_probe,
                        );
                        reservation.release(self.ledger.as_ref());
                        return (Err(GatewayError::Cancelled), candidate.reference.clone());
                    }
                    Err(open_error) => {
                        self.record_provider_neutral(
                            &candidate.reference.provider_id,
                            provider_probe,
                        );
                        reservation.release(self.ledger.as_ref());
                        if first_error.is_none() {
                            first_error = Some(open_error);
                        }
                        continue;
                    }
                };
                if candidate.reference != previous {
                    let cause = if index == 0 && round == 0 {
                        RerouteCause::BudgetDowngrade
                    } else {
                        RerouteCause::Failover
                    };
                    let _ = context.sender.send(Ok(ModelEvent::Rerouted {
                        from: previous.clone(),
                        to: candidate.reference.clone(),
                        cause,
                    }));
                }
                previous = candidate.reference.clone();
                *protocol = Some(
                    candidate
                        .resolved
                        .model
                        .effective_protocol(&candidate.resolved.provider),
                );

                let probe = matches!(permit, Permit::Probe);
                round_attempted = true;
                let outcome = self
                    .attempts(
                        candidate,
                        req,
                        opencode_session,
                        context,
                        probe,
                        fail_fast,
                        protocol,
                    )
                    .await;
                if outcome.is_ok() {
                    self.record_provider_success(
                        &candidate.reference.provider_id,
                        provider_probe,
                        &routing,
                    );
                    let actual = if context.usage.seen {
                        candidate.price.map_or(0, |price| {
                            price.cost_micros(context.usage.usage.input, context.usage.usage.output)
                        })
                    } else {
                        reservation.micros()
                    };
                    reservation.settle(self.ledger.as_ref(), actual);
                    return (Ok(()), candidate.reference.clone());
                }
                reservation.release(self.ledger.as_ref());
                let error = outcome.err().unwrap_or(GatewayError::Cancelled);
                last_called_error = Some(error.clone());
                if error.is_provider_wide() {
                    self.record_provider_failure(
                        &candidate.reference.provider_id,
                        &error,
                        provider_probe,
                        &routing,
                    );
                } else {
                    self.record_provider_neutral(&candidate.reference.provider_id, provider_probe);
                }
                let first_error_value = first_error.is_none();
                if first_error_value {
                    first_error = Some(error.clone());
                }
                // Lỗi transient được chuyển candidate kể cả sau byte đầu tiên,
                // miễn là chưa emit text/tool-call delta (xem CallContext).
                let can_failover = context.can_failover_after_error(&error);
                if !can_failover {
                    return (Err(error), candidate.reference.clone());
                }
                if index + 1 < candidates.len() || cycle {
                    let failed_protocol = protocol.unwrap_or_else(|| {
                        candidate
                            .resolved
                            .model
                            .effective_protocol(&candidate.resolved.provider)
                    });
                    self.record_failed_attempt(
                        req,
                        context,
                        candidate,
                        failed_protocol,
                        unix_ms(),
                        &error,
                    );
                }
                if error.is_transient() {
                    round_has_retryable = true;
                    let delay = retry_delay_with_budget(
                        &error,
                        round.saturating_add(1),
                        self.retry_backoff_base,
                        self.retry_backoff_cap,
                    );
                    round_delay = Some(round_delay.map_or(delay, |d| d.max(delay)));
                }
            }
            if !round_attempted {
                let remaining = self.all_blocked_remaining(&candidates);
                all_blocked_remaining = remaining;
                if let Some(remaining) = remaining
                    && self.policy.all_blocked_wait > Duration::ZERO
                    && remaining <= self.policy.all_blocked_wait
                    && blocked_waits == 0
                {
                    blocked_waits += 1;
                    tokio::select! {
                        biased;
                        _ = context.cancel.cancelled() => {
                            return (Err(GatewayError::Cancelled), previous);
                        }
                        () = tokio::time::sleep(remaining) => {}
                    }
                    continue;
                }
            }
            let Some(budget) = self.retry_budget.filter(|_| cycle) else {
                break;
            };
            let open: Vec<Duration> = candidates
                .iter()
                .filter_map(|candidate| self.breaker_open_remaining(&candidate.reference))
                .collect();
            if !round_has_retryable && open.is_empty() {
                break;
            }
            round = round.saturating_add(1);
            let mut delay = round_delay
                .or(cooldown_hint)
                .unwrap_or(self.retry_backoff_base);
            if open.len() == candidates.len()
                && let Some(shortest) = open.into_iter().min()
            {
                delay = delay.max(shortest);
            }
            if context.budget_started.elapsed().saturating_add(delay) > budget {
                break;
            }
            tokio::select! {
                biased;
                _ = context.cancel.cancelled() => return (Err(GatewayError::Cancelled), previous),
                () = tokio::time::sleep(delay) => {}
            }
        }
        let outcome = match last_called_error.or(first_error) {
            Some(
                error @ (GatewayError::Auth
                | GatewayError::AccountQuota { .. }
                | GatewayError::Cancelled),
            ) => error,
            other => match all_blocked_remaining {
                Some(remaining) => GatewayError::Overloaded {
                    retry_after: Some(remaining),
                },
                None => other.unwrap_or_else(|| GatewayError::BudgetExhausted {
                    budget: denied_budget.map(Box::new),
                }),
            },
        };
        (Err(outcome), previous)
    }

    /// Thời gian ngắn nhất còn lại tới khi có ứng viên hết bị chặn (breaker
    /// model/provider mở hoặc cooldown rate-limit), nếu có.
    fn all_blocked_remaining(&self, candidates: &[Candidate]) -> Option<Duration> {
        let now_ms = unix_ms();
        candidates
            .iter()
            .filter_map(|candidate| {
                [
                    self.breaker_open_remaining(&candidate.reference),
                    self.provider_open_remaining(&candidate.reference.provider_id),
                    self.rate_limits.cooldown_remaining(
                        &candidate.reference.provider_id,
                        &candidate.reference.model_id,
                        now_ms,
                    ),
                ]
                .into_iter()
                .flatten()
                .filter(|remaining| !remaining.is_zero())
                .min()
            })
            .min()
    }

    /// Lấy permit semaphore giới hạn in-flight của provider (policy). Permit
    /// được giữ tới cuối vòng candidate; `None` khi policy tắt giới hạn.
    async fn acquire_provider_slot(
        &self,
        provider: &ProviderId,
        context: &CallContext<'_>,
    ) -> Result<Option<OwnedSemaphorePermit>, GatewayError> {
        if self.policy.max_inflight_per_provider == 0 {
            return Ok(None);
        }
        let semaphore =
            {
                let mut limits = self
                    .provider_limits
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                Arc::clone(limits.entry(provider.clone()).or_insert_with(|| {
                    Arc::new(Semaphore::new(self.policy.max_inflight_per_provider))
                }))
            };
        tokio::select! {
            biased;
            _ = context.cancel.cancelled() => Err(GatewayError::Cancelled),
            permit = semaphore.acquire_owned() => Ok(permit.ok()),
        }
    }

    /// Giãn cách các lần gọi tới cùng provider theo `pacing_interval`; slot
    /// được đặt trước khi nhả lock để các cuộc gọi đồng thời xếp hàng.
    async fn wait_for_pacing(
        &self,
        provider: &ProviderId,
        context: &CallContext<'_>,
    ) -> Result<(), GatewayError> {
        if !self.policy.adaptive_pacing || self.policy.pacing_interval.is_zero() {
            return Ok(());
        }
        let delay = {
            let now = monotonic_now();
            let mut pacing = self
                .pacing_next
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let slot = pacing.get(provider).copied().unwrap_or(now);
            let base = if slot > now { slot } else { now };
            pacing.insert(provider.clone(), base + self.policy.pacing_interval);
            slot.saturating_duration_since(now)
        };
        if delay.is_zero() {
            return Ok(());
        }
        tokio::select! {
            biased;
            _ = context.cancel.cancelled() => Err(GatewayError::Cancelled),
            () = tokio::time::sleep(delay) => Ok(()),
        }
    }

    /// Acquires a breaker permit for a candidate. When a retry budget is
    /// configured and the breaker is open, waits out the cooldown while budget
    /// remains (interruptible by cancellation) instead of failing fast.
    async fn acquire_permit_for_call(
        &self,
        reference: &ModelRef,
        context: &CallContext<'_>,
        fail_fast: bool,
    ) -> Result<Permit, GatewayError> {
        let Some(budget) = self.retry_budget.filter(|_| !fail_fast) else {
            return match self.acquire_breaker(reference, &self.routing()) {
                Permit::Open(delay) => Err(GatewayError::Overloaded {
                    retry_after: Some(delay),
                }),
                permit => Ok(permit),
            };
        };
        loop {
            match self.acquire_breaker(reference, &self.routing()) {
                Permit::Open(delay) => {
                    if context.budget_started.elapsed().saturating_add(delay) > budget {
                        return Err(GatewayError::Overloaded {
                            retry_after: Some(delay),
                        });
                    }
                    tokio::select! {
                        biased;
                        _ = context.cancel.cancelled() => return Err(GatewayError::Cancelled),
                        () = tokio::time::sleep(delay) => {}
                    }
                }
                permit => return Ok(permit),
            }
        }
    }

    /// One candidate's bounded attempts across the provider's supported
    /// protocols (learned/model-declared protocol first, then provider
    /// protocols; falls back on 404/405/501/unsupported before the first byte).
    /// The breaker is updated per attempt.
    #[allow(clippy::too_many_arguments)]
    async fn attempts(
        &self,
        candidate: &Candidate,
        req: &ModelRequest,
        opencode_session: Option<&str>,
        context: &mut CallContext<'_>,
        mut probe: bool,
        fail_fast: bool,
        active_protocol: &mut Option<Protocol>,
    ) -> Result<(), GatewayError> {
        let resolved = &candidate.resolved;
        // The adapters send `request.model`; a failover or downgrade
        // candidate must be asked for its own model id, not the requested one.
        let rerouted;
        let req = if req.model == candidate.reference {
            req
        } else {
            let mut cloned = req.clone();
            cloned.model = candidate.reference.clone();
            rerouted = cloned;
            &rerouted
        };
        let client = self
            .client_for(&resolved.provider)
            .map_err(|error| self.release_probe_on_early_error(candidate, probe, error))?;
        let cancel = context.cancel;
        let protocols = self.protocol_order(candidate);
        let mut attempt_req = req.clone();
        attempt_req.model = candidate.reference.clone();
        let mut protocol_index = 0usize;
        let max_attempts = if probe || fail_fast {
            1
        } else {
            self.max_attempts
        };
        let timeouts = StreamTimeouts {
            first_byte: self.first_byte_timeout,
            idle: self.idle_timeout,
            legacy_split: !self.first_byte_configured,
        };
        let mut attempt = 0u32;
        loop {
            let current_protocol = protocols[protocol_index];
            *active_protocol = Some(current_protocol);
            let attempt_started_ms = unix_ms();
            attempt += 1;
            let via_codex = resolved.provider.id.as_str() == CODEX_PROVIDER_ID;
            let key = if via_codex || resolved.provider.auth == AuthKind::None {
                Zeroizing::new(String::new())
            } else {
                self.credentials
                    .read(&resolved.provider.id)
                    .map_err(|error| self.release_probe_on_early_error(candidate, probe, error))?
                    .ok_or_else(|| {
                        self.release_probe_on_early_error(candidate, probe, GatewayError::Auth)
                    })?
            };
            register_secret(key.as_str());
            let mut emit = |event: ModelEvent| {
                if context.first_byte_ms.is_none() {
                    context.first_byte_ms = Some(elapsed_ms(context.started.elapsed()));
                }
                if context.rate_limit_sample.as_ref().is_none_or(|(p, m, _)| {
                    p != &candidate.reference.provider_id || m != &candidate.reference.model_id
                }) {
                    let sample_id = self.rate_limits.record_call_started(
                        &candidate.reference.provider_id,
                        &candidate.reference.model_id,
                        unix_ms(),
                    );
                    context.rate_limit_sample = Some((
                        candidate.reference.provider_id.clone(),
                        candidate.reference.model_id.clone(),
                        sample_id,
                    ));
                }
                if event_blocks_failover(&event) {
                    context.emitted_text_tool_or_finish = true;
                }
                context.usage.observe(&event);
                let _ = context.sender.send(Ok(event));
            };
            let result = match current_protocol {
                _ if via_codex => {
                    codex::stream(&self.codex_home, &attempt_req, timeouts, cancel, &mut emit).await
                }
                Protocol::OpenaiChat => {
                    adapters::openai_chat::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::OpenaiResponses => {
                    adapters::openai_responses::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::AnthropicMessages => {
                    adapters::anthropic_messages::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::GeminiGenerateContent => {
                    adapters::gemini_generate_content::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::GeminiLive => {
                    adapters::gemini_live::stream(
                        &resolved.provider,
                        &attempt_req,
                        key,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::GeminiDecisions => {
                    adapters::gemini_decisions::stream(
                        &client,
                        &resolved.provider,
                        &attempt_req,
                        key,
                        opencode_session,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::Ollama => {
                    let known = self.known_decision_models();
                    let mut ollama_provider = resolved.provider.clone();
                    if let Some(override_base) = &self.ollama_base_override
                        && resolved.provider.id.as_str() == OLLAMA_PROVIDER_ID
                    {
                        ollama_provider.base_url = override_base.clone();
                    }
                    let _ = ollama::unload_resident_decision_models(
                        &client,
                        ollama_provider.ollama_base_url(),
                        Some(resolved.model.model_id.as_str()),
                        &known,
                    )
                    .await;
                    let num_ctx = effective_num_ctx(
                        resolved.model.context_window,
                        candidate.owner_raised_context,
                    );
                    ollama::stream(
                        &client,
                        &ollama_provider,
                        &attempt_req,
                        num_ctx,
                        timeouts,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
            };
            match result {
                Ok(()) => {
                    if protocol_index > 0 {
                        self.remember_protocol(&candidate.reference, current_protocol);
                    }
                    self.record_success(&candidate.reference, probe, &self.routing());
                    return Ok(());
                }
                Err(error) => {
                    let error = normalize_ollama_error_for_protocol(current_protocol, error);
                    match &error {
                        GatewayError::RateLimited { retry_after } => {
                            self.rate_limits.record_429(
                                &candidate.reference.provider_id,
                                &candidate.reference.model_id,
                                *retry_after,
                                None,
                                unix_ms(),
                            );
                        }
                        GatewayError::QuotaExceeded {
                            retry_after,
                            detail,
                        } => {
                            self.rate_limits.record_429(
                                &candidate.reference.provider_id,
                                &candidate.reference.model_id,
                                *retry_after,
                                Some(detail),
                                unix_ms(),
                            );
                        }
                        _ => {}
                    }
                    let after_first_byte = context.first_byte_ms.is_some();
                    if error == GatewayError::Cancelled {
                        self.record_neutral(&candidate.reference, probe);
                        return Err(error);
                    }
                    if !after_first_byte
                        && protocol_index + 1 < protocols.len()
                        && is_protocol_unsupported_error(&error)
                        && !cancel.is_cancelled()
                    {
                        self.record_failed_attempt(
                            req,
                            context,
                            candidate,
                            current_protocol,
                            attempt_started_ms,
                            &error,
                        );
                        self.record_neutral(&candidate.reference, probe);
                        protocol_index += 1;
                        attempt = 0;
                        continue;
                    }
                    let counts = error.is_provider_failure()
                        && !is_ollama_loading_for_protocol(current_protocol, &error);
                    let opened = if counts {
                        self.record_failure(
                            &candidate.reference,
                            matches!(error, GatewayError::Timeout) && !after_first_byte,
                            probe,
                            &self.routing(),
                        )
                    } else {
                        self.record_neutral(&candidate.reference, probe);
                        false
                    };
                    if via_codex {
                        return Err(error);
                    }
                    let ollama_down = current_protocol == Protocol::Ollama
                        && matches!(&error, GatewayError::Network(message) if message.contains("Ollama chưa chạy"));
                    if let Some(budget) = self.retry_budget.filter(|_| !fail_fast) {
                        if !after_first_byte
                            && !ollama_down
                            && error.is_retryable_before_first_byte()
                            && !cancel.is_cancelled()
                        {
                            let delay = retry_delay_with_budget(
                                &error,
                                attempt,
                                self.retry_backoff_base,
                                self.retry_backoff_cap,
                            );
                            let min_wait = self
                                .breaker_open_remaining(&candidate.reference)
                                .map_or(delay, |cooldown| delay.max(cooldown));
                            if context.budget_started.elapsed().saturating_add(min_wait) > budget {
                                return Err(error);
                            }
                            self.record_failed_attempt(
                                req,
                                context,
                                candidate,
                                current_protocol,
                                attempt_started_ms,
                                &error,
                            );
                            let _ = context.sender.send(Ok(ModelEvent::Retrying {
                                model: candidate.reference.clone(),
                                attempt: attempt.saturating_add(1),
                                max_attempts: None,
                                delay_ms: elapsed_ms(min_wait),
                                reason: error.retry_reason_vi(),
                            }));
                            if !delay.is_zero() {
                                tokio::select! {
                                    biased;
                                    _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                                    () = tokio::time::sleep(delay) => {}
                                }
                            }
                            loop {
                                match self.acquire_breaker(&candidate.reference, &self.routing()) {
                                    Permit::Call => {
                                        probe = false;
                                        break;
                                    }
                                    Permit::Probe => {
                                        probe = true;
                                        break;
                                    }
                                    Permit::Open(cooldown) => {
                                        if context.budget_started.elapsed().saturating_add(cooldown)
                                            > budget
                                        {
                                            return Err(error);
                                        }
                                        tokio::select! {
                                            biased;
                                            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                                            () = tokio::time::sleep(cooldown) => {}
                                        }
                                    }
                                }
                            }
                            continue;
                        }
                        return Err(error);
                    }
                    if !after_first_byte
                        && !opened
                        && !ollama_down
                        && attempt < max_attempts
                        && error.is_same_model_retryable()
                        && !cancel.is_cancelled()
                    {
                        let delay = retry_delay(&error, attempt);
                        self.record_failed_attempt(
                            req,
                            context,
                            candidate,
                            current_protocol,
                            attempt_started_ms,
                            &error,
                        );
                        let _ = context.sender.send(Ok(ModelEvent::Retrying {
                            model: candidate.reference.clone(),
                            attempt: attempt.saturating_add(1),
                            max_attempts: Some(max_attempts),
                            delay_ms: elapsed_ms(delay),
                            reason: error.retry_reason_vi(),
                        }));
                        tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(GatewayError::Cancelled),
                            () = tokio::time::sleep(delay) => {}
                        }
                        continue;
                    }
                    return Err(error);
                }
            }
        }
    }

    fn record_failed_attempt(
        &self,
        req: &ModelRequest,
        context: &mut CallContext<'_>,
        candidate: &Candidate,
        protocol: Protocol,
        attempt_started_ms: u64,
        error: &GatewayError,
    ) {
        context.attempt_seq = context.attempt_seq.saturating_add(1);
        let attempt_call_id =
            CallId::from(format!("{}#a{}", req.call_id.as_str(), context.attempt_seq));
        self.usage.record_attempt(UsageRecord {
            call_id: attempt_call_id,
            source: context.meta.source,
            session_id: context.meta.session_id.clone(),
            turn_id: context.meta.turn_id.clone(),
            provider_id: candidate.reference.provider_id.clone(),
            model_id: candidate.reference.model_id.clone(),
            protocol: Some(protocol),
            started_ms: attempt_started_ms,
            first_byte_ms: context.first_byte_ms,
            ended_ms: unix_ms(),
            input_tokens: None,
            output_tokens: None,
            reasoning_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            error: Some(error.error_code()),
            error_detail: Some(error.detailed_message_vi()),
        });
    }

    fn disabled(&self, reference: &ModelRef, free: bool) -> bool {
        self.selection
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .as_ref()
            .is_some_and(|selection| {
                let key = (reference.provider_id.clone(), reference.model_id.clone());
                selection.disabled.contains(&key) || (!free && !selection.paid.contains(&key))
            })
    }

    fn decision_disabled(&self, decision: &DecisionBackendRef) -> bool {
        let provider = match decision.backend {
            DecisionBackend::Ollama => "ollama",
            DecisionBackend::Openrouter => "openrouter",
            DecisionBackend::Gemini => "gemini",
        };
        let reference = ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(decision.model.as_str()),
        };
        // Gemini is a separate decision backend outside the model catalog.
        if provider == "openrouter" {
            return self.candidate(&reference).is_err();
        }
        self.disabled(&reference, true)
    }

    fn candidate(&self, reference: &ModelRef) -> Result<Candidate, GatewayError> {
        let (resolved, has_key, owner_raised_context) = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let owner_raised = catalog.has_user_context_override(reference);
            match catalog.resolve(reference) {
                Ok(mut resolved) => {
                    if resolved.provider.protocol == Protocol::Ollama
                        && let Some(discovered) =
                            self.ollama_cache.snapshot().into_iter().find(|model| {
                                same_ollama_model(&model.name, reference.model_id.as_str())
                            })
                    {
                        if resolved.model.context_window.is_none() {
                            resolved.model.context_window = discovered.context_length;
                        }
                        resolved.model.supports_tools =
                            resolved.model.supports_tools || discovered.supports_tools;
                        resolved.model.supports_reasoning =
                            resolved.model.supports_reasoning || discovered.supports_thinking;
                    }
                    // Never spend a subscription implicitly via Auto or another
                    // provider's fallback chain. Direct calls check account/read.
                    let has_key = resolved.provider.id.as_str() != CODEX_PROVIDER_ID
                        && (resolved.provider.auth == AuthKind::None
                            || self.credentials.exists(&resolved.provider.id));
                    (resolved, has_key, owner_raised)
                }
                Err(error) => {
                    let Some(provider) = catalog.provider(&reference.provider_id).cloned() else {
                        return Err(error);
                    };
                    if provider.protocol != Protocol::Ollama {
                        return Err(error);
                    }
                    let discovered = self
                        .ollama_cache
                        .snapshot()
                        .into_iter()
                        .find(|model| same_ollama_model(&model.name, reference.model_id.as_str()))
                        .ok_or(error)?;
                    let resolved = ResolvedModel {
                        provider,
                        model: CatalogModel {
                            provider_id: reference.provider_id.clone(),
                            model_id: reference.model_id.clone(),
                            display_name: discovered.name,
                            context_window: discovered.context_length,
                            max_output_tokens: None,
                            supports_tools: discovered.supports_tools,
                            supports_reasoning: discovered.supports_thinking,
                            protocol: Some(Protocol::Ollama),
                            price: None,
                        },
                    };
                    (resolved, true, false)
                }
            }
        };
        let (price, free, local) = self.price_flags(
            &resolved.provider.id,
            &resolved.model.model_id,
            &resolved.model.display_name,
            Some(resolved.provider.protocol),
            resolved.model.price.as_ref(),
        );
        if self.disabled(
            reference,
            free || local || reference.provider_id.as_str() == CODEX_PROVIDER_ID,
        ) {
            return Err(GatewayError::Client {
                status: 403,
                body: "Model đã tắt. Hãy chọn model khác hoặc bật lại trong trang Model."
                    .to_string(),
            });
        }
        Ok(Candidate {
            reference: reference.clone(),
            resolved,
            price,
            free,
            local,
            has_key,
            owner_raised_context,
        })
    }

    /// First eligible free/local model from the fallback chain, then catalog.
    fn downgrade_candidate(&self, req: &ModelRequest, requested: &Candidate) -> Option<Candidate> {
        if let Some(candidate) = self
            .failover_candidates(req, requested, requested)
            .into_iter()
            .find(|candidate| candidate.free)
        {
            return Some(candidate);
        }
        let entries = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.list(self.credentials.as_ref())
        };
        let mut free: Vec<ModelCatalogEntry> = entries
            .into_iter()
            .filter(|entry| entry.free || entry.local)
            .collect();
        free.sort_by_key(|entry| !entry.free);
        free.into_iter().find_map(|entry| {
            let reference = ModelRef {
                provider_id: entry.provider_id,
                model_id: entry.model_id,
            };
            self.eligible_candidate(req, &reference)
        })
    }

    /// `fallback_chain` candidates after the requested/selected model, filtered
    /// by capability, key, breaker and budget. When the owner configured no
    /// chain, candidates are derived from the catalog instead.
    fn failover_candidates(
        &self,
        req: &ModelRequest,
        requested: &Candidate,
        selected: &Candidate,
    ) -> Vec<Candidate> {
        let routing = self.routing();
        let (references, limit) = if routing.fallback_chain.is_empty() {
            let references = self.derived_failover_references(req, requested);
            let limit = derived_candidate_limit(&references, self.policy.max_derived_candidates);
            (references, Some(limit))
        } else {
            (routing.fallback_chain.clone(), None)
        };
        let mut candidates = Vec::new();
        for reference in &references {
            if limit.is_some_and(|limit| candidates.len() >= limit) {
                break;
            }
            if reference == &requested.reference
                || reference == &selected.reference
                || candidates
                    .iter()
                    .any(|candidate: &Candidate| &candidate.reference == reference)
            {
                continue;
            }
            if let Some(candidate) = self.eligible_candidate(req, reference) {
                candidates.push(candidate);
            }
        }
        candidates
    }

    /// Ordered catalog fallbacks used only when `fallback_chain` is empty:
    /// (a) the same model id on another provider, (b) free/local models
    /// interleaved round-robin across providers with other providers first,
    /// (c) paid models only when a budget is configured.
    fn derived_failover_references(
        &self,
        _req: &ModelRequest,
        requested: &Candidate,
    ) -> Vec<ModelRef> {
        let entries = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog.list(self.credentials.as_ref())
        };
        let requested_ref = &requested.reference;
        let has_budgets = !self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        let mut references: Vec<ModelRef> = Vec::new();
        let push =
            |references: &mut Vec<ModelRef>, provider_id: &ProviderId, model_id: &ModelId| {
                if provider_id.as_str() == CODEX_PROVIDER_ID
                    || (provider_id == &requested_ref.provider_id
                        && model_id == &requested_ref.model_id)
                    || references.iter().any(|existing| {
                        &existing.provider_id == provider_id && &existing.model_id == model_id
                    })
                {
                    return;
                }
                references.push(ModelRef {
                    provider_id: provider_id.clone(),
                    model_id: model_id.clone(),
                });
            };

        for entry in &entries {
            if entry.has_key
                && entry.provider_id != requested_ref.provider_id
                && entry.model_id == requested_ref.model_id
                && (entry.free || entry.local || has_budgets)
            {
                push(&mut references, &entry.provider_id, &entry.model_id);
            }
        }
        // (b) free/local: gom theo provider rồi trộn round-robin; provider khác
        // provider của request trước (theo lần xuất hiện đầu trong catalog),
        // provider của request sau cùng. Bỏ provider không có khóa vì không
        // gọi được và không nên tính vào trần đa dạng.
        let mut provider_order: Vec<ProviderId> = Vec::new();
        let mut free_by_provider: HashMap<ProviderId, Vec<ModelRef>> = HashMap::new();
        for entry in &entries {
            if !(entry.free || entry.local) || !entry.has_key {
                continue;
            }
            if !free_by_provider.contains_key(&entry.provider_id) {
                provider_order.push(entry.provider_id.clone());
            }
            free_by_provider
                .entry(entry.provider_id.clone())
                .or_default()
                .push(ModelRef {
                    provider_id: entry.provider_id.clone(),
                    model_id: entry.model_id.clone(),
                });
        }
        provider_order.sort_by_key(|provider| provider == &requested_ref.provider_id);
        let groups: Vec<(ProviderId, Vec<ModelRef>)> = provider_order
            .into_iter()
            .filter_map(|provider| {
                free_by_provider
                    .remove(&provider)
                    .map(|models| (provider, models))
            })
            .collect();
        for reference in interleave_by_provider(&groups) {
            push(&mut references, &reference.provider_id, &reference.model_id);
        }
        if has_budgets {
            for entry in &entries {
                if entry.free || entry.local || !entry.has_key {
                    continue;
                }
                push(&mut references, &entry.provider_id, &entry.model_id);
            }
        }
        references
    }

    fn eligible_candidate(&self, req: &ModelRequest, reference: &ModelRef) -> Option<Candidate> {
        let candidate = self.candidate(reference).ok()?;
        if candidate
            .resolved
            .model
            .effective_protocol(&candidate.resolved.provider)
            == Protocol::GeminiDecisions
        {
            return None;
        }
        if !candidate.has_key {
            return None;
        }
        if !req.tools.is_empty() && !candidate.resolved.model.supports_tools {
            return None;
        }
        let input_tokens = estimate_input_tokens(req);
        if let Some(window) = candidate.resolved.model.context_window
            && input_tokens > window
        {
            return None;
        }
        if self.breaker_open(reference)
            || self
                .provider_open_remaining(&reference.provider_id)
                .is_some()
            || self.rate_limits.is_daily_exhausted(
                &reference.provider_id,
                &reference.model_id,
                unix_ms(),
            )
            || self
                .rate_limits
                .cooldown_remaining(&reference.provider_id, &reference.model_id, unix_ms())
                .is_some()
        {
            return None;
        }
        if !candidate.free {
            let max_output = u64::from(
                req.max_output_tokens
                    .unwrap_or(DEFAULT_MAX_OUTPUT_TOKENS as u32),
            );
            let estimate = candidate
                .price
                .map_or(0, |price| price.estimate_micros(input_tokens, max_output));
            if self
                .budget_exceeded(
                    &reference.provider_id,
                    estimate,
                    req.background,
                    req.spend_scope.as_ref(),
                    &req.budget_exemptions,
                )
                .is_some()
            {
                return None;
            }
        }
        Some(candidate)
    }

    fn budget_exceeded(
        &self,
        provider_id: &ProviderId,
        extra_micros: u64,
        background: bool,
        spend_scope: Option<&SpendScope>,
        exemptions: &[String],
    ) -> Option<Budget> {
        let budgets = self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        budget_denied(
            &budgets,
            self.ledger.as_ref(),
            provider_id,
            background,
            spend_scope,
            extra_micros,
            exemptions,
        )
    }

    /// Atomically checks all applicable budgets and reserves the estimate on
    /// each of them under one admission lock. Free/local models never touch
    /// the budget ledger.
    fn admit_and_reserve(
        &self,
        candidate: &Candidate,
        req: &ModelRequest,
        input_tokens: u64,
        max_output: u64,
    ) -> Result<Reservation, Budget> {
        let mut reservation = Reservation::default();
        if candidate.free || candidate.reference.provider_id.as_str() == CODEX_PROVIDER_ID {
            return Ok(reservation);
        }
        let estimate = candidate
            .price
            .map_or(0, |price| price.estimate_micros(input_tokens, max_output));
        let _admission = self
            .admission
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let budgets = self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(budget) = budget_denied(
            &budgets,
            self.ledger.as_ref(),
            &candidate.reference.provider_id,
            req.background,
            req.spend_scope.as_ref(),
            estimate,
            &req.budget_exemptions,
        ) {
            return Err(budget);
        }
        reservation.set_micros(estimate);
        for budget in budgets.iter() {
            if !budget_applies(
                budget,
                &candidate.reference.provider_id,
                req.background,
                req.spend_scope.as_ref(),
            ) {
                continue;
            }
            let key = period_key(budget.period);
            reservation.push(self.ledger.reserve(&budget.id, &key, estimate));
        }
        Ok(reservation)
    }

    fn acquire_breaker(&self, reference: &ModelRef, routing: &RoutingConfig) -> Permit {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .entry(key)
            .or_default()
            .acquire(monotonic_now(), routing)
    }

    fn breaker_open_remaining(&self, reference: &ModelRef) -> Option<Duration> {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let now = monotonic_now();
        let breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .get(&key)
            .and_then(|breaker| breaker.open_remaining(now))
    }

    fn breaker_open(&self, reference: &ModelRef) -> bool {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let routing = self.routing();
        let now = monotonic_now();
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .get_mut(&key)
            .is_some_and(|breaker| breaker.is_open(now, &routing))
    }

    fn record_success(&self, reference: &ModelRef, probe: bool, routing: &RoutingConfig) {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(breaker) = breakers.get_mut(&key) {
            breaker.success(probe, monotonic_now(), routing);
        }
    }

    /// Returns `true` when the failure opened the breaker.
    fn record_failure(
        &self,
        reference: &ModelRef,
        timeout: bool,
        probe: bool,
        routing: &RoutingConfig,
    ) -> bool {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .entry(key)
            .or_default()
            .failure(timeout, probe, monotonic_now(), routing)
    }

    fn record_neutral(&self, reference: &ModelRef, probe: bool) {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(breaker) = breakers.get_mut(&key) {
            breaker.neutral(probe);
        }
    }

    fn acquire_provider(&self, provider: &ProviderId, routing: &RoutingConfig) -> Permit {
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .entry(provider.clone())
            .or_default()
            .breaker
            .acquire(monotonic_now(), routing)
    }

    fn provider_open_remaining(&self, provider: &ProviderId) -> Option<Duration> {
        let now = monotonic_now();
        let breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .get(provider)
            .and_then(|entry| entry.breaker.open_remaining(now))
    }

    fn provider_quarantine_error(&self, provider: &ProviderId) -> Option<GatewayError> {
        self.provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(provider)
            .and_then(|entry| entry.error.clone())
    }

    fn record_provider_success(&self, provider: &ProviderId, probe: bool, routing: &RoutingConfig) {
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = breakers.get_mut(provider) {
            entry.breaker.success(probe, monotonic_now(), routing);
            if probe {
                entry.error = None;
            }
        }
    }

    fn record_provider_failure(
        &self,
        provider: &ProviderId,
        error: &GatewayError,
        probe: bool,
        routing: &RoutingConfig,
    ) {
        let now = monotonic_now();
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = breakers.entry(provider.clone()).or_default();
        entry.error = Some(error.clone());
        if error.is_immediate_provider_quarantine() {
            let cooldown = match error {
                GatewayError::Auth => routing.cooldown.max(self.policy.auth_quarantine_cooldown),
                _ => routing.cooldown.max(self.policy.quota_quarantine_cooldown),
            };
            entry.breaker.force_open(now, cooldown);
        } else {
            let _ = entry.breaker.failure(false, probe, now, routing);
        }
    }

    fn record_provider_neutral(&self, provider: &ProviderId, probe: bool) {
        let mut breakers = self
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(entry) = breakers.get_mut(provider) {
            entry.breaker.neutral(probe);
        }
    }

    /// Releases the half-open probe slot when a candidate fails locally before
    /// any provider attempt (client construction, credential read).
    fn release_probe_on_early_error(
        &self,
        candidate: &Candidate,
        probe: bool,
        error: GatewayError,
    ) -> GatewayError {
        if probe {
            self.record_neutral(&candidate.reference, true);
        }
        error
    }

    fn routing(&self) -> RoutingConfig {
        self.routing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn client_for(&self, provider: &Provider) -> Result<reqwest::Client, GatewayError> {
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(client) = clients.get(&provider.id) {
            return Ok(client.clone());
        }
        let client = if self.allow_insecure_http {
            provider.http_client_allowing_insecure()?
        } else {
            provider.http_client()?
        };
        clients.insert(provider.id.clone(), client.clone());
        Ok(client)
    }

    fn price_flags(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        display_name: &str,
        protocol: Option<Protocol>,
        catalog_price: Option<&ModelPrice>,
    ) -> (Option<Price>, bool, bool) {
        if provider_id.as_str() == CODEX_PROVIDER_ID {
            return (None, false, false);
        }
        let local = protocol == Some(Protocol::Ollama);
        if local {
            return (None, true, true);
        }
        let auto = provider_id.as_str() == "auto";
        let nvidia = provider_id.as_str() == "nvidia";
        let free_suffix = model_id.as_str().ends_with(":free");
        if auto || nvidia || free_suffix {
            return (Some(Price::ZERO), true, false);
        }
        let price = catalog_price
            .and_then(|price| {
                Some(Price {
                    input_micros_per_mtok: parse_usd_micros(&price.input_usd_per_mtok)?,
                    output_micros_per_mtok: parse_usd_micros(&price.output_usd_per_mtok)?,
                })
            })
            .or_else(|| self.prices.get(provider_id.as_str(), model_id.as_str()))
            .or_else(|| {
                (provider_id.as_str() == "openrouter")
                    .then(|| self.openrouter_prices.get(model_id.as_str()))
                    .flatten()
            });
        if let Some(price) = price {
            let free = price == Price::ZERO;
            return (Some(price), free, false);
        }
        if is_free_model_hint(model_id.as_str(), display_name) {
            return (Some(Price::ZERO), true, false);
        }
        (None, false, false)
    }

    fn known_decision_models(&self) -> HashSet<String> {
        self.decision_models
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    fn ollama_client(&self) -> Option<(reqwest::Client, String)> {
        let mut provider = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            catalog
                .provider(&ProviderId::from(OLLAMA_PROVIDER_ID))
                .cloned()
        }?;
        if let Some(override_base) = &self.ollama_base_override {
            provider.base_url = override_base.clone();
        }
        let client = self.client_for(&provider).ok()?;
        Some((client, provider.base_url))
    }

    async fn discover_ollama(&self, force: bool) -> Vec<OllamaModelInfo> {
        let now = Instant::now();
        if !force && self.ollama_cache.is_fresh(now) {
            return self.ollama_cache.snapshot();
        }
        let Some((client, base_url)) = self.ollama_client() else {
            return Vec::new();
        };
        let models = ollama::discover_models(&client, &base_url)
            .await
            .unwrap_or_default();
        self.ollama_cache.update(models.clone(), Instant::now());
        models
    }

    fn eligible_for_auto(
        &self,
        reference: &ModelRef,
        has_tools: bool,
        estimated_tokens: u64,
    ) -> Option<EligibleModel> {
        if reference.is_auto() {
            return None;
        }
        let candidate = self.candidate(reference).ok()?;
        if candidate
            .resolved
            .model
            .effective_protocol(&candidate.resolved.provider)
            == Protocol::GeminiDecisions
        {
            return None;
        }
        if !candidate.has_key {
            return None;
        }
        if has_tools && !candidate.resolved.model.supports_tools {
            return None;
        }
        if estimated_tokens > candidate.resolved.model.context_window_or_default() {
            return None;
        }
        if self.breaker_open(reference)
            || self
                .provider_open_remaining(&reference.provider_id)
                .is_some()
            || self.rate_limits.is_daily_exhausted(
                &reference.provider_id,
                &reference.model_id,
                unix_ms(),
            )
            || self
                .rate_limits
                .cooldown_remaining(&reference.provider_id, &reference.model_id, unix_ms())
                .is_some()
        {
            return None;
        }
        if !candidate.free {
            let estimate = candidate.price.map_or(0, |price| {
                price.estimate_micros(estimated_tokens, DEFAULT_MAX_OUTPUT_TOKENS)
            });
            // Auto resolution has no call context; Background budgets are
            // enforced on the tagged call itself, not while picking a model.
            if self
                .budget_exceeded(&reference.provider_id, estimate, false, None, &[])
                .is_some()
            {
                return None;
            }
        }
        Some(EligibleModel {
            reference: candidate.reference,
            protocol: candidate
                .resolved
                .model
                .effective_protocol(&candidate.resolved.provider),
            free: candidate.free,
            local: candidate.local,
        })
    }

    fn protocol_order(&self, candidate: &Candidate) -> Vec<Protocol> {
        if candidate
            .resolved
            .model
            .effective_protocol(&candidate.resolved.provider)
            == Protocol::GeminiDecisions
        {
            return vec![Protocol::GeminiDecisions];
        }
        let mut order = Vec::new();
        let key = (
            candidate.reference.provider_id.clone(),
            candidate.reference.model_id.clone(),
        );
        if let Some(learned) = self
            .learned_protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&key)
            .copied()
        {
            order.push(learned);
        }
        if let Some(declared) = candidate.resolved.model.protocol
            && !order.contains(&declared)
        {
            order.push(declared);
        }
        for protocol in candidate.resolved.provider.supported_protocols() {
            if protocol == Protocol::GeminiDecisions {
                continue;
            }
            if protocol == Protocol::GeminiLive
                && candidate.resolved.provider.protocol != Protocol::GeminiLive
                && candidate.resolved.model.protocol != Some(Protocol::GeminiLive)
            {
                continue;
            }
            if !order.contains(&protocol) {
                order.push(protocol);
            }
        }
        order
    }

    fn remember_protocol(&self, reference: &ModelRef, protocol: Protocol) {
        self.learned_protocols
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                (reference.provider_id.clone(), reference.model_id.clone()),
                protocol,
            );
    }

    async fn resolve_auto(&self, input: AutoResolveInput) -> Result<AutoResolution, GatewayError> {
        let auto_settings = self
            .auto_model
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let routing = self.routing();
        let needs_ollama_discovery = match &auto_settings {
            None => true,
            Some(cfg) => {
                cfg.classifier
                    .as_ref()
                    .is_some_and(|classifier| classifier.backend == DecisionBackend::Ollama)
                    || cfg
                        .tiers
                        .light
                        .iter()
                        .chain(cfg.tiers.standard.iter())
                        .chain(cfg.tiers.strong.iter())
                        .any(|model| model.provider_id.as_str() == OLLAMA_PROVIDER_ID)
                    || (cfg.tiers.light.is_empty()
                        && cfg.tiers.standard.is_empty()
                        && cfg.tiers.strong.is_empty())
            }
        };
        let discovered_ollama = if needs_ollama_discovery {
            self.discover_ollama(false).await
        } else {
            self.ollama_cache.snapshot()
        };

        let mut pools = TierPools::default();
        let tiers_configured = auto_settings.as_ref().is_some_and(|cfg| {
            !cfg.tiers.light.is_empty()
                || !cfg.tiers.standard.is_empty()
                || !cfg.tiers.strong.is_empty()
        });
        if tiers_configured {
            let tiers = &auto_settings.as_ref().expect("tiers configured").tiers;
            for reference in &tiers.light {
                if let Some(eligible) =
                    self.eligible_for_auto(reference, input.has_tools, input.estimated_tokens)
                {
                    pools.light.push(eligible);
                }
            }
            for reference in &tiers.standard {
                if let Some(eligible) =
                    self.eligible_for_auto(reference, input.has_tools, input.estimated_tokens)
                {
                    pools.standard.push(eligible);
                }
            }
            for reference in &tiers.strong {
                if let Some(eligible) =
                    self.eligible_for_auto(reference, input.has_tools, input.estimated_tokens)
                {
                    pools.strong.push(eligible);
                }
            }
        } else {
            // No tiers configured yet: consider all eligible non-decision catalog models.
            let known_decision = self.known_decision_models();
            let catalog_refs: Vec<ModelRef> = {
                let catalog = self
                    .catalog
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut refs: Vec<ModelRef> = catalog
                    .list(self.credentials.as_ref())
                    .into_iter()
                    .map(|entry| ModelRef {
                        provider_id: entry.provider_id,
                        model_id: entry.model_id,
                    })
                    .collect();
                for discovered in &discovered_ollama {
                    if is_decision_model_name(&discovered.name, &known_decision) {
                        continue;
                    }
                    let reference = ModelRef {
                        provider_id: ProviderId::from(OLLAMA_PROVIDER_ID),
                        model_id: ModelId::from(discovered.name.as_str()),
                    };
                    if !refs.contains(&reference) {
                        refs.push(reference);
                    }
                }
                refs
            };
            for reference in catalog_refs {
                if let Some(eligible) =
                    self.eligible_for_auto(&reference, input.has_tools, input.estimated_tokens)
                {
                    pools.standard.push(eligible);
                }
            }
        }

        let deadline = Duration::from_millis(
            auto_settings
                .as_ref()
                .map_or(DEFAULT_AUTO_DEADLINE_MS, |cfg| cfg.deadline_ms.get()),
        );
        let mut cold_note: Option<String> = None;
        let classifier: Option<Arc<dyn DecisionClient>> = if pools.populated_tier_count() < 2 {
            None
        } else if let Some(override_backend) = &self.decision_backend_override {
            Some(Arc::clone(override_backend))
        } else {
            let classifier_ref = match &auto_settings {
                Some(cfg) => cfg.classifier.clone(),
                None => default_classifier(&discovered_ollama),
            };
            match classifier_ref.filter(|model| !self.decision_disabled(model)) {
                None => None,
                Some(backend_ref) => match backend_ref.backend {
                    DecisionBackend::Ollama => {
                        self.decision_models
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .insert(backend_ref.model.clone());
                        if let Some((client, base_url)) = self.ollama_client() {
                            match ollama::is_model_loaded(
                                &client,
                                &base_url,
                                &backend_ref.model,
                                deadline,
                            )
                            .await
                            {
                                Ok(true) => {
                                    HttpDecisionClient::ollama(&backend_ref.model, Some(&base_url))
                                        .ok()
                                        .map(|client| Arc::new(client) as Arc<dyn DecisionClient>)
                                }
                                Ok(false) => {
                                    // Cold Ollama decision model: classify deterministically for
                                    // this turn and warm in background respecting NFR-M2-005.
                                    let warm_model = backend_ref.model.clone();
                                    let known = self.known_decision_models();
                                    tokio::spawn(async move {
                                        let _ = ollama::unload_resident_decision_models(
                                            &client,
                                            &base_url,
                                            Some(&warm_model),
                                            &known,
                                        )
                                        .await;
                                        // Decision models (tev1, nimble) only serve
                                        // `/v1/systemone`; `/api/generate` refuses them
                                        // ("does not support generate"), so warm through
                                        // the same endpoint the classifier uses.
                                        if let Ok(decider) =
                                            HttpDecisionClient::ollama(&warm_model, Some(&base_url))
                                        {
                                            let request = crate::decision::DecisionRequest {
                                                state: "warm-up".to_string(),
                                                questions: crate::auto::classifier_questions(),
                                                images: Vec::new(),
                                                deadline: Duration::from_secs(60),
                                            };
                                            let _ = decider.decide(&request).await;
                                        }
                                    });
                                    cold_note = Some(
                                        "Model phân loại cục bộ chưa nạp; dùng phân loại nhanh và đang nạp sẵn ở nền."
                                            .to_string(),
                                    );
                                    None
                                }
                                Err(_) => {
                                    cold_note = Some(
                                        "Không kiểm tra được Ollama; dùng phân loại nhanh."
                                            .to_string(),
                                    );
                                    None
                                }
                            }
                        } else {
                            None
                        }
                    }
                    DecisionBackend::Openrouter => HttpDecisionClient::openrouter(
                        &backend_ref.model,
                        Arc::clone(&self.credentials),
                    )
                    .ok()
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>),
                    DecisionBackend::Gemini => HttpDecisionClient::gemini(
                        &backend_ref.model,
                        Arc::clone(&self.credentials),
                    )
                    .ok()
                    .map(|client| Arc::new(client) as Arc<dyn DecisionClient>),
                },
            }
        };

        let mut resolution = resolve_with_classifier(
            &pools,
            &input,
            routing.free_first,
            deadline,
            classifier,
            cold_note,
        )
        .await?;
        resolution.fallback_models = auto_fallback_models(
            &pools,
            &resolution.chosen,
            resolution.tier,
            routing.free_first,
        );
        Ok(resolution)
    }
}

#[derive(Clone)]
struct Candidate {
    reference: ModelRef,
    resolved: ResolvedModel,
    price: Option<Price>,
    free: bool,
    local: bool,
    has_key: bool,
    owner_raised_context: bool,
}

struct CallContext<'a> {
    cancel: &'a CancellationToken,
    sender: &'a mpsc::UnboundedSender<Result<ModelEvent, GatewayError>>,
    meta: CallMeta,
    attempt_seq: u32,
    usage: UsageAccumulator,
    first_byte_ms: Option<u64>,
    rate_limit_sample: Option<(ProviderId, ModelId, u64)>,
    /// TextDelta khác rỗng, tool-call delta, hoặc Finish đã được emit.
    /// Các event này đã tới caller nên không rút lại được khi chuyển candidate.
    emitted_text_tool_or_finish: bool,
    started: Instant,
    budget_started: tokio::time::Instant,
}

impl CallContext<'_> {
    /// Chuyển candidate sau lỗi transient kể cả khi byte đầu tiên đã tới,
    /// nhưng chỉ khi mới emit metadata/usage/reasoning. Agent loop chỉ thực
    /// thi tool sau khi stream kết thúc, song text đã stream thẳng ra UI và
    /// tool-call delta đã được forward nên không thể discard an toàn.
    fn can_failover_after_error(&self, error: &GatewayError) -> bool {
        !self.emitted_text_tool_or_finish && !self.cancel.is_cancelled() && error.is_failoverable()
    }
}

/// Event chặn failover giữa stream: text/tool-call đã forward tới caller (và
/// Finish, tức nội dung coi như đã chốt) không thể bị thay bằng bản restart.
fn event_blocks_failover(event: &ModelEvent) -> bool {
    match event {
        ModelEvent::TextDelta(text) => !text.is_empty(),
        ModelEvent::ToolCallStart { .. } | ModelEvent::ToolCallArgsDelta { .. } => true,
        ModelEvent::Finish { .. } => true,
        ModelEvent::Rerouted { .. }
        | ModelEvent::Retrying { .. }
        | ModelEvent::Started { .. }
        | ModelEvent::ReasoningDelta { .. }
        | ModelEvent::Usage(_) => false,
    }
}

#[derive(Default)]
struct UsageAccumulator {
    seen: bool,
    usage: Usage,
}

impl UsageAccumulator {
    fn observe(&mut self, event: &ModelEvent) {
        if let ModelEvent::Usage(usage) = event {
            self.seen = true;
            self.usage.merge(usage);
        }
    }
}

#[derive(Default)]
struct ProviderQuarantine {
    breaker: Breaker,
    error: Option<GatewayError>,
}

#[derive(Default)]
struct Breaker {
    failures: Vec<tokio::time::Instant>,
    consecutive_timeouts: u32,
    open_until: Option<tokio::time::Instant>,
    half_open_in_flight: bool,
}

enum Permit {
    Call,
    Probe,
    Open(Duration),
}

impl Breaker {
    fn open_remaining(&self, now: tokio::time::Instant) -> Option<Duration> {
        let until = self.open_until?;
        if now < until {
            Some(until.saturating_duration_since(now))
        } else if self.half_open_in_flight {
            Some(Duration::from_millis(100))
        } else {
            None
        }
    }

    fn acquire(&mut self, now: tokio::time::Instant, routing: &RoutingConfig) -> Permit {
        if let Some(until) = self.open_until {
            if now < until {
                return Permit::Open(until.saturating_duration_since(now));
            }
            if self.half_open_in_flight {
                return Permit::Open(Duration::from_millis(100));
            }
            self.half_open_in_flight = true;
            return Permit::Probe;
        }
        self.prune(now, routing.window);
        if self.failures.len() as u32 >= routing.failures {
            self.open_until = Some(now + routing.cooldown);
            return Permit::Open(routing.cooldown);
        }
        Permit::Call
    }

    fn is_open(&mut self, now: tokio::time::Instant, routing: &RoutingConfig) -> bool {
        if let Some(until) = self.open_until {
            return now < until || self.half_open_in_flight;
        }
        self.prune(now, routing.window);
        self.failures.len() as u32 >= routing.failures
            || self.consecutive_timeouts >= CONSECUTIVE_TIMEOUTS
    }

    fn success(&mut self, probe: bool, now: tokio::time::Instant, routing: &RoutingConfig) {
        self.consecutive_timeouts = 0;
        if probe {
            self.half_open_in_flight = false;
            self.open_until = None;
            self.failures.clear();
            return;
        }
        self.prune(now, routing.window);
    }

    /// Returns `true` when the breaker is now open.
    fn failure(
        &mut self,
        timeout: bool,
        probe: bool,
        now: tokio::time::Instant,
        routing: &RoutingConfig,
    ) -> bool {
        if probe {
            self.half_open_in_flight = false;
        }
        if timeout {
            self.consecutive_timeouts = self.consecutive_timeouts.saturating_add(1);
        } else {
            self.consecutive_timeouts = 0;
        }
        self.failures.push(now);
        self.prune(now, routing.window);
        let opened = self.failures.len() as u32 >= routing.failures
            || self.consecutive_timeouts >= CONSECUTIVE_TIMEOUTS;
        if opened || self.open_until.is_some() {
            self.open_until = Some(now + routing.cooldown);
            return true;
        }
        false
    }

    fn force_open(&mut self, now: tokio::time::Instant, cooldown: Duration) {
        self.open_until = Some(now + cooldown);
        self.half_open_in_flight = false;
        self.failures.clear();
        self.consecutive_timeouts = 0;
    }

    fn neutral(&mut self, probe: bool) {
        self.consecutive_timeouts = 0;
        if probe {
            self.half_open_in_flight = false;
        }
    }

    fn health(
        &mut self,
        now: tokio::time::Instant,
        now_ms: u64,
        routing: &RoutingConfig,
    ) -> Option<ModelHealth> {
        self.prune(now, routing.window);
        if let Some(until) = self.open_until {
            let retry_ms = if now < until {
                now_ms.saturating_add(elapsed_ms(until.saturating_duration_since(now)))
            } else {
                now_ms
            };
            return Some(ModelHealth {
                state: HealthState::Open,
                retry_at_ms: Some(SafeU64::saturating(retry_ms)),
            });
        }
        if !self.failures.is_empty() || self.consecutive_timeouts > 0 {
            return Some(ModelHealth {
                state: HealthState::Degraded,
                retry_at_ms: None,
            });
        }
        Some(ModelHealth {
            state: HealthState::Healthy,
            retry_at_ms: None,
        })
    }

    fn prune(&mut self, now: tokio::time::Instant, window: Duration) {
        while let Some(first) = self.failures.first() {
            if now.saturating_duration_since(*first) > window {
                self.failures.remove(0);
            } else {
                break;
            }
        }
    }
}

fn estimate_input_tokens(req: &ModelRequest) -> u64 {
    let mut bytes = req.system.len();
    for message in &req.messages {
        for part in &message.parts {
            bytes += match part {
                crate::types::Part::Text(text) => text.len(),
                crate::types::Part::Reasoning { text, .. } => text.len(),
                crate::types::Part::ToolCall { arguments_json, .. } => arguments_json.len(),
                crate::types::Part::ToolResult { content, .. } => content.len(),
                crate::types::Part::Image { .. } => 1024,
            };
        }
    }
    for tool in &req.tools {
        bytes = bytes
            .saturating_add(tool.name.len())
            .saturating_add(tool.description.len())
            .saturating_add(tool.parameters.to_string().len());
    }
    (bytes / 4).max(1) as u64
}

fn auto_input_from_request(req: &ModelRequest) -> AutoResolveInput {
    let user_prompt = req
        .messages
        .iter()
        .rev()
        .find(|message| message.role == Role::User)
        .map(|message| {
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default();
    let context_summary = req.system.chars().take(2_000).collect();
    AutoResolveInput {
        user_prompt,
        context_summary,
        has_tools: !req.tools.is_empty(),
        estimated_tokens: estimate_input_tokens(req),
    }
}

fn is_ollama_loading_for_protocol(protocol: Protocol, error: &GatewayError) -> bool {
    protocol == Protocol::Ollama
        && matches!(
            error,
            GatewayError::Overloaded { .. } | GatewayError::Server { status: 500 }
        )
}

#[cfg(test)]
fn is_ollama_loading(provider: &Provider, error: &GatewayError) -> bool {
    is_ollama_loading_for_protocol(provider.protocol, error)
}

/// Ollama answers 500 while loading a model; expose it as the overloaded class
/// so retry and UI copy match the design.
fn normalize_ollama_error_for_protocol(protocol: Protocol, error: GatewayError) -> GatewayError {
    if protocol == Protocol::Ollama && matches!(error, GatewayError::Server { status: 500 }) {
        GatewayError::Overloaded { retry_after: None }
    } else {
        error
    }
}

/// Returns `true` when an upstream error indicates the tried protocol/endpoint
/// is not supported by this provider (so a multi-protocol provider should fall
/// back to its next enabled protocol).
fn is_protocol_unsupported_error(error: &GatewayError) -> bool {
    match error {
        GatewayError::Client { status, body } => {
            if matches!(*status, 404 | 405 | 501) {
                return true;
            }
            if *status == 400 {
                let lower = body.to_ascii_lowercase();
                return lower.contains("unsupported")
                    || lower.contains("not supported")
                    || lower.contains("does not support")
                    || lower.contains("unknown endpoint")
                    || lower.contains("invalid endpoint")
                    || lower.contains("wrong endpoint")
                    || lower.contains("not available on this endpoint")
                    || lower.contains("unknown url")
                    || lower.contains("model not found")
                    || lower.contains("use the responses api")
                    || lower.contains("use /v1/responses")
                    || lower.contains("use /v1/messages")
                    || lower.contains("use /v1/chat/completions")
                    || lower.contains("only supported in v1/responses")
                    || lower.contains("not a chat model");
            }
            false
        }
        GatewayError::Server { status: 501 } => true,
        _ => false,
    }
}

/// Stable conversation identifier for OpenCode's `x-opencode-session` header.
/// Uses the host session ID when available; otherwise hashes the first user
/// message (or call ID) so every turn of a conversation stays sticky.
fn opencode_session_id(meta: &CallMeta, req: &ModelRequest) -> String {
    if let Some(session_id) = &meta.session_id {
        let trimmed = session_id.as_str().trim();
        if !trimmed.is_empty() {
            return format!("wa-{trimmed}");
        }
    }
    let first_user = req
        .messages
        .iter()
        .find(|message| message.role == Role::User)
        .map(|message| {
            message
                .parts
                .iter()
                .filter_map(|part| match part {
                    Part::Text(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .filter(|text| !text.is_empty());
    let seed = first_user.as_deref().unwrap_or(req.call_id.as_str());
    let (h1, h2) = fnv1a_128(seed.as_bytes());
    format!("wa-{h1:016x}{h2:016x}")
}

fn fnv1a_128(bytes: &[u8]) -> (u64, u64) {
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut a: u64 = 0xcbf2_9ce4_8422_2325;
    let mut b: u64 = 0xaf63_dc4c_8601_ec8c;
    for (idx, &byte) in bytes.iter().enumerate() {
        a ^= u64::from(byte);
        a = a.wrapping_mul(PRIME);
        b ^= u64::from(byte).wrapping_add(idx as u64);
        b = b.wrapping_mul(PRIME);
    }
    (a, b)
}

async fn send_probe(request: reqwest::RequestBuilder) -> Result<(), GatewayError> {
    let response = tokio::time::timeout(PROBE_TIMEOUT, request.send())
        .await
        .map_err(|_| GatewayError::Timeout)?
        .map_err(|error| GatewayError::from_reqwest(&error))?;
    let status = response.status().as_u16();
    if !(200..300).contains(&status) {
        let headers = response.headers().clone();
        let body = tokio::time::timeout(Duration::from_secs(2), response.text())
            .await
            .ok()
            .and_then(Result::ok)
            .unwrap_or_default();
        return Err(GatewayError::from_response(status, &headers, &body));
    }
    Ok(())
}

fn probe_error_code(error: &GatewayError) -> &'static str {
    match error {
        GatewayError::Auth => "auth",
        GatewayError::AccountQuota { .. }
        | GatewayError::RateLimited { .. }
        | GatewayError::QuotaExceeded { .. } => "rate_limited",
        GatewayError::Timeout => "timeout",
        GatewayError::Network(_) => "network",
        GatewayError::Overloaded { .. } | GatewayError::Server { .. } => "server",
        GatewayError::Client { .. }
        | GatewayError::Cancelled
        | GatewayError::BudgetExhausted { .. } => "unexpected",
    }
}

fn probe_client() -> Result<reqwest::Client, GatewayError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| GatewayError::Network(error.to_string()))
}

fn monotonic_now() -> tokio::time::Instant {
    if tokio::runtime::Handle::try_current().is_ok() {
        tokio::time::Instant::now()
    } else {
        tokio::time::Instant::from_std(Instant::now())
    }
}

fn retry_delay(error: &GatewayError, attempt: u32) -> Duration {
    match error {
        GatewayError::RateLimited { retry_after }
        | GatewayError::QuotaExceeded { retry_after, .. } => *retry_after,
        GatewayError::Overloaded {
            retry_after: Some(delay),
        } => *delay,
        _ => RETRY_DELAYS
            .get(attempt.saturating_sub(1) as usize)
            .copied()
            .unwrap_or(Duration::from_secs(45)),
    }
}

fn retry_delay_with_budget(
    error: &GatewayError,
    attempt: u32,
    base: Duration,
    cap: Duration,
) -> Duration {
    match error {
        GatewayError::RateLimited { retry_after }
        | GatewayError::QuotaExceeded { retry_after, .. } => *retry_after,
        GatewayError::Overloaded {
            retry_after: Some(delay),
        } => *delay,
        _ => exponential_full_jitter(base, cap, attempt),
    }
}

fn exponential_full_jitter(base: Duration, cap: Duration, attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(30);
    let ceiling_ns = base
        .as_nanos()
        .saturating_mul(1u128 << shift)
        .min(cap.as_nanos())
        .min(u128::from(u64::MAX));
    if ceiling_ns == 0 {
        return Duration::ZERO;
    }
    let jitter_ns = u128::from(random_u64()) % ceiling_ns.saturating_add(1);
    Duration::from_nanos(u64::try_from(jitter_ns).unwrap_or(u64::MAX))
}

fn random_u64() -> u64 {
    let mut bytes = [0u8; 8];
    if getrandom::fill(&mut bytes).is_ok() {
        u64::from_le_bytes(bytes)
    } else {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        (nanos as u64) ^ ((nanos >> 64) as u64)
    }
}

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

fn elapsed_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Trần ứng viên suy ra: nới tới `max_derived` khi danh sách có từ 3 provider
/// khác nhau trở lên, còn lại giữ trần 8 để không kéo dài chuỗi cùng provider.
fn derived_candidate_limit(references: &[ModelRef], max_derived: usize) -> usize {
    let mut providers: Vec<&ProviderId> = Vec::new();
    for reference in references {
        if !providers.contains(&&reference.provider_id) {
            providers.push(&reference.provider_id);
        }
    }
    if providers.len() >= EXTENDED_DERIVED_MIN_PROVIDERS {
        max_derived
    } else {
        max_derived.min(MULTI_PROVIDER_DERIVED_LIMIT)
    }
}

/// Trộn round-robin các model giữa các provider: mỗi vòng lấy một model của
/// từng provider theo thứ tự nhóm, giữ nguyên thứ tự trong từng provider.
fn interleave_by_provider(groups: &[(ProviderId, Vec<ModelRef>)]) -> Vec<ModelRef> {
    let mut result = Vec::new();
    let mut index = 0usize;
    loop {
        let mut pushed = false;
        for (_, models) in groups {
            if let Some(model) = models.get(index) {
                result.push(model.clone());
                pushed = true;
            }
        }
        if !pushed {
            break;
        }
        index += 1;
    }
    result
}

/// Ứng viên cùng tầng đã chọn cho quality guard: giữ ưu tiên free/local như
/// `TierPools::pick`; nếu tầng đó có dưới 2 model thì nối thêm tầng kế tiến
/// lên, tối đa 4 model.
fn auto_fallback_models(
    pools: &TierPools,
    chosen: &ModelRef,
    tier: ModelTier,
    free_first: bool,
) -> Vec<ModelRef> {
    let mut result = Vec::new();
    let append = |pool_tier: ModelTier, result: &mut Vec<ModelRef>| {
        let mut models: Vec<&EligibleModel> = pools.for_tier(pool_tier).iter().collect();
        if free_first {
            models.sort_by_key(|model| !(model.free || model.local));
        }
        for model in models {
            if result.len() >= MAX_AUTO_FALLBACK_MODELS {
                break;
            }
            if &model.reference == chosen || result.contains(&model.reference) {
                continue;
            }
            result.push(model.reference.clone());
        }
    };
    append(tier, &mut result);
    if pools.for_tier(tier).len() < 2 {
        let next_tiers: &[ModelTier] = match tier {
            ModelTier::Light => &[ModelTier::Standard, ModelTier::Strong],
            ModelTier::Standard => &[ModelTier::Strong],
            ModelTier::Strong => &[],
        };
        for next in next_tiers {
            append(*next, &mut result);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier, Mutex};

    use super::*;

    fn failure_until_open(
        breaker: &mut Breaker,
        routing: &RoutingConfig,
        now: tokio::time::Instant,
    ) {
        for _ in 0..routing.failures {
            breaker.failure(false, false, now, routing);
        }
    }

    #[test]
    fn gateway_policy_defaults_match_p1_values() {
        let policy = GatewayPolicy::default();
        assert_eq!(policy.auth_quarantine_cooldown, Duration::from_secs(300));
        assert_eq!(policy.quota_quarantine_cooldown, Duration::from_secs(60));
        assert_eq!(policy.max_derived_candidates, 12);
        assert_eq!(policy.all_blocked_wait, Duration::from_secs(2));
        assert!(policy.adaptive_pacing);
        assert_eq!(policy.pacing_interval, Duration::from_millis(50));
        assert_eq!(policy.max_inflight_per_provider, 4);
        assert!(policy.quality_guard);
    }

    #[test]
    fn gateway_config_records_custom_policy_and_clamps_invalid_values() {
        let config = GatewayConfig::new("catalog.json", Profile::Dev);
        assert_eq!(config.policy, GatewayPolicy::default());
        let custom = GatewayPolicy {
            auth_quarantine_cooldown: Duration::from_secs(5),
            max_derived_candidates: 0,
            ..GatewayPolicy::default()
        };
        let config = config.with_policy(custom);
        assert_eq!(
            config.policy.auth_quarantine_cooldown,
            Duration::from_secs(5)
        );
        assert_eq!(config.policy.max_derived_candidates, 1);
    }

    #[test]
    fn breaker_opens_after_five_failures_in_the_window() {
        let routing = RoutingConfig::default();
        let now = monotonic_now();
        let mut breaker = Breaker::default();
        failure_until_open(&mut breaker, &routing, now);
        assert!(matches!(breaker.acquire(now, &routing), Permit::Open(_)));
    }

    #[test]
    fn three_consecutive_timeouts_open_and_a_server_error_resets_the_streak() {
        let routing = RoutingConfig {
            failures: 100,
            ..RoutingConfig::default()
        };
        let now = monotonic_now();
        let mut breaker = Breaker::default();
        breaker.failure(true, false, now, &routing);
        breaker.failure(true, false, now, &routing);
        breaker.failure(false, false, now, &routing);
        assert!(!breaker.failure(true, false, now, &routing));
        assert!(!breaker.failure(true, false, now, &routing));
        assert!(
            breaker.failure(true, false, now, &routing),
            "the third timeout opens"
        );
        let later = now + routing.cooldown + Duration::from_secs(1);
        assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
    }

    #[test]
    fn half_open_allows_exactly_one_concurrent_probe() {
        let routing = RoutingConfig::default();
        let now = monotonic_now();
        let mut breaker = Breaker::default();
        failure_until_open(&mut breaker, &routing, now);
        let breaker = Arc::new(Mutex::new(breaker));
        let later = now + routing.cooldown + Duration::from_secs(1);
        let barrier = Arc::new(Barrier::new(2));
        let mut handles = Vec::new();
        for _ in 0..2 {
            let breaker = Arc::clone(&breaker);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let mut breaker = breaker.lock().unwrap();
                matches!(
                    breaker.acquire(later, &RoutingConfig::default()),
                    Permit::Probe
                )
            }));
        }
        let probes = handles
            .into_iter()
            .filter_map(|handle| handle.join().ok())
            .filter(|probe| *probe)
            .count();
        assert_eq!(probes, 1);
    }

    #[test]
    fn health_reports_degraded_then_open_with_retry_time() {
        let routing = RoutingConfig::default();
        let now = monotonic_now();
        let mut breaker = Breaker::default();
        breaker.failure(false, false, now, &routing);
        let degraded = breaker.health(now, 1_000, &routing).unwrap();
        assert_eq!(degraded.state, HealthState::Degraded);
        failure_until_open(&mut breaker, &routing, now);
        let open = breaker.health(now, 1_000, &routing).unwrap();
        assert_eq!(open.state, HealthState::Open);
        assert!(open.retry_at_ms.unwrap().get() > 1_000);
    }

    #[test]
    fn ollama_loading_errors_do_not_count_as_provider_failures() {
        let provider = Provider::builtins()
            .into_iter()
            .find(|provider| provider.id.as_str() == "ollama")
            .expect("ollama");
        assert!(is_ollama_loading(
            &provider,
            &GatewayError::Server { status: 500 }
        ));
        assert!(is_ollama_loading(
            &provider,
            &GatewayError::Overloaded { retry_after: None }
        ));
        assert!(!is_ollama_loading(&provider, &GatewayError::Timeout));
    }

    #[test]
    fn only_text_tool_call_and_finish_block_mid_stream_failover() {
        let reference = ModelRef {
            provider_id: ProviderId::from("p"),
            model_id: ModelId::from("m"),
        };
        for allowed in [
            ModelEvent::Rerouted {
                from: reference.clone(),
                to: reference.clone(),
                cause: RerouteCause::Failover,
            },
            ModelEvent::Started {
                provider_request_id: Some("r".to_string()),
                model_actual: Some("m".to_string()),
            },
            ModelEvent::ReasoningDelta {
                text: "think".to_string(),
                signature: None,
            },
            ModelEvent::Usage(Usage::default()),
            ModelEvent::TextDelta(String::new()),
        ] {
            assert!(!event_blocks_failover(&allowed), "{allowed:?}");
        }
        for blocked in [
            ModelEvent::TextDelta("hi".to_string()),
            ModelEvent::ToolCallStart {
                index: 0,
                id: "c".to_string(),
                name: "read_file".to_string(),
            },
            ModelEvent::ToolCallArgsDelta {
                index: 0,
                delta: "{}".to_string(),
            },
            ModelEvent::Finish {
                reason: crate::types::FinishReason::Stop,
            },
        ] {
            assert!(event_blocks_failover(&blocked), "{blocked:?}");
        }
    }

    #[test]
    fn request_tokens_are_estimated_from_content() {
        let request = crate::types::ModelRequest {
            call_id: CallId::new("c"),
            model: ModelRef {
                provider_id: ProviderId::from("p"),
                model_id: ModelId::from("m"),
            },
            system: "x".repeat(40),
            messages: Vec::new(),
            tools: Vec::new(),
            tool_choice: crate::types::ToolChoice::Auto,
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: None,
            stop: Vec::new(),
            background: false,
            spend_scope: None,
            budget_exemptions: Vec::new(),
        };
        assert_eq!(estimate_input_tokens(&request), 10);
    }

    #[test]
    fn retry_delay_with_budget_honours_quota_exceeded_retry_after() {
        let error = GatewayError::QuotaExceeded {
            retry_after: Duration::from_secs(42),
            detail: Box::new(crate::ratelimit::RateLimitNotice::default()),
        };
        assert_eq!(
            retry_delay_with_budget(
                &error,
                1,
                Duration::from_millis(10),
                Duration::from_millis(20)
            ),
            Duration::from_secs(42)
        );
    }

    #[test]
    fn stale_completion_does_not_clear_half_open_probe_flag() {
        let routing = RoutingConfig::default();
        let now = monotonic_now();
        let mut breaker = Breaker::default();
        failure_until_open(&mut breaker, &routing, now);
        let later = now + routing.cooldown + Duration::from_secs(1);
        assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
        // A stale completion that does not hold the probe must not admit a
        // second concurrent probe.
        breaker.success(false, later, &routing);
        assert!(matches!(breaker.acquire(later, &routing), Permit::Open(_)));
        breaker.failure(false, false, later, &routing);
        assert!(matches!(breaker.acquire(later, &routing), Permit::Open(_)));
        breaker.success(true, later, &routing);
        assert!(matches!(breaker.acquire(later, &routing), Permit::Call));
    }

    fn test_model_ref(provider: &str, model: &str) -> ModelRef {
        ModelRef {
            provider_id: ProviderId::from(provider),
            model_id: ModelId::from(model),
        }
    }

    #[test]
    fn interleave_by_provider_round_robins_across_providers() {
        let group = |provider: &str, models: &[&str]| {
            (
                ProviderId::from(provider),
                models
                    .iter()
                    .map(|model| test_model_ref(provider, model))
                    .collect::<Vec<_>>(),
            )
        };
        let three = interleave_by_provider(&[
            group("p1", &["a1", "a2", "a3"]),
            group("p2", &["b1", "b2"]),
            group("p3", &["c1", "c2"]),
        ]);
        let names: Vec<(&str, &str)> = three
            .iter()
            .map(|model| (model.provider_id.as_str(), model.model_id.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("p1", "a1"),
                ("p2", "b1"),
                ("p3", "c1"),
                ("p1", "a2"),
                ("p2", "b2"),
                ("p3", "c2"),
                ("p1", "a3"),
            ]
        );
        let one = interleave_by_provider(&[group("p1", &["a1", "a2"])]);
        assert_eq!(
            one.iter()
                .map(|model| model.model_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a1", "a2"]
        );
        let two = interleave_by_provider(&[group("p1", &["a1", "a2"]), group("p2", &["b1"])]);
        assert_eq!(
            two.iter()
                .map(|model| model.model_id.as_str())
                .collect::<Vec<_>>(),
            vec!["a1", "b1", "a2"]
        );
    }

    #[test]
    fn derived_candidate_limit_extends_only_with_three_or_more_providers() {
        let two_providers: Vec<ModelRef> = (0..10)
            .map(|index| {
                test_model_ref(
                    if index % 2 == 0 { "p1" } else { "p2" },
                    &format!("m{index}"),
                )
            })
            .collect();
        let three_providers: Vec<ModelRef> = (0..10)
            .map(|index| {
                let provider = match index % 3 {
                    0 => "p1",
                    1 => "p2",
                    _ => "p3",
                };
                test_model_ref(provider, &format!("m{index}"))
            })
            .collect();
        assert_eq!(derived_candidate_limit(&two_providers, 12), 8);
        assert_eq!(derived_candidate_limit(&three_providers, 12), 12);
        assert_eq!(derived_candidate_limit(&two_providers, 6), 6);
        assert_eq!(derived_candidate_limit(&three_providers, 6), 6);
        assert_eq!(derived_candidate_limit(&[], 12), 8);
    }

    #[test]
    fn auto_fallback_models_keep_same_tier_then_next_tier_capped_at_four() {
        let eligible = |model: &str, free: bool| EligibleModel {
            reference: test_model_ref("p", model),
            protocol: Protocol::OpenaiChat,
            free,
            local: false,
        };
        let pools = TierPools {
            light: vec![
                eligible("chosen", true),
                eligible("l2", true),
                eligible("l3", false),
                eligible("l4", false),
                eligible("l5", false),
            ],
            standard: vec![eligible("s1", true)],
            strong: vec![eligible("st1", true)],
        };
        let fallbacks = auto_fallback_models(
            &pools,
            &test_model_ref("p", "chosen"),
            ModelTier::Light,
            true,
        );
        assert_eq!(
            fallbacks
                .iter()
                .map(|model| model.model_id.as_str())
                .collect::<Vec<_>>(),
            vec!["l2", "l3", "l4", "l5"]
        );

        let sparse = TierPools {
            light: vec![eligible("chosen", true)],
            standard: vec![eligible("s1", true)],
            strong: vec![eligible("st1", true)],
        };
        let fallbacks = auto_fallback_models(
            &sparse,
            &test_model_ref("p", "chosen"),
            ModelTier::Light,
            true,
        );
        assert_eq!(
            fallbacks
                .iter()
                .map(|model| model.model_id.as_str())
                .collect::<Vec<_>>(),
            vec!["s1", "st1"]
        );
    }
}
