//! Router client: REST submission, SSE consumption and the `ModelPort`
//! implementation used by the Wind agent (ADR-017 §3.5).
//!
//! The client submits one logical request and follows it; it **never** retries a
//! provider. When the SSE connection drops it reconnects with the last sequence
//! number it saw (`after_seq`), which replays the authoritative server-side log
//! without creating a new attempt (ROUTER-02/ROUTER-05). Cancellation is
//! forwarded to `POST .../cancel`; the server owns the effective stop.

use std::sync::Arc;
use std::time::Duration;

use wind_agent::ports::model_port::{
    AttemptSummary, ConsumeOutcome as AgentConsumeOutcome, ModelError, ModelOutcome, ModelPort,
    ModelStreamConsumer, PricingInfo, ResolvedModelInfo,
};
use wind_kernel::{ErrorCode, RuntimeError};
use wind_model::application::AttemptRecord;
use wind_model::catalog::StaticModelCatalog;
use wind_model::domain::{
    CancelToken, ModelRequest, ModelStreamEvent, ProviderError, ProviderErrorKind, Timestamp,
};

use crate::pool::QuotaWindow;
use crate::progress::{RouterProgress, RouterProgressSink};
use crate::protocol::{
    decode_event, CreateRequest, ListRequestsResponse, MetaResponse, RequestState,
    RequestStatusResponse, API_VERSION, API_VERSION_HEADER, MODEL_EVENT_NAME,
};
use crate::timeout::is_meaningful_event;

/// Upper bound on client reconnect attempts for one SSE read loop. This is
/// connection recovery, not provider retry: it can never start a new attempt.
const MAX_RECONNECTS: u32 = 32;
const RECONNECT_DELAY_MS: u64 = 20;
const CANCEL_POLL_MS: u64 = 50;
/// Status poll cadence for the progress observer. It only reads state; it can
/// never open an attempt.
const PROGRESS_POLL_MS: u64 = 100;
/// A retry whose next-eligible moment is this close is reported as a key switch
/// rather than a cooldown wait.
const KEY_SWITCH_THRESHOLD_MS: u64 = 1_500;

/// Whether the consumer wants the SSE read to continue. `Stop` aborts the local
/// read; the caller is expected to send a cancel request next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SseControl {
    Continue,
    Stop,
}

/// Result of one SSE read (or a resumed read).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StreamOutcome {
    /// Highest sequence number delivered.
    pub last_seq: u64,
    /// True when the sink asked to stop before the stream reached terminal.
    pub stopped: bool,
}

/// Client-side transport/protocol errors. Deliberately owned strings so no
/// infrastructure type leaks into the public surface.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RouterClientError {
    #[error("transport failure: {0}")]
    Transport(String),
    #[error("unexpected HTTP status {0}")]
    HttpStatus(u16),
    #[error("model request not found")]
    NotFound,
    #[error("idempotency conflict: the key already exists with a different payload")]
    Conflict,
    #[error("event stream closed before the request reached a terminal state")]
    StreamClosed,
    #[error("router service API version mismatch: expected {expected}, found {found}")]
    ApiMismatch { expected: u32, found: String },
    #[error("router service has no retention policy attached")]
    RetentionDisabled,
    #[error("router service has no configuration path attached for reload")]
    ReloadDisabled,
    #[error("router service rejected the reload: {0}")]
    ReloadRejected(String),
    #[error("protocol decode failure: {0}")]
    Decode(String),
    #[error("invalid base URL: {0}")]
    InvalidUrl(String),
}

/// Low-level HTTP/SSE client for the router service.
#[derive(Clone)]
pub struct RouterClient {
    base_url: String,
    token: Option<String>,
    http: reqwest::Client,
}

