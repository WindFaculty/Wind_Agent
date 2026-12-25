//! Everything that reaches a model: gateway, credentials, usage of calls and
//! the outcome of provider tests.

pub mod gateway;
pub mod ops;

use std::collections::{HashMap, VecDeque};
use std::ops::Deref;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::json;
use windagent_gateway_api::{
    ApiCallLogEntry, ApiCallSource, CatalogEntry, DailyUsageSeed, GatewaySettings,
    OLLAMA_PROVIDER_ID, Provider, ProvidersTestResult, auto_config::Config as AutoRoutingConfig,
};
use windagent_gateway_api::{pacific_day_key, pacific_day_start_ms};

use self::gateway::GatewayPort;
use windagent_session_api::log::{ModelCallAttempt, ModelCallCaller};
use windagent_session_store::index::ModelCallRow;
use windagent_setting_api::HostSettings;
use windagent_types::{CallId, ErrorCode, ModelRef, ProviderId, SafeU64, SessionId};

use crate::base::Base;
use crate::base::settings::save_settings;

const MAX_RECENT_API_CALLS: usize = 500;

const ENV_AGENT_STREAM_RETRY_BUDGET_SECS: &str = "WINDAGENT_AGENT_STREAM_RETRY_BUDGET_SECS";

pub struct Models {
    base: Arc<Base>,
    pub gateway: Arc<GatewayPort>,
    pub loopback: Arc<GatewayPort>,
    pub web_search: Arc<dyn windagent_gateway_api::WebSearch>,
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
            models
                .gateway
                .discover(ollama_stale, codex_unknown, true)
                .await;
            models.catalog_probe_running.store(false, Ordering::SeqCst);
        });
    }

    /// `true` when the provider has what a call needs, from known state only:
    /// a key, a signed-in account, or nothing at all for a local runtime.
    pub fn has_credential(&self, provider: &Provider) -> bool {
        self.gateway.credential_ready(&provider.id)
    }

    /// The layer below, for what must hold on to it.
    pub fn base(&self) -> &Arc<Base> {
        &self.base
    }

    /// Attaches the Gateway port before sessions can start.
    pub fn open(base: Arc<Base>, gateway: Arc<GatewayPort>) -> Arc<Self> {
        let agent_stream_retry_budget =
            read_env_duration_secs(ENV_AGENT_STREAM_RETRY_BUDGET_SECS, true);
        let provider_probes = crate::provider_probes::ProviderProbeStore::load(
            base.profile_root.data_dir().join("provider_probes.json"),
        );
        Arc::new(Self {
            base,
            loopback: Arc::clone(&gateway),
            web_search: Arc::clone(&gateway) as _,
            gateway,
            usage_calls: Arc::new(Mutex::new(HashMap::new())),
            recent_api_calls: Mutex::new(VecDeque::new()),
            provider_probes,
            agent_stream_retry_budget,
            catalog_probe_running: AtomicBool::new(false),
        })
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
        let index_path = self.profile_root.session_db();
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
        let day_key = pacific_day_key(now_ms);
        let day_start = pacific_day_start_ms(now_ms) as i64;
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
        self.gateway.service.seed_daily_usage(DailyUsageSeed {
            day: day_key,
            models: seeded,
        });
    }

    /// Validates, saves (revision-guarded) and applies the automatic-model
    /// routing config (`model.auto.set`).
    pub async fn save_auto_routing(
        &self,
        expected_revision: Option<u64>,
        next: AutoRoutingConfig,
    ) -> Result<AutoRoutingConfig, crate::auto_routing::AutoRoutingError> {
        let _guard = self.settings_lock.lock().await;
        let saved = crate::auto_routing::save_auto_routing(
            &crate::auto_routing::auto_routing_path(&self.profile_root),
            expected_revision,
            next,
        )?;
        let snapshot = self
            .gateway
            .service
            .configure_auto_routing(Some(saved.clone()))
            .await
            .map_err(|error| crate::auto_routing::AutoRoutingError::Io(error.message.into()))?;
        self.gateway.accept(snapshot);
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
        self.apply_model_selection(&next).await?;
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
        self.apply_model_selection(&next).await?;
        Ok(next)
    }

    async fn apply_model_selection(&self, next: &HostSettings) -> Result<(), ErrorCode> {
        let snapshot = self
            .gateway
            .service
            .configure_selection(
                next.disabled_providers.clone(),
                next.disabled_models.clone(),
                paid_models(next),
            )
            .await
            .map_err(|error| error.code)?;
        self.gateway.accept(snapshot);
        Ok(())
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

pub fn gateway_settings(
    settings: &HostSettings,
    auto_routing: Option<AutoRoutingConfig>,
) -> GatewaySettings {
    GatewaySettings {
        routing: settings.routing.clone(),
        budgets: settings.budgets.clone(),
        auto_model: settings.auto_model.clone(),
        auto_routing,
        disabled_providers: settings.disabled_providers.clone(),
        disabled_models: settings.disabled_models.clone(),
        enabled_paid_models: paid_models(settings),
        rate_limits: settings.rate_limits.clone(),
        web_search: settings.web_search.clone(),
        browser_driver: settings
            .browser
            .as_ref()
            .and_then(|browser| browser.driver_decision.clone()),
    }
}

fn paid_models(settings: &HostSettings) -> Vec<ModelRef> {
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
    effective_paid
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
pub fn catalog_entry(models: &Models, reference: &ModelRef) -> Option<CatalogEntry> {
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
        .unwrap_or(windagent_gateway_api::DEFAULT_CONTEXT_WINDOW)
}

pub fn parse_model_ref(value: &str) -> Option<ModelRef> {
    let (provider, model) = value.split_once('/')?;
    Some(ModelRef {
        provider_id: ProviderId::from(provider),
        model_id: windagent_types::ModelId::from(model),
    })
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

pub async fn validate_model(state: &Models, reference: &ModelRef) -> Result<(), ErrorCode> {
    if reference.is_auto() {
        return Ok(());
    }
    if catalog_entry(state, reference).is_some() {
        return Ok(());
    }
    if reference.provider_id.as_str() == OLLAMA_PROVIDER_ID {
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

    #[test]
    fn rejects_invalid_agent_stream_retry_budget() {
        assert_eq!(
            parse_env_duration_secs(ENV_AGENT_STREAM_RETRY_BUDGET_SECS, "not-a-number", true),
            None
        );
    }
}
