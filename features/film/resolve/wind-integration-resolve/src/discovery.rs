//! DaVinci Resolve install discovery and the external-scripting edition gate.
//!
//! Discovery reads the version from the install's own `.version` preference
//! file (`Resolve.Version=21.0.4`) rather than by launching the app: starting
//! Resolve costs ~1.9 GB of RSS and tens of seconds, which is not a usable
//! probe. `fuscript.exe` is the interpreter Blackmagic ships, and it is present
//! in **both** editions — so its existence proves nothing about the licence.
//!
//! The edition is therefore decided behaviourally, by asking
//! [`ScriptRunner`] to evaluate `Resolve()` and seeing what comes back. This
//! matters because the failure is silent: `scriptapp("Resolve")` returns `None`
//! rather than raising, identically for "Resolve is not running", "Resolve is
//! still booting" and "this is the free edition". Only a probe that first
//! establishes the process is up can tell those three apart.
//!
//! Verified on the local install (Resolve 21.0.4.5, free): `Resolve()` returns
//! nil from `fuscript` *and* from external Python 3.12 while the app is running
//! headless with 1.9 GB resident. The gate is real, and retrying does not clear
//! it. See `README.md` for the transcript.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::ResolveError;

/// Well-known Windows install root.
pub const WINDOWS_INSTALL_ROOT: &str = r"C:\Program Files\Blackmagic Design\DaVinci Resolve";

/// Overrides install discovery (root, or `Resolve.exe` itself).
pub const RESOLVE_PATH_ENV: &str = "RESOLVE_PATH";

/// The pinned Resolve major series.
pub const LOCKED_SERIES_MAJOR: u32 = 21;

/// Stable lock label used in error text and manifests.
pub const LOCKED_VERSION_LABEL: &str = "21";

/// The Lua script Blackmagic ships for headless evaluation.
pub const FUSCRIPT_REL: &str = "fuscript.exe";

/// The native module the Python shim loads; present in both editions.
pub const FUSIONSCRIPT_REL: &str = "fusionscript.dll";

/// `Resolve.Version=<major>.<minor>.<patch>` inside the prefs directory.
pub const VERSION_FILE_NAME: &str = ".version";

/// Lua one-liner that reports the connection without touching a project.
///
/// Emitted as a distinct marker rather than a bare `print` so a run that failed
/// to load the script is distinguishable from a genuine refusal.
pub const PROBE_SCRIPT: &str =
    "local r = Resolve() print(r and 'WIND_RESOLVE=1' or 'WIND_RESOLVE=0')";

/// The pinned Resolve identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolveVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl ResolveVersion {
    pub fn label(&self) -> String {
        format!("{}.{}.{}", self.major, self.minor, self.patch)
    }

    pub fn satisfies_lock(&self) -> bool {
        self.major == LOCKED_SERIES_MAJOR
    }

    /// Parse `21.0.4`, `21.0.4.5` or `v21.1` leniently.
    pub fn parse(label: &str) -> Option<Self> {
        let numeric = label
            .trim()
            .trim_start_matches('v')
            .split_whitespace()
            .next()
            .unwrap_or(label);
        let mut parts = numeric.split('.');
        Some(Self {
            major: parts.next()?.parse().ok()?,
            minor: parts.next().unwrap_or("0").parse().ok()?,
            patch: parts.next().unwrap_or("0").parse().ok()?,
        })
    }
}

/// A discovered Resolve installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolveInstall {
    root: PathBuf,
    version: ResolveVersion,
    mock: bool,
}

impl ResolveInstall {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn fuscript(&self) -> PathBuf {
        self.root.join(FUSCRIPT_REL)
    }

    pub fn fusionscript(&self) -> PathBuf {
        self.root.join(FUSIONSCRIPT_REL)
    }

    pub fn version(&self) -> &ResolveVersion {
        &self.version
    }

    pub fn version_label(&self) -> String {
        self.version.label()
    }

    pub fn is_mock(&self) -> bool {
        self.mock
    }

    pub fn satisfies_lock(&self) -> bool {
        self.version.satisfies_lock()
    }

    /// Admit an install only inside the locked series.
    pub fn require_lock(&self) -> Result<(), ResolveError> {
        if self.satisfies_lock() {
            Ok(())
        } else {
            Err(ResolveError::VersionLocked {
                expected: LOCKED_VERSION_LABEL.to_string(),
                found: self.version_label(),
            })
        }
    }