impl RouterClient {
    pub fn new(
        base_url: impl Into<String>,
        token: Option<String>,
    ) -> Result<Self, RouterClientError> {
        let base_url = base_url.into();
        if !base_url.starts_with("http://") && !base_url.starts_with("https://") {
            return Err(RouterClientError::InvalidUrl(base_url));
        }
        // The router keeps a live stream alive with an SSE keep-alive every
        // 15 s, so a read that stays silent for six intervals is a dead
        // connection, not a quiet one. Without these bounds a half-open TCP
        // connection stalls the caller forever: the per-request deadline is
        // enforced by the router, and a dead router enforces nothing.
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(90))
            .build()
            .map_err(|error| RouterClientError::Transport(error.to_string()))?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            http,
        })
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Attach the local token (when configured) and the client's wire API
    /// version, so a version-skewed service can answer `426` precisely.
    fn apply_headers(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let request = request.header(API_VERSION_HEADER, API_VERSION.to_string());
        match &self.token {
            Some(token) => request.bearer_auth(token),
            None => request,
        }
    }

    /// `POST /v1/model-requests`. Returns the admitted (or replayed) status;
    /// `Conflict` surfaces the 409 idempotency collision.
    pub async fn submit(
        &self,
        create: &CreateRequest,
    ) -> Result<RequestStatusResponse, RouterClientError> {
        let url = format!("{}/v1/model-requests", self.base_url);
        let request = self.apply_headers(self.http.post(url).json(create));
        let response = request.send().await.map_err(transport)?;
        if response.status() == reqwest::StatusCode::CONFLICT {
            return Err(RouterClientError::Conflict);
        }
        read_status(response).await
    }

    /// `GET /v1/model-requests/{id}`.
    pub async fn status(
        &self,
        request_id: &str,
    ) -> Result<RequestStatusResponse, RouterClientError> {
        let url = format!("{}/v1/model-requests/{}", self.base_url, request_id);
        let request = self.apply_headers(self.http.get(url));
        read_status(request.send().await.map_err(transport)?).await
    }

    /// `POST /v1/model-requests/{id}/cancel`.
    pub async fn cancel(
        &self,
        request_id: &str,
    ) -> Result<RequestStatusResponse, RouterClientError> {
        let url = format!("{}/v1/model-requests/{}/cancel", self.base_url, request_id);
        let request = self.apply_headers(self.http.post(url));
        read_status(request.send().await.map_err(transport)?).await
    }

    /// `GET /v1/meta`: wire API + service version handshake.
    pub async fn meta(&self) -> Result<MetaResponse, RouterClientError> {
        let url = format!("{}/v1/meta", self.base_url);
        let request = self.apply_headers(self.http.get(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }
        let body = response.text().await.map_err(transport)?;
        serde_json::from_str(&body).map_err(|error| RouterClientError::Decode(error.to_string()))
    }

    /// `GET /metrics`: Prometheus text exposition (requires the token when the
    /// service has one configured).
    pub async fn metrics_text(&self) -> Result<String, RouterClientError> {
        let url = format!("{}/metrics", self.base_url);
        let request = self.apply_headers(self.http.get(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }
        response.text().await.map_err(transport)
    }

    /// `POST /v1/admin/prune`: run the service's retention policy over terminal
    /// requests. Returns the number of deleted logical requests.
    pub async fn prune(&self) -> Result<u64, RouterClientError> {
        let url = format!("{}/v1/admin/prune", self.base_url);
        let request = self.apply_headers(self.http.post(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT {
            return Err(RouterClientError::RetentionDisabled);
        }
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }
        let body = response.text().await.map_err(transport)?;
        let parsed: serde_json::Value = serde_json::from_str(&body)
            .map_err(|error| RouterClientError::Decode(error.to_string()))?;
        Ok(parsed
            .get("deleted_requests")
            .and_then(|value| value.as_u64())
            .unwrap_or(0))
    }

    /// `POST /v1/admin/reload`: apply the source configuration to future
    /// admissions and return the new effective policy revision.
    pub async fn reload(&self) -> Result<u64, RouterClientError> {
        let url = format!("{}/v1/admin/reload", self.base_url);
        let request = self.apply_headers(self.http.post(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::CONFLICT {
            return Err(RouterClientError::ReloadDisabled);
        }
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(RouterClientError::ReloadRejected(body));
        }
        let body = response.text().await.map_err(transport)?;
        let parsed: serde_json::Value = serde_json::from_str(&body)
            .map_err(|error| RouterClientError::Decode(error.to_string()))?;
        Ok(parsed
            .get("config_revision")
            .and_then(|value| value.as_u64())
            .unwrap_or(0))
    }

    /// `GET /v1/admin/quota-windows`: every declared quota window (Phase 5 §6.4).
    pub async fn quota_windows(&self) -> Result<Vec<QuotaWindow>, RouterClientError> {
        let url = format!("{}/v1/admin/quota-windows", self.base_url);
        let request = self.apply_headers(self.http.get(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }
        let body = response.text().await.map_err(transport)?;
        serde_json::from_str(&body).map_err(|error| RouterClientError::Decode(error.to_string()))
    }

    /// `GET /v1/admin/quota-windows/{group}`; `None` when the group declares
    /// none, which is not the same answer as "unlimited".
    pub async fn quota_window(
        &self,
        quota_group: &str,
    ) -> Result<Option<QuotaWindow>, RouterClientError> {
        let url = format!("{}/v1/admin/quota-windows/{}", self.base_url, quota_group);
        let request = self.apply_headers(self.http.get(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }
        let body = response.text().await.map_err(transport)?;
        serde_json::from_str(&body)
            .map(Some)
            .map_err(|error| RouterClientError::Decode(error.to_string()))
    }

    /// `PUT /v1/admin/quota-windows/{group}`: declare or edit a window by hand.
    /// The service validates it exactly like a configuration declaration and
    /// refuses anything it would have refused at startup.
    pub async fn put_quota_window(
        &self,
        window: &QuotaWindow,
    ) -> Result<QuotaWindow, RouterClientError> {
        let url = format!(
            "{}/v1/admin/quota-windows/{}",
            self.base_url, window.group_id
        );
        let request = self.apply_headers(self.http.put(url)).json(window);
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(RouterClientError::ReloadRejected(body));
        }
        let body = response.text().await.map_err(transport)?;
        serde_json::from_str(&body).map_err(|error| RouterClientError::Decode(error.to_string()))
    }

    /// `GET /health/live`. Returns whether the service answered liveness.
    pub async fn health_live(&self) -> Result<bool, RouterClientError> {
        self.health("/health/live").await
    }

    /// `GET /health/ready`. Returns whether the service is ready to admit a
    /// request (its durable store is reachable).
    pub async fn health_ready(&self) -> Result<bool, RouterClientError> {
        self.health("/health/ready").await
    }

    async fn health(&self, path: &str) -> Result<bool, RouterClientError> {
        let url = format!("{}{}", self.base_url, path);
        let response = self.http.get(url).send().await.map_err(transport)?;
        Ok(response.status().is_success())
    }

    /// `GET /v1/model-requests?limit=…`: recent logical requests, newest first.
    pub async fn list_requests(
        &self,
        limit: usize,
    ) -> Result<Vec<RequestStatusResponse>, RouterClientError> {
        let url = format!("{}/v1/model-requests?limit={}", self.base_url, limit);
        let request = self.apply_headers(self.http.get(url));
        let response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }
        let body = response.text().await.map_err(transport)?;
        let parsed: ListRequestsResponse = serde_json::from_str(&body)
            .map_err(|error| RouterClientError::Decode(error.to_string()))?;
        Ok(parsed.requests)
    }

    /// One SSE read pass from `after_seq`, invoking `sink` per event. Returns
    /// when the server closes the stream (terminal) or `sink` requests stop.
    pub async fn stream_once(
        &self,
        request_id: &str,
        after_seq: u64,
        sink: &mut (dyn FnMut(u64, &ModelStreamEvent) -> SseControl + Send),
    ) -> Result<StreamOutcome, RouterClientError> {
        let url = format!(
            "{}/v1/model-requests/{}/events?after_seq={}",
            self.base_url, request_id, after_seq
        );
        let request = self.apply_headers(self.http.get(url));
        let mut response = request.send().await.map_err(transport)?;
        let status = response.status();
        if status == reqwest::StatusCode::NOT_FOUND {
            return Err(RouterClientError::NotFound);
        }
        if status == reqwest::StatusCode::UPGRADE_REQUIRED {
            return Err(api_mismatch_error(response).await);
        }
        if !status.is_success() {
            return Err(RouterClientError::HttpStatus(status.as_u16()));
        }

        let mut decoder = SseDecoder::new();
        let mut cursor = after_seq;
        let mut stopped = false;
        'outer: while let Some(chunk) = response.chunk().await.map_err(transport)? {
            decoder.push(&chunk);
            while let Some(frame) = decoder.next_frame() {
                if frame.event.as_deref() != Some(MODEL_EVENT_NAME) {
                    continue;
                }
                let seq = frame
                    .id
                    .as_deref()
                    .and_then(|raw| raw.parse::<u64>().ok())
                    .unwrap_or(cursor + 1);
                let event = decode_event(&frame.data)
                    .map_err(|error| RouterClientError::Decode(error.to_string()))?;
                cursor = seq;
                if sink(seq, &event) == SseControl::Stop {
                    stopped = true;
                    break 'outer;
                }
            }
        }
        Ok(StreamOutcome {
            last_seq: cursor,
            stopped,
        })
    }

    /// Read until the request reaches a terminal state, reconnecting with the
    /// last seen sequence after a transport drop. This never re-submits the
    /// logical request.
    pub async fn stream_until_terminal(
        &self,
        request_id: &str,
        after_seq: u64,
        sink: &mut (dyn FnMut(u64, &ModelStreamEvent) -> SseControl + Send),
    ) -> Result<StreamOutcome, RouterClientError> {
        let mut cursor = after_seq;
        let mut reconnects = 0u32;
        loop {
            match self.stream_once(request_id, cursor, sink).await {
                Ok(outcome) => {
                    cursor = outcome.last_seq;
                    if outcome.stopped {
                        return Ok(outcome);
                    }
                    match self.status(request_id).await {
                        Ok(status) if status.state.is_terminal() => {
                            return Ok(StreamOutcome {
                                last_seq: cursor,
                                stopped: false,
                            });
                        }
                        Ok(_) => {}
                        Err(RouterClientError::NotFound) => {
                            return Err(RouterClientError::NotFound);
                        }
                        Err(error) => return Err(error),
                    }
                }
                Err(RouterClientError::Transport(_)) => {}
                Err(error) => return Err(error),
            }
            reconnects += 1;
            if reconnects > MAX_RECONNECTS {
                return Err(RouterClientError::StreamClosed);
            }
            tokio::time::sleep(Duration::from_millis(RECONNECT_DELAY_MS)).await;
        }
    }
}

/// `ModelPort` implementation that talks to the router service over HTTP/SSE.
///
/// It owns a private runtime so its synchronous `ModelPort::stream` can drive
/// the async client. `ModelPort::stream` must therefore be called from a
/// non-async thread (the Wind agent core is synchronous), never from inside an
/// existing async runtime.
pub struct RouterModelPort {
    client: RouterClient,
    catalog: Arc<StaticModelCatalog>,
    runtime: tokio::runtime::Runtime,
    progress: Option<Arc<dyn RouterProgressSink>>,
}

impl RouterModelPort {
    pub fn new(
        base_url: impl Into<String>,
        token: Option<String>,
    ) -> Result<Self, RouterClientError> {
        Self::from_client(RouterClient::new(base_url, token)?)
    }

    pub fn from_client(client: RouterClient) -> Result<Self, RouterClientError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| RouterClientError::Transport(error.to_string()))?;
        Ok(Self {
            client,
            catalog: Arc::new(StaticModelCatalog::builtin()),
            runtime,
            progress: None,
        })
    }

    /// Attach a progress observer (CLI renderer, diagnostics). The sink is
    /// called with secret-free [`RouterProgress`] events.
    pub fn with_progress_sink(mut self, sink: Arc<dyn RouterProgressSink>) -> Self {
        self.progress = Some(sink);
        self
    }

    pub fn client(&self) -> &RouterClient {
        &self.client
    }

    fn emit_for(&self, request_id: &str, progress: RouterProgress) {
        if let Some(sink) = &self.progress {
            sink.on_request_progress(request_id, progress);
        }
    }

    async fn run_logical_request(
        &self,
        create: &CreateRequest,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        let admitted = self
            .client
            .submit(create)
            .await
            .map_err(|error| ModelError {
                error: client_error_provider(error),
                committed: false,
                commitment_reason: None,
                attempts: Vec::new(),
            })?;
        let request_id = admitted.request_id;
        self.emit_for(
            &request_id,
            RouterProgress::Calling {
                model_id: create.model_id.clone(),
                provider_id: None,
            },
        );
        self.follow(&request_id, &create.model_id, 0, consumer, cancel)
            .await
    }

    /// Re-attach to an existing logical request without submitting anything.
    ///
    /// This is the detached-execution path (ADR-017 §3.5): after a client
    /// disconnect, the router keeps running the request and persisting events;
    /// a new client resumes from `after_seq` and reads the same committed
    /// outcome. No new physical attempt is created (ROUTER-05).
    pub fn attach(
        &self,
        request_id: &str,
        after_seq: u64,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        self.runtime.block_on(async {
            let model_id = self
                .client
                .status(request_id)
                .await
                .ok()
                .and_then(|status| {
                    status
                        .attempts
                        .last()
                        .map(|attempt| attempt.model_id.clone())
                })
                .unwrap_or_default();
            self.follow(request_id, &model_id, after_seq, consumer, cancel)
                .await
        })
    }

    /// Follow one logical request to terminal, reconnecting from `after_seq`
    /// after a transport drop, forwarding cancellation to the service and
    /// emitting progress. Shared by `stream` (fresh submit) and `attach`.
    async fn follow(
        &self,
        request_id: &str,
        model_id: &str,
        after_seq: u64,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        // Forward cancellation to the service; the server owns the effective
        // stop. Polling is cheap and keeps the synchronous ModelPort contract.
        let watcher = {
            let client = self.client.clone();
            let id = request_id.to_string();
            let token = cancel.clone();
            self.runtime.spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(CANCEL_POLL_MS)).await;
                    if token.is_cancelled() {
                        let _ = client.cancel(&id).await;
                        return;
                    }
                }
            })
        };
        let progress_watcher = self.spawn_progress_watcher(request_id, model_id);

        let mut cursor = after_seq;
        let mut consumer_error: Option<ProviderError> = None;
        let mut draining = false;
        let mut receiving_sent = false;
        let mut sink = |_seq: u64, event: &ModelStreamEvent| -> SseControl {
            if !receiving_sent && is_meaningful_event(event) {
                receiving_sent = true;
                self.emit_for(
                    request_id,
                    RouterProgress::Receiving {
                        model_id: model_id.to_string(),
                    },
                );
            }
            if draining {
                return SseControl::Continue;
            }
            match consumer.on_event(event) {
                Ok(AgentConsumeOutcome::Continue) => SseControl::Continue,
                Ok(AgentConsumeOutcome::Stop) => {
                    draining = true;
                    SseControl::Stop
                }
                Err(error) => {
                    consumer_error = Some(error);
                    draining = true;
                    SseControl::Stop
                }
            }
        };

        let stream_result: Result<(), RouterClientError> = loop {
            match self
                .client
                .stream_until_terminal(request_id, cursor, &mut sink)
                .await
            {
                Ok(outcome) => {
                    cursor = outcome.last_seq;
                    if outcome.stopped {
                        let _ = self.client.cancel(request_id).await;
                        continue;
                    }
                    break Ok(());
                }
                Err(error) => break Err(error),
            }
        };
        watcher.abort();
        if let Some(handle) = progress_watcher {
            handle.abort();
        }
        stream_result.map_err(|error| ModelError {
            error: client_error_provider(error),
            committed: false,
            commitment_reason: None,
            attempts: Vec::new(),
        })?;

        let final_status = self
            .client
            .status(request_id)
            .await
            .map_err(|error| ModelError {
                error: client_error_provider(error),
                committed: false,
                commitment_reason: None,
                attempts: Vec::new(),
            })?;
        self.emit_for(
            request_id,
            RouterProgress::Completed {
                model_id: model_id.to_string(),
                state: final_status.state,
            },
        );

        let attempts = to_attempt_summaries(&final_status.attempts);
        if let Some(error) = consumer_error {
            return Err(ModelError {
                error,
                committed: final_status.committed,
                commitment_reason: final_status.commitment_reason,
                attempts,
            });
        }
        match final_status.state {
            RequestState::Succeeded => {
                let response = final_status.final_response.ok_or_else(|| ModelError {
                    error: ProviderError::new(
                        ProviderErrorKind::MalformedResponse,
                        "router reported success without a final response",
                    ),
                    committed: final_status.committed,
                    commitment_reason: final_status.commitment_reason,
                    attempts: attempts.clone(),
                })?;
                Ok(ModelOutcome {
                    response,
                    instance_id: final_status.instance_id.unwrap_or_default(),
                    attempts,
                    committed: final_status.committed,
                })
            }
            RequestState::Cancelled => Err(ModelError {
                error: ProviderError::cancelled(),
                committed: final_status.committed,
                commitment_reason: final_status.commitment_reason,
                attempts,
            }),
            RequestState::Expired => Err(ModelError {
                error: ProviderError::new(
                    ProviderErrorKind::Timeout,
                    "router request time budget expired",
                ),
                committed: final_status.committed,
                commitment_reason: final_status.commitment_reason,
                attempts,
            }),
            RequestState::Failed => Err(ModelError {
                error: final_status.error.unwrap_or_else(|| {
                    ProviderError::new(ProviderErrorKind::Unknown, "router request failed")
                }),
                committed: final_status.committed,
                commitment_reason: final_status.commitment_reason,
                attempts,
            }),
            RequestState::Queued
            | RequestState::Running
            | RequestState::WaitingRetry
            | RequestState::RecoveryRequired => Err(ModelError {
                error: ProviderError::new(
                    ProviderErrorKind::Unknown,
                    "router request stopped before reaching a terminal state",
                ),
                committed: final_status.committed,
                commitment_reason: final_status.commitment_reason,
                attempts,
            }),
        }
    }

    /// Poll the durable status and translate transitions into progress. The
    /// watcher only reads; it can never open an attempt. It exits when the
    /// request is terminal (the `follow` loop emits `Completed` itself).
    fn spawn_progress_watcher(
        &self,
        request_id: &str,
        model_id: &str,
    ) -> Option<tokio::task::JoinHandle<()>> {
        let sink = self.progress.clone()?;
        let client = self.client.clone();
        let id = request_id.to_string();
        let model = model_id.to_string();
        Some(self.runtime.spawn(async move {
            // The first attempt was already announced by the caller.
            let mut last_attempts: u32 = 1;
            let mut last_state: Option<RequestState> = None;
            loop {
                tokio::time::sleep(Duration::from_millis(PROGRESS_POLL_MS)).await;
                let Ok(status) = client.status(&id).await else {
                    continue;
                };
                if status.state.is_terminal() {
                    return;
                }
                if status.attempts_count > last_attempts {
                    last_attempts = status.attempts_count;
                    let provider = status
                        .attempts
                        .last()
                        .map(|attempt| attempt.provider_id.clone());
                    if last_state == Some(RequestState::WaitingRetry) {
                        sink.on_request_progress(
                            &id,
                            RouterProgress::SwitchingKey {
                                model_id: model.clone(),
                                provider_id: provider,
                            },
                        );
                    } else {
                        sink.on_request_progress(
                            &id,
                            RouterProgress::Calling {
                                model_id: model.clone(),
                                provider_id: provider,
                            },
                        );
                    }
                }
                if status.state == RequestState::WaitingRetry
                    && last_state != Some(RequestState::WaitingRetry)
                {
                    let retry_after_ms = status.next_eligible_at_utc.and_then(remaining_ms_until);
                    match retry_after_ms {
                        Some(ms) if ms > KEY_SWITCH_THRESHOLD_MS => {
                            sink.on_request_progress(
                                &id,
                                RouterProgress::CoolingDown {
                                    model_id: model.clone(),
                                    retry_after_ms: Some(ms),
                                },
                            );
                        }
                        _ => {
                            sink.on_request_progress(
                                &id,
                                RouterProgress::SwitchingKey {
                                    model_id: model.clone(),
                                    provider_id: None,
                                },
                            );
                        }
                    }
                }
                last_state = Some(status.state);
            }
        }))
    }
}

