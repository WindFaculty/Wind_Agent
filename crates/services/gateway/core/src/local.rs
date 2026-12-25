//! In-process implementation of the Gateway wire contract.

mod credentials;

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use futures_util::{
    StreamExt,
    future::BoxFuture,
    stream::{self, BoxStream},
};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_disk::ProfileRoot;
use windagent_gateway_api::*;
use windagent_types::{ErrorCode, Failure, ModelRef, Profile, ProviderId};

use crate::{
    Gateway, GatewayConfig, GatewayPolicy, LoopbackGateway, LoopbackLease, LoopbackRun,
    MemoryCredentials, PlatformCredentials, SqliteBudgetLedger,
    credentials::CredentialSource,
    providers::is_secure_base_url,
    scheduler::{DiagnosticEventSink, UsageSink},
    search::{SearchClient, SearchClientConfig},
};

/// Default first-byte timeout for interactive host model calls (headers + first
/// stream chunk combined) so a stalled endpoint does not hang for 200+ seconds.
const DEFAULT_HOST_FIRST_BYTE_TIMEOUT: Duration = Duration::from_secs(35);

/// Per-candidate attempt cap aligned with ADR-G4-002 (2 attempts before failing
/// or failing over to the next candidate).
const DEFAULT_HOST_MAX_ATTEMPTS: u32 = 2;

const ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS: &str = "WINDAGENT_GATEWAY_FIRST_BYTE_TIMEOUT_SECS";

const ENV_GATEWAY_IDLE_TIMEOUT_SECS: &str = "WINDAGENT_GATEWAY_IDLE_TIMEOUT_SECS";

const ENV_GATEWAY_RETRY_BUDGET_SECS: &str = "WINDAGENT_GATEWAY_RETRY_BUDGET_SECS";

/// The non-credential settings inherited from the host at process launch.
#[derive(Default, serde::Deserialize, serde::Serialize)]
pub struct GatewayOptions {
    idle_timeout: Option<Duration>,
    first_byte_timeout: Option<Duration>,
    retry_budget: Option<Duration>,
    #[cfg(debug_assertions)]
    ollama_base: Option<String>,
    #[cfg(debug_assertions)]
    prices_url: Option<String>,
    #[cfg(debug_assertions)]
    gemini_base: Option<String>,
    #[cfg(debug_assertions)]
    disable_gpu_probe: bool,
}

impl GatewayOptions {
    pub fn from_env() -> Self {
        Self {
            idle_timeout: read_env_duration_secs(ENV_GATEWAY_IDLE_TIMEOUT_SECS, false),
            first_byte_timeout: read_env_duration_secs(ENV_GATEWAY_FIRST_BYTE_TIMEOUT_SECS, false),
            retry_budget: read_env_duration_secs(ENV_GATEWAY_RETRY_BUDGET_SECS, true),
            #[cfg(debug_assertions)]
            ollama_base: test_url("WINDAGENT_TEST_OLLAMA_BASE"),
            #[cfg(debug_assertions)]
            prices_url: test_url("WINDAGENT_TEST_OPENROUTER_PRICES_URL"),
            #[cfg(debug_assertions)]
            gemini_base: test_url("WINDAGENT_TEST_GEMINI_BASE_URL"),
            #[cfg(debug_assertions)]
            disable_gpu_probe: std::env::var("WINDAGENT_TEST_DISABLE_GPU_PROBE")
                .is_ok_and(|value| value == "1"),
        }
    }
}

#[cfg(debug_assertions)]
fn test_url(name: &str) -> Option<String> {
    let raw = std::env::var(name).ok()?;
    let url = raw.trim();
    is_secure_base_url(url).then(|| url.to_owned())
}

