//! Desktop application core: lifecycle, onboarding and mission orchestration.
//!
//! Design notes (ADR-020):
//! * the host (and optional router) are *independent* processes: killing the
//!   renderer never stops a task, and the app reconnects/resnapshots by host
//!   generation;
//! * the core never reads the database directly — every durable read/write goes
//!   through the shared control client over the named pipe;
//! * a secret is handed to the OS credential store once and never echoed.
//!
//! This module owns the shared types, the app settings and the process
//! lifecycle; the product flow lives in the sibling modules `host`,
//! `onboarding`, `mission`, `runs` and `diagnostics`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wind_desktop::ControlOutcome;
use wind_desktop::{
    DeliverableView, DependencyProbe, DependencyReport, IntegrationHealth, IntegrationStatus,
    IntegrationsView, LocalDependencyProbe, MissionDraft, PrivacyMode, RecordingProfileChoice,
    RunTracker, TaskControl,
};
use wind_platform::isolation::{ChannelKind, ChannelLayout};
use wind_runtime::control::{
    Backoff, ControlClient, ControlClientError, HealthView, PipeOptions, PipeTransport,
    TaskSummaryView, TaskView,
};
use wind_runtime::CodingExecutionView;

/// Version reported by the app shell.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Live model the first-run profile pins (the P02 supported free model).
pub const DEFAULT_LIVE_MODEL: &str = "nex-agi/nex-n2.5-mini:free";

/// Provider id used for the OS-store credential reference `secret://openrouter`.
pub const CREDENTIAL_PROVIDER: &str = "openrouter";

const HOST_READY_TIMEOUT: Duration = Duration::from_secs(30);
const ROUTER_READY_TIMEOUT: Duration = Duration::from_secs(15);
const CLIENT_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_LOG_TAIL_BYTES: u64 = 64 * 1024;
const MAX_LOG_TAIL_LINES: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("host is not reachable and could not be started: {0}")]
    HostUnavailable(String),
    #[error("control plane error: {0}")]
    Control(#[from] ControlClientError),
    #[error("invalid app state: {0}")]
    State(String),
    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),
    #[error("host returned an unexpected payload: {0}")]
    Projection(String),
}

impl From<wind_desktop::MissionCreateError> for AppError {
    fn from(error: wind_desktop::MissionCreateError) -> Self {
        match error {
            wind_desktop::MissionCreateError::Client(client) => AppError::Control(client),
            other => AppError::State(other.to_string()),
        }
    }
}

/// App-local settings. This file holds no secret: only the workspace choice,
/// the model profile and the task -> operation journal used to re-open a run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopSettings {
    pub workspace_root: Option<String>,
    pub budget_usd: f64,
    pub model: String,
    pub recording_profile: String,
    /// Privacy posture for provider calls. `LocalOnly` keeps traffic on this
    /// machine; `ProviderAllowed` lets the host reach the provider.
    #[serde(default = "default_privacy_mode")]
    pub privacy_mode: PrivacyMode,
    /// Durable `task_id -> operation_id` journal so a reopened app can show the
    /// result of a task accepted in a previous session.
    #[serde(default)]
    pub submissions: BTreeMap<String, String>,
    /// Host pid observed when this app instance spawned the host.
    #[serde(default)]
    pub host_pid: Option<u32>,
    /// Local Decision Model runtime registry key. Machine-local app preference
    /// (like `model`), not workspace data: the local model files live on this
    /// machine, and the workspace is portable. `None` means not configured.
    #[serde(default)]
    pub decision_runtime: Option<String>,
}

/// `PrivacyMode` has no `Default`; a settings file written before this field
/// existed must still load, so the same value backs serde and `Default`.
fn default_privacy_mode() -> PrivacyMode {
    PrivacyMode::LocalOnly
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            workspace_root: None,
            budget_usd: wind_desktop::DEFAULT_BUDGET_USD,
            model: DEFAULT_LIVE_MODEL.to_string(),
            recording_profile: "1080p60".to_string(),
            privacy_mode: default_privacy_mode(),
            submissions: BTreeMap::new(),
            host_pid: None,
            decision_runtime: None,
        }
    }
}