    /// A deterministic stub for CI, with no Resolve installed.
    pub fn mock(label: &str) -> Self {
        Self {
            root: PathBuf::from("mock-resolve"),
            version: ResolveVersion::parse(label).unwrap_or(ResolveVersion {
                major: LOCKED_SERIES_MAJOR,
                minor: 0,
                patch: 4,
            }),
            mock: true,
        }
    }

    /// The mock pinned to the locked series.
    pub fn mock_locked() -> Self {
        Self::mock("21.0.4")
    }
}

/// Discovery outcome; a machine without Resolve still yields a usable value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResolveDiscovery {
    /// A lock-satisfying installation.
    Found(ResolveInstall),
    /// An installation exists outside the locked series.
    Locked { install: ResolveInstall },
    /// Nothing was located.
    Absent,
}

impl ResolveDiscovery {
    pub fn install(&self) -> Option<&ResolveInstall> {
        match self {
            ResolveDiscovery::Found(install) | ResolveDiscovery::Locked { install } => {
                Some(install)
            }
            ResolveDiscovery::Absent => None,
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, ResolveDiscovery::Found(_))
    }
}

/// Default candidates: the env override, then the known install root.
pub fn default_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var(RESOLVE_PATH_ENV) {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    candidates.push(PathBuf::from(WINDOWS_INSTALL_ROOT));
    candidates
}

/// Discover Resolve on this machine.
pub fn discover() -> ResolveDiscovery {
    discover_with(&default_candidates())
}

/// Discover Resolve from an ordered candidate list.
pub fn discover_with(candidates: &[PathBuf]) -> ResolveDiscovery {
    let mut seen_locked: Option<ResolveInstall> = None;
    for candidate in candidates {
        let Some(root) = install_root(candidate) else {
            continue;
        };
        match probe_root(&root) {
            Ok(install) if install.satisfies_lock() => return ResolveDiscovery::Found(install),
            Ok(install) => seen_locked = seen_locked.or(Some(install)),
            Err(_) => continue,
        }
    }
    match seen_locked {
        Some(install) => ResolveDiscovery::Locked { install },
        None => ResolveDiscovery::Absent,
    }
}

/// Require a lock-satisfying install or fail with the precise reason.
pub fn require_install() -> Result<ResolveInstall, ResolveError> {
    match discover() {
        ResolveDiscovery::Found(install) => Ok(install),
        ResolveDiscovery::Locked { install } => Err(ResolveError::VersionLocked {
            expected: LOCKED_VERSION_LABEL.to_string(),
            found: install.version_label(),
        }),
        ResolveDiscovery::Absent => Err(ResolveError::NotFound(WINDOWS_INSTALL_ROOT.to_string())),
    }
}

/// Normalize a candidate to an install root, accepting `Resolve.exe` itself.
fn install_root(candidate: &Path) -> Option<PathBuf> {
    if candidate.join(FUSCRIPT_REL).is_file() {
        return Some(candidate.to_path_buf());
    }
    let name = candidate
        .file_name()?
        .to_string_lossy()
        .to_ascii_lowercase();
    if name.starts_with("resolve.exe") || name == "fuscript.exe" {
        return candidate.parent().map(Path::to_path_buf);
    }
    None
}

/// Probe one root: require `fuscript`, then read the prefs `.version` file.
pub fn probe_root(root: &Path) -> Result<ResolveInstall, ResolveError> {
    if !root.join(FUSCRIPT_REL).is_file() {
        return Err(ResolveError::NotFound(
            root.join(FUSCRIPT_REL).display().to_string(),
        ));
    }
    let version_file = prefs_dir()
        .map(|prefs| prefs.join(VERSION_FILE_NAME))
        .unwrap_or_else(|| root.join(VERSION_FILE_NAME));
    let raw = std::fs::read_to_string(&version_file).map_err(|error| {
        ResolveError::ProbeUnusable(format!("cannot read {}: {error}", version_file.display()))
    })?;
    let version = parse_version_file(&raw)?;
    Ok(ResolveInstall {
        root: root.to_path_buf(),
        version,
        mock: false,
    })
}

