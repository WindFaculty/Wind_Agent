//! Unity Hub/Editor discovery, version parsing and the headless batchmode
//! contract (WP13.1).
//!
//! Discovery probes, in order: an explicit `UNITY_EDITOR_PATH`, the standard
//! `C:\Program Files\Unity\Hub\Editor\<version>` root and the Unity Hub itself
//! (`Unity Hub.exe -- --headless editors --installed`). The editor version is
//! read from the install directory name — launching `Unity.exe` headlessly to
//! probe is not a usable probe.
//!
//! A machine with only the Hub yields [`UnityDiscovery::HubOnly`] so callers
//! can fall back to a deterministic [`FixtureUnityRunner`] and print
//! `[WP13][BLOCKED_EXTERNAL]` instead of faking a run.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::UnityError;
use crate::version::{EngineVersion, SupportMatrix};

/// Environment variable that overrides Hub discovery.
pub const UNITY_HUB_PATH_ENV: &str = "UNITY_HUB_PATH";

/// Environment variable that overrides Editor discovery (executable or root).
pub const UNITY_EDITOR_PATH_ENV: &str = "UNITY_EDITOR_PATH";

/// Well-known Windows Unity Hub executable.
pub const WINDOWS_HUB_PATH: &str = r"C:\Program Files\Unity Hub\Unity Hub.exe";

/// Well-known Windows Editor install root.
pub const WINDOWS_EDITOR_ROOT: &str = r"C:\Program Files\Unity\Hub\Editor";

/// Editor executable name on Windows.
pub const UNITY_EXECUTABLE_NAME: &str = "Unity.exe";

/// The minimum supported editor series.
pub const MINIMUM_SERIES_MAJOR: u32 = 2021;
pub const MINIMUM_SERIES_MINOR: u32 = 3;

/// Stable, fully-qualified lock used in error text and manifests.
pub const MINIMUM_VERSION_LABEL: &str = "2021.3";

/// Marker printed when a real editor/GPU run could not be exercised.
pub const BLOCKED_EXTERNAL: &str = "[WP13][BLOCKED_EXTERNAL]";

/// A parsed Unity editor version, e.g. `2021.3.42f1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityVersion {
    /// The original label.
    pub label: String,
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    /// Release stream letter: `a`, `b`, `f`, `p`, `x`, or empty.
    #[serde(default)]
    pub stream: String,
    /// Build number after the stream letter.
    #[serde(default)]
    pub build: u32,
}

impl UnityVersion {
    /// Parse `2021.3.42f1`-style labels. Returns `None` when unusable.
    pub fn parse(label: &str) -> Option<Self> {
        let trimmed = label.trim();
        let mut parts = trimmed.split('.');
        let major = parts.next()?.trim().parse().ok()?;
        let minor = parts.next()?.trim().parse().ok()?;
        let third = parts.next()?.trim();
        let digit_end = third
            .find(|character: char| !character.is_ascii_digit())
            .unwrap_or(third.len());
        if digit_end == 0 {
            return None;
        }
        let patch = third[..digit_end].parse().ok()?;
        let rest = &third[digit_end..];
        let (stream, build) = match rest.chars().next() {
            Some(letter) => (
                letter.to_string(),
                rest[letter.len_utf8()..].parse().unwrap_or(0),
            ),
            None => (String::new(), 0),
        };
        Some(Self {
            label: trimmed.to_string(),
            major,
            minor,
            patch,
            stream,
            build,
        })
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// `(major, minor)`.
    pub fn parsed(&self) -> (u32, u32) {
        (self.major, self.minor)
    }

    pub fn at_least(&self, major: u32, minor: u32) -> bool {
        self.parsed() >= (major, minor)
    }

    /// Whether this editor is inside the supported series.
    pub fn satisfies_minimum(&self) -> bool {
        self.at_least(MINIMUM_SERIES_MAJOR, MINIMUM_SERIES_MINOR)
    }

    /// The C# scripting API level implied by the version.
    pub fn scripting_api(&self) -> &'static str {
        if self.at_least(2021, 3) {
            "netstandard"
        } else {
            "net4x"
        }
    }
}

/// A discovered Unity Hub installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnityHubInstall {
    executable: PathBuf,
    mock: bool,
}

impl UnityHubInstall {
    pub fn new(executable: impl Into<PathBuf>) -> Self {
        Self {
            executable: executable.into(),
            mock: false,
        }
    }