/// The application core.
pub struct AppCore {
    channel: ChannelKind,
    pipe_name: String,
    /// Base directory the channel layout was derived from (`%LOCALAPPDATA%\
    /// WindAgent` in production). Kept so storage roots (`artifacts/`,
    /// `recordings/`) can be reported without re-deriving the layout.
    base_dir: PathBuf,
    app_data_dir: PathBuf,
    settings_path: PathBuf,
    settings: DesktopSettings,
    client: Option<ControlClient<PipeTransport>>,
    host: Option<Child>,
    router: Option<Child>,
    router_endpoint: Option<String>,
    host_generation: Option<u64>,
    runs: BTreeMap<String, RunTracker>,
    build_digest: String,
    counter: u64,
    /// Local Decision Model service. `None` only when its app-local SQLite
    /// store could not be opened; `decision_error` then carries the reason and
    /// every `decision_*` command answers with it instead of empty data.
    decision: Option<wind_runtime::decision::LocalDecisionService>,
    decision_error: Option<String>,
    /// Set when a persisted runtime selection could not be restored (e.g. the
    /// engine was uninstalled); surfaced as the status reason.
    decision_note: Option<String>,
}

impl AppCore {
    /// Open the core for one channel. `base_dir` overrides the channel base
    /// (tests pass a temp dir; production uses `%LOCALAPPDATA%\WindAgent`).
    pub fn open(channel_name: &str, base_dir: Option<PathBuf>) -> Result<Self, AppError> {
        Self::open_with_pipe(channel_name, base_dir, None)
    }

    /// Open the core with an explicit pipe name. Tests use distinct pipes so
    /// parallel hosts never share one control endpoint; production keeps the
    /// channel-derived name from [`ChannelLayout`].
    pub fn open_with_pipe(
        channel_name: &str,
        base_dir: Option<PathBuf>,
        pipe_name: Option<String>,
    ) -> Result<Self, AppError> {
        let channel = match channel_name.trim().to_ascii_lowercase().as_str() {
            "beta" => ChannelKind::Beta,
            _ => ChannelKind::Stable,
        };
        let base = base_dir.unwrap_or_else(default_base_dir);
        let layout = ChannelLayout::for_channel(channel, &base.display().to_string());
        let app_data_dir = PathBuf::from(&layout.data_root).join("desktop");
        fs::create_dir_all(&app_data_dir)?;
        let settings_path = app_data_dir.join("desktop-app.json");
        let settings = load_settings(&settings_path)?;
        let pipe_name = pipe_name.unwrap_or_else(|| layout.ipc_endpoint.clone());

        // The decision trace is app-local and optional: a failure to open it
        // degrades the Local Decision feature with a reason, it does not stop
        // the app.
        let (decision, decision_error, decision_note) =
            match wind_runtime::decision::open_local_decision(&app_data_dir) {
                Ok(mut service) => {
                    let mut note = None;
                    // The locked engine is the default; a persisted selection
                    // (e.g. the explicit `unavailable` off switch) wins.
                    let selection = settings
                        .decision_runtime
                        .as_deref()
                        .unwrap_or(wind_runtime::decision::DEFAULT_DECISION_RUNTIME);
                    if let Err(error) = service.select(Some(selection)) {
                        note = Some(format!(
                            "local decision runtime `{selection}` is not \
                             installed: {error}"
                        ));
                    }
                    (Some(service), None, note)
                }
                Err(error) => (None, Some(error.to_string()), None),
            };

        Ok(Self {
            channel,
            pipe_name,
            base_dir: base,
            app_data_dir,
            settings_path,
            settings,
            client: None,
            host: None,
            router: None,
            router_endpoint: None,
            host_generation: None,
            runs: BTreeMap::new(),
            build_digest: build_digest(),
            counter: 0,
            decision,
            decision_error,
            decision_note,
        })
    }

