//! Unreal Engine discovery, 5.8 version lock and headless execution (WP11.1).
//!
//! WP11 pins the engine major.minor so a `Level Sequence` and its render
//! presets behave identically from one machine to another. Discovery probes, in
//! order: an explicit `UNREAL_ENGINE_PATH`, the known Epic Games install root,
//! and `PATH`. A candidate is admitted only when `UnrealEditor-Cmd.exe` exists
//! and its authoritative `Engine/Build/Build.version` reports the pinned 5.8.x
//! series.
//!
//! The version is read from `Build.version` rather than by launching the editor:
//! a headless `UnrealEditor-Cmd.exe` launch boots the full editor and is not a
//! usable probe. Headless work is modelled by [`HeadlessRunner`]: the real
//! [`ProcessHeadlessRunner`] spawns `UnrealEditor-Cmd.exe`, and the
//! deterministic [`FixtureHeadlessRunner`] lets CI run with no engine installed.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::UnrealError;
use crate::version::EngineVersion;

/// Environment variable that overrides engine discovery (root or executable).
pub const UNREAL_ENGINE_PATH_ENV: &str = "UNREAL_ENGINE_PATH";

/// The locked Unreal series.
pub const LOCKED_SERIES_MAJOR: u32 = 5;
pub const LOCKED_SERIES_MINOR: u32 = 8;

/// Stable, fully-qualified lock used in error text and manifests.
pub const LOCKED_VERSION_LABEL: &str = "5.8";

/// Well-known Windows install root.
pub const WINDOWS_INSTALL_ROOT: &str = r"C:\Program Files\Epic Games";

/// Relative path of the headless editor executable under an engine root.
pub const HEADLESS_EXECUTABLE_REL: &str = "Engine/Binaries/Win64/UnrealEditor-Cmd.exe";

/// Relative path of the authoritative engine version file.
pub const BUILD_VERSION_REL: &str = "Engine/Build/Build.version";

/// Commandlet used to drive Movie Render Queue from the command line.
pub const MRQ_COMMANDLET: &str = "MovieRenderPipeline";

/// The pinned engine identity parsed from `Build.version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnrealEngineVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
    #[serde(default)]
    pub changelist: u64,
    #[serde(default)]
    pub branch: String,
}

impl UnrealEngineVersion {
    pub fn label(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }

    pub fn satisfies_lock(&self) -> bool {
        self.major == LOCKED_SERIES_MAJOR && self.minor == LOCKED_SERIES_MINOR
    }

    pub fn parse(label: &str) -> Option<Self> {
        let numeric = label
            .split_whitespace()
            .next()
            .unwrap_or(label)
            .trim_start_matches('v');
        let mut parts = numeric.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().unwrap_or(0);
        let patch = parts.next().unwrap_or("0").parse().unwrap_or(0);
        Some(Self {
            major,
            minor,
            patch,
            changelist: 0,
            branch: String::new(),
        })
    }
}

/// A discovered Unreal Engine installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnrealInstall {
    root: PathBuf,
    executable: PathBuf,
    version: UnrealEngineVersion,
    mock: bool,
}

impl UnrealInstall {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn version(&self) -> &UnrealEngineVersion {
        &self.version
    }

