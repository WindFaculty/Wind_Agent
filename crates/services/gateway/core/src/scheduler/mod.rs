//! Call scheduling: provider resolution, credentials, retries before the first
//! byte, failover (including mid-stream when no text/tool delta has been
//! emitted yet), the `provider::model` circuit breaker, USD budgets and usage
//! accounting (DES-G4-023..025).
//!
//! Module layout: `call` (vòng chọn ứng viên/retry), `attempt` (thử protocol,
//! retry trong một ứng viên), `candidates` (failover/derived chain, auto),
//! `health` (breaker, quarantine, probe), `policy` (`GatewayPolicy`,
//! `GatewayConfig`), `usage` (usage attribution, budget, tiện ích thời gian).

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::Stream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::{
    AuthKind, AutoModelSettings, Budget, BudgetStatus, DecisionBackend, DecisionBackendRef,
    HealthState, ModelHealth, ModelPrice, ModelRateLimitConfig, ModelTier, Protocol,
    RoutingSettings,
};
use windagent_gateway_api::{OllamaStatusResult, ProvidersTestResult};
use windagent_model_routing::Config as AutoRoutingConfig;
use windagent_redaction::register_secret;
use windagent_types::Profile;
use windagent_types::{CallId, ModelId, ModelRef, ProviderId, SafeU64};
use zeroize::Zeroizing;

use crate::adapters::{self, StreamTimeouts};
use crate::auto::{
    DEFAULT_AUTO_DEADLINE_MS, EligibleModel, TierPools, default_classifier, resolve_with_classifier,
};
use crate::budget::{
    BudgetLedger, MemoryBudgetLedger, OPENROUTER_MODELS_URL, OpenRouterPriceCache, Price,
    PriceTable, Reservation, budget_applies, budget_denied, budget_statuses, format_usd,
    parse_usd_micros, period_key,
};
use crate::catalog::{
    CatalogError, CatalogModel, ModelCatalog, ModelCatalogEntry, ResolvedModel,
    fetch_remote_models_for_protocol, is_free_model_hint, is_non_chat_model_name,
    ollama_model_kind, remote_from_ollama,
};
use crate::codex;
use crate::credentials::{CredentialSource, PlatformCredentials};
use crate::decision::{DecisionClient, HttpDecisionClient};
use crate::error::GatewayError;
use crate::ollama::{
    self, OLLAMA_PROVIDER_ID, OllamaDiscoveryCache, OllamaPullProgress, effective_num_ctx,
    is_decision_model_name, same_ollama_model,
};
use crate::providers::{CODEX_PROVIDER_ID, DEFAULT_IDLE_TIMEOUT, OllamaModelInfo, Provider};
use crate::ratelimit::RateLimitTracker;
use crate::types::{
    AutoResolution, AutoResolveInput, CallMeta, ModelEvent, ModelGateway, ModelRequest, Part,
    RerouteCause, Role, SpendScope, Usage,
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
    /// Last known Codex sign-in result, also while a fresh check holds
    /// `codex_status`; `None` until the first check.
    codex_connected: RwLock<Option<bool>>,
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
    counters: DiagnosticCounters,
    diagnostic_events: Mutex<VecDeque<DiagnosticEvent>>,
    event_sink: Option<Arc<dyn DiagnosticEventSink>>,
    started: Instant,
    /// Semaphore giới hạn số request đồng thời tới mỗi provider (policy).
    provider_limits: Mutex<HashMap<ProviderId, Arc<Semaphore>>>,
    /// Số call đang chạy trên mỗi provider (pacing chỉ áp khi có đồng thời).
    provider_active: Arc<Mutex<HashMap<ProviderId, usize>>>,
    /// Mốc thời gian sớm nhất cho lần gọi kế tiếp của mỗi provider (pacing).
    pacing_next: Mutex<HashMap<ProviderId, tokio::time::Instant>>,
    /// Index suy ra từ catalog (`derived_failover_references`), dựng lại khi
    /// generation của catalog đổi hoặc epoch bị invalidate.
    derived_index: RwLock<Option<Arc<DerivedCatalogIndex>>>,
    derived_index_epoch: AtomicU64,
    learned_protocols: Mutex<HashMap<(ProviderId, ModelId), Protocol>>,
    rate_limits: RateLimitTracker,
    routing: RwLock<RoutingConfig>,
    auto_model: RwLock<Option<AutoModelSettings>>,
    /// New automatic-model routing config (`model.auto.*`); `None` keeps the
    /// legacy classifier + tiers path.
    auto_routing: RwLock<Option<AutoRoutingConfig>>,
    /// Providers switched off in settings; every provider is on when empty.
    disabled_providers: RwLock<HashSet<ProviderId>>,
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
    policy: RwLock<GatewayPolicy>,
}

