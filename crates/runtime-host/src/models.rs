//! Everything that reaches a model: gateway, credentials, usage of calls and
//! the outcome of provider tests.

pub(crate) mod ops;

use std::collections::{HashMap, VecDeque};
use std::io;
use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use windagent_gateway::{
    AutoRoutingConfig, CODEX_PROVIDER_ID, Gateway, GatewayConfig, GatewayPolicy, LoopbackGateway,
    MemoryCredentials, Provider,
    catalog::ModelCatalogEntry,
    credentials::CredentialSource,
    providers::is_secure_base_url,
    scheduler::UsageSink,
    search::{BrowserSearchBackend, SearchClient, SearchClientConfig},
};
use windagent_gateway_api::{
    ApiCallLogEntry, ApiCallSource, AuthKind, CatalogChanged, ProvidersTestResult,
};
use windagent_redaction::register_secret;
use windagent_session_api::log::{ModelCallAttempt, ModelCallCaller};
use windagent_session_store::index::ModelCallRow;
use windagent_setting_api::HostSettings;
use windagent_types::{CallId, ErrorCode, ModelRef, ProviderId, SafeU64, SessionId};

use crate::base::Base;
use crate::base::settings::save_settings;

const MAX_RECENT_API_CALLS: usize = 500;

/// Default first-byte timeout for interactive host model calls (headers + first
/// stream chunk combined) so a stalled endpoint does not hang for 200+ seconds.
const DEFAULT_HOST_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(35);

/// Per-candidate attempt cap aligned with ADR-G4-002 (2 attempts before failing
/// or failing over to the next candidate).
const DEFAULT_HOST_MAX_ATTEMPTS: u32 = 2;

const ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS: &str = "WINDAGENT_GATEWAY_FIRST_BYTE_TIMEOUT_SECS";

const ENV_GATEWAY_IDLE_TIMEOUT_SECS: &str = "WINDAGENT_GATEWAY_IDLE_TIMEOUT_SECS";

const ENV_GATEWAY_RETRY_BUDGET_SECS: &str = "WINDAGENT_GATEWAY_RETRY_BUDGET_SECS";

const ENV_AGENT_STREAM_RETRY_BUDGET_SECS: &str = "WINDAGENT_AGENT_STREAM_RETRY_BUDGET_SECS";

pub struct Models {
    base: Arc<Base>,
    pub gateway: Arc<Gateway>,
    pub loopback: Arc<LoopbackGateway>,
    pub web_search: Arc<dyn windagent_gateway_api::WebSearch>,
    pub credentials: Arc<dyn CredentialSource>,
    pub test_credentials: Option<Arc<MemoryCredentials>>,
    /// `call_id → session_id`, filled from `model_call_started` notifications.
    pub usage_calls: Arc<Mutex<HashMap<CallId, SessionId>>>,
    /// In-memory ring buffer of recent provider API calls (model calls, probes,
    /// catalog refreshes and non-session calls) for real-time log inspection.
    pub recent_api_calls: Mutex<VecDeque<ApiCallLogEntry>>,
    /// Last `provider.test` result per provider, kept across restarts.
    pub provider_probes: crate::provider_probes::ProviderProbeStore,
    /// Opt-in per-step stream retry budget for agent sessions
    /// (`WINDAGENT_AGENT_STREAM_RETRY_BUDGET_SECS`).
    pub agent_stream_retry_budget: Option<Duration>,
    /// One background catalogue probe (Ollama discovery, Codex sign-in) runs at a time.
    catalog_probe_running: AtomicBool,
}

impl Deref for Models {
    type Target = Base;

    fn deref(&self) -> &Base {
        &self.base
    }
}

impl Models {
    /// Starts one background catalogue probe when cached data is stale
    /// (Ollama discovery, Codex sign-in check). When it finishes the host
    /// reports `CatalogChanged`, so `model.list` can answer from cache at once
    /// and clients still learn the new models through topic `model`.
    pub fn kick_catalog_probe(self: &Arc<Self>) {
        let ollama_stale = self.gateway.ollama_discovery_stale();
        let codex_unknown = self.gateway.codex_status_cached().is_none();
        if !ollama_stale && !codex_unknown {
            return;
        }
        if self.catalog_probe_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let models = Arc::clone(self);
        tokio::spawn(async move {
            if ollama_stale {
                let _ = models.gateway.discover_ollama(false).await;
            }
            if codex_unknown {
                let _ = models.gateway.codex_signed_in().await;
            }
            models.catalog_probe_running.store(false, Ordering::SeqCst);
            models.events.emit(CatalogChanged).await;
        });
    }

