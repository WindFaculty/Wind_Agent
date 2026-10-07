//! Settings catalog, storage report, update state and About projection.
//!
//! `wind_agent_v1.md` section 36: every setting must publish its scope, its
//! source of truth, whether it needs a restart and who consumes it, so
//! "UI says saved but the runtime never sees it" cannot happen silently. The
//! catalog is assembled from real owners only:
//!
//! * app-scoped values in `desktop-app.json` (`DesktopSettings`),
//! * host-scoped values read back from the file the host actually loads
//!   (`config/providers.toml`),
//! * live runtime state read from the host (`host_status`, integration status),
//! * and honest `notConsumedReason` entries where nothing consumes the value.

use super::*;

mod storage;
#[cfg(test)]
mod tests;

pub use storage::{StorageReport, StorageRoot};

/// Sections are a closed set: the renderer's `SettingsSectionId` union is
/// frozen, so a section this module cannot fill is still returned (empty)
/// rather than omitted, which the UI renders as "no settings in this section".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingsSectionId {
    General,
    Workspace,
    Storage,
    Runtime,
    Appearance,
    Recording,
    Integrations,
    Security,
    Updates,
    Diagnostics,
    About,
}

impl SettingsSectionId {
    pub const ALL: [SettingsSectionId; 11] = [
        SettingsSectionId::General,
        SettingsSectionId::Workspace,
        SettingsSectionId::Storage,
        SettingsSectionId::Runtime,
        SettingsSectionId::Appearance,
        SettingsSectionId::Recording,
        SettingsSectionId::Integrations,
        SettingsSectionId::Security,
        SettingsSectionId::Updates,
        SettingsSectionId::Diagnostics,
        SettingsSectionId::About,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            SettingsSectionId::General => "general",
            SettingsSectionId::Workspace => "workspace",
            SettingsSectionId::Storage => "storage",
            SettingsSectionId::Runtime => "runtime",
            SettingsSectionId::Appearance => "appearance",
            SettingsSectionId::Recording => "recording",
            SettingsSectionId::Integrations => "integrations",
            SettingsSectionId::Security => "security",
            SettingsSectionId::Updates => "updates",
            SettingsSectionId::Diagnostics => "diagnostics",
            SettingsSectionId::About => "about",
        }
    }

    pub fn parse(section: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|candidate| candidate.as_str() == section)
    }
}

