//! Call scheduling: provider resolution, credentials, retries before the first
//! byte, failover, the `provider::model` circuit breaker, USD budgets and usage
//! accounting (DES-G4-023..025).

use std::collections::HashMap;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::Stream;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_protocol::Profile;
use windagent_protocol::redaction::register_secret;
use windagent_protocol::v3::{
    AuthKind, Budget, BudgetStatus, CallId, ErrorCode, HealthState, ModelHealth, ModelId,
    ModelPrice, ModelRef, Protocol, ProviderId, ProvidersTestResult, RoutingSettings, SafeU64,
};
use zeroize::Zeroizing;

use crate::adapters;
use crate::budget::{
    BudgetLedger, MemoryBudgetLedger, Price, PriceTable, Reservation, budget_applies,
    budget_statuses, format_usd, parse_usd_micros, period_key,
};
use crate::catalog::{
    CatalogError, ModelCatalog, ModelCatalogEntry, ResolvedModel, fetch_remote_models,
};
use crate::credentials::{CredentialSource, PlatformCredentials};
use crate::error::GatewayError;
use crate::providers::{DEFAULT_IDLE_TIMEOUT, Provider};
use crate::types::{ModelEvent, ModelGateway, ModelRequest, RerouteCause, Usage};

const MAX_ATTEMPTS: u32 = 3;
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
];
const DEFAULT_BREAKER_FAILURES: u32 = 5;
const DEFAULT_BREAKER_WINDOW: Duration = Duration::from_secs(60);
const DEFAULT_BREAKER_COOLDOWN: Duration = Duration::from_secs(60);
const CONSECUTIVE_TIMEOUTS: u32 = 3;
const DEFAULT_MAX_OUTPUT_TOKENS: u64 = 4096;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
const GEMINI_PROBE_BASE: &str = "https://generativelanguage.googleapis.com";
const EXA_PROBE_BASE: &str = "https://api.exa.ai";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageRecord {
    pub call_id: CallId,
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
}

/// Receives exactly one record per gateway call, whatever its outcome.
pub trait UsageSink: Send + Sync {
    fn record(&self, record: UsageRecord);
}

#[derive(Debug, Default)]
pub struct NoopUsageSink;

impl UsageSink for NoopUsageSink {
    fn record(&self, _record: UsageRecord) {}
}

#[derive(Clone)]
pub struct GatewayConfig {
    pub catalog_path: PathBuf,
    pub profile: Profile,
    pub idle_timeout: Duration,
    pub routing: Option<RoutingSettings>,
    pub budgets: Vec<Budget>,
    pub ledger: Arc<dyn BudgetLedger>,
    pub prices: PriceTable,
    /// Debug/test-only overrides for key-only providers (`gemini`, `exa`).
    pub probe_bases: HashMap<String, String>,
}

impl GatewayConfig {
    #[must_use]
    pub fn new(catalog_path: impl Into<PathBuf>, profile: Profile) -> Self {
        Self {
            catalog_path: catalog_path.into(),
            profile,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
            routing: None,
            budgets: Vec::new(),
            ledger: Arc::new(MemoryBudgetLedger::default()),
            prices: PriceTable::bundled(),
            probe_bases: HashMap::new(),
        }
    }

    #[must_use]
    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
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
            .field("routing", &self.routing)
            .field("budgets", &self.budgets)
            .finish_non_exhaustive()
    }
}

pub struct Gateway {
    inner: Arc<Inner>,
}

struct Inner {
    catalog: RwLock<ModelCatalog>,
    clients: Mutex<HashMap<ProviderId, reqwest::Client>>,
    credentials: Arc<dyn CredentialSource>,
    usage: Arc<dyn UsageSink>,
    idle_timeout: Duration,
    breakers: Mutex<HashMap<(ProviderId, ModelId), Breaker>>,
    routing: RwLock<RoutingConfig>,
    budgets: RwLock<Vec<Budget>>,
    ledger: Arc<dyn BudgetLedger>,
    prices: PriceTable,
    probe_bases: HashMap<String, String>,
}

