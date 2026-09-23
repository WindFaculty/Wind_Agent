//! User-scope install bundle, dependency detection, private release manifest and
//! the installation manager (WP14 / Milestone M6).
//!
//! The personal v1 ships to a standard user profile, so nothing here needs
//! administrator rights: the bundle lives under `%LOCALAPPDATA%\WindAgent`, the
//! executables are the four shipped binaries and the user's own files live in
//! sibling data directories that survive an uninstall.
//!
//! Two facts are stated honestly rather than implied:
//!
//! * the release is **unsigned** — [`SignaturePolicy::UnsignedPrivateV1`] never
//!   claims a commercial publisher identity that does not exist;
//! * running the app **never requires a Rust toolchain** — the shipped
//!   executables are self-contained and a missing `rustc` is recorded as a
//!   non-requirement, not a failure.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::baseline::{ReleaseClassification, BASELINE_COMMIT};
use crate::bootstrap::{verify_artifacts, ArtifactDigest, IntegrityReport};

/// The private product version built at the WP14 baseline.
pub const PRIVATE_RELEASE_VERSION: &str = "1.0.0";
/// The executables the user-scope bundle installs under `bin/`.
pub const BUNDLE_EXECUTABLES: &[&str] = &[
    "wind-desktop.exe",
    "wind-host.exe",
    "wind-router.exe",
    "wind-supervisor.exe",
];
/// The standard subdirectories of a user-scope bundle.
pub const BUNDLE_SUBDIRECTORIES: &[&str] = &[
    "bin",
    "config",
    "data",
    "logs",
    "backups",
    "recordings",
    "projects",
];
/// Directory created under `%LOCALAPPDATA%`.
pub const BUNDLE_DIR_NAME: &str = "WindAgent";
/// File holding the installed version/schema.
pub const INSTALL_STATE_FILE: &str = "config/install-state.json";
/// File holding the private release manifest.
pub const RELEASE_MANIFEST_FILE: &str = "config/private-release-manifest.json";

/// The default user-scope root: `%LOCALAPPDATA%\WindAgent`, falling back to a
/// relative `WindAgent` directory when the environment variable is absent.
pub fn default_user_scope_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(BUNDLE_DIR_NAME)
}

/// A user-scope layout: a root plus the executables and data subdirectories.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UserScopeBundle {
    pub root: PathBuf,
    pub executables: Vec<String>,
    pub subdirectories: Vec<String>,
}

impl UserScopeBundle {
    pub fn default_local_appdata() -> Self {
        Self::at(default_user_scope_root())
    }

    pub fn at(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            executables: BUNDLE_EXECUTABLES
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            subdirectories: BUNDLE_SUBDIRECTORIES
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
        }
    }

    pub fn subdir(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }

    pub fn executable_path(&self, name: &str) -> PathBuf {
        self.root.join("bin").join(name)
    }

    /// Create the root and every standard subdirectory (idempotent).
    pub fn ensure_layout(&self) -> std::io::Result<()> {
        fs::create_dir_all(&self.root)?;
        for name in &self.subdirectories {
            fs::create_dir_all(self.root.join(name))?;
        }
        Ok(())
    }

    pub fn is_provisioned(&self) -> bool {
        self.subdirectories
            .iter()
            .all(|name| self.root.join(name).is_dir())
    }
}

string_enum!(
    /// How a release proves its publisher. The private v1 is not Authenticode
    /// signed and says so.
    SignaturePolicy {
        UnsignedPrivateV1 => "UNSIGNED_PRIVATE_V1",
        AuthenticodeSigned => "AUTHENTICODE_SIGNED",
    }
);

/// The private v1 release manifest: version, baseline commit, classification,
/// signature policy and the pinned digests of every shipped artifact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateReleaseManifest {
    pub version: String,
    pub baseline_commit: String,
    pub classification: ReleaseClassification,
    pub signature_policy: SignaturePolicy,
    pub executables: Vec<String>,
    pub artifacts: Vec<ArtifactDigest>,
}

