//! Host-side projections and domain adapters for the Gateway contract.

use std::collections::HashMap;
use std::io;
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::Duration;

use futures_util::{StreamExt, future::BoxFuture, stream};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use windagent_gateway_api::*;
use windagent_types::{Failure, ModelId, ModelRef, ProviderId, SessionId, TurnId};

pub type Snapshot = Arc<RwLock<GatewaySnapshot>>;

/// How long a refused message waits for the event that says why the call ended.
const LIVE_CLOSE_WAIT: Duration = Duration::from_secs(5);

/// How long the host, while stopping, waits for the gateway to drop its leases.
const LEASES_CLOSE_WAIT: Duration = Duration::from_millis(500);

pub fn accept_snapshot(cache: &Snapshot, next: GatewaySnapshot) {
    let mut snapshot = cache.write().unwrap_or_else(PoisonError::into_inner);
    if next.instance == snapshot.instance && next.revision > snapshot.revision {
        *snapshot = next;
    }
}

pub fn install_snapshot(cache: &Snapshot, next: GatewaySnapshot) {
    *cache.write().unwrap_or_else(PoisonError::into_inner) = next;
}

/// State owned by the host and sent to each new Gateway instance.
pub struct GatewayReplay {
    settings: RwLock<GatewaySettings>,
    daily_usage: Mutex<Option<DailyUsageSeed>>,
    leases: Mutex<LeaseBook>,
}

#[derive(Default)]
struct LeaseBook {
    active: HashMap<String, LoopbackRegistration>,
    /// A direct connection, usable during introduce before Service is ready.
    peer: Option<Arc<dyn GatewayService>>,
    /// Counts the instances introduced so far.
    era: u64,
    closed: bool,
}

impl GatewayReplay {
    pub fn new(settings: GatewaySettings) -> Self {
        Self {
            settings: RwLock::new(settings),
            daily_usage: Mutex::default(),
            leases: Mutex::default(),
        }
    }

    pub fn settings(&self) -> GatewaySettings {
        self.settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    pub async fn introduce(
        &self,
        peer: Arc<dyn GatewayService>,
        snapshot: &Snapshot,
    ) -> Result<Vec<Failure>, Failure> {
        peer.configure(self.settings()).await?;
        let seed = self
            .daily_usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if let Some(seed) = seed {
            peer.seed_daily_usage(seed);
        }
        let registrations: Vec<_> = {
            let mut leases = self.leases.lock().unwrap_or_else(PoisonError::into_inner);
            leases.peer = Some(Arc::clone(&peer));
            leases.era += 1;
            leases.active.values().cloned().collect()
        };
        let mut unavailable_ports = Vec::new();
        for registration in registrations {
            let id = registration.id.clone();
            if !self.contains_lease(&id) {
                continue;
            }
            match peer.loopback_acquire(registration).await {
                Ok(_) => {
                    // A drop can overtake the acquire on the new connection.
                    if !self.contains_lease(&id) {
                        peer.loopback_release(id).await?;
                    }
                }
                Err(error) if matches!(error.code, windagent_types::ErrorCode::Internal) => {
                    // Asking again for a taken port could cost a live lease
                    // its own port on the next restart.
                    self.leases
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .active
                        .remove(&id);
                    unavailable_ports.push(error);
                }
                Err(error) => return Err(error),
            }
        }
        install_snapshot(snapshot, peer.snapshot().await?);
        // A change posted before the line above belonged to an unknown instance.
        accept_snapshot(snapshot, peer.snapshot().await?);
        Ok(unavailable_ports)
    }

    fn era(&self) -> u64 {
        self.leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .era
    }

    fn contains_lease(&self, id: &str) -> bool {
        self.leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .contains_key(id)
    }

    fn retire(
        &self,
        id: &str,
        service: &Arc<dyn GatewayService>,
    ) -> Option<Arc<dyn GatewayService>> {
        let mut leases = self.leases.lock().unwrap_or_else(PoisonError::into_inner);
        leases.active.remove(id)?;
        Some(Arc::clone(leases.peer.as_ref().unwrap_or(service)))
    }
}

pub struct GatewayPort {
    pub service: Arc<dyn GatewayService>,
    snapshot: Snapshot,
    replay: Arc<GatewayReplay>,
}

impl GatewayPort {
    pub fn new(
        service: Arc<dyn GatewayService>,
        snapshot: Snapshot,
        replay: Arc<GatewayReplay>,
    ) -> Self {
        Self {
            service,
            snapshot,
            replay,
        }
    }

