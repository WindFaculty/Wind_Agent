//! Onboarding: workspace selection, dependency probe, first-run configuration
//! and secret references (WP04).
//!
//! The onboarding flow is a *view model*: it never stores a secret. A secret
//! enters through [`SecretInput`] and leaves through a [`SecretSink`] (the OS
//! credential store in production); the view keeps only a redacted reference
//! and a configured flag, so the renderer can show "configured" without ever
//! holding key material.
//!
//! The dependency probe is a bounded port: it inspects a fixed list of tools on
//! `PATH` and in known Windows install locations. It is not a general shell.

use crate::settings::{SecretInput, SecretSink};
use serde::Serialize;
use std::path::{Path, PathBuf};

/// A tool the desktop probes before the first mission (the WP00 probe list).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyId {
    VsCode,
    Edge,
    Git,
    Rust,
    Python,
    Blender,
    Unreal,
    Ffmpeg,
}

impl DependencyId {
    pub const ALL: [DependencyId; 8] = [
        DependencyId::VsCode,
        DependencyId::Edge,
        DependencyId::Git,
        DependencyId::Rust,
        DependencyId::Python,
        DependencyId::Blender,
        DependencyId::Unreal,
        DependencyId::Ffmpeg,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            DependencyId::VsCode => "vscode",
            DependencyId::Edge => "edge",
            DependencyId::Git => "git",
            DependencyId::Rust => "rust",
            DependencyId::Python => "python",
            DependencyId::Blender => "blender",
            DependencyId::Unreal => "unreal",
            DependencyId::Ffmpeg => "ffmpeg",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            DependencyId::VsCode => "VS Code",
            DependencyId::Edge => "Microsoft Edge",
            DependencyId::Git => "Git",
            DependencyId::Rust => "Rust toolchain",
            DependencyId::Python => "Python",
            DependencyId::Blender => "Blender",
            DependencyId::Unreal => "Unreal Engine",
            DependencyId::Ffmpeg => "FFmpeg",
        }
    }

    /// Executable names looked up on `PATH` (in order).
    pub const fn executables(self) -> &'static [&'static str] {
        match self {
            DependencyId::VsCode => &["code.cmd", "code"],
            DependencyId::Edge => &["msedge"],
            DependencyId::Git => &["git"],
            DependencyId::Rust => &["cargo", "rustc"],
            DependencyId::Python => &["python", "python3", "py"],
            DependencyId::Blender => &["blender"],
            DependencyId::Unreal => &["UnrealEditor"],
            DependencyId::Ffmpeg => &["ffmpeg"],
        }
    }

    /// Known install locations, `%VAR%`-templated for Windows.
    pub const fn known_paths(self) -> &'static [&'static str] {
        match self {
            DependencyId::VsCode => &[
                "%LOCALAPPDATA%\\Programs\\Microsoft VS Code\\Code.exe",
                "%PROGRAMFILES%\\Microsoft VS Code\\Code.exe",
            ],
            DependencyId::Edge => &[
                "%PROGRAMFILES(X86)%\\Microsoft\\Edge\\Application\\msedge.exe",
                "%PROGRAMFILES%\\Microsoft\\Edge\\Application\\msedge.exe",
            ],
            DependencyId::Git => &["%PROGRAMFILES%\\Git\\cmd\\git.exe"],
            DependencyId::Rust => &["%USERPROFILE%\\.cargo\\bin\\cargo.exe"],
            DependencyId::Python => &[
                "%LOCALAPPDATA%\\Programs\\Python\\Python312\\python.exe",
                "%LOCALAPPDATA%\\Programs\\Python\\Python311\\python.exe",
            ],
            DependencyId::Blender => &["%PROGRAMFILES%\\Blender Foundation"],
            DependencyId::Unreal => &["%PROGRAMFILES%\\Epic Games"],
            DependencyId::Ffmpeg => &["%LOCALAPPDATA%\\Microsoft\\WinGet\\Links\\ffmpeg.exe"],
        }
    }

    /// Tools that block a coding mission when absent. Recording/asset tools are
    /// optional for the coding desktop milestone.
    pub const fn required(self) -> bool {
        matches!(
            self,
            DependencyId::Git | DependencyId::Rust | DependencyId::Python
        )
    }
}