    /// `true` when the provider has what a call needs, from known state only:
    /// a key, a signed-in account, or nothing at all for a local runtime.
    pub fn has_credential(&self, provider: &Provider) -> bool {
        if provider.id.as_str() == CODEX_PROVIDER_ID {
            return self.gateway.codex_status_cached() == Some(true);
        }
        provider.auth == AuthKind::None || self.credentials.exists(&provider.id)
    }

    /// The layer below, for what must hold on to it.
    pub fn base(&self) -> &Arc<Base> {
        &self.base
    }

    /// Builds the gateway from `settings`, before any session can start.
    pub fn open(
        base: Arc<Base>,
        settings: &HostSettings,
        credentials: Arc<dyn CredentialSource>,
        test_credentials: Option<Arc<MemoryCredentials>>,
        browser_search: Arc<dyn BrowserSearchBackend>,
        usage: Arc<dyn UsageSink>,
    ) -> io::Result<Arc<Self>> {
        let ledger =
            windagent_gateway::SqliteBudgetLedger::open(&base.profile_root.budget_ledger_path())?;
        let mut gateway_config = GatewayConfig::new(
            base.profile_root.catalog_dir().join("models.user.json"),
            base.profile,
        )
        .with_ledger(ledger)
        .with_routing(settings.routing.clone())
        .with_policy(gateway_policy(settings))
        .with_event_sink(Arc::new(HostDiagnosticEventSink::new(
            base.profile_root.logs_dir().join("gateway-events.jsonl"),
        )))
        .with_auto_model(settings.auto_model.clone())
        .with_auto_routing(crate::auto_routing::load_auto_routing(
            &crate::auto_routing::auto_routing_path(&base.profile_root),
        ))
        .with_budgets(settings.budgets.clone())
        .with_price_cache_path(base.profile_root.cache_dir().join("openrouter-prices.json"))
        .with_rate_limits_path(
            base.profile_root
                .root()
                .join("usage")
                .join("rate_limits.json"),
        );
        let idle_timeout_env = read_env_duration_secs(ENV_GATEWAY_IDLE_TIMEOUT_SECS, false);
        if let Some(idle_timeout) = idle_timeout_env {
            gateway_config = gateway_config.with_idle_timeout(idle_timeout);
        }
        let default_first_byte = idle_timeout_env.map_or(DEFAULT_HOST_FIRST_BYTE_TIMEOUT, |idle| {
            DEFAULT_HOST_FIRST_BYTE_TIMEOUT.min(idle)
        });
        let first_byte_timeout = read_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, false)
            .unwrap_or(default_first_byte);
        gateway_config = gateway_config
            .with_first_byte_timeout(first_byte_timeout)
            .with_max_attempts(DEFAULT_HOST_MAX_ATTEMPTS);
        if let Some(retry_budget) = read_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, true) {
            gateway_config = gateway_config.with_retry_budget(retry_budget);
        }
        let agent_stream_retry_budget =
            read_env_duration_secs(ENV_AGENT_STREAM_RETRY_BUDGET_SECS, true);
        #[cfg(debug_assertions)]
        {
            if let Ok(base) = std::env::var("WINDAGENT_TEST_OLLAMA_BASE")
                && !base.trim().is_empty()
                && is_secure_base_url(base.trim())
            {
                gateway_config = gateway_config.with_ollama_base_url(base.trim());
            }
            if let Ok(url) = std::env::var("WINDAGENT_TEST_OPENROUTER_PRICES_URL")
                && !url.trim().is_empty()
                && is_secure_base_url(url.trim())
            {
                gateway_config = gateway_config.with_openrouter_prices_url(url.trim());
            }
            if std::env::var("WINDAGENT_TEST_DISABLE_GPU_PROBE")
                .map(|value| value == "1")
                .unwrap_or(false)
            {
                gateway_config = gateway_config.with_gpu_probe(false);
            }
        }
        let gateway = Gateway::new(gateway_config, Arc::clone(&credentials), usage)
            .map_err(|error| io::Error::other(error.to_string()))?;
        // Apply persisted exclusions and manual rate limits before any session can start.
        apply_model_selection(&gateway, settings);
        gateway.configure_rate_limits(&settings.rate_limits);
        if let Some(driver) = settings
            .browser
            .as_ref()
            .and_then(|browser| browser.driver_decision.as_ref())
            && driver.backend == windagent_gateway_api::DecisionBackend::Ollama
        {
            gateway.track_decision_model(&driver.model);
        }
        let gateway = Arc::new(gateway);
        let search_config = SearchClientConfig::default()
            .with_gemini_state_path(
                base.profile_root
                    .root()
                    .join("usage")
                    .join("gemini_search_quota.json"),
            )
            .with_browser(browser_search);
        let search_client = Arc::new(SearchClient::with_config(
            Arc::clone(&credentials),
            search_config,
        ));
        let loopback = Arc::new(LoopbackGateway::with_search(
            Arc::clone(&gateway),
            Arc::clone(&search_client),
            settings.web_search.clone(),
        ));
        let provider_probes = crate::provider_probes::ProviderProbeStore::load(
            base.profile_root.root().join("provider_probes.json"),
        );
        Ok(Arc::new(Self {
            base,
            gateway,
            loopback,
            web_search: search_client,
            credentials,
            test_credentials,
            usage_calls: Arc::new(Mutex::new(HashMap::new())),
            recent_api_calls: Mutex::new(VecDeque::new()),
            provider_probes,
            agent_stream_retry_budget,
            catalog_probe_running: AtomicBool::new(false),
        }))
    }

    pub fn record_api_call(&self, entry: ApiCallLogEntry) {
        let Ok(mut calls) = self.recent_api_calls.lock() else {
            return;
        };
        if let Some(existing) = calls.iter_mut().find(|item| item.call_id == entry.call_id) {
            *existing = entry;
            return;
        }
        calls.push_front(entry);
        while calls.len() > MAX_RECENT_API_CALLS {
            calls.pop_back();
        }
    }

    pub fn recent_api_calls_snapshot(&self) -> Vec<ApiCallLogEntry> {
        self.recent_api_calls
            .lock()
            .map(|calls| calls.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn seed_rate_limits_from_index(&self) {
        let index_path = self.profile_root.index_path();
        if !index_path.exists() {
            return;
        }
        let Ok(reader) = windagent_session_store::IndexReader::open(&index_path) else {
            return;
        };
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let day_key = windagent_gateway::pacific_day_key(now_ms);
        let day_start = windagent_gateway::pacific_day_start_ms(now_ms) as i64;
        let Ok(rows) = reader.usage_cost_rows(day_start, i64::MAX) else {
            return;
        };
        let mut by_model: HashMap<(String, String), (u64, u64)> = HashMap::new();
        for row in rows {
            let entry = by_model
                .entry((row.provider_id, row.model_id))
                .or_insert((0, 0));
            entry.0 = entry.0.saturating_add(row.calls);
            entry.1 = entry
                .1
                .saturating_add(row.input_tokens.saturating_add(row.output_tokens));
        }
        let seeded: Vec<_> = by_model
            .into_iter()
            .map(|((p, m), (calls, tokens))| {
                (
                    windagent_types::ProviderId::from(p),
                    windagent_types::ModelId::from(m),
                    calls,
                    tokens,
                )
            })
            .collect();
        self.gateway.seed_daily_rate_limit_usage(&day_key, &seeded);
    }

    /// Validates, saves (revision-guarded) and applies the automatic-model
    /// routing config (`model.auto.set`).
    pub fn save_auto_routing(
        &self,
        expected_revision: Option<u64>,
        next: AutoRoutingConfig,
    ) -> Result<AutoRoutingConfig, crate::auto_routing::AutoRoutingError> {
        let saved = crate::auto_routing::save_auto_routing(
            &crate::auto_routing::auto_routing_path(&self.profile_root),
            expected_revision,
            next,
        )?;
        self.gateway.configure_auto_routing(Some(saved.clone()));
        Ok(saved)
    }

    /// The saved automatic-model routing config, if any.
    #[must_use]
    pub fn auto_routing(&self) -> Option<AutoRoutingConfig> {
        self.gateway.auto_routing()
    }

    /// Switches one provider on or off in settings and applies it to the
    /// gateway at once. Disabled providers are skipped by auto, failover and
    /// the model catalogue, and direct calls to them fail with a clear error.
    pub async fn set_provider_enabled(
        &self,
        provider_id: &ProviderId,
        enabled: bool,
    ) -> Result<(), ErrorCode> {
        let _guard = self.settings_lock.lock().await;
        let mut next = self.settings_snapshot();
        next.disabled_providers.retain(|id| id != provider_id);
        if !enabled {
            next.disabled_providers.push(provider_id.clone());
        }
        save_settings(&self.profile_root, &next).map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = self.settings.write() {
            *slot = next.clone();
        }
        self.gateway
            .configure_disabled_providers(&next.disabled_providers);
        Ok(())
    }

    /// Changes settings under the lock, saves them and applies the model
    /// selection to the gateway (commands that only touch model switches).
    pub async fn update_model_settings(
        &self,
        change: impl FnOnce(&mut HostSettings),
    ) -> Result<HostSettings, ErrorCode> {
        let _guard = self.settings_lock.lock().await;
        let mut next = self.settings_snapshot();
        change(&mut next);
        (self.check_settings)(&next).map_err(|_| ErrorCode::InvalidParams)?;
        save_settings(&self.profile_root, &next).map_err(|_| ErrorCode::Internal)?;
        if let Ok(mut slot) = self.settings.write() {
            *slot = next.clone();
        }
        apply_model_selection(&self.gateway, &next);
        Ok(next)
    }

    /// Writes a host-level API call (provider test, catalogue refresh) into
    /// the usage ledger with `caller = system`.
    pub async fn persist_host_call(&self, entry: &ApiCallLogEntry) {
        // Waits while the index is still opening: a call made right after the
        // host starts must reach the ledger too.
        let Ok(access) = self.index.access().await else {
            return;
        };
        let _ = access.writer.insert_model_call(host_call_row(entry));
    }

    /// Stores the outcome of one `provider.test` so it survives a restart.
    pub fn record_provider_probe(
        &self,
        provider_id: &ProviderId,
        result: &ProvidersTestResult,
        error: Option<&str>,
    ) {
        let now = windagent_clock::now_ms().max(0) as u64;
        let probe = crate::provider_probes::ProviderProbe {
            provider_id: provider_id.clone(),
            ok: result.ok,
            latency_ms: result.latency_ms.unwrap_or_else(|| SafeU64::new(0)),
            tested_at_ms: SafeU64::saturating(now),
            error: error.map(str::to_string),
            error_code: result.error_code.clone(),
        };
        if let Err(failure) = self.provider_probes.record(probe) {
            self.log
                .log("provider_probe_save_failed", json!({ "error": failure }));
        }
    }

    /// Last probe result of one provider, if it was tested before.
    pub fn provider_probe(
        &self,
        provider_id: &ProviderId,
    ) -> Option<crate::provider_probes::ProviderProbe> {
        self.provider_probes.get(provider_id)
    }
}

/// Ghi sự kiện chẩn đoán gateway (`gw.*`) dạng JSONL có cấu trúc vào thư mục
/// logs của profile; xoay tệp khi vượt 2 MiB để tránh phình ổ đĩa.
struct HostDiagnosticEventSink {
    path: PathBuf,
    write_lock: std::sync::Mutex<()>,
}

impl HostDiagnosticEventSink {
    const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

    fn new(path: PathBuf) -> Self {
        Self {
            path,
            write_lock: std::sync::Mutex::new(()),
        }
    }
}

impl windagent_gateway::DiagnosticEventSink for HostDiagnosticEventSink {
    fn on_event(&self, event: &windagent_gateway::DiagnosticEvent) {
        let Ok(mut line) = serde_json::to_string(event) else {
            return;
        };
        line.push('\n');
        let _guard = self
            .write_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Ok(meta) = std::fs::metadata(&self.path)
            && meta.len() >= Self::MAX_LOG_BYTES
        {
            let rotated = self.path.with_extension("jsonl.1");
            let _ = std::fs::rename(&self.path, rotated);
        }
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            use std::io::Write;
            let _ = file.write_all(line.as_bytes());
        }
    }
}