    pub async fn ready(&self) -> Result<(), Failure> {
        if self.read(|snapshot| snapshot.revision == 0) {
            self.accept(self.service.snapshot().await?);
        }
        Ok(())
    }

    pub fn seed_daily_usage(&self, seed: DailyUsageSeed) {
        *self
            .replay
            .daily_usage
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(seed.clone());
        self.service.seed_daily_usage(seed);
    }

    pub fn desired_auto_routing(&self) -> Option<auto_config::Config> {
        self.replay
            .settings
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .auto_routing
            .clone()
    }

    pub async fn configure_auto_routing(
        &self,
        config: Option<auto_config::Config>,
    ) -> Result<(), Failure> {
        self.replay
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .auto_routing = config.clone();
        self.accept(self.service.configure_auto_routing(config).await?);
        Ok(())
    }

    pub async fn configure_selection(
        &self,
        providers: Vec<ProviderId>,
        models: Vec<ModelRef>,
        paid: Vec<ModelRef>,
    ) -> Result<(), Failure> {
        {
            let mut settings = self
                .replay
                .settings
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            settings.disabled_providers = providers.clone();
            settings.disabled_models = models.clone();
            settings.enabled_paid_models = paid.clone();
        }
        self.accept(
            self.service
                .configure_selection(providers, models, paid)
                .await?,
        );
        Ok(())
    }

    pub fn accept(&self, snapshot: GatewaySnapshot) {
        accept_snapshot(&self.snapshot, snapshot);
    }