/// The per-user preferences directory, where `.version` actually lives.
///
/// The version is *not* inside the install root: it is written to
/// `%APPDATA%\Blackmagic Design\DaVinci Resolve\Preferences\.version`, which is
/// also where Blackmagic's own `DbAppVer` XML lives. Reading the install root
/// alone is the obvious first guess and it is wrong.
pub fn prefs_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        PathBuf::from(appdata)
            .join("Blackmagic Design")
            .join("DaVinci Resolve")
            .join("Preferences"),
    )
}

/// Parse the `.version` preference file's `Resolve.Version=` line.
pub fn parse_version_file(raw: &str) -> Result<ResolveVersion, ResolveError> {
    for line in raw.lines() {
        let Some(value) = line.trim().strip_prefix("Resolve.Version=") else {
            continue;
        };
        if let Some(version) = ResolveVersion::parse(value) {
            return Ok(version);
        }
    }
    Err(ResolveError::ProbeUnusable(
        "no parsable Resolve.Version= line".to_string(),
    ))
}

/// What an edition probe concluded.
///
/// Named for the *observation*, not the cause. A probe can only see whether the
/// app answers; it cannot tell a free install from a Studio install whose
/// "External scripting using" preference happens to be off — both refuse. The
/// cause on this machine is known separately (the free build has no such
/// control at all — see `compatibility.md`), but a probe must not report a fact
/// it did not measure, or a Studio box with the preference off would be
/// mislabelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edition {
    /// External scripting answered.
    ScriptingAvailable,
    /// Resolve was up and still refused to serve a foreign connection.
    ScriptingUnavailable,
}

impl Edition {
    pub fn as_str(self) -> &'static str {
        match self {
            Edition::ScriptingAvailable => "available",
            Edition::ScriptingUnavailable => "unavailable",
        }
    }

    pub fn is_available(self) -> bool {
        matches!(self, Edition::ScriptingAvailable)
    }
}

/// One script evaluation outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScriptOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

impl ScriptOutcome {
    pub fn succeeded(&self) -> bool {
        self.exit_code == 0
    }

    /// What the probe marker actually said.
    ///
    /// This is deliberately a three-way answer, not a bool. `fuscript` exits 0
    /// even when it cannot find or parse the script, and writes the failure to
    /// stderr — so a bare "no marker" would report a licence gate for a script
    /// that never ran. Only [`ProbeResult::Refused`] is evidence of the
    /// edition gate.
    pub fn probe(&self) -> ProbeResult {
        if self.stdout.contains("WIND_RESOLVE=1") {
            ProbeResult::Connected
        } else if self.stdout.contains("WIND_RESOLVE=0") {
            ProbeResult::Refused
        } else {
            ProbeResult::NoMarker
        }
    }
}

/// The three outcomes of a probe evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeResult {
    /// Resolve answered; the install is Studio.
    Connected,
    /// Resolve ran the script and reported no connection; the free edition.
    Refused,
    /// The script produced no marker at all — it did not run.
    NoMarker,
}

impl ProbeResult {
    pub fn as_str(self) -> &'static str {
        match self {
            ProbeResult::Connected => "connected",
            ProbeResult::Refused => "refused",
            ProbeResult::NoMarker => "no_marker",
        }
    }
}

/// A port that evaluates a Lua script inside Resolve.
pub trait ScriptRunner {
    fn run(
        &mut self,
        install: &ResolveInstall,
        script: &str,
    ) -> Result<ScriptOutcome, ResolveError>;
}

/// The real runner: spawns `fuscript.exe -q <script>` with a bounded wait.
#[derive(Debug, Clone)]
pub struct ProcessScriptRunner {
    pub timeout_ms: u64,
}

impl Default for ProcessScriptRunner {
    fn default() -> Self {
        Self { timeout_ms: 60_000 }
    }
}

impl ProcessScriptRunner {
    pub fn new(timeout_ms: u64) -> Self {
        Self { timeout_ms }
    }
}

impl ScriptRunner for ProcessScriptRunner {
    fn run(
        &mut self,
        install: &ResolveInstall,
        script: &str,
    ) -> Result<ScriptOutcome, ResolveError> {
        if !install.is_mock() && !install.fuscript().is_file() {
            return Err(ResolveError::NotFound(
                install.fuscript().display().to_string(),
            ));
        }
        let fuscript = install.fuscript();
        // `fuscript -q` takes a *file path*, not a script body: handed a
        // string it tries to run that string as a filename and reports
        // "FusionScript: <text> not found" — with exit code 0. So the script
        // is staged to disk first; without this the probe silently never runs.
        let staged = stage_script(script)?;
        let result = self.spawn_and_wait(&fuscript, &staged, install);
        let _ = std::fs::remove_file(&staged);
        result
    }
}