impl PrivateReleaseManifest {
    /// The canonical private v1: `1.0.0`, classified `STABLE_PRODUCT_READY`
    /// because WP00..WP13 are complete, and explicitly unsigned.
    pub fn private_v1(artifacts: Vec<ArtifactDigest>) -> Self {
        Self {
            version: PRIVATE_RELEASE_VERSION.to_string(),
            baseline_commit: BASELINE_COMMIT.to_string(),
            classification: ReleaseClassification::StableProductReady,
            signature_policy: SignaturePolicy::UnsignedPrivateV1,
            executables: BUNDLE_EXECUTABLES
                .iter()
                .map(|name| (*name).to_string())
                .collect(),
            artifacts,
        }
    }

    pub fn pins(&self, name: &str) -> Option<&ArtifactDigest> {
        self.artifacts.iter().find(|pin| pin.name == name)
    }

    /// Verify the pinned digests against the digests observed on disk.
    pub fn verify(&self, observed: &[ArtifactDigest]) -> IntegrityReport {
        verify_artifacts(&self.artifacts, observed)
    }

    pub fn is_unsigned_private(&self) -> bool {
        self.signature_policy == SignaturePolicy::UnsignedPrivateV1
    }

    pub fn write_to(&self, root: &Path) -> std::io::Result<PathBuf> {
        let path = root.join(RELEASE_MANIFEST_FILE);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let rendered = serde_json::to_vec_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        fs::write(&path, rendered)?;
        Ok(path)
    }

    pub fn read_from(root: &Path) -> std::io::Result<Self> {
        let bytes = fs::read(root.join(RELEASE_MANIFEST_FILE))?;
        serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }
}

/// The installed version and schema, persisted in the bundle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstalledState {
    pub version: String,
    pub schema_version: u64,
}

impl InstalledState {
    pub fn new(version: impl Into<String>, schema_version: u64) -> Self {
        Self {
            version: version.into(),
            schema_version,
        }
    }

    pub fn write_to(&self, root: &Path) -> std::io::Result<()> {
        let path = root.join(INSTALL_STATE_FILE);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let rendered = serde_json::to_vec_pretty(self)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        fs::write(&path, rendered)
    }

    pub fn read_from(root: &Path) -> std::io::Result<Self> {
        let bytes = fs::read(root.join(INSTALL_STATE_FILE))?;
        serde_json::from_slice(&bytes)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }
}

string_enum!(
    /// A dependency the host detector probes.
    DependencyKind {
        OperatingSystem => "OPERATING_SYSTEM",
        Gpu => "GPU",
        Ffmpeg => "FFMPEG",
        Browser => "BROWSER",
        Editor => "EDITOR",
        Blender => "BLENDER",
        Unreal => "UNREAL",
        UnityHub => "UNITY_HUB",
        RustToolchain => "RUST_TOOLCHAIN",
    }
);

/// One dependency observation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyFinding {
    pub kind: DependencyKind,
    pub name: String,
    pub required: bool,
    pub present: bool,
    pub path: Option<String>,
    pub version: Option<String>,
    pub note: String,
}

/// Everything the detector observed about the host.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DependencyReport {
    pub os: String,
    pub os_version: String,
    pub windows: bool,
    pub windows_11: bool,
    pub findings: Vec<DependencyFinding>,
}

impl DependencyReport {
    pub fn finding(&self, kind: DependencyKind) -> Option<&DependencyFinding> {
        self.findings.iter().find(|finding| finding.kind == kind)
    }

    /// A missing non-required dependency never blocks; only required ones do.
    pub fn required_all_present(&self) -> bool {
        self.findings
            .iter()
            .filter(|finding| finding.required)
            .all(|finding| finding.present)
    }