/// Ánh xạ `HostSettings.routing.policy` sang `GatewayPolicy`; trường vắng mặt
/// giữ mặc định của gateway.
pub(crate) fn gateway_policy(settings: &HostSettings) -> GatewayPolicy {
    let Some(policy) = settings
        .routing
        .as_ref()
        .and_then(|routing| routing.policy.as_ref())
    else {
        return GatewayPolicy::default();
    };
    let defaults = GatewayPolicy::default();
    GatewayPolicy {
        auth_quarantine_cooldown: policy
            .auth_quarantine_cooldown_s
            .map_or(defaults.auth_quarantine_cooldown, |seconds| {
                Duration::from_secs(seconds.get())
            }),
        quota_quarantine_cooldown: policy
            .quota_quarantine_cooldown_s
            .map_or(defaults.quota_quarantine_cooldown, |seconds| {
                Duration::from_secs(seconds.get())
            }),
        max_derived_candidates: policy
            .max_derived_candidates
            .map_or(defaults.max_derived_candidates, |value| {
                usize::try_from(value.get()).unwrap_or(usize::MAX)
            }),
        all_blocked_wait: policy
            .all_blocked_wait_ms
            .map_or(defaults.all_blocked_wait, |millis| {
                Duration::from_millis(millis.get())
            }),
        adaptive_pacing: policy.adaptive_pacing.unwrap_or(defaults.adaptive_pacing),
        pacing_interval: policy
            .pacing_interval_ms
            .map_or(defaults.pacing_interval, |millis| {
                Duration::from_millis(millis.get())
            }),
        max_inflight_per_provider: policy
            .max_inflight_per_provider
            .map_or(defaults.max_inflight_per_provider, |value| {
                usize::try_from(value.get()).unwrap_or(usize::MAX)
            }),
        quality_guard: policy.quality_guard.unwrap_or(defaults.quality_guard),
    }
    .validated()
}

