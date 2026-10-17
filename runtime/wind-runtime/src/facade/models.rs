//! Model facade: catalog, provider configuration, credential readiness and
//! durable usage totals.
//!
//! Read-only: the facade never returns gateway/provider handles, only the
//! values clients render.

use crate::bootstrap::error::AppError;
use crate::composition::core_modules::RuntimeCore;
use std::sync::Arc;
use wind_adapters::persistence::{
    ModelRequestAttemptRepository, ModelUsageRepository, UsageTotals,
};
use wind_adapters::secrets::{SecretError, SecretStore};
use wind_kernel::SessionId;
use wind_model::application::{ModelAttemptEvent, ModelObservabilitySnapshot};
use wind_model::catalog::StaticModelCatalog;
use wind_model::routing::model_profile::ProfileSnapshot;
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

    /// True when the agent dispatches through the standalone router service
    /// (ADR-017 Phase 6) instead of the in-process gateway.
    pub fn router_backed(&self) -> bool {
        self.core.model.router_backed()
    }

    /// Base URL of the router service the agent is bound to, when router-backed.
    pub fn router_base_url(&self) -> Option<&str> {
        self.core.model.router_base_url()
    }

    /// Provider instances resolved from configuration (redacted view).
    pub fn providers_config(&self) -> &ProviderConfig {
        &self.core.providers
    }

    /// Whether the credential reference of an instance resolves right now.
    pub fn credential_present(&self, instance_id: &str) -> Option<bool> {
        self.core.model.gateway().credential_present(instance_id)
    }

    /// Backend name of the OS credential store (diagnostics only).
    pub fn credential_backend(&self) -> &'static str {
        self.core.model.credential_backend()
    }

    /// Store a provider credential in the OS credential manager under
    /// `WindAgent/<provider>`. The plaintext value never leaves this call.
    pub fn set_credential(&self, provider: &str, secret: &str) -> Result<(), AppError> {
        self.core
            .model
            .os_credential_store()
            .put(provider, secret)
            .map_err(secret_error)
    }

    /// Remove the `WindAgent/<provider>` credential (idempotent).
    pub fn delete_credential(&self, provider: &str) -> Result<(), AppError> {
        self.core
            .model
            .os_credential_store()
            .delete(provider)
            .map_err(secret_error)
    }

    /// Whether `WindAgent/<provider>` exists in the OS credential manager.
    pub fn has_credential(&self, provider: &str) -> Result<bool, AppError> {
        self.core
            .model
            .os_credential_store()
            .metadata(provider)
            .map(|metadata| metadata.map(|metadata| metadata.present).unwrap_or(false))
            .map_err(secret_error)
    }

    /// P25 readiness: at least one provider instance is configured and the
    /// default instance's credential reference resolves (or is not required).
    pub fn is_configured(&self) -> bool {
        let config = self.providers_config();
        if config.instances.is_empty() {
            return false;
        }
        match config.resolved_default_instance() {
            Some(instance) => self.credential_present(&instance.id) != Some(false),
            None => false,
        }
    }

    /// Snapshot of gateway metrics (counts and latencies; no provider handles).
    pub fn gateway_metrics(&self) -> Arc<wind_model::application::GatewayMetrics> {
        self.core.model.gateway().metrics()
    }

    /// P3.2: per-model regression profiles fed by real model calls.
    ///
    /// Read-only, like every other value this facade returns: the caller gets
    /// the numbers the tracker derived, never the tracker itself. A model that
    /// was never called is absent from the list rather than present with zeroed
    /// rates — the snapshot carries `Option` for exactly that reason.
    pub fn model_profiles(&self) -> Vec<ProfileSnapshot> {
        self.core.model.gateway().profiles().snapshots()
    }

    /// P3.2: the raw per-attempt facts behind those profiles.
    ///
    /// This is the evidence a reader needs to check the profiles rather than
    /// trust a smoothed number: which model served each attempt, whether it
    /// was a retry, what it cost and how it ended.
    pub fn model_attempt_events(&self) -> Vec<ModelAttemptEvent> {
        self.core.model.gateway().profiles().events()
    }

    /// Process-local telemetry loss and sink acknowledgement counters. This
    /// snapshot covers this gateway instance, not an external router process.
    /// Zero observations prove neither sink health nor persistence completeness.
    pub fn model_observability(&self) -> ModelObservabilitySnapshot {
        self.core
            .model
            .gateway()
            .profiles()
            .observability_snapshot()
    }

    /// Rows currently retained in this runtime's attempt store. This is a
    /// database read, not a lifetime request counter: retention and other
    /// processes can change it, and a zero count does not certify sink health.
    pub fn model_attempt_row_count(&self) -> Result<u64, AppError> {
        Ok(self
            .core
            .storage
            .read(|conn| ModelRequestAttemptRepository.count(conn))?)
    }

    /// Current model cost/access policy snapshot (P36 read-only UI contract).
    pub fn access_policy(&self) -> wind_model::routing::PolicySnapshot {
        self.core.model.access_policy()
    }

    /// Publish a paid-model authorization for this process (provider+model
    /// scoped) and return the new policy revision. The caller persists it in
    /// `providers.toml`; in-flight requests keep their snapshot.
    pub fn authorize_paid_model(&self, provider: &str, model: &str) -> u64 {
        self.core
            .model
            .access_handle()
            .authorize_paid(provider, model)
            .revision()
    }

    /// Revoke a paid-model authorization (provider+model scoped) in this
    /// process and return the new policy revision.
    pub fn revoke_paid_model(&self, provider: &str, model: &str) -> u64 {
        self.core
            .model
            .access_handle()
            .revoke_paid(provider, model)
            .revision()
    }

    /// Shared provider-health records, keyed by the non-secret scope key
    /// (`provider|credential:<ref>` or `provider|instance:<id>`). This is the
    /// store the in-process gateway writes outside router mode; router-backed
    /// workspaces read the router's `provider_health.db` instead
    /// (`control/router.rs`).
    pub fn provider_health_records(&self) -> Vec<(String, wind_model::routing::HealthRecord)> {
        let store = self.core.model.gateway().health().store();
        store
            .keys()
            .into_iter()
            .filter_map(|key| store.load(&key).map(|record| (key, record)))
            .collect()
    }

    /// Last-write timestamp of one health scope, when the backing store keeps
    /// one. `None` must not be replaced with a clock reading by a caller that
    /// presents it as an observation time.
    pub fn provider_health_updated_at(&self, key: &str) -> Option<u64> {
        self.core.model.gateway().health().store().updated_at(key)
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

/// Map a credential-store failure to the application error surface. The
/// message is the backend diagnosis; the value is never included.
fn secret_error(error: SecretError) -> AppError {
    AppError::Secrets(error.to_string())
}