/// Write `script` to a uniquely named `.lua` file and return its path.
fn stage_script(script: &str) -> Result<PathBuf, ResolveError> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "wind_resolve_probe_{}_{}.lua",
        std::process::id(),
        SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::write(&path, script).map_err(|error| ResolveError::Io {
        message: format!("cannot stage {}: {error}", path.display()),
    })?;
    Ok(path)
}

impl ProcessScriptRunner {
    fn spawn_and_wait(
        &mut self,
        fuscript: &Path,
        script_path: &Path,
        _install: &ResolveInstall,
    ) -> Result<ScriptOutcome, ResolveError> {
        let mut child = Command::new(fuscript)
            .arg("-q")
            .arg(script_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| {
                ResolveError::Transport(format!("cannot spawn {}: {error}", fuscript.display()))
            })?;
        let drain = PipeDrain::start(&mut child);
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {
                    if started.elapsed() > Duration::from_millis(self.timeout_ms) {
                        // `fuscript` waits on the app, so a down Resolve makes
                        // it hang rather than return; the deadline is the only
                        // thing that ends that.
                        terminate(&mut child);
                        drop(drain);
                        return Err(ResolveError::Transport(format!(
                            "{}: no result within {}ms (is Resolve running?)",
                            fuscript.display(),
                            self.timeout_ms
                        )));
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(error) => {
                    terminate(&mut child);
                    drop(drain);
                    return Err(ResolveError::Transport(error.to_string()));
                }
            }
        };
        // Reaped by `try_wait`, so both write ends are closed and the readers
        // are at or near EOF.
        let (stdout, stderr) = drain.map(PipeDrain::join).unwrap_or_default();
        Ok(ScriptOutcome {
            exit_code: status.code().unwrap_or(-1),
            stdout,
            stderr,
        })
    }
}

/// One reader thread per pipe, started the moment the child is spawned.
///
/// A pipe buffer is finite (64 KiB on Windows); a child that writes past it
/// blocks in `write` and never exits, so the deadline would fire for a run that
/// already finished. Draining concurrently is the fix, not a timeout tweak.
struct PipeDrain {
    stdout: JoinHandle<std::io::Result<String>>,
    stderr: JoinHandle<std::io::Result<String>>,
}

impl PipeDrain {
    fn start(child: &mut Child) -> Option<Self> {
        Some(Self {
            stdout: spawn_reader(child.stdout.take()?),
            stderr: spawn_reader(child.stderr.take()?),
        })
    }

    /// Block until both pipes reach EOF. Consuming `self` makes this one-shot;
    /// dropping it instead detaches the threads, which is what abort wants.
    fn join(self) -> (String, String) {
        (collect(self.stdout), collect(self.stderr))
    }
}

fn spawn_reader<R: std::io::Read + Send + 'static>(pipe: R) -> JoinHandle<std::io::Result<String>> {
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
        Ok(Err(error)) => format!("<unreadable fuscript output: {error}>"),
        Err(_) => "<fuscript output reader panicked>".to_string(),
    }
}

/// Terminate the process tree, then reap it. Windows uses `taskkill /T`; the
/// trailing `wait` is what closes the zombie.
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

/// Is a `Resolve.exe` process alive?
///
/// The free edition refuses a foreign connection *silently* — `nil`, same as a
/// stopped app. Without this, a probe cannot tell the licence gate from an
/// absent process, and would report a licensing problem on a machine that
/// simply has no Resolve running.
pub fn is_app_running() -> bool {
    tasklist_output()
        .map(|output| {
            output
                .lines()
                .any(|line| line.trim_start().starts_with("Resolve.exe"))
        })
        .unwrap_or(false)
}

/// `tasklist` filtered to the image name; `None` when the tool is unavailable.
fn tasklist_output() -> Option<String> {
    let output = Command::new("tasklist")
        .args(["/FI", "IMAGENAME eq Resolve.exe", "/NH"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).to_string())
}

