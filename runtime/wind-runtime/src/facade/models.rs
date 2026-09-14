//! Model facade: catalog, provider configuration, credential readiness and
//! durable usage totals.
//!
//! Read-only: the facade never returns gateway/provider handles, only the
//! values clients render.

use crate::bootstrap::error::AppError;
use crate::composition::core_modules::RuntimeCore;
use std::sync::Arc;
use wind_adapters::persistence::{ModelUsageRepository, UsageTotals};
use wind_kernel::SessionId;
use wind_model::catalog::StaticModelCatalog;
use wind_platform::configuration::ProviderConfig;

/// Runtime facade for model catalog and usage data.
pub struct ModelFacade {
    core: Arc<RuntimeCore>,
}

impl ModelFacade {
    pub(crate) fn new(core: Arc<RuntimeCore>) -> Self {
        Self { core }
    }

    /// The configured model catalog (static records; no provider I/O).
    pub fn catalog(&self) -> &Arc<StaticModelCatalog> {
        self.core.model.catalog()
    }

    /// The model selected by configuration, if any.
    pub fn selected_model(&self) -> Option<&str> {
        self.core.model.selected_model()
    }

    /// Provider instances resolved from configuration (redacted view).
    pub fn providers_config(&self) -> &ProviderConfig {
        &self.core.providers
    }

    /// Whether the credential reference of an instance resolves right now.
    pub fn credential_present(&self, instance_id: &str) -> Option<bool> {
        self.core.model.gateway().credential_present(instance_id)
    }

    /// Snapshot of gateway metrics (counts and latencies; no provider handles).
    pub fn gateway_metrics(&self) -> Arc<wind_model::application::GatewayMetrics> {
        self.core.model.gateway().metrics()
    }

    /// Durable model usage totals, optionally scoped to one session.
    pub fn usage_totals(&self, session_id: Option<&SessionId>) -> Result<UsageTotals, AppError> {
        let session = session_id.cloned();
        Ok(self.core.storage.read(move |conn| match &session {
            Some(session) => ModelUsageRepository.totals_for_session(conn, session),
            None => ModelUsageRepository.totals(conn),
        })?)
    }
}