#[derive(Debug, Clone)]
struct RoutingConfig {
    failures: u32,
    window: Duration,
    cooldown: Duration,
    fallback_chain: Vec<ModelRef>,
}

impl Default for RoutingConfig {
    fn default() -> Self {
        Self {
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
        let catalog = ModelCatalog::load(config.catalog_path)?;
        let routing = RoutingConfig::from_settings(config.routing);
        Ok(Self {
            inner: Arc::new(Inner {
                catalog: RwLock::new(catalog),
                clients: Mutex::new(HashMap::new()),
                credentials,
                usage,
                idle_timeout: config.idle_timeout,
                breakers: Mutex::new(HashMap::new()),
                routing: RwLock::new(routing),
                budgets: RwLock::new(config.budgets),
                ledger: config.ledger,
                prices: config.prices,
                probe_bases: config.probe_bases,
            }),
        })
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
        let routing = self.routing();
        let now = Instant::now();
        let now_ms = unix_ms();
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
        }
        entries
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
        Ok(())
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
        Ok(())
    }

    /// Refreshes one provider's model list. User action only; never automatic.
    pub async fn refresh(&self, provider_id: &ProviderId) -> Result<usize, CatalogError> {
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
        let remote = fetch_remote_models(
            &client,
            &provider,
            key.as_ref().map(|key| key.as_str()),
            self.inner.idle_timeout,
        )
        .await
        .map_err(CatalogError::Provider)?;
        let mut catalog = self
            .inner
            .catalog
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let merged = catalog.merge_remote(provider_id, &remote);
        catalog.save()?;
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
        let (catalog_price, protocol) = {
            let catalog = self
                .inner
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match catalog.resolve(&reference) {
                Ok(resolved) => (
                    resolved.model.price.clone(),
                    Some(resolved.provider.protocol),
                ),
                Err(_) => (
                    None,
                    catalog
                        .provider(provider_id)
                        .map(|provider| provider.protocol),
                ),
            }
        };
        let (price, free, _local) =
            self.price_flags(provider_id, model_id, protocol, catalog_price.as_ref());
        if free {
            return Some(format_usd(0));
        }
        price.map(|price| format_usd(price.cost_micros(input_tokens, output_tokens)))
    }

    /// Minimal authenticated key probe for `providers/test` (SEC-G4-013).
    pub async fn test_provider(&self, provider_id: &ProviderId) -> ProvidersTestResult {
        let started = Instant::now();
        let outcome = self.probe(provider_id).await;
        ProvidersTestResult {
            ok: outcome.is_ok(),
            latency_ms: Some(SafeU64::saturating(elapsed_ms(started.elapsed()))),
            error_code: outcome
                .err()
                .map(|error| probe_error_code(&error).to_string()),
        }
    }