    pub fn version_label(&self) -> String {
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

    pub fn satisfies_lock(&self) -> bool {
        self.version.satisfies_lock()
    }

    /// The engine identity the WA07 bridge probe expects.
    pub fn engine_identity(&self) -> EngineVersion {
        EngineVersion::new(
            self.version_label(),
            if self.version.branch.is_empty() {
                format!("cl{}", self.version.changelist)
            } else {
                self.version.branch.clone()
            },
        )
    }

    /// Admit an install only if it is inside the locked series.
    pub fn require_lock(&self) -> Result<(), UnrealError> {
        if self.satisfies_lock() {
            Ok(())
        } else {
            Err(UnrealError::VersionLocked {
                expected: LOCKED_VERSION_LABEL.to_string(),
                found: self.version_label(),
            })
        }
    }

    fn mock_from(version: UnrealEngineVersion) -> Self {
        let root = PathBuf::from("mock-unreal");
        Self {
            executable: root.join(HEADLESS_EXECUTABLE_REL),
            root,
            version,
            mock: true,
        }
    }

    /// A deterministic mock install pinned to a version label.
    pub fn mock(label: impl Into<String>) -> Self {
        let label = label.into();
        let version = UnrealEngineVersion::parse(&label).unwrap_or(UnrealEngineVersion {
            major: LOCKED_SERIES_MAJOR,
            minor: LOCKED_SERIES_MINOR,
            patch: 0,
            changelist: 0,
            branch: String::new(),
        });
        Self::mock_from(version)
    }

    /// The mock pinned to the locked series.
    pub fn mock_locked() -> Self {
        Self::mock("5.8.2")
    }

    /// The full `UnrealEditor-Cmd.exe` argument vector for a headless run.
    pub fn headless_command(
        &self,
        project: &Path,
        commandlet: &str,
        extra: &[String],
    ) -> Vec<String> {
        let mut command = vec![
            self.executable.to_string_lossy().to_string(),
            project.to_string_lossy().to_string(),
            format!("-run={commandlet}"),
            "-unattended".to_string(),
            "-nullrhi".to_string(),
            "-nosplash".to_string(),
            "-NoSound".to_string(),
            "-stdout".to_string(),
            "-FullStdOutLogOutput".to_string(),
        ];
        command.extend(extra.iter().cloned());
        command
    }

    /// The same command as a single display string.
    pub fn headless_command_line(
        &self,
        project: &Path,
        commandlet: &str,
        extra: &[String],
    ) -> String {
        self.headless_command(project, commandlet, extra).join(" ")
    }

    /// Build a headless probe descriptor; fails when the executable is absent.
    pub fn probe_headless(&self, project: &Path) -> Result<HeadlessProbe, UnrealError> {
        if !self.mock && !self.executable.is_file() {
            return Err(UnrealError::EngineNotFound(
                self.executable.display().to_string(),
            ));
        }
        Ok(HeadlessProbe {
            executable: self.executable.clone(),
            project: project.to_path_buf(),
            command: self.headless_command(project, MRQ_COMMANDLET, &[]),
            version: self.version.clone(),
            mock: self.mock,
        })
    }
}

/// A validated headless invocation plan (not yet executed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessProbe {
    pub executable: PathBuf,
    pub project: PathBuf,
    pub command: Vec<String>,
    pub version: UnrealEngineVersion,
    pub mock: bool,
}

/// Discovery outcome; a machine without Unreal still yields a usable value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnrealDiscovery {
    /// A lock-satisfying installation.
    Found(UnrealInstall),
    /// An installation exists outside the locked series.
    Locked { install: UnrealInstall },
    /// No executable was located.
    Absent,
}

impl UnrealDiscovery {
    pub fn install(&self) -> Option<&UnrealInstall> {
        match self {
            UnrealDiscovery::Found(install) | UnrealDiscovery::Locked { install } => Some(install),
            UnrealDiscovery::Absent => None,
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, UnrealDiscovery::Found(_))
    }
}

/// Default candidates: the env override, then the known Windows install root.
pub fn default_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var(UNREAL_ENGINE_PATH_ENV) {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    for series in ["UE_5.8", "UE_5.7", "UE_5.6", "UE_5.5"] {
        candidates.push(Path::new(WINDOWS_INSTALL_ROOT).join(series));
    }
    candidates
}

/// Discover Unreal Engine on this machine.
pub fn discover() -> UnrealDiscovery {
    discover_with(&default_candidates())
}

/// Discover Unreal from an ordered candidate list, then a `PATH` lookup.
pub fn discover_with(candidates: &[PathBuf]) -> UnrealDiscovery {
    let mut seen_locked: Option<UnrealInstall> = None;
    for candidate in candidates {
        let Some(root) = engine_root(candidate) else {
            continue;
        };
        match probe_root(&root) {
            Ok(install) if install.satisfies_lock() => return UnrealDiscovery::Found(install),
            Ok(install) => seen_locked = seen_locked.or(Some(install)),
            Err(_) => continue,
        }
    }

    if let Some(install) = probe_path_lookup() {
        if install.satisfies_lock() {
            return UnrealDiscovery::Found(install);
        }
        seen_locked = seen_locked.or(Some(install));
    }

    match seen_locked {
        Some(install) => UnrealDiscovery::Locked { install },
        None => UnrealDiscovery::Absent,
    }
}