impl ModelPort for RouterModelPort {
    fn resolve(&self, model_id: &str) -> Result<ResolvedModelInfo, RuntimeError> {
        let resolved = self.catalog.resolve(model_id).map_err(|error| {
            RuntimeError::new(
                ErrorCode::CapabilityUnsupported,
                error.to_string(),
                "corr_router",
            )
        })?;
        Ok(ResolvedModelInfo {
            model_id: resolved.model.model_id,
            provider_id: resolved.provider.provider_id,
            provider_model_id: resolved.model.provider_model_id,
            context_limit: resolved.model.context_limit,
        })
    }

    /// The concrete provider instance is chosen inside the router service and
    /// is not knowable from the client; Phase 1 reports "unknown".
    fn instance_id_for_model(&self, _model_id: &str) -> Option<String> {
        None
    }

    fn pricing(&self, model_id: &str) -> Option<PricingInfo> {
        self.catalog
            .model(model_id)
            .and_then(|model| model.pricing.as_ref())
            .map(|pricing| PricingInfo {
                source: pricing.source.clone(),
                version: pricing.version.clone(),
            })
    }

    fn stream(
        &self,
        request: &ModelRequest,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<ModelOutcome, ModelError> {
        let create = CreateRequest::from_model_request(request);
        self.runtime
            .block_on(self.run_logical_request(&create, consumer, cancel))
    }
}

fn transport(error: reqwest::Error) -> RouterClientError {
    RouterClientError::Transport(error.to_string())
}

/// Milliseconds remaining until `target`, or `None` when already reached.
fn remaining_ms_until(target: Timestamp) -> Option<u64> {
    let now = Timestamp::now_utc();
    if target <= now {
        return None;
    }
    let seconds = (target.unix_seconds() - now.unix_seconds()).max(0) as u64;
    Some(seconds * 1_000)
}

async fn read_status(
    response: reqwest::Response,
) -> Result<RequestStatusResponse, RouterClientError> {
    let status = response.status();
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(RouterClientError::NotFound);
    }
    if status == reqwest::StatusCode::UPGRADE_REQUIRED {
        return Err(api_mismatch_error(response).await);
    }
    if !status.is_success() {
        return Err(RouterClientError::HttpStatus(status.as_u16()));
    }
    let body = response.text().await.map_err(transport)?;
    serde_json::from_str(&body).map_err(|error| RouterClientError::Decode(error.to_string()))
}