/// Applies the model selection of `settings` to the gateway: exclusions, paid
/// opt-ins (models named by other settings count as opt-in) and disabled
/// providers.
pub(crate) fn apply_model_selection(gateway: &Gateway, settings: &HostSettings) {
    let mut effective_paid = settings.enabled_paid_models.clone();
    if let Some(model) = settings
        .git_ai
        .as_ref()
        .and_then(|git_ai| git_ai.model_ref.as_ref())
        && !effective_paid.contains(model)
    {
        effective_paid.push(model.clone());
    }
    for model in [
        settings
            .look_around
            .as_ref()
            .and_then(|value| value.model.as_ref()),
        settings
            .memory
            .as_ref()
            .and_then(|value| value.upkeep.model.as_ref()),
    ]
    .into_iter()
    .flatten()
    {
        if !effective_paid.contains(model) {
            effective_paid.push(model.clone());
        }
    }
    gateway.configure_model_selection(&settings.disabled_models, &effective_paid);
    gateway.configure_disabled_providers(&settings.disabled_providers);
}

fn host_call_row(entry: &ApiCallLogEntry) -> ModelCallRow {
    let protocol = match entry.protocol {
        Some(windagent_gateway_api::Protocol::OpenaiChat) => "openai_chat",
        Some(windagent_gateway_api::Protocol::OpenaiResponses) => "openai_responses",
        Some(windagent_gateway_api::Protocol::AnthropicMessages) => "anthropic_messages",
        Some(windagent_gateway_api::Protocol::GeminiGenerateContent) => "gemini_generate_content",
        Some(windagent_gateway_api::Protocol::GeminiLive) => "gemini_live",
        Some(windagent_gateway_api::Protocol::GeminiDecisions) => "gemini_decisions",
        Some(windagent_gateway_api::Protocol::Ollama) => "ollama",
        None => "openai_chat",
    };
    let source = match entry.source {
        ApiCallSource::ExternalAgent => "external_agent",
        ApiCallSource::Probe => "probe",
        ApiCallSource::Catalog => "catalog",
        ApiCallSource::System => "system",
        ApiCallSource::Internal => "internal",
    };
    let to_i64 = |value: SafeU64| i64::try_from(value.get()).unwrap_or(i64::MAX);
    ModelCallRow {
        call_id: entry.call_id.0.clone(),
        session_id: entry
            .session_id
            .as_ref()
            .map(|id| id.0.clone())
            .unwrap_or_default(),
        turn_id: entry.turn_id.as_ref().map(|id| id.0.clone()),
        provider_id: entry.provider_id.0.clone(),
        model_id: entry.model_id.0.clone(),
        protocol: protocol.to_string(),
        started: to_i64(entry.started_ms),
        first_byte_ms: entry.first_byte_ms.map(|value| value.get()),
        ended: entry.ended_ms.map(to_i64),
        input_tokens: entry.input_tokens.map(|value| value.get()),
        output_tokens: entry.output_tokens.map(|value| value.get()),
        reasoning_tokens: entry.reasoning_tokens.map(|value| value.get()),
        cache_read_tokens: entry.cache_tokens.map(|value| value.get()),
        cache_write_tokens: None,
        error: entry.error.clone(),
        error_code: entry.error_code.clone(),
        source: source.to_string(),
        caller: Some(ModelCallCaller {
            kind: "system".to_string(),
            name: None,
        }),
        task_kind: None,
        routing: None,
        attempts: Vec::<ModelCallAttempt>::new(),
    }
}