/// Require a lock-satisfying install or fail with the precise reason.
pub fn require_install() -> Result<UnrealInstall, UnrealError> {
    match discover() {
        UnrealDiscovery::Found(install) => Ok(install),
        UnrealDiscovery::Locked { install } => Err(UnrealError::VersionLocked {
            expected: LOCKED_VERSION_LABEL.to_string(),
            found: install.version_label(),
        }),
        UnrealDiscovery::Absent => Err(UnrealError::EngineNotFound(
            WINDOWS_INSTALL_ROOT.to_string(),
        )),
    }
}

/// Normalize a candidate (engine root, or the executable itself) to a root.
fn engine_root(candidate: &Path) -> Option<PathBuf> {
    if candidate.join(BUILD_VERSION_REL).is_file() {
        return Some(candidate.to_path_buf());
    }
    let file_name = candidate
        .file_name()?
        .to_string_lossy()
        .to_ascii_lowercase();
    if file_name.starts_with("unrealeditor") {
        // <root>/Engine/Binaries/Win64/UnrealEditor-Cmd.exe -> <root>
        return candidate.ancestors().nth(4).map(Path::to_path_buf);
    }
    None
}

fn probe_path_lookup() -> Option<UnrealInstall> {
    let path = std::env::var_os("PATH")?;
    for directory in std::env::split_paths(&path) {
        let candidate = directory.join("UnrealEditor-Cmd.exe");
        if let Some(root) = engine_root(&candidate) {
            if let Ok(install) = probe_root(&root) {
                return Some(install);
            }
        }
    }
    None
}

/// Probe one engine root: require the executable and parse `Build.version`.
pub fn probe_root(root: &Path) -> Result<UnrealInstall, UnrealError> {
    let executable = root.join(HEADLESS_EXECUTABLE_REL);
    if !executable.is_file() {
        return Err(UnrealError::EngineNotFound(
            executable.display().to_string(),
        ));
    }
    let build = root.join(BUILD_VERSION_REL);
    let raw = std::fs::read_to_string(&build).map_err(|error| {
        UnrealError::ProbeUnusable(format!("cannot read {}: {error}", build.display()))
    })?;
    let version = parse_build_version(&raw)?;
    Ok(UnrealInstall {
        root: root.to_path_buf(),
        executable,
        version,
        mock: false,
    })
}

/// Parse `Engine/Build/Build.version` JSON into the pinned identity.
pub fn parse_build_version(raw: &str) -> Result<UnrealEngineVersion, UnrealError> {
    let value: Value = serde_json::from_str(raw).map_err(|error| {
        UnrealError::ProbeUnusable(format!("invalid Build.version JSON: {error}"))
    })?;
    let number = |key: &str| value.get(key).and_then(Value::as_u64).unwrap_or(0) as u32;
    let version = UnrealEngineVersion {
        major: number("MajorVersion"),
        minor: number("MinorVersion"),
        patch: number("PatchVersion"),
        changelist: value.get("Changelist").and_then(Value::as_u64).unwrap_or(0),
        branch: value
            .get("BranchName")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    };
    if version.major == 0 && version.minor == 0 {
        return Err(UnrealError::ProbeUnusable(
            "Build.version has no Major/Minor version".to_string(),
        ));
    }
    Ok(version)
}

/// One headless run outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    /// Parsed `WIND_RESULT=` JSON line, when the run reported one.
    pub result: Option<Value>,
}

impl HeadlessOutcome {
    pub fn succeeded(&self) -> bool {
        self.exit_code == 0
    }
}