    fn read<T>(&self, read: impl FnOnce(&GatewaySnapshot) -> T) -> T {
        read(&self.snapshot.read().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn list(&self) -> Vec<CatalogEntry> {
        self.read(|snapshot| {
            snapshot
                .catalog
                .iter()
                .map(|row| row.model.clone())
                .collect()
        })
    }

    pub fn list_now(&self) -> Vec<CatalogEntry> {
        self.read(|snapshot| {
            snapshot
                .catalog
                .iter()
                .filter(|row| {
                    row.model.provider_id.as_str() != CODEX_PROVIDER_ID
                        || snapshot.codex_connected == Some(true)
                })
                .map(|row| row.model.clone())
                .collect()
        })
    }

    pub async fn list_async(&self) -> Vec<CatalogEntry> {
        let has_codex = self.read(|snapshot| {
            snapshot
                .catalog
                .iter()
                .any(|row| row.model.provider_id.as_str() == CODEX_PROVIDER_ID)
        });
        self.discover(true, has_codex, false).await;
        self.list_now()
    }

    pub async fn discover(&self, ollama: bool, codex: bool, notify: bool) {
        if let Ok(snapshot) = self.service.discover(ollama, codex, notify).await {
            self.accept(snapshot);
        }
    }

    pub fn ollama_discovery_stale(&self) -> bool {
        let now_ms = windagent_clock::now_ms().max(0) as u64;
        self.read(|snapshot| {
            snapshot
                .ollama_fresh_until_ms
                .is_none_or(|until| until <= now_ms)
        })
    }

    pub fn codex_status_cached(&self) -> Option<bool> {
        self.read(|snapshot| snapshot.codex_connected)
    }

    pub async fn codex_signed_in(&self) -> bool {
        self.discover(false, true, false).await;
        self.codex_status_cached() == Some(true)
    }

    pub fn providers(&self) -> Vec<Provider> {
        self.read(|snapshot| snapshot.providers.clone())
    }

    pub fn credentials(&self) -> Vec<CredentialStatus> {
        self.read(|snapshot| snapshot.credentials.clone())
    }

    pub fn credential_ready(&self, provider: &ProviderId) -> bool {
        self.read(|snapshot| {
            snapshot
                .credentials
                .iter()
                .any(|status| &status.provider_id == provider && status.has_key)
        })
    }

    pub fn provider_enabled(&self, provider: &ProviderId) -> bool {
        self.read(|snapshot| !snapshot.disabled_providers.contains(provider))
    }

    pub fn is_model_switched_on(&self, provider: &ProviderId, model: &ModelId) -> bool {
        self.read(|snapshot| {
            catalog_row(snapshot, provider, model).is_some_and(|row| row.switched_on)
        })
    }

    pub fn is_model_enabled(&self, provider: &ProviderId, model: &ModelId) -> bool {
        self.read(|snapshot| {
            !snapshot.disabled_providers.contains(provider)
                && catalog_row(snapshot, provider, model).is_some_and(|row| row.switched_on)
        })
    }

    pub fn is_chat_model(&self, provider: &ProviderId, model: &ModelId) -> bool {
        self.read(|snapshot| {
            catalog_row(snapshot, provider, model).map_or_else(
                || !is_non_chat_model_name(model.as_str(), ""),
                |row| row.chat,
            )
        })
    }

    pub fn auto_routing(&self) -> Option<auto_config::Config> {
        self.read(|snapshot| snapshot.auto_routing.clone())
    }

    pub fn diagnostics(&self) -> GatewayDiagnostics {
        let now_ms = windagent_clock::now_ms().max(0) as u64;
        self.read(|snapshot| {
            let age_ms = now_ms.saturating_sub(snapshot.taken_at_ms);
            snapshot.diagnostics.clone().aged(age_ms)
        })
    }

    pub async fn budget_status(&self) -> Result<Vec<BudgetStatus>, Failure> {
        self.service.budget_status().await
    }

    pub async fn model_cost_usd(
        &self,
        provider: &ProviderId,
        model: &ModelId,
        input: u64,
        output: u64,
    ) -> Option<String> {
        self.service
            .model_cost(
                ModelRef {
                    provider_id: provider.clone(),
                    model_id: model.clone(),
                },
                input,
                output,
            )
            .await
            .ok()
            .flatten()
    }

    pub async fn ollama_status(&self) -> Result<OllamaStatusResult, Failure> {
        self.service.ollama_status().await
    }

    pub async fn configure(&self, settings: GatewaySettings) -> Result<(), Failure> {
        *self
            .replay
            .settings
            .write()
            .unwrap_or_else(PoisonError::into_inner) = settings.clone();
        self.accept(self.service.configure(settings).await?);
        Ok(())
    }

    pub async fn upsert_provider(&self, provider: Provider) -> Result<(), CatalogError> {
        self.accept(self.service.upsert_provider(provider).await?);
        Ok(())
    }

    pub async fn upsert_model(&self, model: CatalogModel) -> Result<(), CatalogError> {
        self.accept(self.service.upsert_model(model).await?);
        Ok(())
    }

    pub async fn set_credential(
        &self,
        provider: ProviderId,
        value: String,
        test: bool,
    ) -> Result<(), Failure> {
        self.accept(
            self.service
                .set_credential(provider, CredentialValue(value), test)
                .await?,
        );
        Ok(())
    }

    pub async fn refresh(&self, provider: &ProviderId) -> Result<u64, CatalogError> {
        let (count, snapshot) = self.service.refresh(provider.clone()).await?;
        self.accept(snapshot);
        Ok(count)
    }

    pub async fn clear_provider_quarantine(&self, provider: &ProviderId) -> Result<(), Failure> {
        self.accept(self.service.clear_quarantine(provider.clone()).await?);
        Ok(())
    }
}

fn catalog_row<'a>(
    snapshot: &'a GatewaySnapshot,
    provider: &ProviderId,
    model: &ModelId,
) -> Option<&'a CatalogRow> {
    snapshot
        .catalog
        .iter()
        .find(|row| &row.model.provider_id == provider && &row.model.model_id == model)
}

impl ModelGateway for GatewayPort {
    fn stream(
        &self,
        request: ModelRequest,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        self.stream_with_meta(request, CallMeta::default(), cancel)
    }

    fn stream_with_meta(
        &self,
        request: ModelRequest,
        meta: CallMeta,
        cancel: CancellationToken,
    ) -> impl futures_util::Stream<Item = Result<ModelEvent, GatewayError>> + Send + 'static {
        let stream = self.service.model_stream(request, meta);
        stream::unfold(Some((stream, cancel)), |state| async move {
            let (mut stream, cancel) = state?;
            tokio::select! {
                biased;
                () = cancel.cancelled() => Some((Err(GatewayError::Cancelled), None)),
                item = stream.next() => item.map(|item| (item, Some((stream, cancel)))),
            }
        })
        .boxed()
    }

    async fn resolve_auto(&self, input: AutoResolveInput) -> Result<AutoResolution, GatewayError> {
        self.service.resolve_auto(input).await
    }
}

impl ModelService for GatewayPort {
    fn has_key(&self, provider: &ProviderId) -> bool {
        self.read(|snapshot| snapshot.stored_keys.contains(provider))
    }