/// One probed tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DependencyStatus {
    pub id: DependencyId,
    pub name: String,
    pub detected: bool,
    pub path: Option<String>,
    pub version: Option<String>,
}

impl DependencyStatus {
    pub fn detected(id: DependencyId, path: String, version: Option<String>) -> Self {
        Self {
            id,
            name: id.display_name().to_string(),
            detected: true,
            path: Some(path),
            version,
        }
    }

    pub fn missing(id: DependencyId) -> Self {
        Self {
            id,
            name: id.display_name().to_string(),
            detected: false,
            path: None,
            version: None,
        }
    }
}

/// The probe result rendered on the onboarding screen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Default)]
pub struct DependencyReport {
    pub statuses: Vec<DependencyStatus>,
}

impl DependencyReport {
    pub fn from_statuses(statuses: Vec<DependencyStatus>) -> Self {
        Self { statuses }
    }

    pub fn status(&self, id: DependencyId) -> Option<&DependencyStatus> {
        self.statuses.iter().find(|status| status.id == id)
    }

    pub fn is_detected(&self, id: DependencyId) -> bool {
        self.status(id).is_some_and(|status| status.detected)
    }

    pub fn detected(&self) -> Vec<&DependencyStatus> {
        self.statuses
            .iter()
            .filter(|status| status.detected)
            .collect()
    }

    pub fn missing(&self) -> Vec<&DependencyStatus> {
        self.statuses
            .iter()
            .filter(|status| !status.detected)
            .collect()
    }

    /// Required tools that were not found. A missing optional tool never blocks
    /// onboarding; a missing *required* tool does.
    pub fn missing_required(&self) -> Vec<&DependencyStatus> {
        self.statuses
            .iter()
            .filter(|status| !status.detected && status.id.required())
            .collect()
    }

    pub fn summary(&self) -> String {
        format!(
            "{}/{} tools detected ({} required missing)",
            self.detected().len(),
            self.statuses.len(),
            self.missing_required().len()
        )
    }
}

/// Bounded system probe port. Production uses [`LocalDependencyProbe`]; tests
/// and the renderer use a fake.
pub trait DependencyProbe {
    fn probe(&self) -> Result<DependencyReport, OnboardingError>;
}

/// Filesystem-only probe: fixed tool list, `PATH` plus known install paths.
/// It never exposes a general shell to the renderer.
#[derive(Debug, Default, Clone, Copy)]
pub struct LocalDependencyProbe;

impl LocalDependencyProbe {
    pub fn new() -> Self {
        Self
    }

    fn which(&self, name: &str, path: &str) -> Option<PathBuf> {
        let mut candidates = vec![name.to_string()];
        let base = std::path::Path::new(name);
        if base.extension().is_none() && cfg!(windows) {
            for ext in ["exe", "cmd", "bat"] {
                candidates.push(format!("{name}.{ext}"));
            }
        }
        for dir in std::env::split_paths(path) {
            for candidate in &candidates {
                let full = dir.join(candidate);
                if full.is_file() {
                    return Some(full);
                }
            }
        }
        None
    }

    fn known(&self, template: &str) -> Option<PathBuf> {
        let expanded = expand_env(template)?;
        let path = PathBuf::from(expanded);
        if path.exists() {
            Some(path)
        } else {
            None
        }
    }
}

impl DependencyProbe for LocalDependencyProbe {
    fn probe(&self) -> Result<DependencyReport, OnboardingError> {
        let path = std::env::var("PATH").unwrap_or_default();
        let mut statuses = Vec::with_capacity(DependencyId::ALL.len());
        for id in DependencyId::ALL {
            let found = id
                .known_paths()
                .iter()
                .find_map(|template| self.known(template))
                .or_else(|| {
                    id.executables()
                        .iter()
                        .find_map(|name| self.which(name, &path))
                });
            statuses.push(match found {
                Some(path) => {
                    DependencyStatus::detected(id, path.display().to_string(), read_version(&path))
                }
                None => DependencyStatus::missing(id),
            });
        }
        Ok(DependencyReport::from_statuses(statuses))
    }
}