/// A port that runs a headless engine command.
pub trait HeadlessRunner {
    fn run(
        &mut self,
        install: &UnrealInstall,
        project: &Path,
        commandlet: &str,
        extra: &[String],
    ) -> Result<HeadlessOutcome, UnrealError>;
}

/// The real runner: spawns `UnrealEditor-Cmd.exe` with a bounded wait.
#[derive(Debug, Clone)]
pub struct ProcessHeadlessRunner {
    pub timeout_ms: u64,
}

impl Default for ProcessHeadlessRunner {
    fn default() -> Self {
        Self {
            timeout_ms: 600_000,
        }
    }
}

impl ProcessHeadlessRunner {
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }
}

impl HeadlessRunner for ProcessHeadlessRunner {
    fn run(
        &mut self,
        install: &UnrealInstall,
        project: &Path,
        commandlet: &str,
        extra: &[String],
    ) -> Result<HeadlessOutcome, UnrealError> {
        let command = install.headless_command(project, commandlet, extra);
        let mut child = Command::new(&command[0])
            .args(&command[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| UnrealError::EngineNotFound(format!("{}: {error}", command[0])))?;
        let drain = PipeDrain::start(&mut child);
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if started.elapsed() > Duration::from_millis(self.timeout_ms) {
                        // Kill and reap; the reader threads are detached rather
                        // than joined so a survivor of the tree kill cannot
                        // turn a bounded abort into a hang.
                        terminate(&mut child);
                        drop(drain);
                        return Err(UnrealError::RenderInterrupted {
                            shot_id: commandlet.to_string(),
                            frame: 0,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => {
                    terminate(&mut child);
                    drop(drain);
                    return Err(UnrealError::Io {
                        message: error.to_string(),
                    });
                }
            }
        };
        // The child is reaped by `try_wait`, so both write ends are closed and
        // the readers are already at or near EOF.
        let (stdout, stderr) = drain.map(PipeDrain::join).unwrap_or_default();
        let result = stdout
            .lines()
            .find_map(|line| line.trim().strip_prefix("WIND_RESULT="))
            .and_then(|json| serde_json::from_str(json).ok());
        Ok(HeadlessOutcome {
            exit_code: exit_code_of(&status),
            stdout,
            stderr,
            result,
        })
    }
}

/// One reader thread per pipe, started the moment the child is spawned.
///
/// A pipe buffer is finite (64 KiB on Windows); a child that writes past it
/// blocks inside `write` and never exits. `-FullStdOutLogOutput` makes MRQ
/// emit hundreds of megabytes, so polling `try_wait` while nobody drains the
/// pipes would report a timeout for a render that already finished.
struct PipeDrain {
    stdout: JoinHandle<std::io::Result<String>>,
    stderr: JoinHandle<std::io::Result<String>>,
}

impl PipeDrain {
    /// Take the child's pipes and start draining them concurrently.
    fn start(child: &mut Child) -> Option<Self> {
        Some(Self {
            stdout: spawn_reader(child.stdout.take()?),
            stderr: spawn_reader(child.stderr.take()?),
        })
    }

    /// Block until both pipes reach EOF and return their contents. Consuming
    /// `self` makes this a one-shot call; dropping the value instead detaches
    /// the threads, which is what the abort paths want.
    fn join(self) -> (String, String) {
        (collect(self.stdout), collect(self.stderr))
    }
}

/// Read one pipe to EOF on a dedicated thread.
fn spawn_reader<R: Read + Send + 'static>(pipe: R) -> JoinHandle<std::io::Result<String>> {
    std::thread::spawn(move || {
        let mut raw = Vec::new();
        let mut pipe = pipe;
        pipe.read_to_end(&mut raw)?;
        Ok(String::from_utf8_lossy(&raw).to_string())
    })
}

fn collect(reader: JoinHandle<std::io::Result<String>>) -> String {
    match reader.join() {
        Ok(Ok(text)) => text,
        Ok(Err(error)) => format!("<unreadable engine output: {error}>"),
        Err(_) => "<engine output reader panicked>".to_string(),
    }
}

/// Terminate a process and its children, then reap it. Windows uses
/// `taskkill /T`; other platforms signal the child directly. The trailing
/// `wait` is what closes the zombie: an abort path that only killed the child
/// would leave the process unreaped.
fn terminate(child: &mut Child) {
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &child.id().to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn exit_code_of(status: &ExitStatus) -> i32 {
    status.code().unwrap_or(-1)
}

/// One scripted fixture call, for oracle assertions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadlessCall {
    pub commandlet: String,
    pub extra: Vec<String>,
}

/// A deterministic runner for CI with no engine installed.
#[derive(Debug, Clone, Default)]
pub struct FixtureHeadlessRunner {
    scripted: Vec<Value>,
    calls: Vec<HeadlessCall>,
    cursor: usize,
}

impl FixtureHeadlessRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue one successful result.
    pub fn push(&mut self, result: Value) {
        self.scripted.push(result);
    }