/// Catalog helpers shared by handlers.
pub fn catalog_entry(models: &Models, reference: &ModelRef) -> Option<ModelCatalogEntry> {
    models.gateway.list().into_iter().find(|entry| {
        entry.provider_id == reference.provider_id && entry.model_id == reference.model_id
    })
}

pub fn protocol_of(
    models: &Models,
    reference: &ModelRef,
) -> Option<windagent_gateway_api::Protocol> {
    if let Some(entry) = catalog_entry(models, reference) {
        return Some(entry.protocol);
    }
    models
        .gateway
        .providers()
        .into_iter()
        .find(|provider| provider.id == reference.provider_id)
        .map(|provider| provider.protocol)
}

pub fn context_window_of(models: &Models, reference: &ModelRef) -> u64 {
    catalog_entry(models, reference)
        .and_then(|entry| entry.context_window)
        .unwrap_or(windagent_gateway::DEFAULT_CONTEXT_WINDOW)
}

/// Registers a key with the redactor right before it can appear in a request.
pub fn register_key(value: &str) {
    register_secret(value);
}

/// Parses `provider/model` from an index row.
pub fn parse_model_ref(value: &str) -> Option<ModelRef> {
    let (provider, model) = value.split_once('/')?;
    Some(ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: windagent_types::ModelId::from(model),
    })
}