/// Expand `%NAME%` references against the process environment. Unknown names
/// make the whole template unusable.
fn expand_env(template: &str) -> Option<String> {
    let bytes = template.as_bytes();
    let mut out = String::with_capacity(template.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let rest = &template[index + 1..];
            let end = rest.find('%')?;
            let name = &rest[..end];
            let value = std::env::var(name).ok()?;
            out.push_str(&value);
            index += end + 2;
        } else {
            out.push(bytes[index] as char);
            index += 1;
        }
    }
    Some(out)
}

/// Best-effort version probe with a strict deadline. Tool output is discarded
/// intentionally: launcher-style executables (notably VS Code) can leave a
/// descendant holding inherited output handles after the launcher exits.
/// Capturing those handles with `Command::output` can therefore hang the
/// onboarding probe indefinitely. A tool that refuses, outlives, or cannot run
/// `--version` simply reports no version.
fn read_version(path: &Path) -> Option<String> {
    use std::{
        process::{Command, Stdio},
        thread,
        time::{Duration, Instant},
    };

    const VERSION_TIMEOUT: Duration = Duration::from_secs(2);
    const POLL_INTERVAL: Duration = Duration::from_millis(25);

    let mut command = Command::new(path);
    command
        .arg("--version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = command.spawn().ok()?;
    let deadline = Instant::now() + VERSION_TIMEOUT;

    loop {
        if child.try_wait().ok()?.is_some() {
            return None;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
        thread::sleep(POLL_INTERVAL);
    }
}

/// Providers the first-run screen configures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderSlot {
    XKiro,
    Google,
}

impl ProviderSlot {
    pub const ALL: [ProviderSlot; 2] = [ProviderSlot::XKiro, ProviderSlot::Google];

    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderSlot::XKiro => "xkiro",
            ProviderSlot::Google => "google",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            ProviderSlot::XKiro => "xKiro",
            ProviderSlot::Google => "Google",
        }
    }

    /// Environment variable the host resolves the credential from.
    pub const fn env_var(self) -> &'static str {
        match self {
            ProviderSlot::XKiro => "XKIRO_API_KEY",
            ProviderSlot::Google => "GOOGLE_API_KEY",
        }
    }

    fn default_reference(self) -> String {
        format!("credential://{}", self.as_str())
    }
}

/// A redacted reference to a configured credential. Never the secret value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SecretReference {
    pub slot: ProviderSlot,
    pub reference: String,
    pub configured: bool,
}

impl SecretReference {
    pub fn not_configured(slot: ProviderSlot) -> Self {
        Self {
            slot,
            reference: slot.default_reference(),
            configured: false,
        }
    }

    pub fn configured(slot: ProviderSlot) -> Self {
        Self {
            slot,
            reference: slot.default_reference(),
            configured: true,
        }
    }
}

/// Recording profile chosen during onboarding. The plan's default is 1080p60.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordingProfileChoice {
    P1080p60,
    Desktop1600p60,
    Efficient720p30,
}

impl RecordingProfileChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            RecordingProfileChoice::P1080p60 => "1080p60",
            RecordingProfileChoice::Desktop1600p60 => "1600p60",
            RecordingProfileChoice::Efficient720p30 => "720p30",
        }
    }

    pub const fn dimensions(self) -> (u32, u32, u32) {
        match self {
            RecordingProfileChoice::P1080p60 => (1920, 1080, 60),
            RecordingProfileChoice::Desktop1600p60 => (2560, 1600, 60),
            RecordingProfileChoice::Efficient720p30 => (1280, 720, 30),
        }
    }
}

impl Default for RecordingProfileChoice {
    fn default() -> Self {
        RecordingProfileChoice::P1080p60
    }
}

/// Default budget ceiling ($20) the plan fixes for the first-run setup.
pub const DEFAULT_BUDGET_USD: f64 = 20.0;

/// First-run configuration. Holds references and status, never key material.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OnboardingConfig {
    pub workspace_root: Option<String>,
    pub budget_usd: f64,
    pub recording_profile: RecordingProfileChoice,
    pub providers: Vec<SecretReference>,
}

impl Default for OnboardingConfig {
    fn default() -> Self {
        Self {
            workspace_root: None,
            budget_usd: DEFAULT_BUDGET_USD,
            recording_profile: RecordingProfileChoice::default(),
            providers: ProviderSlot::ALL
                .into_iter()
                .map(SecretReference::not_configured)
                .collect(),
        }
    }
}

