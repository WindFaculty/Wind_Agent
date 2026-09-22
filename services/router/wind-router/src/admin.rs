//! Synchronous administration facade over the router REST surface (Phase 6).
//!
//! The CLI (`wind router status|health|requests|request|cancel`) is synchronous
//! and must not depend on `tokio` directly (architecture rule). `RouterAdmin`
//! owns a small private runtime and exposes blocking wrappers over
//! [`RouterClient`], exactly like `RouterModelPort` does for the agent.

use crate::client::{RouterClient, RouterClientError, SseControl, StreamOutcome};
use crate::protocol::{CreateRequest, MetaResponse, RequestStatusResponse};
use wind_model::domain::ModelStreamEvent;

/// Blocking admin client for the router service.
pub struct RouterAdmin {
    client: RouterClient,
    runtime: tokio::runtime::Runtime,
}

impl RouterAdmin {
    pub fn new(
        base_url: impl Into<String>,
        token: Option<String>,
    ) -> Result<Self, RouterClientError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .map_err(|error| RouterClientError::Transport(error.to_string()))?;
        Ok(Self {
            client: RouterClient::new(base_url, token)?,
            runtime,
        })
    }

    pub fn base_url(&self) -> &str {
        self.client.base_url()
    }

    /// `GET /health/live`.
    pub fn health_live(&self) -> Result<bool, RouterClientError> {
        self.runtime.block_on(self.client.health_live())
    }

    /// `GET /health/ready`.
    pub fn health_ready(&self) -> Result<bool, RouterClientError> {
        self.runtime.block_on(self.client.health_ready())
    }

    /// Recent logical requests, newest first.
    pub fn list(&self, limit: usize) -> Result<Vec<RequestStatusResponse>, RouterClientError> {
        self.runtime.block_on(self.client.list_requests(limit))
    }

    /// Submit (or idempotently replay) a logical request without following it.
    pub fn submit(
        &self,
        create: &CreateRequest,
    ) -> Result<RequestStatusResponse, RouterClientError> {
        self.runtime.block_on(self.client.submit(create))
    }

    /// Reconnect to the authoritative event log from `after_seq` and drain to
    /// terminal. Never submits and never opens a new attempt (ROUTER-05).
    pub fn stream_events<F>(
        &self,
        request_id: &str,
        after_seq: u64,
        mut sink: F,
    ) -> Result<StreamOutcome, RouterClientError>
    where
        F: FnMut(u64, &ModelStreamEvent) -> SseControl + Send,
    {
        self.runtime.block_on(
            self.client
                .stream_until_terminal(request_id, after_seq, &mut sink),
        )
    }

    /// Status of one logical request.
    pub fn status(&self, request_id: &str) -> Result<RequestStatusResponse, RouterClientError> {
        self.runtime.block_on(self.client.status(request_id))
    }

    /// Idempotent cancel of one logical request.
    pub fn cancel(&self, request_id: &str) -> Result<RequestStatusResponse, RouterClientError> {
        self.runtime.block_on(self.client.cancel(request_id))
    }

    /// `POST /v1/admin/reload`: apply the source configuration to future
    /// admissions; returns the new effective policy revision.
    pub fn reload(&self) -> Result<u64, RouterClientError> {
        self.runtime.block_on(self.client.reload())
    }

    /// `GET /v1/meta`: wire API + service version handshake.
    pub fn meta(&self) -> Result<MetaResponse, RouterClientError> {
        self.runtime.block_on(self.client.meta())
    }

    /// `GET /metrics`: Prometheus text exposition.
    pub fn metrics(&self) -> Result<String, RouterClientError> {
        self.runtime.block_on(self.client.metrics_text())
    }

    /// `POST /v1/admin/prune`: run the service retention policy over terminal
    /// requests; returns the number of deleted logical requests.
    pub fn prune(&self) -> Result<u64, RouterClientError> {
        self.runtime.block_on(self.client.prune())
    }
}