    pub fn channel(&self) -> ChannelKind {
        self.channel
    }

    pub fn badge(&self) -> &'static str {
        match self.channel {
            ChannelKind::Stable => "STABLE",
            ChannelKind::Beta => "BETA",
        }
    }

    /// Pipe name for this channel, derived from the channel layout.
    pub fn pipe_name(&self) -> String {
        self.pipe_name.clone()
    }

    pub fn settings(&self) -> &DesktopSettings {
        &self.settings
    }

    pub fn app_data_dir(&self) -> &Path {
        &self.app_data_dir
    }

    pub fn build_digest(&self) -> &str {
        &self.build_digest
    }

    fn save_settings(&mut self) -> Result<(), AppError> {
        let encoded = serde_json::to_string_pretty(&self.settings)
            .map_err(|error| AppError::State(error.to_string()))?;
        // Temp file + rename: a crash mid-write leaves the previous file intact
        // instead of a truncated one that `load_settings` would quarantine.
        let temporary = self.settings_path.with_extension("json.tmp");
        fs::write(&temporary, encoded)?;
        fs::rename(&temporary, &self.settings_path)?;
        Ok(())
    }

    /// Choose the workspace the host will open. It must exist and be a
    /// directory; the app never creates a workspace the user did not pick.
    pub fn set_workspace(&mut self, root: impl AsRef<Path>) -> Result<(), AppError> {
        let root = root.as_ref();
        if !root.exists() {
            return Err(AppError::State(format!(
                "workspace root does not exist: {}",
                root.display()
            )));
        }
        if !root.is_dir() {
            return Err(AppError::State(format!(
                "workspace root is not a directory: {}",
                root.display()
            )));
        }
        let canonical = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        self.settings.workspace_root = Some(canonical.display().to_string());
        self.save_settings()
    }

    pub fn set_budget(&mut self, budget_usd: f64) -> Result<(), AppError> {
        if !budget_usd.is_finite() || budget_usd <= 0.0 {
            return Err(AppError::State(format!(
                "budget must be a finite, positive number (got {budget_usd})"
            )));
        }
        self.settings.budget_usd = budget_usd;
        self.save_settings()
    }

    pub fn set_model(&mut self, model: &str) -> Result<(), AppError> {
        if model.trim().is_empty() {
            return Err(AppError::State("model must not be blank".to_string()));
        }
        self.settings.model = model.trim().to_string();
        self.save_settings()
    }

    /// Choose the recording profile. Only the values
    /// `RecordingProfileChoice::as_str` produces are accepted; anything else is
    /// rejected without touching the persisted setting.
    pub fn set_recording_profile(&mut self, profile: &str) -> Result<(), AppError> {
        const CHOICES: [RecordingProfileChoice; 3] = [
            RecordingProfileChoice::P1080p60,
            RecordingProfileChoice::Desktop1600p60,
            RecordingProfileChoice::Efficient720p30,
        ];
        if !CHOICES.iter().any(|choice| choice.as_str() == profile) {
            let known: Vec<&str> = CHOICES.iter().map(|choice| choice.as_str()).collect();
            return Err(AppError::State(format!(
                "recording profile must be one of {} (got {profile})",
                known.join(", ")
            )));
        }
        self.settings.recording_profile = profile.to_string();
        self.save_settings()
    }

    /// Choose how far the host may send data. Both variants are valid by
    /// construction, so only the persisted value changes.
    pub fn set_privacy_mode(&mut self, privacy_mode: PrivacyMode) -> Result<(), AppError> {
        self.settings.privacy_mode = privacy_mode;
        self.save_settings()
    }

    fn workspace_root(&self) -> Result<String, AppError> {
        self.settings
            .workspace_root
            .clone()
            .ok_or_else(|| AppError::State("select a workspace first".to_string()))
    }

    fn pipe_options() -> PipeOptions {
        PipeOptions::default().with_client_timeout(CLIENT_TIMEOUT)
    }

    fn build_client(transport: PipeTransport) -> ControlClient<PipeTransport> {
        ControlClient::new(transport).with_backoff(Backoff {
            base: Duration::from_millis(20),
            max: Duration::from_millis(400),
            max_attempts: 4,
        })
    }

    fn next_key(&mut self, label: &str) -> String {
        self.counter += 1;
        format!("desktop-{}-{}-{}", std::process::id(), label, self.counter)
    }

    // -- settings and diagnostics ------------------------------------------

    /// Digest of the effective workspace configuration (the "effective
    /// settings revision" the UI pins per session).
    pub fn config_revision(&self) -> Option<String> {
        let workspace = self.settings.workspace_root.as_ref()?;
        let mut hasher = Sha256::new();
        let mut found = false;
        for relative in [
            "config/providers.toml",
            "config/wind.toml",
            "config/policy.toml",
        ] {
            let path = Path::new(workspace).join(relative);
            if let Ok(bytes) = fs::read(&path) {
                hasher.update(relative.as_bytes());
                hasher.update([0u8]);
                hasher.update(&bytes);
                hasher.update([0u8]);
                found = true;
            }
        }
        found.then(|| {
            let digest = hasher.finalize();
            format!("sha256:{}", &hex(&digest)[..16])
        })
    }
}