impl OnboardingConfig {
    pub fn provider(&self, slot: ProviderSlot) -> &SecretReference {
        self.providers
            .iter()
            .find(|entry| entry.slot == slot)
            .expect("every slot is seeded in Default")
    }

    pub fn provider_mut(&mut self, slot: ProviderSlot) -> &mut SecretReference {
        self.providers
            .iter_mut()
            .find(|entry| entry.slot == slot)
            .expect("every slot is seeded in Default")
    }

    pub fn all_providers_configured(&self) -> bool {
        self.providers.iter().all(|entry| entry.configured)
    }
}

/// Renderer-facing onboarding projection. Serializing it can never leak a
/// secret because no field holds one.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OnboardingView {
    pub ready: bool,
    pub workspace_root: Option<String>,
    pub budget_usd: f64,
    pub recording_profile: String,
    pub providers: Vec<SecretReference>,
    pub dependencies: DependencyReport,
    pub note: String,
}

impl OnboardingView {
    pub fn configured_providers(&self) -> usize {
        self.providers
            .iter()
            .filter(|entry| entry.configured)
            .count()
    }
}

/// The onboarding state machine.
pub struct OnboardingFlow<P: DependencyProbe, S: SecretSink> {
    probe: P,
    sink: S,
    config: OnboardingConfig,
    report: DependencyReport,
    probed: bool,
}

impl<P: DependencyProbe, S: SecretSink> OnboardingFlow<P, S> {
    pub fn new(probe: P, sink: S) -> Self {
        Self {
            probe,
            sink,
            config: OnboardingConfig::default(),
            report: DependencyReport::default(),
            probed: false,
        }
    }

    /// Choose the workspace root. It must exist and be a directory: onboarding
    /// never silently creates a workspace the user did not pick.
    pub fn select_workspace(&mut self, root: impl AsRef<Path>) -> Result<(), OnboardingError> {
        let root = root.as_ref();
        if !root.exists() {
            return Err(OnboardingError::WorkspaceMissing(root.to_path_buf()));
        }
        if !root.is_dir() {
            return Err(OnboardingError::WorkspaceNotDirectory(root.to_path_buf()));
        }
        let canonical = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        self.config.workspace_root = Some(canonical.display().to_string());
        Ok(())
    }

    /// Run the bounded dependency probe and retain its report.
    pub fn run_probe(&mut self) -> Result<&DependencyReport, OnboardingError> {
        self.report = self.probe.probe()?;
        self.probed = true;
        Ok(&self.report)
    }

    pub fn set_budget(&mut self, budget: f64) -> Result<(), OnboardingError> {
        if !budget.is_finite() || budget <= 0.0 {
            return Err(OnboardingError::InvalidBudget(budget));
        }
        self.config.budget_usd = budget;
        Ok(())
    }

    pub fn set_recording_profile(&mut self, profile: RecordingProfileChoice) {
        self.config.recording_profile = profile;
    }

    /// Hand the secret to the sink exactly once and record only its reference.
    pub fn configure_provider(
        &mut self,
        slot: ProviderSlot,
        sink_name: &str,
        secret: SecretInput,
    ) -> Result<(), OnboardingError> {
        self.sink
            .store(sink_name, secret)
            .map_err(OnboardingError::SecretStore)?;
        *self.config.provider_mut(slot) = SecretReference::configured(slot);
        Ok(())
    }

    pub fn config(&self) -> &OnboardingConfig {
        &self.config
    }

    pub fn report(&self) -> &DependencyReport {
        &self.report
    }