/// Build the typed `426` error from the service's JSON body.
async fn api_mismatch_error(response: reqwest::Response) -> RouterClientError {
    let body = response.text().await.unwrap_or_default();
    let found = serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|value| value.get("found").map(|found| found.to_string()))
        .unwrap_or_else(|| "unknown".to_string());
    RouterClientError::ApiMismatch {
        expected: API_VERSION,
        found,
    }
}

fn client_error_provider(error: RouterClientError) -> ProviderError {
    let kind = match error {
        RouterClientError::Conflict | RouterClientError::NotFound => {
            ProviderErrorKind::InvalidRequest
        }
        RouterClientError::HttpStatus(_) => ProviderErrorKind::ProviderInternal,
        RouterClientError::ApiMismatch { .. } => ProviderErrorKind::ProtocolViolation,
        RouterClientError::Decode(_) => ProviderErrorKind::MalformedResponse,
        _ => ProviderErrorKind::Connection,
    };
    ProviderError::new(kind, format!("router client: {error}"))
}

fn to_attempt_summaries(attempts: &[AttemptRecord]) -> Vec<AttemptSummary> {
    attempts
        .iter()
        .map(|attempt| AttemptSummary {
            instance_id: attempt.instance_id.clone(),
            model_id: attempt.model_id.clone(),
            provider_id: attempt.provider_id.clone(),
            attempt: attempt.attempt,
            committed: attempt.committed,
            error: attempt.error.clone(),
            elapsed_ms: attempt.elapsed_ms,
            fallback: attempt.fallback,
        })
        .collect()
}