/// True when a provider base URL is allowed by SEC-G3-009.
pub fn secure_base_url(base_url: &str) -> bool {
    is_secure_base_url(base_url)
}

fn parse_env_duration_secs(name: &str, raw: &str, allow_zero: bool) -> Option<Duration> {
    let trimmed = raw.trim();
    match trimmed.parse::<u64>() {
        Ok(0) if allow_zero => None,
        // Cap at 7 days: larger values overflow Instant arithmetic.
        Ok(secs) if secs > 0 && secs <= 7 * 86_400 => Some(Duration::from_secs(secs)),
        _ => {
            eprintln!(
                "windagent-runtime-host: ignoring invalid {name}={raw:?} (expected {}integer seconds)",
                if allow_zero {
                    "non-negative "
                } else {
                    "positive "
                }
            );
            None
        }
    }
}

fn read_env_duration_secs(name: &str, allow_zero: bool) -> Option<Duration> {
    match std::env::var(name) {
        Ok(raw) => parse_env_duration_secs(name, &raw, allow_zero),
        Err(std::env::VarError::NotPresent) => None,
        Err(std::env::VarError::NotUnicode(_)) => {
            eprintln!("windagent-runtime-host: ignoring non-UTF-8 {name}");
            None
        }
    }
}

pub fn test_credentials_enabled() -> bool {
    cfg!(debug_assertions)
        && std::env::var("WINDAGENT_TEST_CREDENTIALS")
            .map(|value| value == "memory")
            .unwrap_or(false)
}