    pub fn view(&self) -> OnboardingView {
        let ready = self.config.workspace_root.is_some()
            && self.probed
            && self.config.all_providers_configured()
            && self.report.missing_required().is_empty();
        let note = if ready {
            "onboarding complete".to_string()
        } else if !self.probed {
            "run the dependency probe to continue".to_string()
        } else if !self.report.missing_required().is_empty() {
            format!(
                "required tools missing: {}",
                self.report
                    .missing_required()
                    .iter()
                    .map(|status| status.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        } else {
            "select a workspace and configure every provider".to_string()
        };
        OnboardingView {
            ready,
            workspace_root: self.config.workspace_root.clone(),
            budget_usd: self.config.budget_usd,
            recording_profile: self.config.recording_profile.as_str().to_string(),
            providers: self.config.providers.clone(),
            dependencies: self.report.clone(),
            note,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum OnboardingError {
    #[error("workspace root does not exist: {0}")]
    WorkspaceMissing(PathBuf),
    #[error("workspace root is not a directory: {0}")]
    WorkspaceNotDirectory(PathBuf),
    #[error("dependency probe failed: {0}")]
    Probe(String),
    #[error("budget must be a finite, positive number (got {0})")]
    InvalidBudget(f64),
    #[error("secret store rejected the credential: {0}")]
    SecretStore(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct FakeProbe {
        report: DependencyReport,
    }

    impl DependencyProbe for FakeProbe {
        fn probe(&self) -> Result<DependencyReport, OnboardingError> {
            Ok(self.report.clone())
        }
    }

    #[derive(Default)]
    struct RecordingSink {
        stored: Vec<(String, String)>,
    }

    impl SecretSink for RecordingSink {
        fn store(&mut self, name: &str, secret: SecretInput) -> Result<(), String> {
            self.stored.push((name.to_string(), secret.into_secret()));
            Ok(())
        }
    }

    fn full_report() -> DependencyReport {
        DependencyReport::from_statuses(
            DependencyId::ALL
                .into_iter()
                .filter(|id| *id != DependencyId::Unreal)
                .map(|id| {
                    DependencyStatus::detected(id, format!("C:/tools/{}.exe", id.as_str()), None)
                })
                .chain(std::iter::once(DependencyStatus::missing(
                    DependencyId::Unreal,
                )))
                .collect(),
        )
    }

    #[test]
    fn workspace_must_exist() {
        let mut flow = OnboardingFlow::new(FakeProbe::default(), RecordingSink::default());
        assert!(matches!(
            flow.select_workspace("Z:/definitely/not/here"),
            Err(OnboardingError::WorkspaceMissing(_))
        ));
        let dir = tempfile::tempdir().unwrap();
        assert!(flow.select_workspace(dir.path()).is_ok());
    }

    #[test]
    fn probe_classifies_detected_and_missing() {
        let mut flow = OnboardingFlow::new(
            FakeProbe {
                report: full_report(),
            },
            RecordingSink::default(),
        );
        let report = flow.run_probe().unwrap();
        assert!(report.is_detected(DependencyId::VsCode));
        assert!(report.is_detected(DependencyId::Ffmpeg));
        assert!(!report.is_detected(DependencyId::Unreal));
        assert!(report.missing_required().is_empty());
        assert_eq!(report.missing().len(), 1);
    }

    #[test]
    fn secrets_leave_through_the_sink_and_never_reach_the_view() {
        let dir = tempfile::tempdir().unwrap();
        let mut flow = OnboardingFlow::new(
            FakeProbe {
                report: full_report(),
            },
            RecordingSink::default(),
        );
        flow.select_workspace(dir.path()).unwrap();
        flow.run_probe().unwrap();
        flow.configure_provider(
            ProviderSlot::XKiro,
            "xkiro",
            SecretInput::new("xkiro-plain-value"),
        )
        .unwrap();
        flow.configure_provider(
            ProviderSlot::Google,
            "google",
            SecretInput::new("google-plain-value"),
        )
        .unwrap();
        let view = flow.view();
        assert_eq!(view.configured_providers(), 2);
        assert!(view.ready);
        let encoded = serde_json::to_string(&view).unwrap();
        assert!(!encoded.contains("xkiro-plain-value"));
        assert!(!encoded.contains("google-plain-value"));
        assert!(encoded.contains("credential://xkiro"));
    }

    #[test]
    fn budget_must_be_positive() {
        let mut flow = OnboardingFlow::new(FakeProbe::default(), RecordingSink::default());
        assert!(matches!(
            flow.set_budget(0.0),
            Err(OnboardingError::InvalidBudget(_))
        ));
        assert!(flow.set_budget(20.0).is_ok());
        assert_eq!(DEFAULT_BUDGET_USD, 20.0);
    }

    #[test]
    fn env_expansion_is_bounded() {
        assert_eq!(expand_env("no-vars").unwrap(), "no-vars");
        assert!(expand_env("%NOT_A_REAL_VAR_XYZ%\\x").is_none());
    }
}