    pub fn calls(&self) -> &[HeadlessCall] {
        &self.calls
    }

    pub fn call_count(&self) -> usize {
        self.calls.len()
    }
}

impl HeadlessRunner for FixtureHeadlessRunner {
    fn run(
        &mut self,
        _install: &UnrealInstall,
        _project: &Path,
        commandlet: &str,
        extra: &[String],
    ) -> Result<HeadlessOutcome, UnrealError> {
        self.calls.push(HeadlessCall {
            commandlet: commandlet.to_string(),
            extra: extra.to_vec(),
        });
        let result = self.scripted.get(self.cursor).cloned();
        self.cursor += 1;
        Ok(HeadlessOutcome {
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
    fn build_version_json_parses_to_the_locked_series() {
        let raw = r#"{
            "MajorVersion": 5, "MinorVersion": 8, "PatchVersion": 2,
            "Changelist": 56702186, "BranchName": "++UE5+Release-5.8",
            "BuildId": "55116800"
        }"#;
        let version = parse_build_version(raw).unwrap();
        assert_eq!(version.label(), "5.8.2");
        assert!(version.satisfies_lock());
        assert_eq!(version.changelist, 56702186);
    }

    #[test]
    fn a_non_locked_series_is_reported() {
        let install = UnrealInstall::mock("5.7.4");
        assert!(!install.satisfies_lock());
        assert_eq!(
            install.require_lock().unwrap_err().code(),
            "UNREAL_VERSION_LOCKED"
        );
    }

    #[test]
    fn the_headless_command_is_well_formed() {
        let install = UnrealInstall::mock_locked();
        let command = install.headless_command(
            Path::new("C:/pilot/Film.uproject"),
            MRQ_COMMANDLET,
            &["-LevelSequence=/Game/Seq".to_string()],
        );
        assert!(command[0].contains("UnrealEditor-Cmd.exe"));
        assert_eq!(command[1], "C:/pilot/Film.uproject");
        assert!(command.iter().any(|arg| arg == "-run=MovieRenderPipeline"));
        assert!(command.iter().any(|arg| arg == "-unattended"));
        assert!(command.iter().any(|arg| arg == "-nullrhi"));
    }

    #[test]
    fn the_fixture_runner_is_deterministic() {
        let install = UnrealInstall::mock_locked();
        let mut runner = FixtureHeadlessRunner::new();
        runner.push(serde_json::json!({"rendered": true}));
        let outcome = runner
            .run(&install, Path::new("Film.uproject"), MRQ_COMMANDLET, &[])
            .unwrap();
        assert!(outcome.succeeded());
        assert_eq!(outcome.result.unwrap()["rendered"], true);
        assert_eq!(runner.call_count(), 1);
        assert_eq!(runner.calls()[0].commandlet, MRQ_COMMANDLET);
    }

    /// `-FullStdOutLogOutput` makes a real MRQ run emit hundreds of megabytes,
    /// far past the 64 KiB pipe buffer. A stand-in engine that floods both
    /// streams and then either finishes or hangs stands in for it.
    const ENGINE_SOURCE: &str = r#"
fn main() {
    for i in 0..600 {
        println!("OUT-{} {}", i, "x".repeat(300));
    }
    for i in 0..600 {
        eprintln!("ERR-{} {}", i, "x".repeat(300));
    }
    println!("{}", "WIND_RESULT={\"objects\": 7}");
    // HANG
}
"#;

    /// Build a probe-able engine root whose headless executable floods both
    /// pipes, and return the `project` argument to launch it with.
    ///
    /// `HEADLESS_EXECUTABLE_REL` ends in `.exe`, so the stand-in has to be a
    /// real PE rather than a script; it is compiled with the same toolchain
    /// that is running the tests. The engine ignores its argument vector the
    /// way a real commandlet ignores unknown flags.
    fn write_flood_engine(root: &Path, hang: bool) -> PathBuf {
        let executable = root.join(HEADLESS_EXECUTABLE_REL);
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();

        let source = root.join("engine.rs");
        let body = ENGINE_SOURCE.replace(
            "// HANG",
            if hang {
                "std::thread::sleep(std::time::Duration::from_secs(60));"
            } else {
                ""
            },
        );
        std::fs::write(&source, body).unwrap();

        let rustc = std::env::var_os("RUSTC")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(if cfg!(windows) { "rustc.exe" } else { "rustc" }));
        let built = Command::new(&rustc)
            .arg(&source)
            .arg("-o")
            .arg(&executable)
            .output()
            .unwrap_or_else(|e| panic!("cannot run {rustc:?}: {e}"));
        assert!(
            built.status.success(),
            "{rustc:?} failed to build the fixture engine: {}",
            String::from_utf8_lossy(&built.stderr)
        );

        let build = root.join(BUILD_VERSION_REL);
        std::fs::create_dir_all(build.parent().unwrap()).unwrap();
        std::fs::write(
            &build,
            r#"{"MajorVersion": 5, "MinorVersion": 8, "PatchVersion": 2,
                "Changelist": 56702186, "BranchName": "++UE5+Release-5.8"}"#,
        )
        .unwrap();
        root.join("Pilot.uproject")
    }