/// Decide the edition, separating "not running" from "free edition".
///
/// Requires the process to be up first: `nil` from a stopped app is not
/// evidence of a licence problem, and reporting one would send an operator
/// chasing the wrong thing.
pub fn probe_edition(
    install: &ResolveInstall,
    runner: &mut dyn ScriptRunner,
) -> Result<Edition, ResolveError> {
    if !is_app_running() {
        return Err(ResolveError::Transport(format!(
            "no Resolve.exe process; start the app (free edition included) before probing. {}",
            install.root().display()
        )));
    }
    let outcome = runner.run(install, PROBE_SCRIPT)?;
    match outcome.probe() {
        ProbeResult::Connected => Ok(Edition::ScriptingAvailable),
        ProbeResult::Refused => Ok(Edition::ScriptingUnavailable),
        // No marker means the script never ran. `fuscript` exits 0 even when it
        // cannot find or parse the script, so treating this as a refusal would
        // blame the licence for a transport problem — and the gate is
        // non-retryable, so a misreport here is also the expensive one.
        ProbeResult::NoMarker => Err(ResolveError::Transport(format!(
            "fuscript produced no probe marker (exit {}): {}",
            outcome.exit_code,
            outcome.stderr.trim()
        ))),
    }
}

/// Probe the edition, mapping the free-edition refusal to a typed error.
pub fn require_scripting(
    install: &ResolveInstall,
    runner: &mut dyn ScriptRunner,
) -> Result<(), ResolveError> {
    match probe_edition(install, runner)? {
        Edition::ScriptingAvailable => Ok(()),
        Edition::ScriptingUnavailable => Err(ResolveError::ScriptingUnavailable(
            install.root().display().to_string(),
        )),
    }
}

/// A scripted runner for CI, with no Resolve installed.
#[derive(Debug, Clone, Default)]
pub struct FixtureScriptRunner {
    scripted: Vec<ScriptOutcome>,
    seen: Vec<String>,
}

impl FixtureScriptRunner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue the outcome of the next evaluation.
    pub fn push(&mut self, outcome: ScriptOutcome) {
        self.scripted.push(outcome);
    }

    /// The canonical "app is up and answered" outcome.
    pub fn push_connected(&mut self) {
        self.push(ScriptOutcome {
            exit_code: 0,
            stdout: "WIND_RESOLVE=1\n".to_string(),
            stderr: String::new(),
        });
    }

    /// The canonical free-edition refusal: exit 0, but an explicit marker.
    pub fn push_refused(&mut self) {
        self.push(ScriptOutcome {
            exit_code: 0,
            stdout: "WIND_RESOLVE=0\n".to_string(),
            stderr: String::new(),
        });
    }

    /// A run that never executed the script — the shape `fuscript` produces
    /// when it cannot find the staged file, exit code 0 notwithstanding.
    pub fn push_no_marker(&mut self) {
        self.push(ScriptOutcome {
            exit_code: 0,
            stdout: String::new(),
            stderr: "FusionScript: probe.lua not found\n".to_string(),
        });
    }

    pub fn seen(&self) -> &[String] {
        &self.seen
    }

    pub fn call_count(&self) -> usize {
        self.seen.len()
    }
}