#[derive(Clone)]
pub struct GatewayCore {
    gateway: Arc<Gateway>,
    loopback: LoopbackGateway,
    search: Arc<SearchClient>,
    host: Arc<dyn GatewayHost>,
    profile: Profile,
    memory: Option<Arc<MemoryCredentials>>,
    instance: u64,
    gemini_base: Option<String>,
    revision: Arc<Mutex<u64>>,
    ollama_status: Arc<Mutex<Option<OllamaStatusResult>>>,
    leases: Arc<tokio::sync::Mutex<HashMap<String, (LoopbackLease, CancellationToken)>>>,
    live: Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GatewayCore {
    pub fn open(
        profile_root: &ProfileRoot,
        profile: Profile,
        settings: &GatewaySettings,
        host: Arc<dyn GatewayHost>,
        test_credentials: bool,
    ) -> io::Result<Arc<Self>> {
        Self::open_with_options(
            profile_root,
            profile,
            settings,
            host,
            test_credentials,
            GatewayOptions::from_env(),
        )
    }

    pub fn open_with_options(
        profile_root: &ProfileRoot,
        profile: Profile,
        settings: &GatewaySettings,
        host: Arc<dyn GatewayHost>,
        test_credentials: bool,
        options: GatewayOptions,
    ) -> io::Result<Arc<Self>> {
        let ledger = SqliteBudgetLedger::open(&profile_root.gateway_db())?;
        let mut gateway_config =
            GatewayConfig::new(profile_root.catalog_dir().join("models.user.json"), profile)
                .with_ledger(ledger)
                .with_routing(settings.routing.clone())
                .with_policy(gateway_policy(settings.routing.as_ref()))
                .with_event_sink(Arc::new(Events(Arc::clone(&host))))
                .with_auto_model(settings.auto_model.clone())
                .with_auto_routing(settings.auto_routing.clone())
                .with_budgets(settings.budgets.clone())
                .with_price_cache_path(profile_root.cache_dir().join("openrouter-prices.json"))
                .with_rate_limits_path(profile_root.data_dir().join("rate_limits.json"));
        if let Some(idle_timeout) = options.idle_timeout {
            gateway_config = gateway_config.with_idle_timeout(idle_timeout);
        }
        let default_first_byte = options
            .idle_timeout
            .map_or(DEFAULT_HOST_FIRST_BYTE_TIMEOUT, |idle| {
                DEFAULT_HOST_FIRST_BYTE_TIMEOUT.min(idle)
            });
        gateway_config = gateway_config
            .with_first_byte_timeout(options.first_byte_timeout.unwrap_or(default_first_byte))
            .with_max_attempts(DEFAULT_HOST_MAX_ATTEMPTS);
        if let Some(retry_budget) = options.retry_budget {
            gateway_config = gateway_config.with_retry_budget(retry_budget);
        }
        #[cfg(debug_assertions)]
        {
            if let Some(base) = options.ollama_base.filter(|url| is_secure_base_url(url)) {
                gateway_config = gateway_config.with_ollama_base_url(base);
            }
            if let Some(url) = options.prices_url.filter(|url| is_secure_base_url(url)) {
                gateway_config = gateway_config.with_openrouter_prices_url(url);
            }
            if options.disable_gpu_probe {
                gateway_config = gateway_config.with_gpu_probe(false);
            }
        }

        let memory = (cfg!(debug_assertions) && test_credentials)
            .then(|| Arc::new(MemoryCredentials::new()));
        let credentials: Arc<dyn CredentialSource> = match &memory {
            Some(memory) => Arc::clone(memory) as _,
            None => Arc::new(PlatformCredentials::new(profile)),
        };
        let usage = Arc::new(UsageEvents {
            host: Arc::clone(&host),
            core: OnceLock::new(),
        });
        let gateway = Arc::new(
            Gateway::new(gateway_config, Arc::clone(&credentials), usage.clone())
                .map_err(io::Error::other)?,
        );

        let search = Arc::new(SearchClient::with_config(
            credentials,
            SearchClientConfig::default()
                .with_gemini_state_path(profile_root.data_dir().join("gemini_search_quota.json"))
                .with_browser(Arc::new(Browser(Arc::clone(&host)))),
        ));
        let mut instance = [0; 8];
        getrandom::fill(&mut instance).map_err(|error| io::Error::other(error.to_string()))?;
        let core = Arc::new(Self {
            instance: u64::from_ne_bytes(instance),
            #[cfg(debug_assertions)]
            gemini_base: options.gemini_base.filter(|url| is_secure_base_url(url)),
            #[cfg(not(debug_assertions))]
            gemini_base: None,
            loopback: LoopbackGateway::with_search(
                Arc::clone(&gateway),
                Arc::clone(&search),
                settings.web_search.clone(),
            ),
            gateway,
            search,
            host,
            profile,
            memory,
            revision: Arc::default(),
            ollama_status: Arc::default(),
            leases: Arc::default(),
            live: Arc::default(),
        });
        let _ = usage.core.set(Arc::downgrade(&core));
        core.apply_selection(settings);
        Ok(core)
    }

    fn apply_selection(&self, settings: &GatewaySettings) {
        self.gateway
            .configure_model_selection(&settings.disabled_models, &settings.enabled_paid_models);
        self.gateway
            .configure_disabled_providers(&settings.disabled_providers);
        self.gateway.configure_rate_limits(&settings.rate_limits);
        if let Some(driver) = &settings.browser_driver
            && driver.backend == DecisionBackend::Ollama
        {
            self.gateway.track_decision_model(&driver.model);
        }
    }

    pub fn current_snapshot(&self) -> GatewaySnapshot {
        let mut revision = lock(&self.revision);
        *revision = revision.saturating_add(1);
        let providers = self.gateway.providers();
        let codex_connected = self.gateway.codex_status_cached();
        let source = self.gateway.credentials();
        let stored_keys: Vec<_> = providers
            .iter()
            .map(|provider| provider.id.clone())
            .chain(KEY_ONLY_CREDENTIALS.map(ProviderId::from))
            .filter(|provider| source.exists(provider))
            .collect();
        let credentials = providers
            .iter()
            .map(|provider| CredentialStatus {
                provider_id: provider.id.clone(),
                has_key: if provider.id.as_str() == CODEX_PROVIDER_ID {
                    codex_connected == Some(true)
                } else {
                    provider.auth == AuthKind::None || stored_keys.contains(&provider.id)
                },
            })
            .chain(KEY_ONLY_CREDENTIALS.map(|id| {
                let provider_id = ProviderId::from(id);
                CredentialStatus {
                    has_key: stored_keys.contains(&provider_id),
                    provider_id,
                }
            }))
            .collect();
        let catalog = self
            .gateway
            .list()
            .into_iter()
            .map(|model| CatalogRow {
                chat: self
                    .gateway
                    .is_chat_model(&model.provider_id, &model.model_id),
                switched_on: self
                    .gateway
                    .is_model_switched_on(&model.provider_id, &model.model_id),
                model,
            })
            .collect();
        GatewaySnapshot {
            instance: self.instance,
            revision: *revision,
            taken_at_ms: windagent_clock::now_ms().max(0) as u64,
            diagnostics: self.gateway.diagnostics(),
            providers: providers.into_iter().map(Into::into).collect(),
            credentials,
            stored_keys,
            catalog,
            codex_connected,
            ollama_fresh_until_ms: self.gateway.ollama_fresh_until_ms(),
            ollama_status: lock(&self.ollama_status).clone(),
            disabled_providers: self.gateway.disabled_providers(),
            auto_routing: self.gateway.auto_routing(),
        }
    }

    fn publish(&self) -> GatewaySnapshot {
        let snapshot = self.current_snapshot();
        self.host
            .event(GatewayEvent::Snapshot(Box::new(snapshot.clone())));
        snapshot
    }
}

/// Ánh xạ `HostSettings.routing.policy` sang `GatewayPolicy`; trường vắng mặt
/// giữ mặc định của gateway.
fn gateway_policy(settings: Option<&RoutingSettings>) -> GatewayPolicy {
    let Some(policy) = settings.and_then(|routing| routing.policy.as_ref()) else {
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

fn parse_env_duration_secs(name: &str, raw: &str, allow_zero: bool) -> Option<Duration> {
    let trimmed = raw.trim();
    match trimmed.parse::<u64>() {
        Ok(0) if allow_zero => None,
        // Cap at 7 days: larger values overflow Instant arithmetic.
        Ok(secs) if secs > 0 && secs <= 7 * 86_400 => Some(Duration::from_secs(secs)),
        _ => {
            eprintln!(
                "windagent-runtime-host: ignoring invalid {name} (expected {}integer seconds)",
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

struct Events(Arc<dyn GatewayHost>);

impl DiagnosticEventSink for Events {
    fn on_event(&self, event: &DiagnosticEvent) {
        self.0.event(GatewayEvent::Diagnostic(event.clone()));
    }
}

struct UsageEvents {
    host: Arc<dyn GatewayHost>,
    core: OnceLock<Weak<GatewayCore>>,
}

impl UsageEvents {
    fn send(&self, record: UsageRecord, is_final: bool) {
        let core = self.core.get().and_then(Weak::upgrade);
        let cost_usd = if record.input_tokens.is_some() || record.output_tokens.is_some() {
            core.as_ref().and_then(|core| {
                core.gateway.model_cost_usd(
                    &record.provider_id,
                    &record.model_id,
                    record.input_tokens.unwrap_or(0),
                    record.output_tokens.unwrap_or(0),
                )
            })
        } else {
            None
        };
        if let Some(core) = core {
            core.publish();
        }
        self.host.event(GatewayEvent::Usage {
            record,
            cost_usd,
            is_final,
        });
    }
}

impl UsageSink for UsageEvents {
    fn record(&self, record: UsageRecord) {
        self.send(record, true);
    }

    fn record_attempt(&self, record: UsageRecord) {
        self.send(record, false);
    }
}

struct Browser(Arc<dyn GatewayHost>);

impl BrowserSearchBackend for Browser {
    fn search<'a>(
        &'a self,
        request: &'a SearchRequest,
        limit: usize,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Vec<SearchEntry>, BrowserSearchError>> {
        Box::pin(async move {
            tokio::select! {
                () = cancel.cancelled() => Err(BrowserSearchError::cancelled()),
                result = self.0.browser_search(request.clone(), limit) => result,
            }
        })
    }
}

impl GatewayService for GatewayCore {
    fn configure(
        &self,
        settings: GatewaySettings,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            self.apply_selection(&settings);
            self.gateway
                .configure(settings.routing.clone(), settings.budgets);
            self.gateway
                .configure_policy(gateway_policy(settings.routing.as_ref()));
            self.gateway.configure_auto_model(settings.auto_model);
            self.gateway.configure_auto_routing(settings.auto_routing);
            self.loopback.configure_web_search(settings.web_search);
            Ok(self.publish())
        })
    }

    fn configure_selection(
        &self,
        disabled_providers: Vec<ProviderId>,
        disabled_models: Vec<ModelRef>,
        paid: Vec<ModelRef>,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            self.gateway
                .configure_model_selection(&disabled_models, &paid);
            self.gateway
                .configure_disabled_providers(&disabled_providers);
            Ok(self.publish())
        })
    }

    fn configure_auto_routing(
        &self,
        config: Option<auto_config::Config>,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            self.gateway.configure_auto_routing(config);
            Ok(self.publish())
        })
    }

    fn snapshot(&self) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move { Ok(self.current_snapshot()) })
    }

    fn discover(
        &self,
        ollama: bool,
        codex: bool,
        notify: bool,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            if ollama {
                self.gateway.discover_ollama(false).await;
            }
            if codex {
                self.gateway.codex_signed_in().await;
            }
            let snapshot = self.publish();
            if notify {
                self.host.event(GatewayEvent::CatalogChanged);
            }
            Ok(snapshot)
        })
    }

    fn ollama_status(&self) -> BoxFuture<'_, Result<OllamaStatusResult, Failure>> {
        Box::pin(async move {
            let status = self.gateway.ollama_status().await;
            *lock(&self.ollama_status) = Some(status.clone());
            self.publish();
            Ok(status)
        })
    }

    fn refresh_prices(&self, force: bool) -> BoxFuture<'_, Result<bool, GatewayError>> {
        Box::pin(async move {
            let changed = self.gateway.refresh_openrouter_prices(force).await?;
            if changed {
                self.publish();
            }
            Ok(changed)
        })
    }

    fn refresh(
        &self,
        provider: ProviderId,
    ) -> BoxFuture<'_, Result<(u64, GatewaySnapshot), CatalogError>> {
        Box::pin(async move {
            let outcome = self.gateway.refresh(&provider).await;
            let snapshot = self.publish();
            Ok((outcome? as u64, snapshot))
        })
    }

    fn upsert_provider(
        &self,
        provider: Provider,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, CatalogError>> {
        Box::pin(async move {
            if provider.name.trim().is_empty() || !is_secure_base_url(&provider.base_url) {
                return Err(CatalogError::Invalid(
                    "Tên provider hoặc URL không hợp lệ.".into(),
                ));
            }
            self.gateway.upsert_provider(provider.into())?;
            Ok(self.publish())
        })
    }

    fn upsert_model(
        &self,
        model: CatalogModel,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, CatalogError>> {
        Box::pin(async move {
            self.gateway.upsert_model(model)?;
            Ok(self.publish())
        })
    }

    fn remove_provider(
        &self,
        provider: ProviderId,
    ) -> BoxFuture<'_, Result<(bool, Option<String>, GatewaySnapshot), CatalogError>> {
        Box::pin(async move {
            let had_key = self.gateway.credentials().exists(&provider);
            self.gateway.remove_provider(&provider)?;
            let (cleaned, error) = if had_key {
                match self.remove_key(&provider).await {
                    Ok(()) => (true, None),
                    Err(error) => (false, Some(error)),
                }
            } else {
                (false, None)
            };
            Ok((cleaned, error, self.publish()))
        })
    }

    fn test_provider(
        &self,
        provider: ProviderId,
    ) -> BoxFuture<'_, Result<(ProvidersTestResult, Option<String>), Failure>> {
        Box::pin(async move {
            let outcome = self.gateway.test_provider_detailed(&provider).await;
            self.publish();
            Ok(outcome)
        })
    }

    fn prompt_credential(
        &self,
        provider: ProviderId,
        hwnd: u64,
    ) -> BoxFuture<'_, Result<(CredentialPromptResult, GatewaySnapshot), Failure>> {
        Box::pin(async move {
            let outcome = self.prompt(&provider, hwnd).await;
            let snapshot = self.publish();
            Ok((outcome?, snapshot))
        })
    }

    fn delete_credential(
        &self,
        provider: ProviderId,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            if provider.as_str() == CODEX_PROVIDER_ID {
                self.gateway
                    .codex_logout()
                    .await
                    .map_err(|error| match error {
                        CatalogError::Invalid(_) => ErrorCode::InvalidParams,
                        _ => ErrorCode::Internal,
                    })?;
            } else {
                self.remove_key(&provider)
                    .await
                    .map_err(|_| ErrorCode::Internal)?;
            }
            self.gateway.clear_provider_quarantine(&provider);
            Ok(self.publish())
        })
    }

    fn set_credential(
        &self,
        provider: ProviderId,
        value: CredentialValue,
        test: bool,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            self.store_key(&provider, value, test)?;
            Ok(self.publish())
        })
    }

    fn clear_quarantine(
        &self,
        provider: ProviderId,
    ) -> BoxFuture<'_, Result<GatewaySnapshot, Failure>> {
        Box::pin(async move {
            self.gateway.clear_provider_quarantine(&provider);
            Ok(self.publish())
        })
    }

    fn budget_status(&self) -> BoxFuture<'_, Result<Vec<BudgetStatus>, Failure>> {
        Box::pin(async move { Ok(self.gateway.budget_status()) })
    }

    fn model_cost(
        &self,
        model: ModelRef,
        input: u64,
        output: u64,
    ) -> BoxFuture<'_, Result<Option<String>, Failure>> {
        Box::pin(async move {
            Ok(self
                .gateway
                .model_cost_usd(&model.provider_id, &model.model_id, input, output))
        })
    }

    fn diagnostics(&self) -> BoxFuture<'_, Result<GatewayDiagnostics, Failure>> {
        Box::pin(async move { Ok(self.gateway.diagnostics()) })
    }

    fn resolve_auto(
        &self,
        input: AutoResolveInput,
    ) -> BoxFuture<'_, Result<AutoResolution, GatewayError>> {
        Box::pin(async move {
            let result = self.gateway.resolve_auto(input).await;
            self.publish();
            result
        })
    }

    fn browser_decider(
        &self,
        configured: Option<DecisionBackendRef>,
    ) -> BoxFuture<'_, Result<DecisionBackendRef, String>> {
        Box::pin(async move {
            let client = self
                .gateway
                .resolve_browser_decision(configured.as_ref())
                .await?;
            self.publish();
            Ok(DecisionBackendRef {
                backend: client.backend(),
                model: client.model().into(),
            })
        })
    }

    fn decide(
        &self,
        backend: DecisionBackendRef,
        browser: bool,
        request: DecisionRequest,
    ) -> BoxFuture<'_, Result<DecisionResult, DecisionError>> {
        Box::pin(async move {
            let client = if browser {
                self.gateway.browser_decision_client(&backend)
            } else {
                self.gateway.decider(&backend.spec())
            }
            .map_err(DecisionError::InvalidRequest)?;
            client.decide(&request).await
        })
    }

    fn judge(
        &self,
        settings: SafetyJudgeSettings,
        base_url: String,
        request: JudgeRequest,
    ) -> BoxFuture<'_, Result<SafetyVerdict, Failure>> {
        Box::pin(async move {
            use crate::safety::{SafetyJudge, SafetyJudgeConfig};
            Ok(SafetyJudge::new(SafetyJudgeConfig {
                base_url,
                ..SafetyJudgeConfig::from(&settings)
            })
            .with_backend(settings.backend)
            .with_gateway(Arc::clone(&self.gateway))
            .judge(&request)
            .await)
        })
    }

    fn transcribe(
        &self,
        model: String,
        wav_base64: String,
    ) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            let wav = windagent_text::decode_base64(&wav_base64).map_err(str::to_owned)?;
            self.gateway
                .transcribe_at(model, wav, self.gemini_base.as_deref())
                .await
        })
    }

    fn search(
        &self,
        request: SearchRequest,
        settings: Option<WebSearchSettings>,
    ) -> BoxFuture<'_, Result<SearchOutput, SearchError>> {
        Box::pin(async move {
            WebSearch::search(
                self.search.as_ref(),
                &request,
                settings.as_ref(),
                &CancellationToken::new(),
            )
            .await
        })
    }

    fn live_send(&self, id: String, message: Value) -> BoxFuture<'_, Result<(), LiveError>> {
        Box::pin(async move {
            let sender = lock(&self.live).get(&id).cloned().ok_or_else(live_closed)?;
            sender.send(message).await.map_err(|_| live_closed())
        })
    }

    fn loopback_acquire(
        &self,
        registration: LoopbackRegistration,
    ) -> BoxFuture<'_, Result<LoopbackAddress, Failure>> {
        Box::pin(async move {
            let mut leases = self.leases.lock().await;
            if let Some((lease, _)) = leases.get(&registration.id) {
                return Ok(LoopbackAddress {
                    port: lease.port(),
                    token: lease.token().into(),
                });
            }
            let cancel = CancellationToken::new();
            let lease = self
                .loopback
                .acquire_at(
                    LoopbackRun {
                        session_id: registration.session_id,
                        turn_id: registration.turn_id,
                        model: registration.model,
                        cancel: cancel.clone(),
                    },
                    registration.resume,
                )
                .await
                .map_err(|error| Failure::new(ErrorCode::Internal, error.to_string()))?;
            let address = LoopbackAddress {
                port: lease.port(),
                token: lease.token().into(),
            };
            leases.insert(registration.id, (lease, cancel));
            Ok(address)
        })
    }

    fn loopback_release(&self, id: String) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            let lease = self.leases.lock().await.remove(&id);
            if let Some((lease, cancel)) = lease {
                cancel.cancel();
                lease.release().await;
            }
            Ok(())
        })
    }

    fn loopback_shutdown(&self) -> BoxFuture<'_, Result<(), Failure>> {
        Box::pin(async move {
            let mut leases = self.leases.lock().await;
            for (_, (_, cancel)) in leases.drain() {
                cancel.cancel();
            }
            self.loopback.shutdown_all();
            Ok(())
        })
    }

    fn model_stream(&self, request: ModelRequest, meta: CallMeta) -> ModelStream {
        // The call runs in its own task: only the token reaches it when the
        // reader goes away before the first event.
        let cancel = CancellationToken::new();
        let guard = cancel.clone().drop_guard();
        let items = self.gateway.stream_with_meta(request, meta, cancel);
        stream::unfold((items.boxed(), guard), |(mut items, guard)| async move {
            items.next().await.map(|item| (item, (items, guard)))
        })
        .boxed()
    }

    fn ollama_pull(&self, model: String) -> BoxStream<'static, Result<OllamaPull, GatewayError>> {
        let core = self.clone();
        let (tx, rx) = mpsc::channel(16);
        let pull = async move {
            let guard = CancellationToken::new();
            let progress = tx.clone();
            let result = core
                .gateway
                .ollama_pull(&model, guard, |progress_value| {
                    let progress = progress.clone();
                    async move {
                        let _ = progress
                            .send(Ok(OllamaPull {
                                model: progress_value.model,
                                completed: progress_value.completed,
                                total: progress_value.total,
                                status: progress_value.status,
                            }))
                            .await;
                    }
                })
                .await;
            core.publish();
            if let Err(error) = result {
                let _ = tx.send(Err(error)).await;
            }
        };
        let task = tokio::spawn(pull);
        let abort = AbortOnDrop(task.abort_handle());
        stream::unfold((rx, abort), |(mut rx, abort)| async move {
            rx.recv().await.map(|item| (item, (rx, abort)))
        })
        .boxed()
    }

    fn live(&self, id: String, setup: Value) -> BoxStream<'static, Result<LiveFrame, LiveError>> {
        let core = self.clone();
        stream::once(async move {
            let socket = match core
                .gateway
                .open_live_at(setup, core.gemini_base.as_deref())
                .await
            {
                Ok(socket) => socket,
                Err(error) => return stream::once(std::future::ready(Err(error))).boxed(),
            };
            lock(&core.live).insert(id.clone(), socket.out);
            let guard = LiveGuard {
                id,
                sessions: Arc::clone(&core.live),
            };
            stream::once(std::future::ready(Ok(LiveFrame::Opened)))
                .chain(stream::unfold(
                    (socket.events, guard),
                    |(mut events, guard)| async move {
                        events
                            .recv()
                            .await
                            .map(|event| (Ok(LiveFrame::Event(event)), (events, guard)))
                    },
                ))
                .boxed()
        })
        .flatten()
        .boxed()
    }

    fn seed_daily_usage(&self, seed: DailyUsageSeed) {
        self.gateway
            .seed_daily_rate_limit_usage(&seed.day, &seed.models);
        self.publish();
    }

    fn loopback_revoke(&self, id: String) {
        if let Ok(mut leases) = self.leases.try_lock() {
            if let Some((_, cancel)) = leases.remove(&id) {
                cancel.cancel();
            }
        } else {
            let core = self.clone();
            tokio::spawn(async move {
                let _ = core.loopback_release(id).await;
            });
        }
    }
}

