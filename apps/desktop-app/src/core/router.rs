//! Router administration: the provider grid, its configuration, and the usage
//! and session read-outs the Router tab renders.
//!
//! Scope, stated plainly because it decides what the tab is allowed to show:
//!
//! - **Providers come from the real catalog.** `StaticModelCatalog::builtin()`
//!   is the same 27-record catalog `wind models` prints, so a card and its model
//!   list are real data, not fixtures. A provider the user adds is stored beside
//!   it and flagged `custom: true`.
//! - **Credential presence is a boolean, never a value.** The OS store is
//!   write-only by design (`CredentialStatus.note`), so the tab cannot offer a
//!   "reveal key" affordance and must not pretend to validate one.
//! - **Latency is a TCP connect**, timed in [`super::settings_diagnostics::tcp_probe`].
//!   There is no provider client in this process, so nothing here can report
//!   time-to-first-token for a specific provider.
//! - **Usage is one call.** `usage_get` returns the durable `model_usage`
//!   aggregate plus gateway counters; both are `available: false` with a note
//!   when the host cannot be reached, following the `ToolUsageView` precedent
//!   rather than rendering a zero.
//!
//! Persistence is `router.json` beside `desktop-app.json` in the app data dir.
//! It is app-owned UI state, deliberately separate from the workspace's
//! `config/providers.toml`: the profile is what the *host* reads and is derived
//! from this file by [`AppCore::write_provider_profile`], so the two cannot
//! disagree about which provider is selected.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use wind_runtime::StaticModelCatalog;

use super::*;

// ---------------------------------------------------------------------------
// Persisted configuration
// ---------------------------------------------------------------------------

/// One provider as this app configures it. Every field has a default so a file
/// written by an older build still loads, matching how `DesktopSettings` treats
/// `privacy_mode` (`core.rs:84`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderSettings {
    pub id: String,
    #[serde(default)]
    pub display_name: String,
    /// Wire protocol the runtime can dispatch. `None` means "take it from the
    /// catalog", which is the correct answer for every builtin provider.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Lower number is tried first. Written into `providers.toml` as the order
    /// of `fallback_models`, because `providers.toml` has no priority key.
    #[serde(default = "default_priority")]
    pub priority: u32,
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
    #[serde(default = "default_retries")]
    pub max_retries: u32,
    #[serde(default = "default_temperature")]
    pub temperature: f64,
}

fn default_priority() -> u32 {
    1
}
fn default_timeout() -> u64 {
    60
}
fn default_retries() -> u32 {
    3
}
fn default_temperature() -> f64 {
    0.7
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            id: String::new(),
            display_name: String::new(),
            protocol: None,
            endpoint: None,
            docs_url: None,
            model: None,
            priority: default_priority(),
            timeout_s: default_timeout(),
            max_retries: default_retries(),
            temperature: default_temperature(),
        }
    }
}

impl ProviderSettings {
    /// Reject a value the host could not dispatch, before it reaches the profile.
    ///
    /// The bounds come from the loader, not from taste: `retry_max_attempts` is
    /// `1..=5` (`provider/load.rs:205`) and `GenerationOptions::temperature` is
    /// `0.0..=2.0` (`wind-model/src/domain/request.rs:36`). Failing here keeps
    /// a bad value from being written into `providers.toml` and rejected by the
    /// host at boot.
    fn validate(&self) -> Result<(), AppError> {
        let id = self.id.trim();
        if id.is_empty() {
            return Err(AppError::State(
                "a provider id must not be blank".to_string(),
            ));
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(AppError::State(format!(
                "provider id must be alphanumeric with - or _ (got {id})"
            )));
        }
        if let Some(protocol) = &self.protocol {
            if !["openrouter", "scripted"].contains(&protocol.as_str()) {
                return Err(AppError::State(format!(
                    "protocol must be openrouter or scripted, the two the host can dispatch \
                     (got {protocol})"
                )));
            }
        }
        if self.max_retries < 1 || self.max_retries > 5 {
            return Err(AppError::State(format!(
                "max retries must be between 1 and 5 (got {})",
                self.max_retries
            )));
        }
        if self.timeout_s == 0 {
            return Err(AppError::State(
                "timeout must be at least one second".to_string(),
            ));
        }
        if !(0.0..=2.0).contains(&self.temperature) {
            return Err(AppError::State(format!(
                "temperature must be between 0.0 and 2.0 (got {})",
                self.temperature
            )));
        }
        Ok(())
    }
}

