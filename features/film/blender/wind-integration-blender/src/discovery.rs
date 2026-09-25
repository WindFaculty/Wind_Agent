//! Blender executable discovery and version locking (WP10.1).
//!
//! WP10 pins the Blender major.minor version so that a `.blend` produced on one
//! machine reopens with identical semantics on another. Discovery probes, in
//! order: an explicit `BLENDER_PATH`, a caller-supplied candidate list, the
//! `PATH`, and the known Windows install root. Every candidate is version
//! probed with a headless `--version` call; a 4.5.x executable is admitted,
//! anything else is reported as [`BlenderError::VersionLocked`].
//!
//! A deterministic mock ([`BlenderInstall::mock`]) is available so CI never
//! depends on a local Blender.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::error::{io_error, BlenderError};

/// Environment variable that overrides discovery.
pub const BLENDER_PATH_ENV: &str = "BLENDER_PATH";

/// The locked Blender series.
pub const LOCKED_SERIES_MAJOR: u32 = 4;
pub const LOCKED_SERIES_MINOR: u32 = 5;

/// Stable, fully-qualified lock used in error text and manifests.
pub const LOCKED_VERSION_LABEL: &str = "4.5";

/// Well-known Windows install root.
pub const WINDOWS_INSTALL_ROOT: &str = r"C:\Program Files\Blender Foundation";

/// A discovered Blender installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlenderInstall {
    executable: PathBuf,
    version: String,
    major: u32,
    minor: u32,
    patch: u32,
    /// When true the install is a deterministic stub for tests; it is never
    /// executed.
    mock: bool,
}

impl BlenderInstall {
    /// The executable path.
    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// The full version string, e.g. `4.5.12 LTS`.
    pub fn version(&self) -> &str {
        &self.version
    }

    pub fn major(&self) -> u32 {
        self.major
    }

    pub fn minor(&self) -> u32 {
        self.minor
    }

    pub fn patch(&self) -> u32 {
        self.patch
    }

    /// True when this install is a test stub.
    pub fn is_mock(&self) -> bool {
        self.mock
    }

    /// Whether this install satisfies the locked 4.5.x series.
    pub fn satisfies_lock(&self) -> bool {
        self.major == LOCKED_SERIES_MAJOR && self.minor == LOCKED_SERIES_MINOR
    }

    /// A deterministic mock install pinned to a version. It prints its version
    /// for probe purposes but executes no Blender work.
    pub fn mock(version: impl Into<String>) -> Self {
        let version = version.into();
        let (major, minor, patch) = parse_components(&version).unwrap_or((4, 5, 0));
        Self {
            executable: PathBuf::from("mock-blender"),
            version,
            major,
            minor,
            patch,
            mock: true,
        }
    }

    /// The mock pinned to the locked series.
    pub fn mock_locked() -> Self {
        Self::mock("4.5.12 LTS")
    }

    /// Admit an install only if it is inside the locked series.
    pub fn require_lock(&self) -> Result<(), BlenderError> {
        if self.satisfies_lock() {
            Ok(())
        } else {
            Err(BlenderError::VersionLocked {
                expected: LOCKED_VERSION_LABEL.to_string(),
                found: self.version.clone(),
            })
        }
    }
}

/// Discovery outcome. A machine without Blender still yields a usable value so
/// callers can decide between a real run and a fixture-driven one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlenderDiscovery {
    /// A lock-satisfying installation.
    Found(BlenderInstall),
    /// An installation exists outside the locked series.
    Locked { install: BlenderInstall },
    /// No executable was located.
    Absent,
}

impl BlenderDiscovery {
    pub fn install(&self) -> Option<&BlenderInstall> {
        match self {
            BlenderDiscovery::Found(install) | BlenderDiscovery::Locked { install } => {
                Some(install)
            }
            BlenderDiscovery::Absent => None,
        }
    }

    pub fn is_available(&self) -> bool {
        matches!(self, BlenderDiscovery::Found(_))
    }
}

/// Default candidate paths: explicit override, then the known install root.
pub fn default_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(explicit) = std::env::var(BLENDER_PATH_ENV) {
        if !explicit.trim().is_empty() {
            candidates.push(PathBuf::from(explicit));
        }
    }
    for series in ["Blender 4.5", "Blender 4.4", "Blender"] {
        candidates.push(
            Path::new(WINDOWS_INSTALL_ROOT)
                .join(series)
                .join("blender.exe"),
        );
    }
    candidates
}

/// Discover Blender for this machine.
pub fn discover() -> BlenderDiscovery {
    discover_with(&default_candidates())
}