    fn max_output_tokens(&self, model: &ModelRef) -> Option<u64> {
        self.read(|snapshot| {
            catalog_row(snapshot, &model.provider_id, &model.model_id)?
                .model
                .max_output_tokens
        })
    }

    fn call(&self, request: ModelRequest, cancel: CancellationToken) -> ModelStream {
        self.stream(request, cancel).boxed()
    }

    fn choose(
        &self,
        input: AutoResolveInput,
    ) -> BoxFuture<'_, Result<AutoResolution, GatewayError>> {
        Box::pin(self.resolve_auto(input))
    }

    fn decider(&self, spec: &str) -> Result<Arc<dyn DecisionClient>, String> {
        let (backend, model) = spec
            .split_once(':')
            .ok_or_else(|| format!("decision model '{spec}' không đúng định dạng backend:model"))?;
        let backend = backend.trim().to_ascii_lowercase();
        let model = model.trim();
        if model.is_empty() {
            return Err("decision model thiếu tên model".into());
        }
        let backend = match backend.as_str() {
            "gemini" if self.has_key(&ProviderId::from("gemini")) => DecisionBackend::Gemini,
            "openrouter" if self.has_key(&ProviderId::from("openrouter")) => {
                DecisionBackend::Openrouter
            }
            "gemini" => return Err("chưa có Gemini API key cho decision model".into()),
            "openrouter" => return Err("chưa có OpenRouter API key cho decision model".into()),
            "ollama" => DecisionBackend::Ollama,
            other => return Err(format!("decision backend không hỗ trợ '{other}'")),
        };
        Ok(Arc::new(DecisionPort {
            service: Arc::clone(&self.service),
            target: DecisionBackendRef {
                backend,
                model: model.into(),
            },
            browser: false,
        }))
    }

    fn browser_decider<'a>(
        &'a self,
        configured: Option<&'a DecisionBackendRef>,
    ) -> BoxFuture<'a, Result<Arc<dyn DecisionClient>, String>> {
        Box::pin(async move {
            let target = self.service.browser_decider(configured.cloned()).await?;
            Ok(Arc::new(DecisionPort {
                service: Arc::clone(&self.service),
                target,
                browser: true,
            }) as _)
        })
    }

    fn open_live(&self, setup: Value) -> BoxFuture<'_, Result<LiveSocket, LiveError>> {
        Box::pin(async move {
            let id = uuid::Uuid::new_v4().to_string();
            let mut frames = self.service.live(id.clone(), setup);
            match frames.next().await {
                Some(Ok(LiveFrame::Opened)) => {}
                Some(Err(error)) => return Err(error),
                _ => return Err(LiveError::Refused("Phiên Gemini Live đã kết thúc.".into())),
            }
            let service = Arc::clone(&self.service);
            let (out, mut messages) = mpsc::channel(32);
            let (events, incoming) = mpsc::unbounded_channel();
            tokio::spawn(async move {
                let send = async {
                    while let Some(message) = messages.recv().await {
                        if let Err(error) = service.live_send(id.clone(), message).await {
                            // The call has ended; why is still on its way
                            // through `receive`.
                            tokio::time::sleep(LIVE_CLOSE_WAIT).await;
                            let _ = events.send(LiveEvent::Closed {
                                reason: Some(error.to_string()),
                            });
                            return;
                        }
                    }
                };
                let receive = async {
                    while let Some(frame) = frames.next().await {
                        match frame {
                            Ok(LiveFrame::Event(event)) => {
                                let closed = matches!(event, LiveEvent::Closed { .. });
                                if events.send(event).is_err() || closed {
                                    return;
                                }
                            }
                            Err(error) => {
                                let _ = events.send(LiveEvent::Closed {
                                    reason: Some(error.to_string()),
                                });
                                return;
                            }
                            Ok(LiveFrame::Opened) => {}
                        }
                    }
                    let _ = events.send(LiveEvent::Closed {
                        reason: Some("Phiên Gemini Live đã kết thúc.".into()),
                    });
                };
                tokio::select! {
                    () = events.closed() => {}
                    () = send => {}
                    () = receive => {}
                }
            });
            Ok(LiveSocket {
                out,
                events: incoming,
            })
        })
    }

    fn transcribe(&self, model: String, wav: Vec<u8>) -> BoxFuture<'_, Result<String, String>> {
        Box::pin(async move {
            self.service
                .transcribe(model, windagent_text::encode_base64(&wav))
                .await
        })
    }
}