/// The whole app-owned router configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct RouterConfig {
    #[serde(default)]
    pub providers: Vec<ProviderSettings>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected: Option<String>,
}

impl RouterConfig {
    fn settings_for(&self, id: &str) -> Option<&ProviderSettings> {
        self.providers.iter().find(|entry| entry.id == id)
    }

    /// Upsert by id. Re-adding an existing id replaces it rather than
    /// duplicating, so a double click on Save cannot produce two cards.
    fn upsert(&mut self, settings: ProviderSettings) {
        match self
            .providers
            .iter_mut()
            .find(|entry| entry.id == settings.id)
        {
            Some(existing) => *existing = settings,
            None => self.providers.push(settings),
        }
    }

    /// Sorted by `priority` then id, which is the order the profile writes.
    fn ordered(&self) -> Vec<&ProviderSettings> {
        let mut ordered: Vec<&ProviderSettings> = self.providers.iter().collect();
        ordered.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.id.cmp(&b.id)));
        ordered
    }
}

// ---------------------------------------------------------------------------
// Renderer views
// ---------------------------------------------------------------------------

/// `providers.toml` accepts these two protocols (`provider/load.rs:88`). The
/// catalog also declares `google`, but the loader rejects it and
/// `composition/providers.rs:395` fails boot on it, so offering it in the form
/// would let a user save a config the host refuses to start with.
pub const SUPPORTED_PROTOCOLS: [&str; 2] = ["openrouter", "scripted"];

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouterModelView {
    pub model_id: String,
    pub provider_model_id: String,
    pub display_name: String,
    /// `None` is UNKNOWN, not unlimited (`ModelRecord.context_limit`).
    pub context_limit: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouterProviderView {
    pub id: String,
    pub display_name: String,
    pub protocol: String,
    pub endpoint: Option<String>,
    pub docs_url: Option<String>,
    pub model: Option<String>,
    pub models: Vec<RouterModelView>,
    pub priority: u32,
    pub timeout_s: u64,
    pub max_retries: u32,
    pub temperature: f64,
    pub credential_present: bool,
    /// True once a credential for this id is in the OS store.
    pub configured: bool,
    /// True when the user added it rather than the catalog declaring it.
    pub custom: bool,
    pub note: String,
}

/// The metrics bar. Every counter is nullable on purpose: `UsageTotals` uses
/// `None` for "every row was UNKNOWN" (`usage.rs:24`) and a zero there would be
/// a different, wrong claim.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouterUsageView {
    pub available: bool,
    pub requests: u64,
    pub total_tokens: Option<u64>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    /// Gateway counter, not durable: it resets when the host restarts.
    pub request_errors: Option<u64>,
    pub ttft_ms_avg: Option<f64>,
    pub note: String,
}