    /// A deterministic stub that never spawns the Hub.
    pub fn mock() -> Self {
        Self {
            executable: PathBuf::from("mock-unity-hub"),
            mock: true,
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn is_mock(&self) -> bool {
        self.mock
    }

    /// Editors the Hub reports as installed. A mock reports none.
    pub fn installed_editors(&self) -> Result<Vec<UnityInstall>, UnityError> {
        if self.mock {
            return Ok(Vec::new());
        }
        let raw = self.query_headless_editors()?;
        Ok(parse_installed_editors(
            &raw,
            Path::new(WINDOWS_EDITOR_ROOT),
        ))
    }

    /// Run `Unity Hub --headless editors --installed` with a bounded wait.
    fn query_headless_editors(&self) -> Result<String, UnityError> {
        let mut child = Command::new(&self.executable)
            .args(["--", "--headless", "editors", "--installed"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                UnityError::HubNotFound(format!("{}: {error}", self.executable.display()))
            })?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if started.elapsed() > Duration::from_millis(HUB_QUERY_TIMEOUT_MS) {
                        let _ = child.kill();
                        return Err(UnityError::RunnerTimeout(HUB_QUERY_TIMEOUT_MS));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(UnityError::Io(error.to_string())),
            }
        }
        let output = child
            .wait_with_output()
            .map_err(|error| UnityError::Io(error.to_string()))?;
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    }
}

/// Upper bound on the Hub `editors --installed` query.
const HUB_QUERY_TIMEOUT_MS: u64 = 5_000;

/// Parse `Unity Hub --headless editors --installed` output into installs.
pub fn parse_installed_editors(raw: &str, editor_root: &Path) -> Vec<UnityInstall> {
    let mut installs = Vec::new();
    for line in raw.lines() {
        let mut version = None;
        for token in line.split_whitespace() {
            let token = token.trim_matches(|character| character == ',' || character == '"');
            if let Some(parsed) = UnityVersion::parse(token) {
                version = Some(parsed);
                break;
            }
        }
        let Some(version) = version else {
            continue;
        };
        let lower = line.to_ascii_lowercase();
        let root = match lower.find("installed at") {
            Some(position) => {
                let rest = &line[position + "installed at".len()..];
                PathBuf::from(rest.split(',').next().unwrap_or("").trim())
            }
            None => editor_root.join(version.label()),
        };
        let executable = root.join("Editor").join(UNITY_EXECUTABLE_NAME);
        installs.push(UnityInstall {
            root,
            executable,
            version,
            mock: false,
        });
    }
    installs
}

/// A discovered Unity Editor installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnityInstall {
    root: PathBuf,
    executable: PathBuf,
    version: UnityVersion,
    mock: bool,
}

impl UnityInstall {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn version(&self) -> &UnityVersion {
        &self.version
    }

    pub fn version_label(&self) -> &str {
        self.version.label()
    }

    pub fn major(&self) -> u32 {
        self.version.major
    }

    pub fn minor(&self) -> u32 {
        self.version.minor
    }

    pub fn patch(&self) -> u32 {
        self.version.patch
    }

    /// True when this install is a deterministic test stub.
    pub fn is_mock(&self) -> bool {
        self.mock
    }

    pub fn satisfies_minimum(&self) -> bool {
        self.version.satisfies_minimum()
    }

    /// Admit the editor only if it is inside the supported series.
    pub fn require_minimum(&self) -> Result<(), UnityError> {
        if self.satisfies_minimum() {
            Ok(())
        } else {
            Err(UnityError::VersionLocked {
                expected: MINIMUM_VERSION_LABEL.to_string(),
                found: self.version.label().to_string(),
            })
        }
    }

    /// The WA07 bridge engine identity for this editor.
    pub fn engine_version(&self) -> EngineVersion {
        let build = if self.version.stream.is_empty() {
            "release".to_string()
        } else {
            format!("{}{}", self.version.stream, self.version.build)
        };
        EngineVersion::new(self.version.label(), build, self.version.scripting_api())
    }

    /// The probed capability support matrix for this editor.
    pub fn support(&self) -> SupportMatrix {
        SupportMatrix::probe(self.engine_version())
    }