    /// The app is self-contained: a Rust toolchain is never a requirement.
    pub fn does_not_require_rust_toolchain(&self) -> bool {
        self.finding(DependencyKind::RustToolchain)
            .map(|finding| !finding.required)
            .unwrap_or(true)
    }
}

/// Best-effort host dependency detector. All probes are read-only process
/// queries and well-known path lookups; nothing is installed or modified.
pub struct DependencyDetector;

impl DependencyDetector {
    pub fn detect() -> DependencyReport {
        let (os_version, windows_11) = windows_version();
        let windows = cfg!(windows);
        let mut findings = Vec::new();

        findings.push(DependencyFinding {
            kind: DependencyKind::OperatingSystem,
            name: "Windows 11".to_string(),
            required: true,
            present: windows,
            path: None,
            version: Some(os_version.clone()),
            note: if windows_11 {
                "host is Windows 11 (build >= 22000)".to_string()
            } else {
                "host OS build could not be confirmed as Windows 11".to_string()
            },
        });

        let gpu = probe_command(
            DependencyKind::Gpu,
            "NVIDIA GPU",
            false,
            "nvidia-smi",
            &["--query-gpu=name", "--format=csv,noheader"],
        );
        findings.push(gpu);

        findings.push(probe_tool(
            DependencyKind::Ffmpeg,
            "FFmpeg",
            false,
            &ffmpeg_candidates(),
            Some(("ffmpeg", &["-version"])),
        ));
        findings.push(probe_tool(
            DependencyKind::Browser,
            "Microsoft Edge",
            false,
            &candidates(&[
                ("PROGRAMFILES", r"Microsoft\Edge\Application\msedge.exe"),
                (
                    "PROGRAMFILES(X86)",
                    r"Microsoft\Edge\Application\msedge.exe",
                ),
                ("PROGRAMW6432", r"Microsoft\Edge\Application\msedge.exe"),
            ]),
            None,
        ));
        findings.push(probe_tool(
            DependencyKind::Editor,
            "VS Code",
            false,
            &candidates(&[
                ("LOCALAPPDATA", r"Programs\Microsoft VS Code\Code.exe"),
                ("PROGRAMFILES", r"Microsoft VS Code\Code.exe"),
            ]),
            None,
        ));
        findings.push(probe_tool(
            DependencyKind::Blender,
            "Blender",
            false,
            &scan_for(
                &["PROGRAMFILES"],
                r"Blender Foundation",
                "Blender ",
                r"blender.exe",
            ),
            None,
        ));
        findings.push(probe_tool(
            DependencyKind::Unreal,
            "Unreal Engine",
            false,
            &scan_for(
                &["PROGRAMFILES"],
                r"Epic Games",
                "UE_",
                r"Engine\Binaries\Win64\UnrealEditor.exe",
            ),
            None,
        ));
        findings.push(probe_tool(
            DependencyKind::UnityHub,
            "Unity Hub",
            false,
            &candidates(&[("PROGRAMFILES", r"Unity Hub\Unity Hub.exe")]),
            None,
        ));
        findings.push(probe_command(
            DependencyKind::RustToolchain,
            "Rust toolchain",
            false,
            "rustc",
            &["--version"],
        ));

        DependencyReport {
            os: if windows {
                "Windows".to_string()
            } else {
                std::env::consts::OS.to_string()
            },
            os_version,
            windows,
            windows_11,
            findings,
        }
    }
}

fn env_path(var: &str) -> Option<PathBuf> {
    std::env::var_os(var).map(PathBuf::from)
}

fn candidates(entries: &[(&str, &str)]) -> Vec<PathBuf> {
    entries
        .iter()
        .filter_map(|(var, relative)| env_path(var).map(|base| base.join(relative)))
        .collect()
}

fn first_existing(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().find(|path| path.is_file()).cloned()
}