impl RouterUsageView {
    fn unavailable(note: String) -> Self {
        Self {
            available: false,
            requests: 0,
            total_tokens: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cost_usd: None,
            request_errors: None,
            ttft_ms_avg: None,
            note,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouterSessionView {
    pub session_id: String,
    pub session_state: String,
    pub created_at: String,
    pub updated_at: String,
    pub last_sequence: u64,
    /// From `RouterProgressView`, which the host omits unless a router observer
    /// is wired. `None` means "the host reported no model for this run", not
    /// "this run used no model".
    pub provider_id: Option<String>,
    pub model_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouterSnapshot {
    pub providers: Vec<RouterProviderView>,
    pub selected: Option<String>,
    pub usage: RouterUsageView,
    pub sessions: Vec<RouterSessionView>,
    /// False when `task_list` could not be read, so an empty list is never
    /// rendered as "no sessions".
    pub sessions_available: bool,
    pub protocols: Vec<String>,
    pub config_path: String,
    /// Where the host reads its providers from, when a workspace is selected.
    pub profile_path: Option<String>,
    pub router: RouterStatus,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RouterProbeView {
    pub reachable: bool,
    /// Time to complete a TCP connect. `None` when the probe did not connect.
    pub latency_ms: Option<u64>,
    pub note: String,
}

// ---------------------------------------------------------------------------
// AppCore
// ---------------------------------------------------------------------------

impl AppCore {
    pub(super) fn router_config_file(&self) -> std::path::PathBuf {
        self.app_data_dir.join("router.json")
    }

    /// The app-owned router configuration, or the default when absent or
    /// unreadable. A corrupt file falls back to defaults rather than blocking
    /// the tab, matching `load_settings`'s behaviour at
    /// `settings_diagnostics.rs:41` minus the backup rename: `router.json` holds
    /// no secret, so the next Save overwrites it.
    pub(super) fn router_config(&self) -> RouterConfig {
        match fs::read_to_string(self.router_config_file()) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
            Err(_) => RouterConfig::default(),
        }
    }

    fn save_router_config(&self, config: &RouterConfig) -> Result<(), AppError> {
        let encoded = serde_json::to_string_pretty(config)
            .map_err(|error| AppError::State(error.to_string()))?;
        fs::write(self.router_config_file(), encoded)?;
        Ok(())
    }

    /// Credential presence for one provider, read from the host.
    ///
    /// Returns `false` with the reason rather than failing the whole snapshot:
    /// a host that is down must still render the provider grid, which does not
    /// depend on it.
    fn credential_present(&mut self, provider: &str) -> (bool, Option<String>) {
        if self.client.is_none() {
            return (false, Some("host not started".to_string()));
        }
        let client = match self.client.as_mut() {
            Some(client) => client,
            None => return (false, Some("host client is not connected".to_string())),
        };
        match client.credential_status(provider) {
            Ok(value) => (
                value
                    .get("present")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                None,
            ),
            Err(error) => (false, Some(error.to_string())),
        }
    }

    /// Everything the Router tab needs, in one call.
    ///
    /// One command rather than five because the grid, the metrics and the
    /// session list are always rendered together, and each would otherwise be a
    /// separate round trip over a pipe.
    pub fn router_snapshot(&mut self) -> Result<RouterSnapshot, AppError> {
        let config = self.router_config();
        let catalog = StaticModelCatalog::builtin();

        let mut providers: Vec<RouterProviderView> = Vec::new();
        let mut declared: Vec<String> = Vec::new();
        for record in catalog.providers() {
            declared.push(record.provider_id.clone());
            let models: Vec<RouterModelView> = catalog
                .models()
                .iter()
                .filter(|model| model.provider_id == record.provider_id)
                .map(|model| RouterModelView {
                    model_id: model.model_id.clone(),
                    provider_model_id: model.provider_model_id.clone(),
                    display_name: model.display_name.clone(),
                    context_limit: model.context_limit,
                })
                .collect();
            let saved = config.settings_for(&record.provider_id);
            let (present, reason) = self.credential_present(&record.provider_id);
            let model_count = models.len();
            providers.push(RouterProviderView {
                id: record.provider_id.clone(),
                display_name: record.display_name.clone(),
                protocol: saved
                    .and_then(|s| s.protocol.clone())
                    .unwrap_or_else(|| record.protocol.as_str().to_string()),
                endpoint: saved
                    .and_then(|s| s.endpoint.clone())
                    .or_else(|| record.default_endpoint.clone()),
                docs_url: saved.and_then(|s| s.docs_url.clone()),
                model: saved.and_then(|s| s.model.clone()),
                models,
                priority: saved.map(|s| s.priority).unwrap_or(default_priority()),
                timeout_s: saved.map(|s| s.timeout_s).unwrap_or(default_timeout()),
                max_retries: saved.map(|s| s.max_retries).unwrap_or(default_retries()),
                temperature: saved
                    .map(|s| s.temperature)
                    .unwrap_or(default_temperature()),
                credential_present: present,
                configured: saved.is_some(),
                custom: false,
                note: reason.unwrap_or_else(|| {
                    if model_count == 0 {
                        "catalog lists no model for this provider".to_string()
                    } else {
                        format!("{model_count} model(s) in the static catalog")
                    }
                }),
            });
        }

        // Saved providers the catalog does not declare. These carry no model
        // list, and saying so is the whole point of the `custom` flag.
        for saved in config.ordered() {
            if declared.contains(&saved.id) {
                continue;
            }
            let (present, reason) = self.credential_present(&saved.id);
            providers.push(RouterProviderView {
                id: saved.id.clone(),
                display_name: if saved.display_name.is_empty() {
                    saved.id.clone()
                } else {
                    saved.display_name.clone()
                },
                protocol: saved
                    .protocol
                    .clone()
                    .unwrap_or_else(|| "openrouter".to_string()),
                endpoint: saved.endpoint.clone(),
                docs_url: saved.docs_url.clone(),
                model: saved.model.clone(),
                models: Vec::new(),
                priority: saved.priority,
                timeout_s: saved.timeout_s,
                max_retries: saved.max_retries,
                temperature: saved.temperature,
                credential_present: present,
                configured: true,
                custom: true,
                note: reason.unwrap_or_else(|| {
                    "added in this app; the static catalog declares no models for it".to_string()
                }),
            });
        }

        let usage = self.router_usage(None);
        let (sessions, sessions_available) = self.router_sessions();
        let profile_path = self.settings.workspace_root.as_ref().map(|workspace| {
            Path::new(workspace)
                .join("config")
                .join("providers.toml")
                .display()
                .to_string()
        });

        Ok(RouterSnapshot {
            providers,
            selected: config.selected.clone().or_else(|| {
                self.settings
                    .workspace_root
                    .as_ref()
                    .and_then(|_| config.providers.first().map(|p| p.id.clone()))
            }),
            usage,
            sessions,
            sessions_available,
            protocols: SUPPORTED_PROTOCOLS.iter().map(|p| p.to_string()).collect(),
            config_path: self.router_config_file().display().to_string(),
            profile_path,
            router: self.router_status(),
            note: "provider list is the static catalog; credential values are never returned"
                .to_string(),
        })
    }

    /// Durable token/cost totals, optionally scoped to one session.
    ///
    /// Public because the Agent tab's cost card reads it directly. It was
    /// private while only `router_snapshot` called it, and the snapshot carries
    /// provider cards and a session list this card has no use for -- one paint
    /// would cost a `task_list` round trip to obtain a handful of numbers.
    pub fn router_usage(&mut self, task_id: Option<&str>) -> RouterUsageView {
        if self.client.is_none() {
            return RouterUsageView::unavailable(
                "start the host to read usage; it is a durable host-side aggregate".to_string(),
            );
        }
        let client = match self.client.as_mut() {
            Some(client) => client,
            None => {
                return RouterUsageView::unavailable("host client is not connected".to_string())
            }
        };
        // The gateway counters inside the same response are host-wide whatever
        // `task_id` says (`client.rs:407-409`), which is why the view's note
        // names them as process-local rather than session-scoped.
        let value = match client.usage(task_id) {
            Ok(value) => value,
            Err(error) => {
                return RouterUsageView::unavailable(format!("usage_get failed: {error}"));
            }
        };
        let number = |key: &str| value.get(key).and_then(serde_json::Value::as_u64);
        let decimal = |key: &str| value.get(key).and_then(serde_json::Value::as_f64);
        RouterUsageView {
            available: true,
            requests: number("requests").unwrap_or(0),
            total_tokens: number("total_tokens"),
            input_tokens: number("input_tokens"),
            output_tokens: number("output_tokens"),
            cache_read_tokens: number("cache_read_tokens"),
            cost_usd: decimal("cost_usd"),
            request_errors: number("request_errors"),
            ttft_ms_avg: decimal("time_to_first_token_ms_avg"),
            note: "tokens and cost are durable; error count and TTFT reset when the host restarts"
                .to_string(),
        }
    }

    fn router_sessions(&mut self) -> (Vec<RouterSessionView>, bool) {
        if self.client.is_none() {
            return (Vec::new(), false);
        }
        let summaries = match self.list_tasks() {
            Ok(summaries) => summaries,
            Err(_) => return (Vec::new(), false),
        };
        let sessions = summaries
            .into_iter()
            .map(|summary| RouterSessionView {
                session_id: summary.session_id,
                session_state: summary.session_state,
                created_at: summary.created_at,
                updated_at: summary.updated_at,
                last_sequence: summary.last_sequence,
                provider_id: None,
                model_id: None,
            })
            .collect();
        (sessions, true)
    }

    /// Save one provider's settings, then re-point the workspace profile at it.
    pub fn router_save_provider(&mut self, settings: ProviderSettings) -> Result<(), AppError> {
        settings.validate()?;
        let mut config = self.router_config();
        config.upsert(settings);
        if config.selected.is_none() {
            config.selected = config.providers.first().map(|p| p.id.clone());
        }
        self.save_router_config(&config)?;
        // The host reads providers.toml, not router.json, so a save that leaves
        // the profile stale would report success and change nothing at runtime.
        if self.settings.workspace_root.is_some() {
            self.write_provider_profile(true)?;
        }
        Ok(())
    }

    /// Remove a provider. Refuses to remove the last one, because an empty
    /// profile leaves the host with no dispatch target.
    pub fn router_remove_provider(&mut self, id: &str) -> Result<(), AppError> {
        let mut config = self.router_config();
        if config.providers.len() <= 1 {
            return Err(AppError::State(
                "cannot remove the only provider; the host would have no dispatch target"
                    .to_string(),
            ));
        }
        let before = config.providers.len();
        config.providers.retain(|entry| entry.id != id);
        if config.providers.len() == before {
            return Err(AppError::State(format!(
                "no provider is configured as {id}"
            )));
        }
        if config.selected.as_deref() == Some(id) {
            config.selected = config.providers.first().map(|p| p.id.clone());
        }
        self.save_router_config(&config)?;
        if self.settings.workspace_root.is_some() {
            self.write_provider_profile(true)?;
        }
        Ok(())
    }

    /// Mark one provider as the dispatch target.
    pub fn router_select_provider(&mut self, id: &str) -> Result<(), AppError> {
        let mut config = self.router_config();
        if config.settings_for(id).is_none() {
            return Err(AppError::State(format!(
                "no provider is configured as {id}"
            )));
        }
        config.selected = Some(id.to_string());
        self.save_router_config(&config)?;
        if self.settings.workspace_root.is_some() {
            self.write_provider_profile(true)?;
        }
        Ok(())
    }

    /// Time a TCP connect to a provider endpoint.
    ///
    /// This is the only "test connection" the app can perform without a provider
    /// client: it proves the host is reachable and how far away it is, and it
    /// proves nothing about the key, the model or the API. The note says so, and
    /// the UI shows it verbatim.
    pub fn router_probe(&self, endpoint: &str) -> RouterProbeView {
        if endpoint.trim().is_empty() {
            return RouterProbeView {
                reachable: false,
                latency_ms: None,
                note: "no base URL configured for this provider".to_string(),
            };
        }
        match super::settings_diagnostics::tcp_probe(endpoint) {
            Ok(Some(latency_ms)) => RouterProbeView {
                reachable: true,
                latency_ms: Some(latency_ms),
                note: format!("TCP connect to {endpoint} took {latency_ms}ms; this is not an API round trip and says nothing about the key")
            },
            Ok(None) => RouterProbeView {
                reachable: false,
                latency_ms: None,
                note: format!("no TCP connection to {endpoint} within 250ms (DNS failure or refused)"),
            },
            Err(error) => RouterProbeView {
                reachable: false,
                latency_ms: None,
                note: format!("probe failed: {error}"),
            },
        }
    }

    /// Store a credential for one provider. Distinct from `configure_credential`,
    /// which is pinned to `CREDENTIAL_PROVIDER` because onboarding only ever
    /// configured one key.
    pub fn save_provider_credential(
        &mut self,
        provider: &str,
        secret: &str,
    ) -> Result<CredentialStatus, AppError> {
        let provider = provider.trim();
        if provider.is_empty() {
            return Err(AppError::State(
                "a provider id is required to store a credential".to_string(),
            ));
        }
        if secret.trim().is_empty() {
            return Err(AppError::State(
                "a credential must not be blank".to_string(),
            ));
        }
        self.ensure_host()?;
        let key = self.next_key("credential");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        client.credential_put(provider, secret, &key)?;
        Ok(self.credential_status_for(provider))
    }

    /// Remove one provider's credential.
    pub fn delete_provider_credential(
        &mut self,
        provider: &str,
    ) -> Result<CredentialStatus, AppError> {
        let provider = provider.trim();
        if provider.is_empty() {
            return Err(AppError::State(
                "a provider id is required to delete a credential".to_string(),
            ));
        }
        self.ensure_host()?;
        let key = self.next_key("credential");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        client.credential_delete(provider, &key)?;
        Ok(self.credential_status_for(provider))
    }

    /// `CredentialStatus` for an arbitrary provider, mirroring
    /// `AppCore::credential_status` (which stays pinned to the onboarding one).
    pub fn credential_status_for(&mut self, provider: &str) -> CredentialStatus {
        let provider = provider.to_string();
        let Some(client) = self.client.as_mut() else {
            return CredentialStatus {
                provider,
                present: false,
                backend: "unavailable".to_string(),
                note: "start the host to read the credential status".to_string(),
            };
        };
        match client.credential_status(&provider) {
            Ok(value) => CredentialStatus {
                provider,
                present: value
                    .get("present")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                backend: value
                    .get("backend")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string(),
                note: "credential status reported by the host (value never returned)".to_string(),
            },
            Err(error) => CredentialStatus {
                provider,
                present: false,
                backend: "unavailable".to_string(),
                note: format!("credential status failed: {error}"),
            },
        }
    }

    /// Render `providers.toml` from the saved router configuration.
    ///
    /// The shape is forced by three facts read out of the loader and the router,
    /// not chosen here:
    ///
    /// 1. **One `[[instance]]` per saved provider.** A `fallback_models` entry
    ///    is resolved by re-running `select_instance` across the *whole* instance
    ///    map (`routing/candidate.rs:114`). An entry no instance declares is
    ///    dropped at `:117` with no error and no log -- so a fallback without an
    ///    owning instance does not degrade, it simply does not exist. Each
    ///    provider therefore gets its own block, carrying its own endpoint and
    ///    `secret://<id>` reference.
    /// 2. **The selected provider's block comes first** and carries the others
    ///    as `fallback_models` in priority order. `instances.first()` is what
    ///    `resolved_default_instance` reads (`provider/mod.rs:372`), and only the
    ///    primary's fallback list is ever walked (`candidate.rs:110`), so the
    ///    list order *is* the priority. There is no priority key in the layer.
    /// 3. **`fallback_enabled = true`.** It defaults to `false`
    ///    (`provider/mod.rs:257`); without it the list is never consulted and no
    ///    failover exists at all.
    ///
    /// Two consequences the UI must not contradict. `candidate.rs:148` re-sorts
    /// by cost class, so a free fallback outranks a paid primary and declared
    /// order only survives among models of equal cost class. And auth, quota and
    /// validation failures carry `RetryDirective::NEVER`
    /// (`domain/error.rs:191`), so a bad key on a fallback provider fails the
    /// request rather than falling through.
    pub(super) fn router_profile(&self, model: &str) -> String {
        let config = self.router_config();
        let ordered = config.ordered();
        let selected = config
            .selected
            .as_deref()
            .and_then(|id| ordered.iter().find(|entry| entry.id == id))
            .copied()
            .or_else(|| ordered.first().copied());
        let Some(primary) = selected else {
            return onboarding_profile(model);
        };

        // Priority order, primary hoisted to the front.
        let mut sequence: Vec<&ProviderSettings> = vec![primary];
        sequence.extend(
            ordered
                .iter()
                .copied()
                .filter(|entry| entry.id != primary.id),
        );

        // Only ids another instance actually declares are usable as fallbacks.
        let fallbacks: Vec<String> = sequence
            .iter()
            .skip(1)
            .filter_map(|entry| entry.model.clone())
            .filter(|id| !id.is_empty())
            .collect();

        // `gateway.rs:225` resolves the requested model through
        // `select_instance`, so `[agent] model` has to BE the primary
        // instance's model. Pointing it at anything else yields "no provider
        // instance is configured for model ..." at dispatch time.
        let primary_model = primary
            .model
            .clone()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| model.to_string());

        let mut out = profile_header(&primary_model);
        out.push_str("config_version = 1\n\n");
        out.push_str(&gateway_section(primary, !fallbacks.is_empty()));
        // `model_route = "in_process"` because the default is `router`, which is
        // fail-closed: every `stream()` returns "live model provider requires
        // the standalone router" (`composition/providers.rs:201-206`). The
        // onboarding profile above omits it, and that gap is pre-existing.
        out.push_str(&format!(
            "\n[agent]\nmodel = \"{}\"\nreserved_output_tokens = 2048\nsafety_reserve_tokens = 256\ncontext_strategy = \"reject\"\nmodel_route = \"in_process\"\n",
            toml_string(&primary_model)
        ));
        for (index, entry) in sequence.iter().enumerate() {
            let owns_fallbacks: &[String] = if index == 0 {
                fallbacks.as_slice()
            } else {
                &[]
            };
            out.push_str(&instance_section(entry, owns_fallbacks));
        }
        out
    }
}

/// The single-`openrouter` profile this app has always written. Kept byte for
/// byte so an onboarding-only workspace is unaffected by the Router tab.
pub(super) fn onboarding_profile(model: &str) -> String {
    let mut out = profile_header(model);
    out.push_str("config_version = 1\n\n");
    out.push_str(
        "[gateway]\nmax_concurrent_requests = 1\nmax_request_duration_ms = 300000\nmax_input_tokens = 32000\nmax_output_tokens = 4096\nretry_max_attempts = 3\nfallback_enabled = false\nbuffer_events = 64\n",
    );
    out.push_str(&format!("\n[agent]\nmodel = \"{}\"\nreserved_output_tokens = 2048\nsafety_reserve_tokens = 256\ncontext_strategy = \"reject\"\n", toml_string(model)));
    out.push_str(&format!(
        "\n[[instance]]\nid = \"openrouter\"\nprovider = \"openrouter\"\nprotocol = \"openrouter\"\nendpoint = \"https://openrouter.ai/api/v1\"\ncredential_ref = \"secret://openrouter\"\nmodel = \"{}\"\nconnect_timeout_ms = 15000\nfirst_token_timeout_ms = 60000\nidle_timeout_ms = 120000\noverall_timeout_ms = 300000\n",
        toml_string(model)
    ));
    out
}

fn profile_header(model: &str) -> String {
    format!(
        "# WindAgent provider profile written by the desktop app (P04, Router tab).\n# The credential is a reference: each value lives in the OS credential store\n# under `secret://<provider id>` and is never written here.\n# Primary model: {model}\n\n"
    )
}

/// `retry_max_attempts` is the per-instance Max Retries field, and
/// `max_request_duration_ms` the per-instance Timeout, both in the units
/// `ProviderInstanceLayer` declares (`provider/mod.rs:31-34`).
///
/// `fallback_enabled` follows the actual fallback list. It is written even when
/// `false` because that is the default and being explicit is what stops a reader
/// from assuming failover is configured when it is not.
fn gateway_section(entry: &ProviderSettings, has_fallbacks: bool) -> String {
    format!(
        "[gateway]\nmax_concurrent_requests = 1\nmax_request_duration_ms = {}\nmax_input_tokens = 32000\nmax_output_tokens = 4096\nretry_max_attempts = {}\nfallback_enabled = {}\nbuffer_events = 64\n# A fallback that changes provider consumes this budget (routing/budget.rs:145).\nrouter_max_total_attempts = 6\nrouter_max_provider_switches = 3\nrouter_max_model_switches = 3\n",
        entry.timeout_s * 1000,
        entry.max_retries,
        has_fallbacks,
    )
}

fn instance_section(entry: &ProviderSettings, fallbacks: &[String]) -> String {
    let protocol = entry.protocol.as_deref().unwrap_or("openrouter");
    let endpoint = entry.endpoint.as_deref().unwrap_or_default();
    let model = entry.model.as_deref().unwrap_or_default();
    let mut out = format!(
        "\n[[instance]]\nid = \"{}\"\nprovider = \"{}\"\nprotocol = \"{}\"\n",
        toml_string(&entry.id),
        toml_string(&entry.id),
        toml_string(protocol),
    );
    if !endpoint.is_empty() {
        out.push_str(&format!("endpoint = \"{}\"\n", toml_string(endpoint)));
    }
    out.push_str(&format!(
        "credential_ref = \"secret://{}\"\n",
        toml_string(&entry.id)
    ));
    if !model.is_empty() {
        out.push_str(&format!("model = \"{}\"\n", toml_string(model)));
    }
    if !fallbacks.is_empty() {
        let list: Vec<String> = fallbacks
            .iter()
            .map(|id| format!("\"{}\"", toml_string(id)))
            .collect();
        out.push_str(&format!("fallback_models = [{}]\n", list.join(", ")));
    }
    out.push_str(&format!("connect_timeout_ms = 15000\nfirst_token_timeout_ms = {}\nidle_timeout_ms = {}\noverall_timeout_ms = {}\n", entry.timeout_s * 1000, entry.timeout_s * 2000, entry.timeout_s * 1000));
    out
}

/// Escape the two characters that can end a TOML basic string. A provider id or
/// endpoint carrying a quote would otherwise produce a profile the host cannot
/// parse, and the failure would surface at host boot rather than at Save.
fn toml_string(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}