    /// Starts one model call and returns its event stream. Retries and failover
    /// happen inside the returned stream, never after the first event.
    pub fn stream(
        &self,
        req: ModelRequest,
        cancel: CancellationToken,
    ) -> impl Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        let (sender, receiver) = mpsc::unbounded_channel();
        let inner = Arc::clone(&self.inner);
        tokio::spawn(async move {
            inner.run(req, cancel, sender).await;
        });
        ChannelStream { receiver }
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
        protocol: Option<Protocol>,
        catalog_price: Option<&ModelPrice>,
    ) -> (Option<Price>, bool, bool) {
        self.inner
            .price_flags(provider_id, model_id, protocol, catalog_price)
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
        let request = match provider_id.as_str() {
            "gemini" => {
                let key = self
                    .inner
                    .credentials
                    .read(provider_id)?
                    .ok_or(GatewayError::Auth)?;
                register_secret(key.as_str());
                let base = self
                    .inner
                    .probe_bases
                    .get("gemini")
                    .map_or(GEMINI_PROBE_BASE, String::as_str);
                probe_client()?
                    .get(format!(
                        "{}/v1beta/models?pageSize=1",
                        base.trim_end_matches('/')
                    ))
                    .header("x-goog-api-key", key.as_str())
            }
            "exa" => {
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
                probe_client()?
                    .post(format!("{}/search", base.trim_end_matches('/')))
                    .header("x-api-key", key.as_str())
                    .json(&serde_json::json!({ "query": "test", "numResults": 1 }))
            }
            _ => {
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
                let mut request = provider.http_client()?.get(provider.probe_url());
                if let Some(key) = &key {
                    request = match provider.auth {
                        AuthKind::Bearer => request.bearer_auth(key.as_str()),
                        AuthKind::XApiKey => request.header("x-api-key", key.as_str()),
                        AuthKind::None => request,
                    };
                    if provider.protocol == Protocol::AnthropicMessages {
                        request = request.header("anthropic-version", "2023-06-01");
                    }
                }
                request
            }
        };
        let response = tokio::time::timeout(PROBE_TIMEOUT, request.send())
            .await
            .map_err(|_| GatewayError::Timeout)?
            .map_err(|error| GatewayError::from_reqwest(&error))?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            let headers = response.headers().clone();
            return Err(GatewayError::from_response(status, &headers, ""));
        }
        Ok(())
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
        cancel: CancellationToken,
        sender: mpsc::UnboundedSender<Result<ModelEvent, GatewayError>>,
    ) {
        let started_ms = unix_ms();
        let mut context = CallContext {
            cancel: &cancel,
            sender: &sender,
            usage: UsageAccumulator::default(),
            first_byte_ms: None,
            started: Instant::now(),
        };
        let mut protocol = None;
        let (outcome, actual) = self.call(&req, &mut context, &mut protocol).await;
        let record = UsageRecord {
            call_id: req.call_id.clone(),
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
        };
        self.usage.record(record);
        if let Err(error) = outcome {
            let _ = sender.send(Err(error));
        }
    }

    async fn call(
        &self,
        req: &ModelRequest,
        context: &mut CallContext<'_>,
        protocol: &mut Option<Protocol>,
    ) -> (Result<(), GatewayError>, ModelRef) {
        if context.cancel.is_cancelled() {
            return (Err(GatewayError::Cancelled), req.model.clone());
        }
        let requested = match self.candidate(&req.model) {
            Ok(candidate) => candidate,
            Err(error) => return (Err(error), req.model.clone()),
        };
        *protocol = Some(requested.resolved.provider.protocol);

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
        let first = if !requested.free
            && self.budget_exceeded(&requested.reference.provider_id, requested_estimate)
        {
            match self.downgrade_candidate(req, &requested) {
                Some(candidate) => candidate,
                None => {
                    return (
                        Err(GatewayError::BudgetExhausted),
                        requested.reference.clone(),
                    );
                }
            }
        } else {
            requested.clone()
        };

        let mut candidates = Vec::new();
        candidates.push(first.clone());
        candidates.extend(self.failover_candidates(req, &requested, &first));
        let mut first_error = None;
        let mut previous = requested.reference.clone();
        for (index, candidate) in candidates.iter().enumerate() {
            if context.cancel.is_cancelled() {
                return (Err(GatewayError::Cancelled), candidate.reference.clone());
            }
            let permit = match self.acquire_breaker(&candidate.reference, &self.routing()) {
                Permit::Open(delay) => {
                    if first_error.is_none() {
                        first_error = Some(GatewayError::Overloaded {
                            retry_after: Some(delay),
                        });
                    }
                    continue;
                }
                permit => permit,
            };
            if candidate.reference != previous {
                let cause = if index == 0 {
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
            *protocol = Some(candidate.resolved.provider.protocol);

            let probe = matches!(permit, Permit::Probe);
            let reservation = self.reserve(candidate, input_tokens, max_output);
            let outcome = self.attempts(candidate, req, context, probe).await;
            if outcome.is_ok() {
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
            let first_error_value = first_error.is_none();
            if first_error_value {
                first_error = Some(error.clone());
            }
            let can_failover = context.first_byte_ms.is_none()
                && !context.cancel.is_cancelled()
                && error.is_retryable_before_first_byte();
            if !can_failover {
                return (Err(error), candidate.reference.clone());
            }
        }
        (
            Err(first_error.unwrap_or(GatewayError::BudgetExhausted)),
            previous,
        )
    }

    /// One candidate's bounded attempts. The breaker is updated per attempt.
    async fn attempts(
        &self,
        candidate: &Candidate,
        req: &ModelRequest,
        context: &mut CallContext<'_>,
        probe: bool,
    ) -> Result<(), GatewayError> {
        let resolved = &candidate.resolved;
        let client = self.client_for(&resolved.provider)?;
        let cancel = context.cancel;
        let max_attempts = if probe { 1 } else { MAX_ATTEMPTS };
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let key = if resolved.provider.auth == AuthKind::None {
                Zeroizing::new(String::new())
            } else {
                self.credentials
                    .read(&resolved.provider.id)?
                    .ok_or(GatewayError::Auth)?
            };
            register_secret(key.as_str());
            let mut emit = |event: ModelEvent| {
                if context.first_byte_ms.is_none() {
                    context.first_byte_ms = Some(elapsed_ms(context.started.elapsed()));
                }
                context.usage.observe(&event);
                let _ = context.sender.send(Ok(event));
            };
            let result = match resolved.provider.protocol {
                Protocol::OpenaiChat => {
                    adapters::openai_chat::stream(
                        &client,
                        &resolved.provider,
                        req,
                        key,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::OpenaiResponses => {
                    adapters::openai_responses::stream(
                        &client,
                        &resolved.provider,
                        req,
                        key,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::AnthropicMessages => {
                    adapters::anthropic_messages::stream(
                        &client,
                        &resolved.provider,
                        req,
                        key,
                        self.idle_timeout,
                        cancel,
                        &mut emit,
                    )
                    .await
                }
                Protocol::Ollama => Err(GatewayError::Network(
                    "the Ollama adapter is not implemented yet".to_string(),
                )),
            };
            match result {
                Ok(()) => {
                    self.record_success(&candidate.reference, probe, &self.routing());
                    return Ok(());
                }
                Err(error) => {
                    let error = normalize_ollama_error(&resolved.provider, error);
                    let after_first_byte = context.first_byte_ms.is_some();
                    if error == GatewayError::Cancelled {
                        self.record_neutral(&candidate.reference, probe);
                        return Err(error);
                    }
                    let counts = error.is_provider_failure()
                        && !is_ollama_loading(&resolved.provider, &error);
                    let opened = if counts {
                        self.record_failure(
                            &candidate.reference,
                            matches!(error, GatewayError::Timeout) && !after_first_byte,
                            &self.routing(),
                        )
                    } else {
                        self.record_neutral(&candidate.reference, probe);
                        false
                    };
                    if !after_first_byte
                        && !opened
                        && attempt < max_attempts
                        && error.is_retryable_before_first_byte()
                        && !cancel.is_cancelled()
                    {
                        let delay = retry_delay(&error, attempt);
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

    fn candidate(&self, reference: &ModelRef) -> Result<Candidate, GatewayError> {
        let (resolved, has_key) = {
            let catalog = self
                .catalog
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let resolved = catalog.resolve(reference)?;
            let has_key = resolved.provider.auth == AuthKind::None
                || self.credentials.exists(&resolved.provider.id);
            (resolved, has_key)
        };
        let (price, free, local) = self.price_flags(
            &resolved.provider.id,
            &resolved.model.model_id,
            Some(resolved.provider.protocol),
            resolved.model.price.as_ref(),
        );
        Ok(Candidate {
            reference: reference.clone(),
            resolved,
            price,
            free,
            local,
            has_key,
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
    /// by capability, key, breaker and budget.
    fn failover_candidates(
        &self,
        req: &ModelRequest,
        requested: &Candidate,
        selected: &Candidate,
    ) -> Vec<Candidate> {
        let routing = self.routing();
        let mut candidates = Vec::new();
        for reference in &routing.fallback_chain {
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

    fn eligible_candidate(&self, req: &ModelRequest, reference: &ModelRef) -> Option<Candidate> {
        let candidate = self.candidate(reference).ok()?;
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
        if self.breaker_open(reference) {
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
            if self.budget_exceeded(&reference.provider_id, estimate) {
                return None;
            }
        }
        Some(candidate)
    }

    fn budget_exceeded(&self, provider_id: &ProviderId, extra_micros: u64) -> bool {
        let budgets = self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for budget in budgets.iter() {
            if !budget_applies(budget, provider_id) {
                continue;
            }
            let Some(limit) = parse_usd_micros(&budget.limit_usd) else {
                continue;
            };
            let (spent, reserved) = self.ledger.totals(&budget.id, &period_key(budget.period));
            if spent.saturating_add(reserved).saturating_add(extra_micros) >= limit {
                return true;
            }
        }
        false
    }

    fn reserve(&self, candidate: &Candidate, input_tokens: u64, max_output: u64) -> Reservation {
        let mut reservation = Reservation::default();
        if candidate.free {
            return reservation;
        }
        let estimate = candidate
            .price
            .map_or(0, |price| price.estimate_micros(input_tokens, max_output));
        reservation.set_micros(estimate);
        let budgets = self
            .budgets
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for budget in budgets.iter() {
            if !budget_applies(budget, &candidate.reference.provider_id) {
                continue;
            }
            let key = period_key(budget.period);
            reservation.push(self.ledger.reserve(&budget.id, &key, estimate));
        }
        reservation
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
            .acquire(Instant::now(), routing)
    }

    fn breaker_open(&self, reference: &ModelRef) -> bool {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let routing = self.routing();
        let now = Instant::now();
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
            breaker.success(probe, Instant::now(), routing);
        }
    }

    /// Returns `true` when the failure opened the breaker.
    fn record_failure(&self, reference: &ModelRef, timeout: bool, routing: &RoutingConfig) -> bool {
        let key = (reference.provider_id.clone(), reference.model_id.clone());
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .entry(key)
            .or_default()
            .failure(timeout, Instant::now(), routing)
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
        let client = provider.http_client()?;
        clients.insert(provider.id.clone(), client.clone());
        Ok(client)
    }

    fn price_flags(
        &self,
        provider_id: &ProviderId,
        model_id: &ModelId,
        protocol: Option<Protocol>,
        catalog_price: Option<&ModelPrice>,
    ) -> (Option<Price>, bool, bool) {
        let local = protocol == Some(Protocol::Ollama);
        let auto = provider_id.as_str() == "auto";
        let free_suffix = model_id.as_str().ends_with(":free");
        if local || auto || free_suffix {
            return (Some(Price::ZERO), true, local);
        }
        let price = catalog_price
            .and_then(|price| {
                Some(Price {
                    input_micros_per_mtok: parse_usd_micros(&price.input_usd_per_mtok)?,
                    output_micros_per_mtok: parse_usd_micros(&price.output_usd_per_mtok)?,
                })
            })
            .or_else(|| self.prices.get(provider_id.as_str(), model_id.as_str()));
        let free = price.is_some_and(|price| price == Price::ZERO);
        (price, free, local)
    }
}

#[derive(Clone)]
struct Candidate {
    reference: ModelRef,
    resolved: ResolvedModel,
    price: Option<Price>,
    free: bool,
    #[allow(dead_code)]
    local: bool,
    has_key: bool,
}

struct CallContext<'a> {
    cancel: &'a CancellationToken,
    sender: &'a mpsc::UnboundedSender<Result<ModelEvent, GatewayError>>,
    usage: UsageAccumulator,
    first_byte_ms: Option<u64>,
    started: Instant,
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
struct Breaker {
    failures: Vec<std::time::Instant>,
    consecutive_timeouts: u32,
    open_until: Option<Instant>,
    half_open_in_flight: bool,
}

enum Permit {
    Call,
    Probe,
    Open(Duration),
}

impl Breaker {
    fn acquire(&mut self, now: Instant, routing: &RoutingConfig) -> Permit {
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

    fn is_open(&mut self, now: Instant, routing: &RoutingConfig) -> bool {
        if let Some(until) = self.open_until {
            return now < until || self.half_open_in_flight;
        }
        self.prune(now, routing.window);
        self.failures.len() as u32 >= routing.failures
            || self.consecutive_timeouts >= CONSECUTIVE_TIMEOUTS
    }

    fn success(&mut self, probe: bool, now: Instant, routing: &RoutingConfig) {
        self.consecutive_timeouts = 0;
        self.half_open_in_flight = false;
        if probe {
            self.open_until = None;
            self.failures.clear();
            return;
        }
        self.prune(now, routing.window);
    }

    /// Returns `true` when the breaker is now open.
    fn failure(&mut self, timeout: bool, now: Instant, routing: &RoutingConfig) -> bool {
        self.half_open_in_flight = false;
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

    fn neutral(&mut self, probe: bool) {
        self.consecutive_timeouts = 0;
        if probe {
            self.half_open_in_flight = false;
        }
    }

    fn health(
        &mut self,
        now: Instant,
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

    fn prune(&mut self, now: Instant, window: Duration) {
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

fn is_ollama_loading(provider: &Provider, error: &GatewayError) -> bool {
    provider.protocol == Protocol::Ollama
        && matches!(
            error,
            GatewayError::Overloaded { .. } | GatewayError::Server { status: 500 }
        )
}

/// Ollama answers 500 while loading a model; expose it as the overloaded class
/// so retry and UI copy match the design.
fn normalize_ollama_error(provider: &Provider, error: GatewayError) -> GatewayError {
    if provider.protocol == Protocol::Ollama
        && matches!(error, GatewayError::Server { status: 500 })
    {
        GatewayError::Overloaded { retry_after: None }
    } else {
        error
    }
}

fn probe_error_code(error: &GatewayError) -> &'static str {
    match error {
        GatewayError::Auth => "auth",
        GatewayError::RateLimited { .. } => "rate_limited",
        GatewayError::Timeout => "timeout",
        GatewayError::Network(_) => "network",
        GatewayError::Overloaded { .. } | GatewayError::Server { .. } => "server",
        GatewayError::Client { .. } | GatewayError::Cancelled | GatewayError::BudgetExhausted => {
            "unexpected"
        }
    }
}

fn probe_client() -> Result<reqwest::Client, GatewayError> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|error| GatewayError::Network(error.to_string()))
}

fn retry_delay(error: &GatewayError, attempt: u32) -> Duration {
    match error {
        GatewayError::RateLimited { retry_after } => *retry_after,
        GatewayError::Overloaded {
            retry_after: Some(delay),
        } => *delay,
        _ => RETRY_DELAYS
            .get(attempt.saturating_sub(1) as usize)
            .copied()
            .unwrap_or(Duration::from_secs(45)),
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

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Barrier, Mutex};

    use super::*;

    fn failure_until_open(breaker: &mut Breaker, routing: &RoutingConfig, now: Instant) {
        for _ in 0..routing.failures {
            breaker.failure(false, now, routing);
        }
    }

    #[test]
    fn breaker_opens_after_five_failures_in_the_window() {
        let routing = RoutingConfig::default();
        let now = Instant::now();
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
        let now = Instant::now();
        let mut breaker = Breaker::default();
        breaker.failure(true, now, &routing);
        breaker.failure(true, now, &routing);
        breaker.failure(false, now, &routing);
        assert!(!breaker.failure(true, now, &routing));
        assert!(!breaker.failure(true, now, &routing));
        assert!(
            breaker.failure(true, now, &routing),
            "the third timeout opens"
        );
        let later = now + routing.cooldown + Duration::from_secs(1);
        assert!(matches!(breaker.acquire(later, &routing), Permit::Probe));
    }

    #[test]
    fn half_open_allows_exactly_one_concurrent_probe() {
        let routing = RoutingConfig::default();
        let now = Instant::now();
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
        let now = Instant::now();
        let mut breaker = Breaker::default();
        breaker.failure(false, now, &routing);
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
        };
        assert_eq!(estimate_input_tokens(&request), 10);
    }
}