    fn unique_root(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "wind_unreal_pipe_{tag}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ))
    }

    #[test]
    fn a_commandlet_that_floods_both_pipes_still_completes() {
        let root = unique_root("flood");
        // Exits right after flooding; the result line is written last, so it
        // is only reachable if both drains kept pace with the child.
        let project = write_flood_engine(&root, false);

        let install = probe_root(&root).expect("fixture engine must probe");
        assert!(!install.is_mock());

        let mut runner = ProcessHeadlessRunner::new(120_000);
        let outcome = runner
            .run(&install, &project, MRQ_COMMANDLET, &[])
            .expect("a flooded child must complete, not time out");

        assert!(outcome.succeeded(), "exit code {}", outcome.exit_code);
        assert_eq!(outcome.result.as_ref().unwrap()["objects"], 7);
        assert!(
            outcome.stdout.len() > 64 * 1024,
            "stdout fixture was only {} bytes",
            outcome.stdout.len()
        );
        assert!(
            outcome.stderr.len() > 64 * 1024,
            "stderr fixture was only {} bytes",
            outcome.stderr.len()
        );
        assert!(outcome.stdout.lines().any(|l| l.starts_with("OUT-")));
        assert!(outcome.stderr.lines().any(|l| l.starts_with("ERR-")));

        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_hanging_commandlet_still_times_out_and_is_killed() {
        let root = unique_root("hang");
        // Floods before hanging, so when the deadline fires the child is
        // still blocked on a full pipe; the kill and reap path has to work
        // anyway.
        let project = write_flood_engine(&root, true);

        let install = probe_root(&root).expect("fixture engine must probe");
        let mut runner = ProcessHeadlessRunner::new(1_500);
        let error = runner
            .run(&install, &project, MRQ_COMMANDLET, &[])
            .expect_err("a hanging child must hit the deadline");

        assert_eq!(error.code(), "UNREAL_RENDER_INTERRUPTED");
        assert!(
            matches!(error, UnrealError::RenderInterrupted { .. }),
            "unexpected error: {error}"
        );

        std::fs::remove_dir_all(&root).ok();
    }
}