pub mod agent;
pub mod assets;
pub mod decision;
pub mod diagnostics;
pub mod film;
pub mod host;
pub mod mission;
pub mod onboarding;
pub mod projects;
pub mod recording;
pub mod router;
pub mod router_telemetry;
pub mod router_v1;
pub mod runs;
mod settings_catalog;
mod settings_diagnostics;
mod views;

pub use assets::{AssetIdQuery, AssetsImportQuery, AssetsListQuery, AssetsUpdateQuery};
pub use film::{
    ArtifactsQuery, AttachArtifactQuery, CreateFilmRequest, FilmArtifactAttachQuery, FilmIdQuery,
    PipelineUpdateQuery, RenderShotQuery, ScriptSaveQuery, ShotsQuery, StageQuery, StorySaveQuery,
};
pub use projects::{OutputIdQuery, ProjectsExportQuery};
pub use recording::{RecordingExportQuery, RecordingIdQuery, RecordingStartQuery};
pub use router::{
    ProviderSettings, RouterConfig, RouterModelView, RouterProbeView, RouterProviderView,
    RouterSessionView, RouterSnapshot, RouterUsageView, SUPPORTED_PROTOCOLS,
};
pub use settings_catalog::{
    AboutInfo, AboutLink, SettingDescriptor, SettingOption, SettingScope, SettingSource,
    SettingValueType, SettingsCatalog, SettingsSection, SettingsSectionId, StorageReport,
    StorageRoot, UpdateStatus,
};
// V1 router administration (`desktop/06-router-provider`): the request payloads
// the Tauri command layer deserializes before it reaches the AppCore methods.
pub use router_v1::{
    CredentialIdQuery, CredentialSaveQuery, CredentialSummaryDto, ProviderDetailDto,
    ProviderFilterQuery, ProviderHealthEntryDto, ProviderIdQuery, ProviderModelDto,
    ProviderSaveQuery, ProviderSummaryDto,
};
pub use settings_diagnostics::redact;
use settings_diagnostics::{
    build_digest, default_base_dir, detach, emergency_outcome, hex, load_settings, locate_binary,
    mission_prompt, read_log_tail, tcp_reachable, utc_timestamp,
};
pub use views::{
    CredentialStatus, DiagnosticBundle, GrantsView, HostStatus, MissionAcceptance,
    OnboardingSnapshot, OperationView, PendingGrant, ResyncCause, RouterStatus, RunPoll,
    SettingsSnapshot,
};

#[cfg(test)]
mod tests;