struct AbortOnDrop(tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct LiveGuard {
    id: String,
    sessions: Arc<Mutex<HashMap<String, mpsc::Sender<Value>>>>,
}

impl Drop for LiveGuard {
    fn drop(&mut self) {
        lock(&self.sessions).remove(&self.id);
    }
}

fn live_closed() -> LiveError {
    LiveError::Refused("Phiên Gemini Live đã kết thúc.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use windagent_types::SafeU64;

    struct TestHost;

    impl GatewayHost for TestHost {
        fn browser_search(
            &self,
            _: SearchRequest,
            _: usize,
        ) -> BoxFuture<'_, Result<Vec<SearchEntry>, BrowserSearchError>> {
            unreachable!()
        }

        fn open_codex_login(&self, _: String) -> BoxFuture<'_, Result<(), String>> {
            unreachable!()
        }

        fn event(&self, _: GatewayEvent) {}
    }

    fn open(root: &windagent_testkit::TempDir) -> Arc<GatewayCore> {
        GatewayCore::open(
            &ProfileRoot::new(root.path().to_owned()),
            Profile::Dev,
            &GatewaySettings::default(),
            Arc::new(TestHost),
            true,
        )
        .unwrap()
    }

    #[tokio::test]
    async fn credential_write_and_delete_return_state_without_value() {
        let root = windagent_testkit::TempDir::new();
        let core = open(&root);
        let provider = ProviderId::from("exa");
        let initial = core.snapshot().await.unwrap();
        let fake = "be7-test-value";
        let saved = core
            .set_credential(provider.clone(), CredentialValue(fake.into()), true)
            .await
            .unwrap();
        assert!(saved.revision > initial.revision);
        assert!(saved.stored_keys.contains(&provider));
        let payload = serde_json::to_string(&saved).unwrap();
        assert!(!payload.contains(fake));
        let decoded: GatewaySnapshot = serde_json::from_str(&payload).unwrap();
        assert!(decoded.stored_keys.contains(&provider));
        let deleted = core.delete_credential(provider.clone()).await.unwrap();
        assert!(deleted.revision > decoded.revision);
        assert!(!deleted.stored_keys.contains(&provider));
    }

    #[tokio::test]
    async fn loopback_contract_can_restore_a_released_address() {
        let root = windagent_testkit::TempDir::new();
        let core = open(&root);
        let mut run = LoopbackRegistration {
            id: "lease".into(),
            session_id: windagent_types::SessionId::from("session"),
            turn_id: windagent_types::TurnId::from("turn"),
            model: ModelRef::auto(),
            resume: None,
        };
        let address = core.loopback_acquire(run.clone()).await.unwrap();
        core.loopback_release(run.id.clone()).await.unwrap();
        run.resume = Some(address.clone());
        let resumed = core.loopback_acquire(run.clone()).await.unwrap();
        assert_eq!(resumed.port, address.port);
        assert!(resumed.token == address.token);
        core.loopback_release(run.id).await.unwrap();
    }

    #[test]
    fn gateway_policy_maps_routing_settings_with_gateway_defaults() {
        use windagent_gateway_api::{BreakerSettings, GatewayPolicySettings, RoutingSettings};

        // Không có routing hoặc không có policy: giữ mặc định của gateway.
        let mut settings = GatewaySettings::default();
        assert_eq!(
            gateway_policy(settings.routing.as_ref()),
            GatewayPolicy::default()
        );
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
        assert_eq!(
            gateway_policy(settings.routing.as_ref()),
            GatewayPolicy::default()
        );

        // Policy một phần: trường vắng giữ mặc định, giây/mili giây đổi đúng đơn vị.
        settings.routing.as_mut().expect("routing").policy = Some(GatewayPolicySettings {
            auth_quarantine_cooldown_s: Some(SafeU64::new(120)),
            all_blocked_wait_ms: Some(SafeU64::new(250)),
            adaptive_pacing: Some(false),
            pacing_interval_ms: Some(SafeU64::new(75)),
            max_inflight_per_provider: Some(SafeU64::new(2)),
            ..GatewayPolicySettings::default()
        });
        let policy = gateway_policy(settings.routing.as_ref());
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
        let policy = gateway_policy(settings.routing.as_ref());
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
    }
}