/// Where a setting is persisted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SettingSource {
    /// `%LOCALAPPDATA%\WindAgent\<channel>\desktop\desktop-app.json`.
    AppJson,
    /// A file the host loads at boot (`config/providers.toml`, ...).
    HostConfig,
    /// The OS credential store; the app never holds the value.
    OsCredential,
    /// Live process state, read-only by construction.
    RuntimeState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SettingScope {
    App,
    Runtime,
    Integration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SettingValueType {
    String,
    Boolean,
    Number,
    Select,
    Path,
    SecretRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingOption {
    pub label: String,
    pub value: String,
}

/// One catalog row. `value` is the *effective* value: for host-owned settings
/// it is read from the file the host loads, not from the app's own copy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingDescriptor {
    pub key: String,
    pub label: String,
    pub description: String,
    pub value_type: SettingValueType,
    pub value: serde_json::Value,
    pub scope: SettingScope,
    pub source: SettingSource,
    pub requires_restart: bool,
    pub hot_reload: bool,
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<SettingOption>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_consumed_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSection {
    pub id: SettingsSectionId,
    pub label: String,
    pub description: String,
    pub settings: Vec<SettingDescriptor>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsCatalog {
    pub revision: String,
    pub sections: Vec<SettingsSection>,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatus {
    pub current_version: String,
    pub channel: String,
    pub latest_version: Option<String>,
    pub state: String,
    pub last_checked_at: Option<u64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutLink {
    pub label: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AboutInfo {
    pub app_version: String,
    pub host_version: Option<String>,
    pub router_version: Option<String>,
    pub local_runtime_version: Option<String>,
    pub database_version: Option<String>,
    pub build_digest: String,
    pub license: String,
    pub links: Vec<AboutLink>,
}

/// One section's writable-key defaults, used by `settings_reset_section`.
const DEFAULT_RECORDING_PROFILE: &str = "1080p60";

const BUDGET_NOT_CONSUMED: &str = "The desktop app persists this value, but no runtime path enforces a USD \
     ceiling: wind-host's budgets are token/time budgets (agent budget ledger), never USD. \
     Treat the number as an operator note, not a guard (audit 2026-10-06).";

const PRIVACY_NOT_CONSUMED: &str = "The privacy posture is stored in desktop-app.json but wind-host never reads \
     it; provider dispatch is governed by config/providers.toml and config/policy.toml. \
     Changing this row does not stop or allow provider traffic (audit 2026-10-06).";

const RECORDING_NOT_CONSUMED: &str = "wind-capture implements WGC/WASAPI/FFmpeg, but no product path wires \
     its runtime to the desktop yet (wind_agent_v1.md section 16); the profile is stored for that \
     integration and has no effect today.";

const LANGUAGE_NOT_CONSUMED: &str =
    "The shell ships one language and has no i18n layer; this row is a projection, not a switch.";

const CREDENTIAL_OWNER: &str = "wind-host credential store (read-only)";

impl AppCore {
    // -- catalog -----------------------------------------------------------

    /// Build the real settings catalog. Read-only for every value whose owner
    /// is not this app; `value_set` refuses those keys instead of letting the
    /// renderer believe a store it does not own can be written.
    pub fn settings_catalog(&mut self) -> Result<SettingsCatalog, AppError> {
        // One host probe for the whole page: it also fills `self.client` for
        // the credential and integration projections below. It never spawns a
        // host (unlike `integration_status`, which does).
        let host = self.host_status();
        let credential = self.credential_status();
        let (model, model_source) = self.effective_model();
        let storage_roots = self.storage_roots();

        let mut sections: Vec<SettingsSection> = Vec::with_capacity(SettingsSectionId::ALL.len());
        for id in SettingsSectionId::ALL {
            let settings = match id {
                SettingsSectionId::General => vec![SettingDescriptor {
                    key: "general.language".to_string(),
                    label: "Language".to_string(),
                    description: "Interface language for the desktop shell.".to_string(),
                    value_type: SettingValueType::String,
                    value: serde_json::json!("en"),
                    scope: SettingScope::App,
                    source: SettingSource::RuntimeState,
                    requires_restart: false,
                    hot_reload: false,
                    owner: "desktop shell".to_string(),
                    options: None,
                    not_consumed_reason: Some(LANGUAGE_NOT_CONSUMED.to_string()),
                }],
                SettingsSectionId::Workspace => vec![SettingDescriptor {
                    key: "workspace.root".to_string(),
                    label: "Workspace root".to_string(),
                    description: "The host opens this directory; config/providers.toml and the \
                                  runtime data live under it."
                        .to_string(),
                    value_type: SettingValueType::Path,
                    value: serde_json::json!(self.settings.workspace_root),
                    scope: SettingScope::App,
                    source: SettingSource::AppJson,
                    // The running host keeps its boot workspace; a restart is
                    // what applies a new root to an already-running host.
                    requires_restart: true,
                    hot_reload: false,
                    owner: "desktop-app (consumed by wind-host at boot)".to_string(),
                    options: None,
                    not_consumed_reason: None,
                }],
                SettingsSectionId::Storage => storage_roots
                    .iter()
                    .map(|root| SettingDescriptor {
                        key: format!("storage.{}", root.key),
                        label: root.label.clone(),
                        description: format!("Measured root: {}", root.path.display()),
                        value_type: SettingValueType::Path,
                        value: serde_json::json!(root.path),
                        scope: SettingScope::Runtime,
                        source: SettingSource::RuntimeState,
                        requires_restart: false,
                        hot_reload: true,
                        owner: "measured on disk".to_string(),
                        options: None,
                        not_consumed_reason: None,
                    })
                    .collect(),
                SettingsSectionId::Runtime => vec![
                    SettingDescriptor {
                        key: "runtime.hostStatus".to_string(),
                        label: "Host status".to_string(),
                        description: "Liveness reported by the host process over the control pipe."
                            .to_string(),
                        value_type: SettingValueType::String,
                        value: serde_json::json!(if !host.reachable {
                            "OFFLINE"
                        } else if host.degraded {
                            "DEGRADED"
                        } else {
                            "READY"
                        }),
                        scope: SettingScope::Runtime,
                        source: SettingSource::RuntimeState,
                        requires_restart: false,
                        hot_reload: true,
                        owner: "wind-host".to_string(),
                        options: None,
                        not_consumed_reason: None,
                    },
                    SettingDescriptor {
                        key: "runtime.model".to_string(),
                        label: "Model".to_string(),
                        description: "The model wind-host composes the agent with. A change is \
                                      written to config/providers.toml and applied when the host \
                                      next starts."
                            .to_string(),
                        value_type: SettingValueType::String,
                        value: serde_json::json!(model),
                        scope: SettingScope::Runtime,
                        source: model_source,
                        requires_restart: true,
                        hot_reload: false,
                        owner: "wind-host (config/providers.toml)".to_string(),
                        options: None,
                        not_consumed_reason: None,
                    },
                    SettingDescriptor {
                        key: "runtime.budgetCeilingUsd".to_string(),
                        label: "Budget ceiling".to_string(),
                        description: "Operator-entered monthly ceiling in USD.".to_string(),
                        value_type: SettingValueType::Number,
                        value: serde_json::json!(self.settings.budget_usd),
                        scope: SettingScope::App,
                        source: SettingSource::AppJson,
                        requires_restart: false,
                        hot_reload: false,
                        owner: "desktop-app (stored only)".to_string(),
                        options: None,
                        not_consumed_reason: Some(BUDGET_NOT_CONSUMED.to_string()),
                    },
                ],
                SettingsSectionId::Appearance => vec![SettingDescriptor {
                    key: "appearance.density".to_string(),
                    label: "Density".to_string(),
                    description: "Row height and spacing across dense tables.".to_string(),
                    value_type: SettingValueType::String,
                    value: serde_json::json!("comfortable"),
                    scope: SettingScope::App,
                    source: SettingSource::RuntimeState,
                    requires_restart: false,
                    hot_reload: false,
                    owner: "desktop shell".to_string(),
                    options: None,
                    not_consumed_reason: Some(
                        "The shell ships one density; the row is a projection, not a switch."
                            .to_string(),
                    ),
                }],
                SettingsSectionId::Recording => vec![SettingDescriptor {
                    key: "recording.profile".to_string(),
                    label: "Recording profile".to_string(),
                    description: "Capture profile stored for the recording integration.".to_string(),
                    value_type: SettingValueType::Select,
                    value: serde_json::json!(self.settings.recording_profile),
                    scope: SettingScope::App,
                    source: SettingSource::AppJson,
                    requires_restart: false,
                    hot_reload: false,
                    owner: "wind-capture (not wired to the desktop yet)".to_string(),
                    options: Some(
                        [
                            RecordingProfileChoice::P1080p60,
                            RecordingProfileChoice::Desktop1600p60,
                            RecordingProfileChoice::Efficient720p30,
                        ]
                        .into_iter()
                        .map(|choice| SettingOption {
                            label: choice.as_str().to_string(),
                            value: choice.as_str().to_string(),
                        })
                        .collect(),
                    ),
                    not_consumed_reason: Some(RECORDING_NOT_CONSUMED.to_string()),
                }],
                SettingsSectionId::Integrations => self.integration_descriptors(),
                SettingsSectionId::Security => vec![
                    SettingDescriptor {
                        key: "security.privacyMode".to_string(),
                        label: "Privacy mode".to_string(),
                        description: "Operator-entered provider posture, stored on this machine."
                            .to_string(),
                        value_type: SettingValueType::Select,
                        value: serde_json::json!(self.settings.privacy_mode.as_str()),
                        scope: SettingScope::App,
                        source: SettingSource::AppJson,
                        requires_restart: false,
                        hot_reload: false,
                        owner: "desktop-app (stored only)".to_string(),
                        options: Some(vec![
                            SettingOption {
                                label: "Local only".to_string(),
                                value: "local_only".to_string(),
                            },
                            SettingOption {
                                label: "Provider allowed".to_string(),
                                value: "provider_allowed".to_string(),
                            },
                        ]),
                        not_consumed_reason: Some(PRIVACY_NOT_CONSUMED.to_string()),
                    },
                    SettingDescriptor {
                        key: "security.credentialStore".to_string(),
                        label: "Provider credential".to_string(),
                        description: format!(
                            "Stored in the OS credential store ({}). The value is never read back.",
                            credential.backend
                        ),
                        value_type: SettingValueType::SecretRef,
                        value: serde_json::json!(credential.present),
                        scope: SettingScope::Runtime,
                        source: SettingSource::OsCredential,
                        requires_restart: false,
                        hot_reload: true,
                        owner: CREDENTIAL_OWNER.to_string(),
                        options: None,
                        not_consumed_reason: None,
                    },
                ],
                SettingsSectionId::Updates => vec![SettingDescriptor {
                    key: "updates.channel".to_string(),
                    label: "Channel".to_string(),
                    description: "Operating channel this build was installed for.".to_string(),
                    value_type: SettingValueType::String,
                    value: serde_json::json!(self.channel.as_str().to_ascii_lowercase()),
                    scope: SettingScope::App,
                    source: SettingSource::RuntimeState,
                    requires_restart: false,
                    hot_reload: false,
                    owner: "installer".to_string(),
                    options: None,
                    not_consumed_reason: Some(
                        "The channel is fixed per installation; no updater consumes this row."
                            .to_string(),
                    ),
                }],
                SettingsSectionId::Diagnostics => vec![SettingDescriptor {
                    key: "diagnostics.logDirectory".to_string(),
                    label: "Log directory".to_string(),
                    description: "Where this app writes the host's stdout/stderr logs.".to_string(),
                    value_type: SettingValueType::Path,
                    value: serde_json::json!(self
                        .app_data_dir
                        .join("logs")
                        .display()
                        .to_string()),
                    scope: SettingScope::Runtime,
                    source: SettingSource::RuntimeState,
                    requires_restart: false,
                    hot_reload: false,
                    owner: "desktop-app".to_string(),
                    options: None,
                    not_consumed_reason: None,
                }],
                SettingsSectionId::About => vec![
                    SettingDescriptor {
                        key: "about.appVersion".to_string(),
                        label: "App version".to_string(),
                        description: "Desktop shell build version.".to_string(),
                        value_type: SettingValueType::String,
                        value: serde_json::json!(APP_VERSION),
                        scope: SettingScope::App,
                        source: SettingSource::RuntimeState,
                        requires_restart: false,
                        hot_reload: false,
                        owner: "desktop-app".to_string(),
                        options: None,
                        not_consumed_reason: None,
                    },
                    SettingDescriptor {
                        key: "about.buildDigest".to_string(),
                        label: "Build digest".to_string(),
                        description: "SHA-256 of the running executable.".to_string(),
                        value_type: SettingValueType::String,
                        value: serde_json::json!(self.build_digest),
                        scope: SettingScope::App,
                        source: SettingSource::RuntimeState,
                        requires_restart: false,
                        hot_reload: false,
                        owner: "desktop-app".to_string(),
                        options: None,
                        not_consumed_reason: None,
                    },
                ],
            };
            sections.push(SettingsSection {
                id,
                label: section_label(id).to_string(),
                description: section_description(id).to_string(),
                settings,
            });
        }

        Ok(SettingsCatalog {
            revision: self.catalog_revision(),
            sections,
            updated_at: now_ms(),
        })
    }

    /// Persist one writable setting and return the refreshed catalog. Every
    /// accepted key is either owned by this app (`desktop-app.json`) or drives
    /// the file the host actually loads; anything else is refused with the
    /// reason, never accepted and dropped.
    pub fn settings_apply(
        &mut self,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<SettingsCatalog, AppError> {
        match key {
            "workspace.root" => {
                let path = value.as_str().ok_or_else(|| {
                    AppError::State("workspace.root expects a path string".to_string())
                })?;
                self.set_workspace(path)?;
            }
            "runtime.model" => {
                let model = value.as_str().ok_or_else(|| {
                    AppError::State("runtime.model expects a model id string".to_string())
                })?;
                if let Some(provider) = self.router_owned_model(model) {
                    return Err(AppError::State(format!(
                        "the Router tab owns the model through provider `{provider}`; \
                         change the primary provider there instead"
                    )));
                }
                self.set_model(model)?;
                if self.settings.workspace_root.is_some() {
                    // The one file wind-host loads at boot. Without this the
                    // save would be an app-local copy the runtime never sees.
                    self.write_provider_profile(true)?;
                }
                // Tell a live host what was asked, so the running process has a
                // typed record. It answers `requires_restart` — the value is
                // not hot-applicable — and that answer is exactly what the
                // descriptor advertises.
                self.notify_host_setting("runtime.model", model);
            }
            "runtime.budgetCeilingUsd" => {
                let budget = value.as_f64().ok_or_else(|| {
                    AppError::State("runtime.budgetCeilingUsd expects a number".to_string())
                })?;
                self.set_budget(budget)?;
            }
            "security.privacyMode" => {
                let mode = value
                    .as_str()
                    .and_then(parse_privacy_mode)
                    .ok_or_else(|| {
                        AppError::State(
                            "security.privacyMode must be local_only or provider_allowed"
                                .to_string(),
                        )
                    })?;
                self.set_privacy_mode(mode)?;
            }
            "recording.profile" => {
                let profile = value.as_str().ok_or_else(|| {
                    AppError::State("recording.profile expects a profile string".to_string())
                })?;
                self.set_recording_profile(profile)?;
            }
            other => {
                return Err(AppError::State(format!(
                    "setting `{other}` is read-only: the host or the desktop shell owns it"
                )))
            }
        }
        self.settings_catalog()
    }

    /// Restore the defaults of one section's writable settings. A section with
    /// no writable setting is a no-op that still returns the fresh catalog.
    pub fn settings_reset(&mut self, section: &str) -> Result<SettingsCatalog, AppError> {
        let section = SettingsSectionId::parse(section)
            .ok_or_else(|| AppError::State(format!("unknown settings section `{section}`")))?;
        match section {
            SettingsSectionId::Workspace => {
                self.settings.workspace_root = None;
                self.save_settings()?;
            }
            SettingsSectionId::Runtime => {
                self.set_model(DEFAULT_LIVE_MODEL)?;
                self.settings.budget_usd = wind_desktop::DEFAULT_BUDGET_USD;
                self.save_settings()?;
                if self.settings.workspace_root.is_some() {
                    self.write_provider_profile(true)?;
                }
            }
            SettingsSectionId::Security => {
                self.set_privacy_mode(PrivacyMode::LocalOnly)?;
            }
            SettingsSectionId::Recording => {
                self.set_recording_profile(DEFAULT_RECORDING_PROFILE)?;
            }
            SettingsSectionId::General
            | SettingsSectionId::Storage
            | SettingsSectionId::Appearance
            | SettingsSectionId::Integrations
            | SettingsSectionId::Updates
            | SettingsSectionId::Diagnostics
            | SettingsSectionId::About => {}
        }
        self.settings_catalog()
    }

    // -- updates / about ---------------------------------------------------

    /// This build has no update feed. The honest state is `unsupported` with
    /// the reason, not a fake "up to date" and not a failed check.
    pub fn settings_updates(&self) -> UpdateStatus {
        UpdateStatus {
            current_version: APP_VERSION.to_string(),
            channel: self.channel.as_str().to_ascii_lowercase(),
            latest_version: None,
            state: "unsupported".to_string(),
            last_checked_at: None,
            message: Some(
                "This build ships no update feed; the packaged installer owns updates. \
                 Nothing was checked, so no version is claimed."
                    .to_string(),
            ),
        }
    }

    /// Real versions, with `null` wherever this process genuinely cannot know.
    /// `database_version` is only claimed while the host is reachable: the
    /// host owns the database and a running host has already applied every
    /// migration this build embeds. Offline, the applied version is unknown —
    /// reporting the compiled one would be a guess.
    pub fn settings_about(&mut self) -> AboutInfo {
        let health = self.health().ok();
        let host_version = health
            .as_ref()
            .map(|health| health.version.clone())
            .filter(|version| !version.trim().is_empty());
        let database_version = health.as_ref().map(|_| {
            format!(
                "{:04}",
                wind_platform::database::migration::latest_version()
            )
        });
        AboutInfo {
            app_version: APP_VERSION.to_string(),
            host_version,
            router_version: self.router_version(),
            local_runtime_version: None,
            database_version,
            build_digest: self.build_digest.clone(),
            license: env!("CARGO_PKG_LICENSE").to_string(),
            // No product website exists in this repository; an invented URL
            // would be worse than no link.
            links: Vec::new(),
        }
    }

    // -- internals ---------------------------------------------------------

    /// The effective model and where it comes from: `config/providers.toml`
    /// when it exists (that is what the host composes), else the app record.
    fn effective_model(&self) -> (String, SettingSource) {
        if let Some(workspace) = &self.settings.workspace_root {
            let profile = Path::new(workspace).join("config").join("providers.toml");
            if let Ok(text) = fs::read_to_string(profile) {
                if let Some(model) = agent_model_from_profile(&text) {
                    return (model, SettingSource::HostConfig);
                }
            }
        }
        (self.settings.model.clone(), SettingSource::AppJson)
    }

    /// The provider whose `[agent] model` the Router profile pins, when that
    /// model differs from the requested one. In that case writing the profile
    /// from a settings change would silently keep the provider's model, so the
    /// write is refused instead of lying.
    fn router_owned_model(&self, requested: &str) -> Option<String> {
        let config = self.router_config();
        let mut ordered: Vec<&ProviderSettings> = config.providers.iter().collect();
        ordered.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.id.cmp(&b.id)));
        let primary = config
            .selected
            .as_deref()
            .and_then(|id| ordered.iter().find(|entry| entry.id == id))
            .copied()
            .or_else(|| ordered.first().copied())?;
        let model = primary.model.as_deref().map(str::trim).filter(|m| !m.is_empty())?;
        (model != requested).then(|| primary.id.clone())
    }

    /// Best-effort typed notification to a live host. Connecting (never
    /// spawning) keeps a settings page from starting a host just to say hello;
    /// a failed call is deliberately ignored because the durable path is the
    /// profile file, not this in-memory process.
    fn notify_host_setting(&mut self, key: &str, value: &str) {
        if self.health().is_err() {
            return;
        }
        let Some(client) = self.client.as_mut() else {
            return;
        };
        let _ = client.settings_set(key, value);
    }

    fn catalog_revision(&self) -> String {
        match self.config_revision() {
            Some(revision) => revision,
            None => {
                let mut hasher = Sha256::new();
                hasher.update(serde_json::to_vec(&self.settings).unwrap_or_default());
                format!("app:{}", &hex(&hasher.finalize())[..16])
            }
        }
    }

    /// Live integration capabilities, read from an already-connected host.
    /// `integration_status` would spawn a host; a settings page must not.
    fn integration_descriptors(&mut self) -> Vec<SettingDescriptor> {
        let Some(client) = self.client.as_mut() else {
            return Vec::new();
        };
        let Ok(payload) = client.integration_status(None) else {
            return Vec::new();
        };
        let view = onboarding::integrations_view(&payload);
        if !view.available {
            return Vec::new();
        }
        view.integrations
            .iter()
            .map(|status| SettingDescriptor {
                key: format!("integrations.{}", status.integration_id),
                label: format!("{} ({})", status.integration_id, status.capability),
                description: format!(
                    "Capability reported by wind-host (application version {}, {} operation(s)).",
                    status.version,
                    status.supported_operations.len()
                ),
                value_type: SettingValueType::String,
                value: serde_json::json!(health_label(status.health)),
                scope: SettingScope::Integration,
                source: SettingSource::RuntimeState,
                requires_restart: false,
                hot_reload: true,
                owner: "wind-host integration runtime".to_string(),
                options: None,
                not_consumed_reason: None,
            })
            .collect()
    }

    /// `GET /v1/meta` of the router this app spawned, bounded by a 2s wait so
    /// an unresponsive router can never hang the command. `None` when no
    /// router was started by this instance, or when the call does not answer.
    fn router_version(&self) -> Option<String> {
        let endpoint = self.router_endpoint.clone()?;
        let token = std::env::var("WIND_ROUTER_TOKEN")
            .ok()
            .filter(|token| !token.trim().is_empty());
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let version = wind_runtime::RouterAdmin::new(endpoint, token)
                .ok()
                .and_then(|admin| admin.meta().ok())
                .map(|meta| meta.service_version);
            let _ = sender.send(version);
        });
        receiver
            .recv_timeout(Duration::from_secs(2))
            .ok()
            .flatten()
    }
}

fn section_label(id: SettingsSectionId) -> &'static str {
    match id {
        SettingsSectionId::General => "General",
        SettingsSectionId::Workspace => "Workspace",
        SettingsSectionId::Storage => "Storage",
        SettingsSectionId::Runtime => "Runtime",
        SettingsSectionId::Appearance => "Appearance",
        SettingsSectionId::Recording => "Recording",
        SettingsSectionId::Integrations => "Integrations",
        SettingsSectionId::Security => "Security",
        SettingsSectionId::Updates => "Updates",
        SettingsSectionId::Diagnostics => "Diagnostics",
        SettingsSectionId::About => "About",
    }
}

fn section_description(id: SettingsSectionId) -> &'static str {
    match id {
        SettingsSectionId::General => "Language and startup behaviour of the shell.",
        SettingsSectionId::Workspace => "The directory the host opens.",
        SettingsSectionId::Storage => "Where runtime data, artifacts and recordings live.",
        SettingsSectionId::Runtime => "Host status, model and worker limits.",
        SettingsSectionId::Appearance => "Shell look and density.",
        SettingsSectionId::Recording => "Capture defaults for screen and audio.",
        SettingsSectionId::Integrations => {
            "External tools, as actually reported by the host."
        }
        SettingsSectionId::Security => "Privacy posture and the OS credential store.",
        SettingsSectionId::Updates => "Channel and update state of this installation.",
        SettingsSectionId::Diagnostics => "Logging and diagnostic locations.",
        SettingsSectionId::About => "Versions and build identity.",
    }
}

fn parse_privacy_mode(value: &str) -> Option<PrivacyMode> {
    match value {
        "local_only" => Some(PrivacyMode::LocalOnly),
        "provider_allowed" => Some(PrivacyMode::ProviderAllowed),
        _ => None,
    }
}

fn health_label(health: IntegrationHealth) -> &'static str {
    match health {
        IntegrationHealth::Healthy => "READY",
        IntegrationHealth::Degraded => "DEGRADED",
        IntegrationHealth::Detected => "DETECTED",
        IntegrationHealth::Unavailable => "UNAVAILABLE",
    }
}

/// Read the `[agent] model` value out of a provider profile. Line-scoped on
/// purpose: the desktop app has no TOML parser and needs exactly this key —
/// the one the host composes the agent with (`providers.toml` `[agent]`).
fn agent_model_from_profile(text: &str) -> Option<String> {
    let mut in_agent = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_agent = line == "[agent]";
            continue;
        }
        if !in_agent {
            continue;
        }
        let Some(rest) = line.strip_prefix("model") else {
            continue;
        };
        let rest = rest.trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let value = rest.split('#').next().unwrap_or_default().trim();
        let Some(inner) = value.strip_prefix('"').and_then(|v| v.strip_suffix('"')) else {
            continue;
        };
        let unescaped = inner.replace("\\\"", "\"").replace("\\\\", "\\");
        if !unescaped.trim().is_empty() {
            return Some(unescaped);
        }
    }
    None
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