impl Inner {
    pub(super) fn policy(&self) -> GatewayPolicy {
        self.policy
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }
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
                codex_connected: RwLock::new(None),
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
                counters: DiagnosticCounters::default(),
                diagnostic_events: Mutex::new(VecDeque::new()),
                event_sink: config.event_sink,
                started: Instant::now(),
                provider_limits: Mutex::new(HashMap::new()),
                provider_active: Arc::new(Mutex::new(HashMap::new())),
                pacing_next: Mutex::new(HashMap::new()),
                derived_index: RwLock::new(None),
                derived_index_epoch: AtomicU64::new(0),
                learned_protocols: Mutex::new(HashMap::new()),
                rate_limits: RateLimitTracker::new(config.rate_limits_path),
                routing: RwLock::new(routing),
                auto_model: RwLock::new(config.auto_model),
                auto_routing: RwLock::new(config.auto_routing),
                disabled_providers: RwLock::new(HashSet::new()),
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
                policy: RwLock::new(config.policy.validated()),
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
                codex_connected: RwLock::new(None),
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
                counters: DiagnosticCounters::default(),
                diagnostic_events: Mutex::new(VecDeque::new()),
                event_sink: None,
                started: Instant::now(),
                provider_limits: Mutex::new(HashMap::new()),
                provider_active: Arc::new(Mutex::new(HashMap::new())),
                pacing_next: Mutex::new(HashMap::new()),
                derived_index: RwLock::new(None),
                derived_index_epoch: AtomicU64::new(0),
                learned_protocols: Mutex::new(HashMap::new()),
                rate_limits: RateLimitTracker::new(None),
                routing: RwLock::new(RoutingConfig::default()),
                auto_model: RwLock::new(None),
                auto_routing: RwLock::new(None),
                disabled_providers: RwLock::new(HashSet::new()),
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
                policy: RwLock::new(GatewayPolicy::default()),
            }),
        }
    }

    /// Thêm hoặc cập nhật một model vào catalog đang chạy (dùng cho `session/set_model` trong guest).
    pub fn upsert_model(&self, model: CatalogModel) -> Result<(), CatalogError> {
        let result = self
            .inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .upsert_model(model);
        self.inner.invalidate_derived_cache();
        result
    }

    /// Xoá cache chỉ mục catalog suy ra (gọi sau khi lưu/xoá khóa API).
    pub fn invalidate_catalog_cache(&self) {
        self.inner.invalidate_derived_cache();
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

    /// Hot-reloads `GatewayPolicy` at runtime (clamped via `validated()`).
    /// Resets per-provider in-flight semaphores when the concurrency cap changes
    /// so subsequent calls observe the new limit immediately.
    pub fn configure_policy(&self, policy: GatewayPolicy) {
        let next = policy.validated();
        let prev_inflight = {
            let mut slot = self
                .inner
                .policy
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let prev = slot.max_inflight_per_provider;
            *slot = next.clone();
            prev
        };
        if prev_inflight != next.max_inflight_per_provider {
            self.inner
                .provider_limits
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .clear();
        }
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

    /// Applies the new automatic-model routing config (`model.auto.*`).
    /// `None` (or a config with `enabled = false`) keeps the legacy path.
    pub fn configure_auto_routing(&self, config: Option<AutoRoutingConfig>) {
        if let Some(classifier) = config.as_ref().and_then(|cfg| cfg.classifier.as_ref())
            && classifier.backend.eq_ignore_ascii_case("ollama")
        {
            self.track_decision_model(&classifier.model);
        }
        *self
            .inner
            .auto_routing
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = config;
    }

    /// The saved automatic-model routing config, if any.
    #[must_use]
    pub fn auto_routing(&self) -> Option<AutoRoutingConfig> {
        self.inner
            .auto_routing
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    pub(crate) fn disabled_providers(&self) -> Vec<ProviderId> {
        self.inner
            .disabled_providers
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// Sets the providers switched off in settings. Empty means every provider is on.
    pub fn configure_disabled_providers(&self, providers: &[ProviderId]) {
        *self
            .inner
            .disabled_providers
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            providers.iter().cloned().collect();
        self.inner.invalidate_derived_cache();
    }

    /// `true` unless the provider was switched off in settings.
    #[must_use]
    pub fn provider_enabled(&self, provider_id: &ProviderId) -> bool {
        !self.inner.provider_disabled(provider_id)
    }

    /// `true` when the model may be called: its provider and model are on, and
    /// a paid model was opted in.
    #[must_use]
    pub fn is_model_enabled(&self, provider_id: &ProviderId, model_id: &ModelId) -> bool {
        self.provider_enabled(provider_id) && self.is_model_switched_on(provider_id, model_id)
    }

    /// The model's own switch, whatever the switch of its provider says.
    #[must_use]
    pub fn is_model_switched_on(&self, provider_id: &ProviderId, model_id: &ModelId) -> bool {
        let reference = ModelRef {
            provider_id: provider_id.clone(),
            model_id: model_id.clone(),
        };
        let lookup = self.inner.lookup_model(&reference);
        let display_name = lookup
            .resolved
            .as_ref()
            .map(|resolved| resolved.model.display_name.clone())
            .unwrap_or_default();
        let catalog_price = lookup
            .resolved
            .as_ref()
            .and_then(|resolved| resolved.model.price.clone());
        let (_price, free, local) = self.price_flags(
            provider_id,
            model_id,
            &display_name,
            lookup.protocol,
            catalog_price.as_ref(),
        );
        let auto_enabled =
            lookup.chat && (free || local || provider_id.as_str() == CODEX_PROVIDER_ID);
        !self.inner.disabled(&reference, auto_enabled)
    }

    /// Whether the model is used for conversation rather than embeddings,
    /// moderation, rerank, image/video or voice. Unknown models follow the
    /// name fallback.
    #[must_use]
    pub fn is_chat_model(&self, provider_id: &ProviderId, model_id: &ModelId) -> bool {
        self.inner
            .lookup_model(&ModelRef {
                provider_id: provider_id.clone(),
                model_id: model_id.clone(),
            })
            .chat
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

    /// Catalogue from cached data only: never waits on Ollama discovery or a
    /// Codex sign-in check. Codex rows appear only when the cached check says
    /// the account is signed in.
    #[must_use]
    pub fn list_now(&self) -> Vec<ModelCatalogEntry> {
        let mut entries = self.list();
        if self.codex_status_cached() != Some(true) {
            entries.retain(|entry| entry.provider_id.as_str() != CODEX_PROVIDER_ID);
        }
        entries
    }

    /// Last known Codex sign-in result; `None` when it was not checked yet.
    /// Stays on the previous answer while a fresh check is in flight.
    #[must_use]
    pub fn codex_status_cached(&self) -> Option<bool> {
        *self
            .inner
            .codex_connected
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `true` when the Ollama discovery cache is empty or older than its TTL.
    #[must_use]
    pub fn ollama_discovery_stale(&self) -> bool {
        !self.inner.ollama_cache.is_fresh(Instant::now())
    }

    pub(crate) fn ollama_fresh_until_ms(&self) -> Option<u64> {
        self.inner
            .ollama_cache
            .fresh_for(Instant::now())
            .map(|remaining| unix_ms().saturating_add(remaining.as_millis() as u64))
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
        *self
            .inner
            .codex_connected
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(connected);
        connected
    }

    pub async fn codex_login(
        &self,
        open: &(dyn Fn(&str) -> Result<(), String> + Send + Sync),
    ) -> Result<(), &'static str> {
        self.codex_login_with(&|url| Box::pin(std::future::ready(open(&url))))
            .await
    }

    pub(crate) async fn codex_login_with(
        &self,
        open: &(
             dyn Fn(String) -> windagent_gateway_api::BoxFuture<'static, Result<(), String>>
                 + Send
                 + Sync
         ),
    ) -> Result<(), &'static str> {
        let _guard = self
            .inner
            .codex_change
            .try_lock()
            .map_err(|_| "codex_busy")?;
        codex::login(&self.inner.codex_home, open).await?;
        *self.inner.codex_status.lock().await = Some((Instant::now(), true));
        *self
            .inner
            .codex_connected
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(true);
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
        *self
            .inner
            .codex_connected
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(false);
        self.clear_provider_quarantine(&ProviderId::from(CODEX_PROVIDER_ID));
        self.replace_codex(vec![])?;
        Ok(())
    }

    fn replace_codex(&self, models: Vec<CatalogModel>) -> Result<usize, CatalogError> {
        let result = self
            .inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .replace_codex(models);
        self.inner.invalidate_derived_cache();
        result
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
    /// `configured`, or Ollama `nimble:9b-q4_K_M` when `/api/tags`
    /// lists it, else an actionable Vietnamese error telling the main agent to
    /// use the step-by-step browser tools. Unloads any other resident Ollama
    /// decision model (such as the auto-model classifier) before returning an
    /// Ollama client.
    pub async fn resolve_browser_decision(
        &self,
        configured: Option<&DecisionBackendRef>,
    ) -> Result<Arc<dyn DecisionClient>, String> {
        if let Some(override_backend) = &self.inner.decision_backend_override {
            return Ok(Arc::clone(override_backend));
        }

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
        if driver.backend == DecisionBackend::Ollama {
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
        }
        self.browser_decision_client(&driver)
    }

    pub(crate) fn browser_decision_client(
        &self,
        driver: &DecisionBackendRef,
    ) -> Result<Arc<dyn DecisionClient>, String> {
        if let Some(override_backend) = &self.inner.decision_backend_override {
            return Ok(Arc::clone(override_backend));
        }
        if self.inner.decision_disabled(driver) {
            return Err("Model điều khiển trình duyệt đã tắt.".to_string());
        }
        match driver.backend {
            DecisionBackend::Ollama => {
                let (_, base_url) = self.inner.ollama_client().ok_or_else(|| {
                    "Provider Ollama chưa được cấu hình; hãy sử dụng các tool trình duyệt từng bước.".to_string()
                })?;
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
        if self.inner.allow_insecure_http {
            catalog.upsert_provider_unchecked(provider)?;
        } else {
            catalog.upsert_provider(provider)?;
        }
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
        self.inner.invalidate_derived_cache();
        let removed = self
            .inner
            .provider_breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(provider_id)
            .is_some();
        if removed {
            DiagnosticCounters::bump(&self.inner.counters.provider_quarantine_clears_total);
            self.inner.push_event(
                "quarantine_clear",
                Some(provider_id),
                None,
                "đã xóa cách ly provider",
            );
        }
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
        self.inner.invalidate_derived_cache();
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

mod attempt;
mod auto_routing;
mod call;
mod candidates;
mod diagnostics;
mod health;
mod policy;
mod usage;

#[cfg(test)]
mod tests;

pub use diagnostics::{
    DiagnosticEvent, DiagnosticEventSink, GatewayCounters, GatewayDiagnostics,
    GatewayPolicySnapshot, ModelBreakerSnapshot, ProviderQuarantineSnapshot, RateLimitSnapshot,
};
pub use policy::{GatewayConfig, GatewayPolicy};
pub use usage::{NoopUsageSink, UsageRecord, UsageSink};

use self::attempt::is_protocol_unsupported_error;
use self::call::{ChannelStream, PullGuard};
use self::candidates::DerivedCatalogIndex;
use self::diagnostics::DiagnosticCounters;
use self::health::{Breaker, ProviderQuarantine, monotonic_now, probe_client, probe_error_code};
use self::usage::{elapsed_ms, unix_ms};