    /// A deterministic mock install pinned to a version label.
    pub fn mock(label: impl Into<String>) -> Self {
        let label = label.into();
        let version = UnityVersion::parse(&label).unwrap_or(UnityVersion {
            label: MINIMUM_VERSION_LABEL.to_string(),
            major: MINIMUM_SERIES_MAJOR,
            minor: MINIMUM_SERIES_MINOR,
            patch: 0,
            stream: String::new(),
            build: 0,
        });
        let root = PathBuf::from("mock-unity").join(version.label());
        let executable = root.join("Editor").join(UNITY_EXECUTABLE_NAME);
        Self {
            root,
            executable,
            version,
            mock: true,
        }
    }

    /// The mock pinned to the supported series.
    pub fn mock_supported() -> Self {
        Self::mock("2021.3.42f1")
    }

    /// The headless batchmode argument vector.
    pub fn batchmode_command(&self, project_path: &Path, execute_method: &str) -> Vec<String> {
        vec![
            self.executable.to_string_lossy().to_string(),
            "-batchmode".to_string(),
            "-quit".to_string(),
            "-nographics".to_string(),
            "-projectPath".to_string(),
            project_path.to_string_lossy().to_string(),
            "-executeMethod".to_string(),
            execute_method.to_string(),
            "-logFile".to_string(),
            "-".to_string(),
        ]
    }

    /// The same command as a single display string.
    pub fn batchmode_command_line(&self, project_path: &Path, execute_method: &str) -> String {
        self.batchmode_command(project_path, execute_method)
            .join(" ")
    }

    /// Build a validated batchmode plan.
    pub fn batchmode_plan(
        &self,
        project_path: &Path,
        execute_method: &str,
    ) -> Result<BatchmodePlan, UnityError> {
        if !self.mock && !self.executable.is_file() {
            return Err(UnityError::EditorNotFound(
                self.executable.display().to_string(),
            ));
        }
        Ok(BatchmodePlan {
            executable: self.executable.clone(),
            project_path: project_path.to_path_buf(),
            execute_method: execute_method.to_string(),
            command: self.batchmode_command(project_path, execute_method),
            version: self.version.clone(),
            mock: self.mock,
        })
    }
}

/// A validated headless invocation plan (not yet executed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchmodePlan {
    pub executable: PathBuf,
    pub project_path: PathBuf,
    pub execute_method: String,
    pub command: Vec<String>,
    pub version: UnityVersion,
    pub mock: bool,
}

/// Discovery outcome; a machine with only the Hub still yields a usable value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnityDiscovery {
    /// A supported editor installation.
    Found(UnityInstall),
    /// The Hub exists but no supported editor binary was located.
    HubOnly(UnityHubInstall),
    /// Neither the Hub nor an editor was located.
    Missing,
}

impl UnityDiscovery {
    pub fn install(&self) -> Option<&UnityInstall> {
        match self {
            UnityDiscovery::Found(install) => Some(install),
            _ => None,
        }
    }

    pub fn hub(&self) -> Option<&UnityHubInstall> {
        match self {
            UnityDiscovery::HubOnly(hub) => Some(hub),
            _ => None,
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, UnityDiscovery::Found(_))
    }
}

/// Locate the Unity Hub from the env override or the well-known path.
pub fn discover_hub() -> Option<UnityHubInstall> {
    if let Ok(explicit) = std::env::var(UNITY_HUB_PATH_ENV) {
        let path = PathBuf::from(explicit.trim());
        if path.is_file() {
            return Some(UnityHubInstall::new(path));
        }
    }
    let known = PathBuf::from(WINDOWS_HUB_PATH);
    if known.is_file() {
        Some(UnityHubInstall::new(known))
    } else {
        None
    }
}

/// Default editor candidates: the env override.
pub fn default_editor_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var(UNITY_EDITOR_PATH_ENV) {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit.trim()));
        }
    }
    candidates
}

/// Version directories under a standard editor install root.
pub fn scan_editor_root(root: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir(root) else {
        return found;
    };
    for entry in entries.flatten() {
        let directory = entry.path();
        if directory.is_dir()
            && directory
                .join("Editor")
                .join(UNITY_EXECUTABLE_NAME)
                .is_file()
        {
            found.push(directory);
        }
    }
    found.sort();
    found
}

/// Probe one candidate (executable or install/version directory).
pub fn probe_editor(candidate: &Path) -> Option<UnityInstall> {
    let (root, executable) = editor_paths(candidate)?;
    let version = UnityVersion::parse(root.file_name()?.to_str()?)?;
    Some(UnityInstall {
        root,
        executable,
        version,
        mock: false,
    })
}