pub(crate) async fn validate_model(state: &Models, reference: &ModelRef) -> Result<(), ErrorCode> {
    if reference.is_auto() {
        return Ok(());
    }
    if catalog_entry(state, reference).is_some() {
        return Ok(());
    }
    if reference.provider_id.as_str() == windagent_gateway::ollama::OLLAMA_PROVIDER_ID {
        let found = state.gateway.list_async().await.into_iter().any(|entry| {
            entry.provider_id == reference.provider_id && entry.model_id == reference.model_id
        });
        if found {
            return Ok(());
        }
    }
    Err(ErrorCode::NotFound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::settings::default_settings;

    #[test]
    fn gateway_policy_maps_routing_settings_with_gateway_defaults() {
        use windagent_gateway_api::{BreakerSettings, GatewayPolicySettings, RoutingSettings};

        // Không có routing hoặc không có policy: giữ mặc định của gateway.
        let mut settings = default_settings();
        assert_eq!(gateway_policy(&settings), GatewayPolicy::default());
        settings.routing = Some(RoutingSettings {
            free_first: true,
            fallback_chain: Vec::new(),
            breaker: BreakerSettings {
                failures: SafeU64::new(5),
                window_s: SafeU64::new(60),
                cooldown_s: SafeU64::new(60),
            },
            policy: None,
        });
        assert_eq!(gateway_policy(&settings), GatewayPolicy::default());

        // Policy một phần: trường vắng giữ mặc định, giây/mili giây đổi đúng đơn vị.
        settings.routing.as_mut().expect("routing").policy = Some(GatewayPolicySettings {
            auth_quarantine_cooldown_s: Some(SafeU64::new(120)),
            all_blocked_wait_ms: Some(SafeU64::new(250)),
            adaptive_pacing: Some(false),
            pacing_interval_ms: Some(SafeU64::new(75)),
            max_inflight_per_provider: Some(SafeU64::new(2)),
            ..GatewayPolicySettings::default()
        });
        let policy = gateway_policy(&settings);
        let defaults = GatewayPolicy::default();
        assert_eq!(policy.auth_quarantine_cooldown, Duration::from_secs(120));
        assert_eq!(
            policy.quota_quarantine_cooldown,
            defaults.quota_quarantine_cooldown
        );
        assert_eq!(
            policy.max_derived_candidates,
            defaults.max_derived_candidates
        );
        assert_eq!(policy.all_blocked_wait, Duration::from_millis(250));
        assert!(!policy.adaptive_pacing);
        assert_eq!(policy.pacing_interval, Duration::from_millis(75));
        assert_eq!(policy.max_inflight_per_provider, 2);
        assert!(policy.quality_guard);

        // Giá trị 0 được `validated()` kẹp về miền hợp lệ.
        settings.routing.as_mut().expect("routing").policy = Some(GatewayPolicySettings {
            auth_quarantine_cooldown_s: Some(SafeU64::new(0)),
            quota_quarantine_cooldown_s: Some(SafeU64::new(0)),
            max_derived_candidates: Some(SafeU64::new(0)),
            quality_guard: Some(false),
            ..GatewayPolicySettings::default()
        });
        let policy = gateway_policy(&settings);
        assert_eq!(policy.auth_quarantine_cooldown, Duration::from_millis(1));
        assert_eq!(policy.quota_quarantine_cooldown, Duration::from_millis(1));
        assert_eq!(policy.max_derived_candidates, 1);
        assert!(!policy.quality_guard);
    }

    #[test]
    fn parses_resilience_env_durations() {
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, "120", false),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, "0", false),
            None
        );
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, "0", true),
            None
        );
        assert_eq!(
            parse_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, " 3600 ", true),
            Some(Duration::from_secs(3600))
        );
        assert_eq!(
            parse_env_duration_secs(ENV_AGENT_STREAM_RETRY_BUDGET_SECS, "not-a-number", true),
            None
        );
    }
}