/// Look for `<base>\<dir>\<prefix>*\<exe>` under each base directory.
fn scan_for(bases: &[&str], dir: &str, prefix: &str, exe: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for base in bases {
        let Some(root) = env_path(base) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with(prefix) {
                continue;
            }
            let candidate = entry.path().join(exe);
            if candidate.is_file() {
                found.push(candidate);
            }
        }
    }
    found
}

fn ffmpeg_candidates() -> Vec<PathBuf> {
    let mut found = Vec::new();
    if let Some(path) = env_path("FFMPEG_PATH") {
        found.push(path);
    }
    for (var, relative) in [
        ("PROGRAMFILES", r"ffmpeg\bin\ffmpeg.exe"),
        ("LOCALAPPDATA", r"Microsoft\WinGet\Links\ffmpeg.exe"),
    ] {
        if let Some(base) = env_path(var) {
            found.push(base.join(relative));
        }
    }
    found
}

fn probe_tool(
    kind: DependencyKind,
    name: &str,
    required: bool,
    paths: &[PathBuf],
    version_command: Option<(&str, &[&str])>,
) -> DependencyFinding {
    let path = first_existing(paths);
    let version = version_command
        .and_then(|(program, args)| run_capture(program, args))
        .map(|output| first_line(&output));
    let present = path.is_some() || version.is_some();
    DependencyFinding {
        kind,
        name: name.to_string(),
        required,
        present,
        path: path.map(|path| path.to_string_lossy().to_string()),
        version,
        note: if present {
            "found on disk".to_string()
        } else {
            "not found in well-known locations".to_string()
        },
    }
}

fn probe_command(
    kind: DependencyKind,
    name: &str,
    required: bool,
    program: &str,
    args: &[&str],
) -> DependencyFinding {
    let output = run_capture(program, args);
    DependencyFinding {
        kind,
        name: name.to_string(),
        required,
        present: output.is_some(),
        path: None,
        version: output.map(|text| first_line(&text)),
        note: if program == "rustc" {
            "probed on PATH; never required to run the app".to_string()
        } else {
            "probed on PATH".to_string()
        },
    }
}

fn run_capture(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() && output.stdout.is_empty() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().trim().to_string()
}

/// The Windows build number, from the registry with a `ver` fallback. Returns
/// `(version text, windows_11)`; a non-Windows host returns the platform string.
fn windows_version() -> (String, bool) {
    if !cfg!(windows) {
        return (std::env::consts::OS.to_string(), false);
    }
    let build = registry_build()
        .and_then(|text| parse_build(&text))
        .or_else(|| cmd_ver_build().and_then(|text| parse_build(&text)));
    match build {
        Some(build) => (format!("build {build}"), build >= 22000),
        None => ("unknown build".to_string(), false),
    }
}

fn registry_build() -> Option<String> {
    run_capture(
        "reg",
        &[
            "query",
            r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion",
            "/v",
            "CurrentBuildNumber",
        ],
    )
}

fn cmd_ver_build() -> Option<String> {
    run_capture("cmd", &["/C", "ver"])
}

fn parse_build(text: &str) -> Option<u32> {
    for token in text.split(|character: char| !character.is_ascii_digit() && character != '.') {
        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() >= 3 && parts[0] == "10" && parts[1] == "0" {
            if let Ok(build) = parts[2].parse::<u32>() {
                return Some(build);
            }
        }
    }
    // Bare form from the registry: `CurrentBuildNumber    REG_SZ    26200`.
    text.split(|character: char| !character.is_ascii_digit())
        .filter(|token| !token.is_empty())
        .filter_map(|token| token.parse::<u32>().ok())
        .find(|value| *value >= 10_000)
}

string_enum!(
    /// What an uninstall does with the user's own files.
    UninstallDataPolicy {
        KeepUserData => "KEEP_USER_DATA",
        PurgeAllData => "PURGE_ALL_DATA",
    }
);

/// One file to place inside the bundle, relative to its root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundleFile {
    pub relative_path: String,
    pub bytes: Vec<u8>,
}