fn editor_paths(candidate: &Path) -> Option<(PathBuf, PathBuf)> {
    if candidate.is_file() {
        let name = candidate
            .file_name()?
            .to_string_lossy()
            .to_ascii_lowercase();
        if name == "unity.exe" || name == "unity" {
            let editor_dir = candidate.parent()?;
            let root = editor_dir.parent()?;
            return Some((root.to_path_buf(), candidate.to_path_buf()));
        }
        return None;
    }
    if candidate.is_dir() {
        let nested = candidate.join("Editor").join(UNITY_EXECUTABLE_NAME);
        if nested.is_file() {
            return Some((candidate.to_path_buf(), nested));
        }
        let direct = candidate.join(UNITY_EXECUTABLE_NAME);
        if direct.is_file() {
            return Some((candidate.to_path_buf(), direct));
        }
    }
    None
}

/// Discover Unity on this machine.
pub fn discover() -> UnityDiscovery {
    discover_with(&default_editor_candidates())
}

/// Discover Unity from explicit candidates, then the standard root and Hub.
pub fn discover_with(editor_candidates: &[PathBuf]) -> UnityDiscovery {
    let hub = discover_hub();

    let mut candidates: Vec<PathBuf> = editor_candidates.to_vec();
    candidates.extend(scan_editor_root(Path::new(WINDOWS_EDITOR_ROOT)));
    for candidate in &candidates {
        if let Some(install) = probe_editor(candidate) {
            if install.satisfies_minimum() {
                return UnityDiscovery::Found(install);
            }
        }
    }

    if let Some(hub) = hub {
        if let Ok(editors) = hub.installed_editors() {
            for install in editors {
                if install.satisfies_minimum() {
                    return UnityDiscovery::Found(install);
                }
            }
        }
        return UnityDiscovery::HubOnly(hub);
    }

    UnityDiscovery::Missing
}

/// Require a supported editor or fail with the precise reason.
pub fn require_editor() -> Result<UnityInstall, UnityError> {
    match discover() {
        UnityDiscovery::Found(install) => Ok(install),
        UnityDiscovery::HubOnly(hub) => Err(UnityError::EditorNotFound(
            hub.executable().display().to_string(),
        )),
        UnityDiscovery::Missing => Err(UnityError::EditorNotFound(WINDOWS_EDITOR_ROOT.to_string())),
    }
}

/// One headless batchmode run outcome.
#[derive(Debug, Clone, PartialEq)]
pub struct UnityRunOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Parsed `WIND_RESULT=` JSON line, when the run reported one.
    pub result: Option<Value>,
}

impl UnityRunOutcome {
    pub fn succeeded(&self) -> bool {
        self.exit_code == 0
    }
}

/// A port that runs one headless batchmode command.
pub trait UnityHeadlessRunner {
    fn run_batchmode(
        &mut self,
        install: &UnityInstall,
        project_path: &Path,
        execute_method: &str,
        extra: &[String],
    ) -> Result<UnityRunOutcome, UnityError>;
}

/// The real runner: spawns `Unity.exe` with a bounded wait.
#[derive(Debug, Clone)]
pub struct ProcessUnityRunner {
    pub timeout_ms: u64,
}

impl Default for ProcessUnityRunner {
    fn default() -> Self {
        Self {
            timeout_ms: 600_000,
        }
    }
}

impl ProcessUnityRunner {
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }
}

impl UnityHeadlessRunner for ProcessUnityRunner {
    fn run_batchmode(
        &mut self,
        install: &UnityInstall,
        project_path: &Path,
        execute_method: &str,
        extra: &[String],
    ) -> Result<UnityRunOutcome, UnityError> {
        let mut command = install.batchmode_command(project_path, execute_method);
        command.extend(extra.iter().cloned());
        let mut child = Command::new(&command[0])
            .args(&command[1..])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| UnityError::EditorNotFound(format!("{}: {error}", command[0])))?;
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if started.elapsed() > Duration::from_millis(self.timeout_ms) {
                        let _ = child.kill();
                        return Err(UnityError::RunnerTimeout(self.timeout_ms));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => return Err(UnityError::Io(error.to_string())),
            }
        }
        let output = child
            .wait_with_output()
            .map_err(|error| UnityError::Io(error.to_string()))?;
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let result = stdout
            .lines()
            .find_map(|line| line.trim().strip_prefix("WIND_RESULT="))
            .and_then(|json| serde_json::from_str(json).ok());
        Ok(UnityRunOutcome {
            exit_code: output.status.code().unwrap_or(-1),
            stdout,
            stderr: String::from_utf8_lossy(&output.stderr).to_string(),
            result,
        })
    }
}

