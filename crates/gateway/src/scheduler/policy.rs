//! Policy và cấu hình gateway: `GatewayPolicy` có kiểu và `GatewayConfig`.

use super::*;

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
    /// New automatic-model routing config (`model.auto.*`).
    pub auto_routing: Option<AutoRoutingConfig>,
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
    /// Optional structured diagnostic event sink (`gw.*`) for host logging.
    pub event_sink: Option<Arc<dyn DiagnosticEventSink>>,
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
            auto_routing: None,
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
            event_sink: None,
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
    pub fn with_event_sink(mut self, sink: Arc<dyn DiagnosticEventSink>) -> Self {
        self.event_sink = Some(sink);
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
    pub fn with_auto_routing(mut self, auto_routing: Option<AutoRoutingConfig>) -> Self {
        self.auto_routing = auto_routing;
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
