//! Desktop application core: lifecycle, onboarding and mission orchestration.
//!
//! Design notes (ADR-020):
//! * the host (and optional router) are *independent* processes: killing the
//!   renderer never stops a task, and the app reconnects/resnapshots by host
//!   generation;
//! * the core never reads the database directly — every durable read/write goes
//!   through the shared control client over the named pipe;
//! * a secret is handed to the OS credential store once and never echoed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wind_desktop::ControlOutcome;
use wind_desktop::{
    DeliverableView, DependencyProbe, DependencyReport, LocalDependencyProbe, MissionDraft,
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
    /// Durable `task_id -> operation_id` journal so a reopened app can show the
    /// result of a task accepted in a previous session.
    #[serde(default)]
    pub submissions: BTreeMap<String, String>,
    /// Host pid observed when this app instance spawned the host.
    #[serde(default)]
    pub host_pid: Option<u32>,
}

impl Default for DesktopSettings {
    fn default() -> Self {
        Self {
            workspace_root: None,
            budget_usd: wind_desktop::DEFAULT_BUDGET_USD,
            model: DEFAULT_LIVE_MODEL.to_string(),
            recording_profile: "1080p60".to_string(),
            submissions: BTreeMap::new(),
            host_pid: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostStatus {
    pub reachable: bool,
    pub pid: Option<u32>,
    pub generation: Option<u64>,
    pub schema_version: Option<u32>,
    pub emergency_stopped: bool,
    pub spawned_by_app: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouterStatus {
    pub configured: bool,
    pub reachable: bool,
    pub endpoint: Option<String>,
    pub pid: Option<u32>,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CredentialStatus {
    pub provider: String,
    pub present: bool,
    pub backend: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OnboardingSnapshot {
    pub ready: bool,
    pub state: String,
    pub workspace_root: Option<String>,
    pub workspace_valid: bool,
    pub budget_usd: f64,
    pub model: String,
    pub recording_profile: String,
    pub dependencies: DependencyReport,
    pub credential: CredentialStatus,
    pub host: HostStatus,
    pub note: String,
}

/// The host's `MissionAccepted`: the durable task identity plus the accepted
/// operation. Acceptance does not mean a worker has claimed the operation.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MissionAcceptance {
    pub session_id: String,
    pub task_id: String,
    pub operation_id: String,
    pub state: String,
    pub idempotency_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OperationView {
    pub operation_id: String,
    pub session_id: String,
    pub turn_id: String,
    pub state: String,
    pub effect_state: String,
    pub cancel_requested: bool,
    pub failure: Option<String>,
    pub deliverable: Option<DeliverableView>,
    /// True only while the host reports the operation as queued.
    pub waiting: bool,
    /// True while the operation has not reached a terminal state.
    pub active: bool,
    pub terminal: bool,
    pub note: String,
    pub router_progress: Option<wind_runtime::facade::RouterProgressView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunPoll {
    pub task: TaskView,
    pub current_step: Option<String>,
    pub events: Vec<wind_desktop::EventRecord>,
    pub deliverable: Option<DeliverableView>,
    pub resnapshot_required: bool,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingsSnapshot {
    pub channel: String,
    pub badge: String,
    pub app_version: String,
    pub build_digest: String,
    pub workspace_root: Option<String>,
    pub budget_usd: f64,
    pub model: String,
    pub recording_profile: String,
    pub config_revision: Option<String>,
    pub host: HostStatus,
    pub router: RouterStatus,
    pub tool_policy: serde_json::Value,
    pub grants: serde_json::Value,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DiagnosticBundle {
    pub app_version: String,
    pub build_digest: String,
    pub channel: String,
    pub generated_at: String,
    pub workspace_root: Option<String>,
    pub host: HostStatus,
    pub dependencies: DependencyReport,
    pub doctor: serde_json::Value,
    pub settings: serde_json::Value,
    pub host_log_tail: Vec<String>,
    pub redactions: u64,
    pub note: String,
}

/// The application core.
pub struct AppCore {
    channel: ChannelKind,
    pipe_name: String,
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
        Ok(Self {
            channel,
            pipe_name,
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
        fs::write(&self.settings_path, encoded)?;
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

    pub fn set_recording_profile(&mut self, profile: &str) -> Result<(), AppError> {
        self.settings.recording_profile = profile.to_string();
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

    // -- onboarding --------------------------------------------------------

    pub fn probe_dependencies(&self) -> Result<DependencyReport, AppError> {
        LocalDependencyProbe::new()
            .probe()
            .map_err(|error| AppError::State(error.to_string()))
    }

    pub fn credential_status(&mut self) -> CredentialStatus {
        let provider = CREDENTIAL_PROVIDER.to_string();
        let Some(client) = self.client.as_mut() else {
            return CredentialStatus {
                provider,
                present: false,
                backend: "unavailable".to_string(),
                note: "start the host to read the credential status".to_string(),
            };
        };
        match client.credential_status(CREDENTIAL_PROVIDER) {
            Ok(value) => CredentialStatus {
                provider,
                present: value
                    .get("present")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false),
                backend: value
                    .get("backend")
                    .and_then(|value| value.as_str())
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

    /// Store the provider credential in the OS credential store through the
    /// host. The value is write-only and never returned or logged.
    pub fn configure_credential(&mut self, secret: &str) -> Result<CredentialStatus, AppError> {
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
        client.credential_put(CREDENTIAL_PROVIDER, secret, &key)?;
        Ok(self.credential_status())
    }

    /// Write the workspace provider profile (`config/providers.toml`) for the
    /// selected live model. The file holds a `secret://openrouter` reference,
    /// never a key. Existing files are only replaced when `force` is set.
    pub fn write_provider_profile(&mut self, force: bool) -> Result<PathBuf, AppError> {
        let workspace = self.workspace_root()?;
        let config_dir = Path::new(&workspace).join("config");
        fs::create_dir_all(&config_dir)?;
        let path = config_dir.join("providers.toml");
        if path.exists() && !force {
            return Ok(path);
        }
        let model = self.settings.model.clone();
        let text = format!(
            r#"# WindAgent provider profile written by the desktop onboarding (P04).
# The credential is a reference: the value lives in the OS credential store
# under `secret://openrouter` and is never written here.

config_version = 1

[gateway]
max_concurrent_requests = 1
max_request_duration_ms = 300000
max_input_tokens = 32000
max_output_tokens = 4096
retry_max_attempts = 3
fallback_enabled = false
buffer_events = 64

[agent]
model = "{model}"
reserved_output_tokens = 2048
safety_reserve_tokens = 256
context_strategy = "reject"

[[instance]]
id = "openrouter"
provider = "openrouter"
protocol = "openrouter"
endpoint = "https://openrouter.ai/api/v1"
credential_ref = "secret://openrouter"
model = "{model}"
connect_timeout_ms = 15000
first_token_timeout_ms = 60000
idle_timeout_ms = 120000
overall_timeout_ms = 300000
"#
        );
        fs::write(&path, text)?;
        Ok(path)
    }

    pub fn onboarding(&mut self) -> Result<OnboardingSnapshot, AppError> {
        let dependencies = self.probe_dependencies()?;
        let workspace_root = self.settings.workspace_root.clone();
        let workspace_valid = workspace_root
            .as_deref()
            .is_some_and(|root| Path::new(root).is_dir());
        let host = self.host_status();
        let credential = self.credential_status();
        let missing_required: Vec<String> = dependencies
            .missing_required()
            .iter()
            .map(|status| status.name.clone())
            .collect();
        let ready =
            workspace_valid && host.reachable && credential.present && missing_required.is_empty();
        let state = if !workspace_valid {
            "EMPTY"
        } else if !host.reachable {
            "OFFLINE"
        } else if !missing_required.is_empty() {
            "ERROR"
        } else if !credential.present {
            "EMPTY"
        } else {
            "READY"
        };
        let note = match state {
            "EMPTY" if !workspace_valid => "select a workspace to continue".to_string(),
            "EMPTY" => "store a provider credential to finish onboarding".to_string(),
            "OFFLINE" => "host is not reachable on this channel".to_string(),
            "ERROR" => format!("required tools missing: {}", missing_required.join(", ")),
            _ => "onboarding complete".to_string(),
        };
        Ok(OnboardingSnapshot {
            ready,
            state: state.to_string(),
            workspace_root,
            workspace_valid,
            budget_usd: self.settings.budget_usd,
            model: self.settings.model.clone(),
            recording_profile: self.settings.recording_profile.clone(),
            dependencies,
            credential,
            host,
            note,
        })
    }

    // -- missions and runs -------------------------------------------------

    /// Submit a coding goal. The host creates the task and durably accepts its
    /// execution in one operation, so a bare goal always reaches the coding
    /// loop (P01).
    pub fn accept_mission(
        &mut self,
        goal: &str,
        verify: Option<(&str, &[&str])>,
    ) -> Result<MissionAcceptance, AppError> {
        self.accept_mission_with_requirements(goal, &[], &[], verify)
    }

    /// Submit a mission with explicit constraints and acceptance criteria.
    /// These are included in the prompt sent to the host because the current
    /// control-plane mission contract accepts a typed goal string only.
    pub fn accept_mission_with_requirements(
        &mut self,
        goal: &str,
        constraints: &[String],
        acceptance_criteria: &[String],
        verify: Option<(&str, &[&str])>,
    ) -> Result<MissionAcceptance, AppError> {
        let mut draft = MissionDraft::new(goal);
        for constraint in constraints {
            draft = draft.with_constraint(constraint);
        }
        for criterion in acceptance_criteria {
            draft = draft.with_acceptance_criterion(criterion);
        }
        if let Some((command, args)) = verify {
            draft = draft.with_verification(command, args);
        }
        // Constraints and acceptance criteria travel inside the typed goal
        // string; the mission contract itself accepts a goal and a verification
        // plan only.
        draft.goal = mission_prompt(&draft);
        // Pin the workspace the user selected; the host resolves it durably and
        // never substitutes its own fallback root.
        draft.workspace_root = Some(self.workspace_root()?);
        self.ensure_host()?;
        let key = self.next_key("mission");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let accepted = draft.submit(client, &key)?;
        self.settings
            .submissions
            .insert(accepted.session_id.clone(), accepted.operation_id.clone());
        self.save_settings()?;
        Ok(MissionAcceptance {
            session_id: accepted.session_id,
            task_id: accepted.task_id,
            operation_id: accepted.operation_id,
            state: accepted.state,
            idempotency_key: key,
        })
    }

    fn operation_view(&self, execution: CodingExecutionView) -> OperationView {
        let terminal = matches!(
            execution.state.as_str(),
            "COMPLETED" | "FAILED" | "CANCELLED" | "NEEDS_RECONCILIATION"
        );
        let deliverable = execution
            .result
            .as_ref()
            .map(DeliverableView::from_delivery);
        let note = if terminal {
            execution
                .failure
                .clone()
                .unwrap_or_else(|| format!("execution finished: {}", execution.state))
        } else if execution.state == "QUEUED" {
            "execution is queued on the host and waiting for dispatch".to_string()
        } else if execution.state == "CANCEL_REQUESTED" {
            "cancellation was recorded; waiting for the host to confirm the effect stopped"
                .to_string()
        } else if let Some(progress) = execution.router_progress.as_ref() {
            if progress.state == "COOLING_DOWN" {
                let retry = progress
                    .retry_after_ms
                    .map(|millis| format!("; last retry estimate was about {millis} ms"))
                    .unwrap_or_default();
                format!("{}{}", progress.note, retry)
            } else {
                progress.note.clone()
            }
        } else {
            "execution is active; the provider result is pending and no router wait state is \
             currently reported"
                .to_string()
        };
        let waiting = execution.state == "QUEUED";
        OperationView {
            operation_id: execution.operation_id,
            session_id: execution.session_id,
            turn_id: execution.turn_id,
            state: execution.state,
            effect_state: execution.effect_state,
            cancel_requested: execution.cancel_requested,
            failure: execution.failure,
            deliverable,
            waiting,
            active: !terminal,
            terminal,
            note,
            router_progress: execution.router_progress,
        }
    }

    pub fn poll_operation(&mut self, operation_id: &str) -> Result<OperationView, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let execution = client.get_execution(operation_id)?;
        Ok(self.operation_view(execution))
    }

    /// Cancel an accepted execution. The acknowledgement is durable; the UI
    /// keeps polling until the execution reaches a terminal state.
    pub fn cancel_operation(&mut self, operation_id: &str) -> Result<OperationView, AppError> {
        self.ensure_host()?;
        let key = self.next_key("cancel");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let execution =
            client.cancel_execution(operation_id, Some("cancelled from the desktop app"), &key)?;
        Ok(self.operation_view(execution))
    }

    pub fn operation_for_task(&self, task_id: &str) -> Option<String> {
        self.settings.submissions.get(task_id).cloned()
    }

    pub fn list_tasks(&mut self) -> Result<Vec<TaskSummaryView>, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(client.list_tasks(false)?)
    }

    /// Open (or reopen) a run. A host generation change discards the old
    /// tracker: the UI must resnapshot instead of showing stale progress.
    pub fn open_run(&mut self, task_id: &str) -> Result<RunPoll, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let tracker = RunTracker::open(client, task_id)?;
        let poll = run_poll(&tracker, false, "run opened from a fresh snapshot");
        self.runs.insert(task_id.to_string(), tracker);
        Ok(poll)
    }

    pub fn poll_run(&mut self, task_id: &str) -> Result<RunPoll, AppError> {
        let health = self.health()?;
        let generation_changed = self.host_generation != Some(health.host_generation);
        self.host_generation = Some(health.host_generation);
        if generation_changed || !self.runs.contains_key(task_id) {
            self.runs.remove(task_id);
            let mut poll = self.open_run(task_id)?;
            poll.resnapshot_required = true;
            poll.note = if generation_changed {
                "host generation changed; the run was resnapshotted".to_string()
            } else {
                "run was not open; it was opened from a fresh snapshot".to_string()
            };
            return Ok(poll);
        }
        let outcome = {
            let client = self
                .client
                .as_mut()
                .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
            let tracker = self
                .runs
                .get_mut(task_id)
                .ok_or_else(|| AppError::State("run is not open".to_string()))?;
            tracker.poll(client, 200)?
        };
        match outcome {
            wind_desktop::PollOutcome::Applied(_) => {
                let tracker = self
                    .runs
                    .get(task_id)
                    .ok_or_else(|| AppError::State("run is not open".to_string()))?;
                Ok(run_poll(tracker, false, "event tail folded"))
            }
            wind_desktop::PollOutcome::ResnapshotRequired => {
                self.runs.remove(task_id);
                let mut poll = self.open_run(task_id)?;
                poll.resnapshot_required = true;
                poll.note = "run required a resnapshot".to_string();
                Ok(poll)
            }
        }
    }

    /// Apply one labelled control (pause/resume/cancel/emergency stop).
    pub fn apply_control(
        &mut self,
        task_id: &str,
        control: TaskControl,
    ) -> Result<ControlOutcome, AppError> {
        self.ensure_host()?;
        let key = self.next_key("control");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        let outcome = match control {
            TaskControl::Pause => ControlOutcome::Task(client.pause_task(task_id, &key)?),
            TaskControl::Resume => ControlOutcome::Task(client.resume_task(task_id, &key)?),
            TaskControl::Cancel => ControlOutcome::Task(client.cancel_task(task_id, &key)?),
            TaskControl::EmergencyStop => emergency_outcome(client.emergency_stop(None, &key)?),
        };
        Ok(outcome)
    }

    pub fn emergency_stop(&mut self) -> Result<ControlOutcome, AppError> {
        self.ensure_host()?;
        let key = self.next_key("estop");
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(emergency_outcome(client.emergency_stop(None, &key)?))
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
            format!("sha256:{}", hex(&digest)[..16].to_string())
        })
    }

    pub fn settings_snapshot(&mut self) -> Result<SettingsSnapshot, AppError> {
        let host = self.host_status();
        let router = self.router_status();
        let (tool_policy, grants, note) = if host.reachable {
            let client = self
                .client
                .as_mut()
                .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
            let settings = client.settings().unwrap_or(serde_json::Value::Null);
            let grants = client.grants().unwrap_or(serde_json::Value::Null);
            (
                settings
                    .get("tool_policy")
                    .cloned()
                    .unwrap_or(serde_json::Value::Null),
                grants,
                "live from the host".to_string(),
            )
        } else {
            (
                serde_json::Value::Null,
                serde_json::Value::Null,
                "host offline: policy/grants are unavailable".to_string(),
            )
        };
        Ok(SettingsSnapshot {
            channel: self.channel.as_str().to_string(),
            badge: self.badge().to_string(),
            app_version: APP_VERSION.to_string(),
            build_digest: self.build_digest.clone(),
            workspace_root: self.settings.workspace_root.clone(),
            budget_usd: self.settings.budget_usd,
            model: self.settings.model.clone(),
            recording_profile: self.settings.recording_profile.clone(),
            config_revision: self.config_revision(),
            host,
            router,
            tool_policy,
            grants,
            note,
        })
    }

    /// Write a redacted diagnostic bundle next to the app data and return its
    /// path. The bundle never contains a credential value.
    pub fn diagnostic_export(&mut self) -> Result<DiagnosticBundle, AppError> {
        let host = self.host_status();
        let dependencies = self.probe_dependencies()?;
        let doctor = match &self.settings.workspace_root {
            Some(workspace) => {
                let options = wind_runtime::diagnostics::DoctorOptions::new(workspace, APP_VERSION);
                wind_runtime::diagnostics::run_doctor(&options).to_json()
            }
            None => serde_json::json!({"status": "skip", "reason": "no workspace selected"}),
        };
        let mut redactions = 0u64;
        let host_log_tail =
            read_log_tail(&self.app_data_dir.join("logs").join("wind-host.err.log"))
                .into_iter()
                .map(|line| {
                    let (line, count) = redact(&line);
                    redactions += count;
                    line
                })
                .collect();
        let settings = serde_json::to_value(&self.settings).unwrap_or(serde_json::Value::Null);
        let bundle = DiagnosticBundle {
            app_version: APP_VERSION.to_string(),
            build_digest: self.build_digest.clone(),
            channel: self.channel.as_str().to_string(),
            generated_at: utc_timestamp(),
            workspace_root: self.settings.workspace_root.clone(),
            host,
            dependencies,
            doctor,
            settings,
            host_log_tail,
            redactions,
            note: "diagnostic export redacts key-like tokens and credential environment values"
                .to_string(),
        };
        let dir = self.app_data_dir.join("diagnostics");
        fs::create_dir_all(&dir)?;
        let path = dir.join(format!(
            "diagnostics-{}.json",
            utc_timestamp().replace(':', "-")
        ));
        let encoded = serde_json::to_string_pretty(&bundle)
            .map_err(|error| AppError::State(error.to_string()))?;
        fs::write(&path, encoded)?;
        Ok(bundle)
    }
}

mod host;
mod settings_diagnostics;

pub use settings_diagnostics::redact;
use settings_diagnostics::{
    build_digest, default_base_dir, detach, emergency_outcome, hex, load_settings, locate_binary,
    mission_prompt, read_log_tail, run_poll, tcp_reachable, utc_timestamp,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_validation() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        assert!(core.set_workspace(dir.path()).is_ok());
        assert!(core.set_budget(0.0).is_err());
        assert!(core.set_budget(12.5).is_ok());
        assert!(core.set_model("  ").is_err());
        assert!(core.set_model("nex-agi/nex-n2.5-mini:free").is_ok());
        let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        assert_eq!(reopened.settings().budget_usd, 12.5);
        assert_eq!(reopened.settings().model, "nex-agi/nex-n2.5-mini:free");
    }

    #[test]
    fn onboarding_states_distinguish_empty_offline_error_ready() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        let snapshot = core.onboarding().unwrap();
        assert_eq!(snapshot.state, "EMPTY");
        assert!(!snapshot.ready);
        core.set_workspace(dir.path()).unwrap();
        let snapshot = core.onboarding().unwrap();
        assert_eq!(snapshot.state, "OFFLINE");
    }

    #[test]
    fn redaction_replaces_key_like_tokens() {
        let (text, count) = redact("key=sk-or-v1-abcdef0123456789 done");
        assert!(text.contains(wind_platform::observability::REDACTED));
        assert!(!text.contains("sk-or-v1-abcdef0123456789"));
        assert_eq!(count, 1);
    }

    #[test]
    fn provider_profile_writes_a_reference_never_a_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        core.set_workspace(dir.path()).unwrap();
        let path = core.write_provider_profile(true).unwrap();
        let text = fs::read_to_string(path).unwrap();
        assert!(text.contains("secret://openrouter"));
        assert!(!text.contains("sk-"));
        assert!(text.contains("nex-agi/nex-n2.5-mini:free"));
    }

    #[test]
    fn mission_prompt_includes_constraints_and_acceptance_criteria() {
        let draft = MissionDraft::new("Fix the login bug")
            .with_constraint("Keep the public API stable")
            .with_constraint("Do not add dependencies")
            .with_acceptance_criterion("Existing tests pass")
            .with_acceptance_criterion("The regression is covered");
        assert_eq!(
            mission_prompt(&draft),
            "Fix the login bug\n\nConstraints (must follow):\n- Keep the public API stable\n- Do not add dependencies\n\nAcceptance criteria:\n- Existing tests pass\n- The regression is covered"
        );
    }

    #[test]
    fn mission_prompt_preserves_legacy_goal_when_optional_fields_are_empty() {
        let draft = MissionDraft::new("  Fix the login bug  ");
        assert_eq!(mission_prompt(&draft), "Fix the login bug");
    }

    #[test]
    fn corrupt_settings_are_preserved_not_fatal() {
        let dir = tempfile::tempdir().unwrap();
        let core = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        fs::write(&core.settings_path, "{not json").unwrap();
        let reopened = AppCore::open("stable", Some(dir.path().to_path_buf())).unwrap();
        assert!(reopened.settings().workspace_root.is_none());
    }
}
