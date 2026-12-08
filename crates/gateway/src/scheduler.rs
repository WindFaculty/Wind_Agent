//! Call scheduling: provider resolution, credentials, retries before the first
//! byte, the per-provider circuit breaker and usage accounting (DES-G3-052).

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
    AuthKind, CallId, ErrorCode, ModelId, ModelRef, Protocol, ProviderId,
};
use zeroize::Zeroizing;

use crate::adapters;
use crate::catalog::{
    CatalogError, ModelCatalog, ModelCatalogEntry, ResolvedModel, fetch_remote_models,
};
use crate::credentials::{CredentialSource, PlatformCredentials};
use crate::error::GatewayError;
use crate::providers::{DEFAULT_IDLE_TIMEOUT, Provider};
use crate::types::{ModelEvent, ModelGateway, ModelRequest, Usage};

const MAX_ATTEMPTS: u32 = 3;
const RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(15),
    Duration::from_secs(45),
];
const BREAKER_THRESHOLD: u32 = 5;
const BREAKER_OPEN: Duration = Duration::from_secs(60);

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

#[derive(Debug, Clone)]
pub struct GatewayConfig {
    pub catalog_path: PathBuf,
    pub profile: Profile,
    pub idle_timeout: Duration,
}

impl GatewayConfig {
    #[must_use]
    pub fn new(catalog_path: impl Into<PathBuf>, profile: Profile) -> Self {
        Self {
            catalog_path: catalog_path.into(),
            profile,
            idle_timeout: DEFAULT_IDLE_TIMEOUT,
        }
    }

    #[must_use]
    pub fn with_idle_timeout(mut self, idle_timeout: Duration) -> Self {
        self.idle_timeout = idle_timeout;
        self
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
    breakers: Mutex<HashMap<ProviderId, Breaker>>,
}

impl Gateway {
    /// Builds a gateway whose catalog lives at `config.catalog_path`.
    pub fn new(
        config: GatewayConfig,
        credentials: Arc<dyn CredentialSource>,
        usage: Arc<dyn UsageSink>,
    ) -> Result<Self, CatalogError> {
        let catalog = ModelCatalog::load(config.catalog_path)?;
        Ok(Self {
            inner: Arc::new(Inner {
                catalog: RwLock::new(catalog),
                clients: Mutex::new(HashMap::new()),
                credentials,
                usage,
                idle_timeout: config.idle_timeout,
                breakers: Mutex::new(HashMap::new()),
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

    #[must_use]
    pub fn list(&self) -> Vec<ModelCatalogEntry> {
        let catalog = self
            .inner
            .catalog
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        catalog.list(self.inner.credentials.as_ref())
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

    /// Starts one model call and returns its event stream. Retries happen
    /// inside the returned stream, never after the first event.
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
        let outcome = self.call(&req, &mut context, &mut protocol).await;
        let record = UsageRecord {
            call_id: req.call_id.clone(),
            provider_id: req.model.provider_id.clone(),
            model_id: req.model.model_id.clone(),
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
    ) -> Result<(), GatewayError> {
        if context.cancel.is_cancelled() {
            return Err(GatewayError::Cancelled);
        }
        let resolved = self.resolve(&req.model)?;
        *protocol = Some(resolved.provider.protocol);

        match self.acquire_breaker(&resolved.provider.id) {
            Permit::Open(delay) => {
                return Err(GatewayError::Overloaded {
                    retry_after: Some(delay),
                });
            }
            Permit::Call | Permit::Probe => {}
        }

        let outcome = self.attempts(&resolved, req, context).await;

        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(breaker) = breakers.get_mut(&resolved.provider.id) {
            match &outcome {
                Ok(()) => breaker.success(),
                Err(GatewayError::Cancelled) => breaker.cancelled(),
                Err(error) if error.is_provider_failure() => breaker.failure(Instant::now()),
                Err(_) => breaker.success(),
            }
        }
        outcome
    }

    fn resolve(&self, reference: &ModelRef) -> Result<ResolvedModel, GatewayError> {
        let catalog = self
            .catalog
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        catalog.resolve(reference)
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

    async fn attempts(
        &self,
        resolved: &ResolvedModel,
        req: &ModelRequest,
        context: &mut CallContext<'_>,
    ) -> Result<(), GatewayError> {
        let client = self.client_for(&resolved.provider)?;
        let cancel = context.cancel;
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
                Protocol::Ollama => {
                    return Err(GatewayError::Network(
                        "the Ollama adapter is not implemented yet".to_string(),
                    ));
                }
            };
            match result {
                Ok(()) => return Ok(()),
                Err(error) => {
                    let emitted = context.first_byte_ms.is_some();
                    if !emitted
                        && attempt < MAX_ATTEMPTS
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

    fn acquire_breaker(&self, provider_id: &ProviderId) -> Permit {
        let mut breakers = self
            .breakers
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        breakers
            .entry(provider_id.clone())
            .or_default()
            .acquire(Instant::now())
    }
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
    consecutive_failures: u32,
    open_until: Option<Instant>,
    half_open_in_flight: bool,
}

enum Permit {
    Call,
    Probe,
    Open(Duration),
}

impl Breaker {
    fn acquire(&mut self, now: Instant) -> Permit {
        match self.open_until {
            Some(until) if now < until => Permit::Open(until - now),
            Some(_) => {
                if self.half_open_in_flight {
                    return Permit::Open(Duration::from_millis(100));
                }
                self.half_open_in_flight = true;
                Permit::Probe
            }
            None if self.consecutive_failures >= BREAKER_THRESHOLD => {
                self.open_until = Some(now + BREAKER_OPEN);
                Permit::Open(BREAKER_OPEN)
            }
            None => Permit::Call,
        }
    }

    fn success(&mut self) {
        self.consecutive_failures = 0;
        self.open_until = None;
        self.half_open_in_flight = false;
    }

    fn failure(&mut self, now: Instant) {
        self.half_open_in_flight = false;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.open_until.is_some() || self.consecutive_failures >= BREAKER_THRESHOLD {
            self.open_until = Some(now + BREAKER_OPEN);
        }
    }

    fn cancelled(&mut self) {
        self.half_open_in_flight = false;
    }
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