/// Minimal SSE frame parser (`id`/`event`/`data`, `:` comments ignored).
struct SseFrame {
    id: Option<String>,
    event: Option<String>,
    data: String,
}

struct SseDecoder {
    buffer: String,
}

impl SseDecoder {
    fn new() -> Self {
        Self {
            buffer: String::new(),
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.buffer.push_str(&String::from_utf8_lossy(bytes));
    }

    fn next_frame(&mut self) -> Option<SseFrame> {
        loop {
            let separator = self.buffer.find("\n\n")?;
            let raw = self.buffer[..separator].to_string();
            self.buffer.drain(..separator + 2);
            if let Some(frame) = parse_frame(&raw) {
                return Some(frame);
            }
        }
    }
}

fn parse_frame(raw: &str) -> Option<SseFrame> {
    let mut id = None;
    let mut event = None;
    let mut data_lines: Vec<String> = Vec::new();
    for line in raw.lines() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.is_empty() || line.starts_with(':') {
            continue;
        }
        let (field, value) = match line.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (line, ""),
        };
        match field {
            "id" => id = Some(value.to_string()),
            "event" => event = Some(value.to_string()),
            "data" => data_lines.push(value.to_string()),
            _ => {}
        }
    }
    if data_lines.is_empty() && event.is_none() {
        return None;
    }
    Some(SseFrame {
        id,
        event,
        data: data_lines.join("\n"),
    })
}