struct DecisionPort {
    service: Arc<dyn GatewayService>,
    target: DecisionBackendRef,
    browser: bool,
}

impl DecisionClient for DecisionPort {
    fn backend(&self) -> DecisionBackend {
        self.target.backend
    }
    fn model(&self) -> &str {
        &self.target.model
    }
    fn decide<'a>(&'a self, request: &'a DecisionRequest) -> DecisionFuture<'a> {
        self.service
            .decide(self.target.clone(), self.browser, request.clone())
    }
}

impl WebSearch for GatewayPort {
    fn search<'a>(
        &'a self,
        request: &'a SearchRequest,
        settings: Option<&'a WebSearchSettings>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<SearchOutput, SearchError>> {
        Box::pin(async move {
            tokio::select! {
                () = cancel.cancelled() => Err(SearchError::Cancelled),
                result = self.service.search(request.clone(), settings.cloned()) => result,
            }
        })
    }
}

pub struct LoopbackRun {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub model: ModelRef,
    pub cancel: CancellationToken,
}

pub struct LoopbackLease {
    replay: Arc<GatewayReplay>,
    service: Arc<dyn GatewayService>,
    id: String,
    address: LoopbackAddress,
    ended: CancellationToken,
}

impl LoopbackLease {
    pub fn port(&self) -> u16 {
        self.address.port
    }
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port())
    }
    pub fn token(&self) -> &str {
        &self.address.token
    }

    pub async fn release(self) {
        if let Some(peer) = self.replay.retire(&self.id, &self.service) {
            let _ = peer.loopback_release(self.id.clone()).await;
        }
    }
}

impl Drop for LoopbackLease {
    fn drop(&mut self) {
        self.ended.cancel();
        if let Some(peer) = self.replay.retire(&self.id, &self.service) {
            peer.loopback_revoke(self.id.clone());
        }
    }
}

impl GatewayPort {
    pub async fn acquire(&self, run: LoopbackRun) -> io::Result<LoopbackLease> {
        let service = Arc::clone(&self.service);
        let replay = Arc::clone(&self.replay);
        // If the caller drops the acquire future after the peer bound the
        // lease, dropping the task's output still revokes the token.
        tokio::spawn(async move {
            let id = uuid::Uuid::new_v4().to_string();
            let mut registration = LoopbackRegistration {
                id: id.clone(),
                session_id: run.session_id,
                turn_id: run.turn_id,
                model: run.model,
                resume: None,
            };
            let address = loop {
                let era = replay.era();
                let address = service
                    .loopback_acquire(registration.clone())
                    .await
                    .map_err(|failure| io::Error::other(failure.message.into_string()))?;
                windagent_redaction::register_secret(&address.token);
                let mut leases = replay.leases.lock().unwrap_or_else(PoisonError::into_inner);
                if leases.closed {
                    drop(leases);
                    service.loopback_revoke(id);
                    return Err(io::Error::other("Host đang tắt."));
                }
                // An instance introduced meanwhile may not know this lease;
                // one that does answers with the same address.
                if leases.era != era {
                    continue;
                }
                registration.resume = Some(address.clone());
                leases.active.insert(id.clone(), registration);
                break address;
            };
            let ended = CancellationToken::new();
            let lease = LoopbackLease {
                replay: Arc::clone(&replay),
                service: Arc::clone(&service),
                id: id.clone(),
                address,
                ended: ended.clone(),
            };
            tokio::spawn(async move {
                tokio::select! {
                    () = ended.cancelled() => {}
                    () = run.cancel.cancelled() => {
                        if let Some(peer) = replay.retire(&id, &service) {
                            peer.loopback_revoke(id);
                        }
                    }
                }
            });
            Ok(lease)
        })
        .await
        .map_err(io::Error::other)?
    }

    pub async fn shutdown_all(&self) {
        let peer = {
            let mut leases = self
                .replay
                .leases
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            leases.closed = true;
            // Nothing to drop: do not start a gateway only to say so.
            if leases.active.is_empty() {
                return;
            }
            leases.active.clear();
            leases.peer.clone()
        };
        let peer = peer.unwrap_or_else(|| Arc::clone(&self.service));
        let _ = tokio::time::timeout(LEASES_CLOSE_WAIT, peer.loopback_shutdown()).await;
    }
}