impl ScriptRunner for FixtureScriptRunner {
    fn run(
        &mut self,
        _install: &ResolveInstall,
        script: &str,
    ) -> Result<ScriptOutcome, ResolveError> {
        self.seen.push(script.to_string());
        self.scripted
            .iter()
            .find(|outcome| outcome.exit_code == 0)
            .cloned()
            .or_else(|| self.scripted.first().cloned())
            .ok_or_else(|| {
                ResolveError::Transport("fixture runner has no scripted outcome".to_string())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_labels_parse_leniently() {
        assert_eq!(
            ResolveVersion::parse("21.0.4.5").unwrap(),
            ResolveVersion {
                major: 21,
                minor: 0,
                patch: 4
            }
        );
        assert_eq!(ResolveVersion::parse("v21.1").unwrap().patch, 0);
        assert!(ResolveVersion::parse("21.0.4").unwrap().satisfies_lock());
        assert!(!ResolveVersion::parse("19.1.4").unwrap().satisfies_lock());
    }

    /// The real file this machine writes, captured verbatim.
    #[test]
    fn the_version_preference_file_parses() {
        let raw = "Resolve.Version=21.0.4\nOnboarding.Version=16\n";
        let version = parse_version_file(raw).unwrap();
        assert_eq!(version.label(), "21.0.4");
        assert!(version.satisfies_lock());
    }

    #[test]
    fn a_version_file_without_the_key_is_unusable() {
        let error = parse_version_file("Onboarding.Version=16\n").unwrap_err();
        assert_eq!(error.code(), "RESOLVE_PROBE_UNUSABLE");
    }

    #[test]
    fn a_non_locked_series_is_reported() {
        let install = ResolveInstall::mock("19.1.4");
        assert!(!install.satisfies_lock());
        assert_eq!(
            install.require_lock().unwrap_err().code(),
            "RESOLVE_VERSION_LOCKED"
        );
    }

    #[test]
    fn discovery_admits_a_root_that_has_fuscript() {
        let root = std::env::temp_dir().join(format!("wind_resolve_disc_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join(FUSCRIPT_REL), b"").unwrap();
        let found = discover_with(std::slice::from_ref(&root));
        // The `.version` file lives in the real prefs dir, so a temp root either
        // reads this machine's version or is absent — never a stale temp one.
        assert!(matches!(
            found,
            ResolveDiscovery::Found(_) | ResolveDiscovery::Locked { .. }
        ));
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn an_exe_candidate_normalizes_to_its_root() {
        let root = Path::new("C:/p/Blackmagic Design/DaVinci Resolve");
        // These normalize by file name alone, so they need no file on disk.
        assert_eq!(
            install_root(&root.join("Resolve.exe")),
            Some(root.to_path_buf())
        );
        assert_eq!(
            install_root(&root.join("fuscript.exe")),
            Some(root.to_path_buf())
        );
        assert_eq!(install_root(Path::new("C:/elsewhere")), None);
    }

    /// A bare directory is admitted on the strength of `fuscript` alone — the
    /// same marker the real root has.
    #[test]
    fn a_bare_directory_normalizes_to_itself_when_fuscript_exists() {
        let root = std::env::temp_dir().join(format!("wind_resolve_root_{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        assert_eq!(install_root(&root), None);
        std::fs::write(root.join(FUSCRIPT_REL), b"").unwrap();
        assert_eq!(install_root(&root), Some(root.clone()));
        std::fs::remove_dir_all(&root).ok();
    }

    /// `fuscript` exits 0 even when the script cannot be found, so "no marker"
    /// must never be read as the licence gate.
    #[test]
    fn a_run_that_never_executed_the_script_is_not_the_edition_gate() {
        let outcome = ScriptOutcome {
            exit_code: 0,
            stdout: String::new(),
            stderr: "FusionScript: probe.lua not found\n".to_string(),
        };
        assert_eq!(outcome.probe(), ProbeResult::NoMarker);
        assert!(outcome.succeeded(), "fuscript really does exit 0 here");
    }

    #[test]
    fn a_refusal_is_reported_as_the_free_edition() {
        let install = ResolveInstall::mock_locked();
        let mut runner = FixtureScriptRunner::new();
        runner.push_refused();
        // `is_app_running` is the real process check, so this only runs the
        // probe when the machine actually has Resolve up.
        if !is_app_running() {
            return;
        }
        assert_eq!(
            probe_edition(&install, &mut runner).unwrap(),
            Edition::ScriptingUnavailable
        );
        assert_eq!(
            require_scripting(&install, &mut runner).unwrap_err().code(),
            "RESOLVE_SCRIPTING_UNAVAILABLE"
        );
    }

    #[test]
    fn a_connected_evaluation_yields_studio() {
        let install = ResolveInstall::mock_locked();
        let mut runner = FixtureScriptRunner::new();
        runner.push_connected();
        if !is_app_running() {
            return;
        }
        assert_eq!(
            probe_edition(&install, &mut runner).unwrap(),
            Edition::ScriptingAvailable
        );
        require_scripting(&install, &mut runner).unwrap();
    }

    /// The script must reach `fuscript` as a *file*: handed a string body it
    /// tries to run the body as a filename, prints "not found" to stderr, and
    /// still exits 0 — so the probe silently never reaches Resolve.
    #[test]
    fn the_script_is_staged_to_a_file_for_fuscript() {
        let path = stage_script(PROBE_SCRIPT).unwrap();
        assert_eq!(path.extension().unwrap(), "lua");
        let written = std::fs::read_to_string(&path).unwrap();
        assert_eq!(written, PROBE_SCRIPT);
        // Two concurrent probes must not collide on one filename.
        let other = stage_script(PROBE_SCRIPT).unwrap();
        assert_ne!(path, other);
        std::fs::remove_file(&path).ok();
        std::fs::remove_file(&other).ok();
    }

    #[test]
    fn the_gate_is_not_retryable_but_has_an_interchange_fallback() {
        let gated = ResolveError::ScriptingUnavailable("C:/p".to_string());
        assert!(!gated.is_recoverable());
        assert!(gated.has_interchange_fallback());
        // Absent install is likewise not retryable, and also reroutable.
        let absent = ResolveError::NotFound("C:/p".to_string());
        assert!(!absent.is_recoverable());
        assert!(absent.has_interchange_fallback());
        // A transport hiccup is the only retryable case.
        assert!(ResolveError::Transport("x".to_string()).is_recoverable());
        assert!(!ResolveError::Transport("x".to_string()).has_interchange_fallback());
    }

    /// `fuscript` prints one short line, but a failing evaluation can still
    /// emit a traceback. The drain exists so a verbose run cannot wedge the
    /// deadline; this stand-in floods both pipes, then answers.
    const FLOOD_LUA: &str = r#"
for i = 1, 400 do print("NOISE-OUT-" .. i .. " " .. string.rep("x", 300)) end
for i = 1, 400 do io.stderr:write("NOISE-ERR-" .. i .. " " .. string.rep("x", 300) .. "\n") end
print("WIND_RESOLVE=1")
"#;

    /// Compile a stand-in `fuscript.exe` that behaves like the real one.
    ///
    /// `FUSCRIPT_REL` ends in `.exe`, so the stand-in must be a real PE; it is
    /// built with the same toolchain running the tests.
    fn write_flood_fuscript(root: &Path, hang: bool) -> PathBuf {
        let executable = root.join(FUSCRIPT_REL);
        std::fs::create_dir_all(root).unwrap();
        let body = if hang {
            "std::thread::sleep(std::time::Duration::from_secs(60));\n    "
        } else {
            ""
        };
        let source = root.join("flood.rs");
        std::fs::write(
            &source,
            format!(
                "fn main() {{
    for i in 0..400 {{ println!(\"NOISE-OUT-{{i}} {{}}\", \"x\".repeat(300)); }}
    for i in 0..400 {{ eprintln!(\"NOISE-ERR-{{i}} {{}}\", \"x\".repeat(300)); }}
    {body}println!(\"WIND_RESOLVE=1\");
}}
"
            ),
        )
        .unwrap();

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
            "{rustc:?} failed: {}",
            String::from_utf8_lossy(&built.stderr)
        );
        let _ = FLOOD_LUA;
        root.to_path_buf()
    }

    fn unique_root(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        std::env::temp_dir().join(format!(
            "wind_resolve_pipe_{tag}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ))
    }

    #[test]
    fn a_flooding_fuscript_still_reports_its_result() {
        let root = unique_root("flood");
        write_flood_fuscript(&root, false);
        let install = ResolveInstall {
            root: root.clone(),
            version: ResolveVersion::parse("21.0.4").unwrap(),
            mock: false,
        };
        let mut runner = ProcessScriptRunner::new(120_000);
        let outcome = runner.run(&install, PROBE_SCRIPT).unwrap();
        assert_eq!(
            outcome.probe(),
            ProbeResult::Connected,
            "stdout was {} bytes",
            outcome.stdout.len()
        );
        assert!(
            outcome.stdout.len() > 64 * 1024,
            "stdout fixture was only {} bytes",
            outcome.stdout.len()
        );
        assert!(outcome.stderr.len() > 64 * 1024);
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn a_hanging_fuscript_still_times_out() {
        let root = unique_root("hang");
        write_flood_fuscript(&root, true);
        let install = ResolveInstall {
            root: root.clone(),
            version: ResolveVersion::parse("21.0.4").unwrap(),
            mock: false,
        };
        let mut runner = ProcessScriptRunner::new(1_500);
        let error = runner.run(&install, PROBE_SCRIPT).unwrap_err();
        assert_eq!(error.code(), "RESOLVE_TRANSPORT");
        std::fs::remove_dir_all(&root).ok();
    }
}