/// One scripted fixture call, for oracle assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BatchmodeCall {
    pub execute_method: String,
    pub extra: Vec<String>,
}

/// A deterministic runner for CI with no editor installed.
#[derive(Debug, Clone, Default)]
pub struct FixtureUnityRunner {
    scripted: Vec<Value>,
    calls: Vec<BatchmodeCall>,
    cursor: usize,
}

impl FixtureUnityRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one successful `WIND_RESULT=` payload.
    pub fn push(&mut self, result: Value) {
        self.scripted.push(result);
    }

    pub fn calls(&self) -> &[BatchmodeCall] {
        &self.calls
    }

    pub fn call_count(&self) -> usize {
        self.calls.len()
    }
}

impl UnityHeadlessRunner for FixtureUnityRunner {
    fn run_batchmode(
        &mut self,
        _install: &UnityInstall,
        _project_path: &Path,
        execute_method: &str,
        extra: &[String],
    ) -> Result<UnityRunOutcome, UnityError> {
        self.calls.push(BatchmodeCall {
            execute_method: execute_method.to_string(),
            extra: extra.to_vec(),
        });
        let result = self.scripted.get(self.cursor).cloned();
        self.cursor += 1;
        Ok(UnityRunOutcome {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            result,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse_into_components() {
        let version = UnityVersion::parse("2021.3.42f1").unwrap();
        assert_eq!(version.parsed(), (2021, 3));
        assert_eq!(version.patch, 42);
        assert_eq!(version.stream, "f");
        assert_eq!(version.build, 1);
        assert!(version.satisfies_minimum());
        assert_eq!(version.scripting_api(), "netstandard");

        let old = UnityVersion::parse("2020.3.10f1").unwrap();
        assert!(!old.satisfies_minimum());
        assert_eq!(old.scripting_api(), "net4x");
    }

    #[test]
    fn a_non_supported_editor_is_locked() {
        let install = UnityInstall::mock("2020.3.10f1");
        assert!(!install.satisfies_minimum());
        assert_eq!(
            install.require_minimum().unwrap_err().code(),
            "UNITY_VERSION_LOCKED"
        );
        UnityInstall::mock_supported().require_minimum().unwrap();
    }

    #[test]
    fn the_batchmode_command_is_well_formed() {
        let install = UnityInstall::mock_supported();
        let command = install.batchmode_command(
            Path::new("C:/pilot/UnityProject"),
            "WindAgent.Editor.RunTests",
        );
        assert!(command.iter().any(|arg| arg == "-batchmode"));
        assert!(command.iter().any(|arg| arg == "-quit"));
        assert!(command.iter().any(|arg| arg == "-nographics"));
        let project = command
            .windows(2)
            .find(|pair| pair[0] == "-projectPath")
            .unwrap();
        assert_eq!(project[1], "C:/pilot/UnityProject");
        let method = command
            .windows(2)
            .find(|pair| pair[0] == "-executeMethod")
            .unwrap();
        assert_eq!(method[1], "WindAgent.Editor.RunTests");
    }

    #[test]
    fn hub_output_is_parsed() {
        let raw = "2021.3.42f1 , installed at C:\\Program Files\\Unity\\Hub\\Editor\\2021.3.42f1, \
                   source: hub\n";
        let installs = parse_installed_editors(raw, Path::new(WINDOWS_EDITOR_ROOT));
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].version_label(), "2021.3.42f1");
        assert!(installs[0].satisfies_minimum());
    }

    #[test]
    fn the_fixture_runner_is_deterministic() {
        let install = UnityInstall::mock_supported();
        let mut runner = FixtureUnityRunner::new();
        runner.push(serde_json::json!({"status": "ok"}));
        let outcome = runner
            .run_batchmode(
                &install,
                Path::new("C:/pilot/UnityProject"),
                "WindAgent.Editor.RunTests",
                &[],
            )
            .unwrap();
        assert!(outcome.succeeded());
        assert_eq!(outcome.result.unwrap()["status"], "ok");
        assert_eq!(runner.call_count(), 1);
        assert_eq!(
            runner.calls()[0].execute_method,
            "WindAgent.Editor.RunTests"
        );
    }
}