/// Discover Blender from an ordered candidate list, then `PATH`.
pub fn discover_with(candidates: &[PathBuf]) -> BlenderDiscovery {
    let mut seen_locked: Option<BlenderInstall> = None;
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        match probe(candidate) {
            Ok(install) if install.satisfies_lock() => return BlenderDiscovery::Found(install),
            Ok(install) => seen_locked = seen_locked.or(Some(install)),
            Err(_) => continue,
        }
    }

    if let Some(from_path) = probe_path_lookup() {
        match from_path {
            Ok(install) if install.satisfies_lock() => return BlenderDiscovery::Found(install),
            Ok(install) => seen_locked = seen_locked.or(Some(install)),
            Err(_) => {}
        }
    }

    match seen_locked {
        Some(install) => BlenderDiscovery::Locked { install },
        None => BlenderDiscovery::Absent,
    }
}

/// Require a lock-satisfying install or fail with the precise reason.
pub fn require_install() -> Result<BlenderInstall, BlenderError> {
    match discover() {
        BlenderDiscovery::Found(install) => Ok(install),
        BlenderDiscovery::Locked { install } => Err(BlenderError::VersionLocked {
            expected: LOCKED_VERSION_LABEL.to_string(),
            found: install.version,
        }),
        BlenderDiscovery::Absent => Err(BlenderError::NotFound),
    }
}

fn probe_path_lookup() -> Option<Result<BlenderInstall, BlenderError>> {
    let output = Command::new("blender").arg("--version").output().ok()?;
    let raw = String::from_utf8_lossy(&output.stdout).to_string();
    Some(parse_probe(&raw, PathBuf::from("blender")))
}

/// Run `blender --version` against one executable and parse the result.
pub fn probe(executable: &Path) -> Result<BlenderInstall, BlenderError> {
    if !executable.is_file() {
        return Err(BlenderError::NotFound);
    }
    let output = Command::new(executable)
        .arg("--version")
        .output()
        .map_err(|error| BlenderError::Launch {
            path: executable.display().to_string(),
            message: error.to_string(),
        })?;
    if !output.status.success() {
        return Err(BlenderError::ProcessFailed {
            code: output.status.code().unwrap_or(-1),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    let raw = String::from_utf8_lossy(&output.stdout).to_string();
    parse_probe(&raw, executable.to_path_buf())
}

/// Parse the first `Blender X.Y.Z ...` line of `--version` output.
pub fn parse_probe(raw: &str, executable: PathBuf) -> Result<BlenderInstall, BlenderError> {
    let line = raw
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("Blender"))
        .ok_or_else(|| BlenderError::ProbeUnusable {
            raw: raw.trim().to_string(),
        })?;
    let version = line
        .strip_prefix("Blender")
        .unwrap_or(line)
        .trim()
        .to_string();
    let (major, minor, patch) =
        parse_components(&version).ok_or_else(|| BlenderError::ProbeUnusable {
            raw: raw.trim().to_string(),
        })?;
    Ok(BlenderInstall {
        executable,
        version,
        major,
        minor,
        patch,
        mock: false,
    })
}

fn parse_components(version: &str) -> Option<(u32, u32, u32)> {
    let numeric = version
        .split_whitespace()
        .next()
        .unwrap_or(version)
        .trim_start_matches('v');
    let mut parts = numeric.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().unwrap_or("0").parse().unwrap_or(0);
    let patch = parts.next().unwrap_or("0").parse().unwrap_or(0);
    Some((major, minor, patch))
}

/// Ensure a directory exists, creating parents.
pub fn ensure_dir(path: &Path) -> Result<(), BlenderError> {
    std::fs::create_dir_all(path).map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_line_is_parsed() {
        let install = parse_probe(
            "Blender 4.5.12 LTS\n\tbuild date: 2026-07-21\n",
            PathBuf::from("blender.exe"),
        )
        .unwrap();
        assert_eq!(install.major(), 4);
        assert_eq!(install.minor(), 5);
        assert_eq!(install.patch(), 12);
        assert!(install.satisfies_lock());
        assert!(!install.is_mock());
    }

    #[test]
    fn a_non_locked_series_is_reported() {
        let install = parse_probe("Blender 4.4.3 LTS", PathBuf::from("blender.exe")).unwrap();
        assert!(!install.satisfies_lock());
        let error = install.require_lock().unwrap_err();
        assert_eq!(error.code(), "BLENDER_VERSION_LOCKED");
    }

    #[test]
    fn unusable_output_is_rejected() {
        assert!(matches!(
            parse_probe("no version here", PathBuf::from("x")),
            Err(BlenderError::ProbeUnusable { .. })
        ));
    }

    #[test]
    fn mock_install_matches_the_lock() {
        let mock = BlenderInstall::mock_locked();
        assert!(mock.is_mock());
        mock.require_lock().unwrap();
    }
}