impl BundleFile {
    pub fn new(relative_path: impl Into<String>, bytes: impl Into<Vec<u8>>) -> Self {
        Self {
            relative_path: relative_path.into(),
            bytes: bytes.into(),
        }
    }
}

/// Everything needed for one clean install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallRequest {
    pub manifest: PrivateReleaseManifest,
    pub files: Vec<BundleFile>,
}

impl InstallRequest {
    pub fn new(manifest: PrivateReleaseManifest, files: Vec<BundleFile>) -> Self {
        Self { manifest, files }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InstallReceipt {
    pub root: String,
    pub version: String,
    pub installed: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UninstallReceipt {
    pub policy: UninstallDataPolicy,
    pub removed_binaries: Vec<String>,
    pub removed_all: bool,
    pub retained: Vec<String>,
    pub note: String,
}

/// Installs and uninstalls the bundle in the user scope.
pub struct InstallationManager {
    bundle: UserScopeBundle,
}

impl InstallationManager {
    pub fn new(bundle: UserScopeBundle) -> Self {
        Self { bundle }
    }

    pub fn bundle(&self) -> &UserScopeBundle {
        &self.bundle
    }

    /// Provision the layout, place every file and persist the manifest/state.
    pub fn install(&self, request: &InstallRequest) -> std::io::Result<InstallReceipt> {
        self.bundle.ensure_layout()?;
        let mut installed = Vec::new();
        for file in &request.files {
            let target = self.bundle.root.join(
                file.relative_path
                    .replace('/', std::path::MAIN_SEPARATOR_STR),
            );
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(&target, &file.bytes)?;
            installed.push(file.relative_path.clone());
        }
        request.manifest.write_to(&self.bundle.root)?;
        InstalledState::new(&request.manifest.version, 1).write_to(&self.bundle.root)?;
        Ok(InstallReceipt {
            root: self.bundle.root.to_string_lossy().to_string(),
            version: request.manifest.version.clone(),
            installed,
        })
    }

    /// Uninstall under a data policy. `KeepUserData` removes the binaries but
    /// keeps config/data/logs/backups/recordings/projects; `PurgeAllData` removes
    /// the whole bundle root.
    pub fn uninstall(&self, policy: UninstallDataPolicy) -> std::io::Result<UninstallReceipt> {
        match policy {
            UninstallDataPolicy::KeepUserData => {
                let bin = self.bundle.subdir("bin");
                let mut removed_binaries = Vec::new();
                if bin.is_dir() {
                    for entry in fs::read_dir(&bin)? {
                        let entry = entry?;
                        if entry.file_type()?.is_dir() {
                            fs::remove_dir_all(entry.path())?;
                        } else {
                            fs::remove_file(entry.path())?;
                        }
                        removed_binaries.push(entry.file_name().to_string_lossy().to_string());
                    }
                }
                removed_binaries.sort();
                let retained = self
                    .bundle
                    .subdirectories
                    .iter()
                    .filter(|name| name.as_str() != "bin" && self.bundle.root.join(name).exists())
                    .cloned()
                    .collect();
                Ok(UninstallReceipt {
                    policy,
                    removed_binaries,
                    removed_all: false,
                    retained,
                    note: "binaries removed; user data, config and backups kept".to_string(),
                })
            }
            UninstallDataPolicy::PurgeAllData => {
                if self.bundle.root.exists() {
                    fs::remove_dir_all(&self.bundle.root)?;
                }
                Ok(UninstallReceipt {
                    policy,
                    removed_binaries: BUNDLE_EXECUTABLES
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect(),
                    removed_all: true,
                    retained: Vec::new(),
                    note: "binaries and all user data removed at explicit request".to_string(),
                })
            }
        }
    }
}

/// Recursively copy a directory tree.
pub fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if entry.file_type()?.is_file() {
            fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Every file under `root`, as forward-slashed relative paths.
pub fn list_files(root: &Path) -> std::io::Result<Vec<String>> {
    let mut files = Vec::new();
    collect_files(root, root, &mut files)?;
    files.sort();
    Ok(files)
}

fn collect_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            collect_files(root, &path, out)?;
        } else if entry.file_type()?.is_file() {
            let relative = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .components()
                .map(|component| component.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/");
            out.push(relative);
        }
    }
    Ok(())
}

/// Empty a directory's contents without removing the directory itself.
pub fn clear_directory(path: &Path) -> std::io::Result<()> {
    if !path.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(path)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix(&format!("wp14-bundle-{name}-"))
            .tempdir()
            .expect("temp dir")
    }

    #[test]
    fn the_private_manifest_is_stable_and_honestly_unsigned() {
        let manifest = PrivateReleaseManifest::private_v1(vec![ArtifactDigest::new(
            "wind-host.exe",
            "sha256:host",
        )]);
        assert_eq!(manifest.version, PRIVATE_RELEASE_VERSION);
        assert_eq!(manifest.baseline_commit, BASELINE_COMMIT);
        assert_eq!(
            manifest.classification,
            ReleaseClassification::StableProductReady
        );
        assert!(manifest.is_unsigned_private());
        assert_eq!(
            manifest.signature_policy,
            SignaturePolicy::UnsignedPrivateV1
        );
    }

    #[test]
    fn install_then_keep_user_data_preserves_projects_and_purge_removes_all() {
        let dir = temp_root("install");
        let manager = InstallationManager::new(UserScopeBundle::at(dir.path().join("WindAgent")));
        let request = InstallRequest::new(
            PrivateReleaseManifest::private_v1(vec![ArtifactDigest::new(
                "wind-host.exe",
                "sha256:host",
            )]),
            vec![BundleFile::new("bin/wind-host.exe", b"HOST".to_vec())],
        );
        let receipt = manager.install(&request).unwrap();
        assert_eq!(receipt.version, PRIVATE_RELEASE_VERSION);
        assert!(manager.bundle().is_provisioned());

        fs::write(
            manager.bundle().subdir("projects").join("p1.wind"),
            b"project",
        )
        .unwrap();
        fs::write(
            manager.bundle().subdir("recordings").join("r1.mp4"),
            b"video",
        )
        .unwrap();

        let keep = manager
            .uninstall(UninstallDataPolicy::KeepUserData)
            .unwrap();
        assert!(!keep.removed_all);
        assert!(manager
            .bundle()
            .subdir("projects")
            .join("p1.wind")
            .is_file());
        assert!(manager
            .bundle()
            .subdir("recordings")
            .join("r1.mp4")
            .is_file());
        assert!(fs::read_dir(manager.bundle().subdir("bin"))
            .unwrap()
            .next()
            .is_none());

        let purge = manager
            .uninstall(UninstallDataPolicy::PurgeAllData)
            .unwrap();
        assert!(purge.removed_all);
        assert!(!manager.bundle().root.exists());
    }

    #[test]
    fn a_missing_rust_toolchain_is_never_required() {
        let report = DependencyReport {
            os: "Windows".to_string(),
            os_version: "build 26100".to_string(),
            windows: true,
            windows_11: true,
            findings: vec![DependencyFinding {
                kind: DependencyKind::RustToolchain,
                name: "Rust toolchain".to_string(),
                required: false,
                present: false,
                path: None,
                version: None,
                note: String::new(),
            }],
        };
        assert!(report.does_not_require_rust_toolchain());
        assert!(report.required_all_present());
    }

    #[test]
    fn parse_build_reads_a_windows_11_build_number() {
        assert_eq!(
            parse_build("Microsoft Windows [Version 10.0.26100.1742]"),
            Some(26100)
        );
        assert_eq!(
            parse_build("CurrentBuildNumber    REG_SZ    26200"),
            Some(26200)
        );
    }
}
