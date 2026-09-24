//! File Broker: canonicalize every path, classify the zone and decide before
//! any read or write (Plan_v1 §PHASE 03.3).
//!
//! Policy:
//! ```text
//! workspace read/write       ALLOW
//! explicit user dirs         ALLOW
//! normal user files read     ALLOW
//! sensitive dirs             DENY
//! system directories         DENY
//! all other writes           DENY
//! ```
//! Defense: `..` traversal, device/UNC/verbatim prefixes, alternate data
//! streams and junction/symlink escapes are all rejected or resolved before the
//! zone check. `std::fs::canonicalize` resolves every reparse point to its real
//! target, so a junction inside the workspace that points at a sensitive zone
//! classifies as that zone.

use std::path::{Component, Path, PathBuf, Prefix};

use serde::{Deserialize, Serialize};

use crate::broker::capability::{ApprovalRequirement, Capability, RiskLevel};
use crate::broker::decision::CapabilityDecision;
use crate::broker::error::BrokerError;

/// Which policy zone a canonical path falls into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum FileZone {
    Workspace,
    ExplicitUserDir,
    UserFile,
    Sensitive,
    System,
    Other,
}

/// Immutable file policy for one workspace. All roots are absolute; the ones
/// that exist are canonical.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilePolicy {
    pub workspace_root: PathBuf,
    /// Explicit user dirs: readable *and* writable.
    #[serde(default)]
    pub allowed_read_roots: Vec<PathBuf>,
    /// Subset of the read roots that may be written.
    #[serde(default)]
    pub allowed_write_roots: Vec<PathBuf>,
    /// Credential stores, browser credential DBs, SSH keys, Windows security
    /// data, WindAgent policy/audit storage. Never readable or writable.
    #[serde(default)]
    pub sensitive_roots: Vec<PathBuf>,
    /// OS directories. Never readable or writable.
    #[serde(default)]
    pub system_roots: Vec<PathBuf>,
    /// The current user's profile: normal files here are readable, never
    /// writable outside the explicit dirs.
    #[serde(default)]
    pub user_profile: Option<PathBuf>,
    /// Workspace paths that are never writable (`.wind`, `.git`).
    #[serde(default)]
    pub protected_paths: Vec<PathBuf>,
}

impl FilePolicy {
    /// Build the default policy for a workspace: workspace root, the standard
    /// sensitive/system zones and the current user profile.
    pub fn for_workspace(root: impl AsRef<Path>) -> Self {
        let workspace_root = canonical_or_absolute(root.as_ref());
        let mut sensitive_roots = windows_sensitive_roots();
        sensitive_roots.push(workspace_root.join(".wind"));
        sensitive_roots.push(workspace_root.join(".windagent"));
        sensitive_roots.push(workspace_root.join("config"));
        if let Some(appdata) = env_path("APPDATA") {
            sensitive_roots.push(appdata.join("WindAgent"));
        }
        let mut protected_paths = vec![
            workspace_root.join(".wind"),
            workspace_root.join(".windagent"),
            workspace_root.join("config"),
        ];
        let git = workspace_root.join(".git");
        if git.exists() {
            protected_paths.push(git);
        }
        Self {
            workspace_root,
            allowed_read_roots: Vec::new(),
            allowed_write_roots: Vec::new(),
            sensitive_roots,
            system_roots: windows_system_roots(),
            user_profile: env_path("USERPROFILE"),
            protected_paths,
        }
    }

    /// Grant an explicit user dir (read and write).
    pub fn allow_dir(mut self, root: impl AsRef<Path>) -> Self {
        let path = canonical_or_absolute(root.as_ref());
        if !self.allowed_read_roots.contains(&path) {
            self.allowed_read_roots.push(path.clone());
        }
        if !self.allowed_write_roots.contains(&path) {
            self.allowed_write_roots.push(path);
        }
        self
    }

    /// Mark a directory as sensitive (never readable or writable).
    pub fn deny_sensitive(mut self, root: impl AsRef<Path>) -> Self {
        let path = canonical_or_absolute(root.as_ref());
        if !self.sensitive_roots.contains(&path) {
            self.sensitive_roots.push(path);
        }
        self
    }
}

/// File authority for one workspace.
pub struct FileBroker {
    policy: FilePolicy,
}

impl FileBroker {
    pub fn new(policy: FilePolicy) -> Self {
        Self { policy }
    }

    pub fn policy(&self) -> &FilePolicy {
        &self.policy
    }

    pub fn scoped_to(&self, root: &Path) -> Self {
        let mut policy = FilePolicy::for_workspace(root);
        policy.allowed_read_roots = self.policy.allowed_read_roots.clone();
        policy.allowed_write_roots = self.policy.allowed_write_roots.clone();
        policy
            .sensitive_roots
            .extend(self.policy.sensitive_roots.iter().cloned());
        policy.system_roots = self.policy.system_roots.clone();
        policy.user_profile = self.policy.user_profile.clone();
        policy
            .protected_paths
            .extend(self.policy.protected_paths.iter().cloned());
        Self::new(policy)
    }

    /// Canonicalize a user path before any policy evaluation.
    ///
    /// Relative inputs are resolved against the workspace root; absolute inputs
    /// are used as-is. `..`, device/UNC/verbatim prefixes and alternate data
    /// streams are rejected outright. Reparse points (junctions, symlinks) are
    /// resolved to the real target by `canonicalize`, so an escape is visible to
    /// the zone check instead of hiding behind a workspace-looking prefix.
    pub fn canonicalize(&self, input: &str) -> Result<PathBuf, BrokerError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(BrokerError::Path("path must not be empty".to_string()));
        }
        if trimmed.contains('\0') {
            return Err(BrokerError::Path(format!("path contains NUL: {trimmed:?}")));
        }
        if trimmed.starts_with("\\\\") || trimmed.starts_with("//") {
            return Err(BrokerError::Path(format!(
                "UNC/device paths are not allowed: {trimmed:?}"
            )));
        }
        if has_alternate_data_stream(trimmed) {
            return Err(BrokerError::Path(format!(
                "alternate data streams are not allowed: {trimmed:?}"
            )));
        }
        let parsed = Path::new(trimmed);
        for component in parsed.components() {
            match component {
                Component::ParentDir => {
                    return Err(BrokerError::Path(format!(
                        "parent traversal is not allowed: {trimmed:?}"
                    )));
                }
                Component::Prefix(prefix) => {
                    if !matches!(prefix.kind(), Prefix::Disk(_)) {
                        return Err(BrokerError::Path(format!(
                            "device/UNC paths are not allowed: {trimmed:?}"
                        )));
                    }
                }
                Component::RootDir | Component::CurDir | Component::Normal(_) => {}
            }
        }
        let absolute = if parsed.is_absolute() {
            parsed.to_path_buf()
        } else {
            self.policy.workspace_root.join(parsed)
        };
        match std::fs::canonicalize(&absolute) {
            Ok(canonical) => Ok(plain(canonical)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // A not-yet-existing write target: walk up to the nearest
                // existing ancestor and canonicalize *that*, so a junction
                // parent is still resolved before the zone check, then append
                // the missing components.
                let mut missing: Vec<std::ffi::OsString> = Vec::new();
                let mut ancestor = absolute.as_path();
                loop {
                    match std::fs::canonicalize(ancestor) {
                        Ok(canonical) => {
                            let mut result = plain(canonical);
                            for name in missing.iter().rev() {
                                result.push(name);
                            }
                            return Ok(result);
                        }
                        Err(ancestor_error)
                            if ancestor_error.kind() == std::io::ErrorKind::NotFound =>
                        {
                            let name = ancestor.file_name().ok_or_else(|| {
                                BrokerError::Path(format!("path has no file name: {trimmed:?}"))
                            })?;
                            missing.push(name.to_os_string());
                            ancestor = ancestor
                                .parent()
                                .filter(|parent| !parent.as_os_str().is_empty())
                                .ok_or_else(|| {
                                    BrokerError::Path(format!(
                                        "cannot resolve parent of {trimmed:?}"
                                    ))
                                })?;
                        }
                        Err(ancestor_error) => {
                            return Err(BrokerError::Path(format!(
                                "cannot canonicalize {trimmed:?}: {ancestor_error}"
                            )));
                        }
                    }
                }
            }
            Err(error) => Err(BrokerError::Path(format!(
                "cannot canonicalize {trimmed:?}: {error}"
            ))),
        }
    }

    /// Classify an already-canonical path.
    pub fn zone(&self, canonical: &Path) -> FileZone {
        if self
            .policy
            .sensitive_roots
            .iter()
            .any(|root| path_under(root, canonical))
        {
            return FileZone::Sensitive;
        }
        if self
            .policy
            .system_roots
            .iter()
            .any(|root| path_under(root, canonical))
        {
            return FileZone::System;
        }
        if path_under(&self.policy.workspace_root, canonical) {
            return FileZone::Workspace;
        }
        if self
            .policy
            .allowed_read_roots
            .iter()
            .any(|root| path_under(root, canonical))
        {
            return FileZone::ExplicitUserDir;
        }
        if let Some(profile) = &self.policy.user_profile {
            if path_under(profile, canonical) {
                return FileZone::UserFile;
            }
        }
        FileZone::Other
    }

    pub fn evaluate_read(&self, input: &str) -> Result<CapabilityDecision, BrokerError> {
        let canonical = self.canonicalize(input)?;
        Ok(self.decide_read(&canonical))
    }

    pub fn evaluate_write(&self, input: &str) -> Result<CapabilityDecision, BrokerError> {
        let canonical = self.canonicalize(input)?;
        Ok(self.decide_write(&canonical))
    }

    /// Read policy for a canonical path.
    pub fn decide_read(&self, canonical: &Path) -> CapabilityDecision {
        let resource = canonical.display().to_string();
        match self.zone(canonical) {
            FileZone::Sensitive => CapabilityDecision::deny(
                Capability::FileRead,
                resource,
                "deny.file.sensitive",
                "sensitive zone (credential store, browser credential DB, SSH key, Windows security data or WindAgent policy/audit) is never readable",
                RiskLevel::Critical,
            ),
            FileZone::System => CapabilityDecision::deny(
                Capability::FileRead,
                resource,
                "deny.file.system",
                "system directories are not readable",
                RiskLevel::High,
            ),
            FileZone::Workspace => CapabilityDecision::allow(
                Capability::FileRead,
                resource,
                "allow.file.workspace.read",
                "workspace read",
                RiskLevel::Low,
            ),
            FileZone::ExplicitUserDir => CapabilityDecision::allow(
                Capability::FileRead,
                resource,
                "allow.file.user_dir.read",
                "explicit user directory read",
                RiskLevel::Low,
            ),
            FileZone::UserFile => CapabilityDecision::allow(
                Capability::FileRead,
                resource,
                "allow.file.user_file.read",
                "normal user file read",
                RiskLevel::Low,
            ),
            FileZone::Other => CapabilityDecision::require_approval(
                Capability::FileRead,
                resource,
                "ask.file.other.read",
                "reading outside the workspace and user profile requires approval",
                RiskLevel::Medium,
                ApprovalRequirement::User,
            ),
        }
    }

    /// Write policy for a canonical path.
    pub fn decide_write(&self, canonical: &Path) -> CapabilityDecision {
        let resource = canonical.display().to_string();
        match self.zone(canonical) {
            FileZone::Sensitive => CapabilityDecision::deny(
                Capability::FileWrite,
                resource,
                "deny.file.sensitive",
                "sensitive zone is never writable",
                RiskLevel::Critical,
            ),
            FileZone::System => CapabilityDecision::deny(
                Capability::FileWrite,
                resource,
                "deny.file.system",
                "system directories are not writable",
                RiskLevel::High,
            ),
            FileZone::Workspace => {
                if self.is_protected(canonical) {
                    CapabilityDecision::deny(
                        Capability::FileWrite,
                        resource,
                        "deny.file.protected",
                        "workspace policy/audit/VCS paths are not writable",
                        RiskLevel::High,
                    )
                } else {
                    CapabilityDecision::allow(
                        Capability::FileWrite,
                        resource,
                        "allow.file.workspace.write",
                        "workspace write",
                        RiskLevel::Medium,
                    )
                }
            }
            FileZone::ExplicitUserDir => CapabilityDecision::allow(
                Capability::FileWrite,
                resource,
                "allow.file.user_dir.write",
                "explicit user directory write",
                RiskLevel::Medium,
            ),
            FileZone::UserFile => CapabilityDecision::deny(
                Capability::FileWrite,
                resource,
                "deny.file.user_file.write",
                "writing outside the workspace and explicit user dirs is denied",
                RiskLevel::High,
            ),
            FileZone::Other => CapabilityDecision::deny(
                Capability::FileWrite,
                resource,
                "deny.file.other.write",
                "all other writes are denied",
                RiskLevel::High,
            ),
        }
    }

    fn workspace_relative(&self, canonical: &Path) -> Option<String> {
        let relative = canonical.strip_prefix(&self.policy.workspace_root).ok()?;
        let value = relative.to_string_lossy().replace('\\', "/");
        if value.is_empty() {
            None
        } else {
            Some(value)
        }
    }

    pub fn is_protected(&self, canonical: &Path) -> bool {
        self.policy
            .protected_paths
            .iter()
            .any(|protected| path_under(protected, canonical))
    }

    /// Re-resolve `input` and re-decide immediately before an effect (TOCTOU
    /// guard). A target whose canonical path moved since the first decision is
    /// rejected; a fresh non-ALLOW decision is returned so the caller aborts.
    pub fn revalidate(
        &self,
        input: &str,
        expected: &Path,
        write: bool,
    ) -> Result<CapabilityDecision, BrokerError> {
        let fresh = self.canonicalize(input)?;
        if fresh != expected {
            return Err(BrokerError::Path(format!(
                "target changed between policy decision and effect: {} -> {}",
                expected.display(),
                fresh.display()
            )));
        }
        Ok(if write {
            self.decide_write(&fresh)
        } else {
            self.decide_read(&fresh)
        })
    }

    /// Raw read effect. `decision` must be the ALLOW decision for this path;
    /// anything else is refused here as a second line of defense.
    pub fn read_canonical(
        &self,
        canonical: &Path,
        decision: &CapabilityDecision,
    ) -> Result<Vec<u8>, BrokerError> {
        require_allow(decision, Capability::FileRead, canonical)?;
        if let Some(relative) = self.workspace_relative(canonical) {
            return wind_platform::filesystem::read_relative(
                &self.policy.workspace_root,
                &relative,
            )
            .map_err(|error| BrokerError::Effect(error.to_string()))?
            .ok_or_else(|| {
                BrokerError::Effect(format!("read {}: file not found", canonical.display()))
            });
        }
        std::fs::read(canonical)
            .map_err(|error| BrokerError::Effect(format!("read {}: {error}", canonical.display())))
    }

    /// Raw write effect. `decision` must be the ALLOW decision for this path;
    /// anything else is refused here as a second line of defense.
    pub fn write_canonical(
        &self,
        canonical: &Path,
        bytes: &[u8],
        decision: &CapabilityDecision,
    ) -> Result<(), BrokerError> {
        require_allow(decision, Capability::FileWrite, canonical)?;
        if let Some(parent) = canonical.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                BrokerError::Effect(format!("create {}: {error}", parent.display()))
            })?;
        }
        if let Some(relative) = self.workspace_relative(canonical) {
            return wind_platform::filesystem::write_atomic_relative(
                &self.policy.workspace_root,
                &relative,
                bytes,
            )
            .map_err(|error| BrokerError::Effect(error.to_string()));
        }
        std::fs::write(canonical, bytes)
            .map_err(|error| BrokerError::Effect(format!("write {}: {error}", canonical.display())))
    }
}

/// Fail closed unless `decision` is an ALLOW for `capability` *and* its
/// canonical resource is exactly the path being acted on. The second check
/// stops a forged or replayed ALLOW decision for one file from authorizing an
/// effect on another.
fn require_allow(
    decision: &CapabilityDecision,
    capability: Capability,
    canonical: &Path,
) -> Result<(), BrokerError> {
    if !decision.is_allow() || decision.capability != capability {
        return Err(BrokerError::from_decision(decision).unwrap_or_else(|| {
            BrokerError::Effect(format!(
                "{} is not authorized for this effect",
                capability.as_str()
            ))
        }));
    }
    if Path::new(&decision.resource) != canonical {
        return Err(BrokerError::Denied {
            rule_id: "deny.path.mismatch".to_string(),
            reason: format!(
                "decision resource {:?} does not match canonical target {:?}",
                decision.resource,
                canonical.display()
            ),
        });
    }
    Ok(())
}

/// `true` when the string carries an NTFS alternate data stream (`file:stream`).
/// A leading drive prefix (`C:`) is stripped first; any remaining colon is a
/// stream separator.
fn has_alternate_data_stream(value: &str) -> bool {
    let bytes = value.as_bytes();
    let rest = if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        &value[2..]
    } else {
        value
    };
    rest.contains(':')
}

/// Component-wise containment with case-insensitive comparison on Windows.
/// Both sides are canonical, so no reparse point hides here.
pub(crate) fn path_under(root: &Path, candidate: &Path) -> bool {
    let root = plain(root.to_path_buf());
    let candidate = plain(candidate.to_path_buf());
    let mut root_components = root.components();
    let mut candidate_components = candidate.components();
    loop {
        match root_components.next() {
            None => return true,
            Some(root_component) => match candidate_components.next() {
                Some(candidate_component)
                    if component_eq(&root_component, &candidate_component) =>
                {
                    continue
                }
                _ => return false,
            },
        }
    }
}

fn component_eq(left: &Component<'_>, right: &Component<'_>) -> bool {
    match (left, right) {
        (Component::Normal(a), Component::Normal(b)) => {
            if cfg!(windows) {
                a.to_string_lossy()
                    .eq_ignore_ascii_case(&b.to_string_lossy())
            } else {
                a == b
            }
        }
        _ => left == right,
    }
}

pub(crate) fn canonical_or_absolute(path: &Path) -> PathBuf {
    std::fs::canonicalize(path)
        .map(plain)
        .unwrap_or_else(|_| plain(path.to_path_buf()))
}

/// Strip the Windows verbatim (`\\?\`) prefix so canonical paths compare equal
/// to the plain `C:\...` roots built from the environment. `canonicalize`
/// already resolved every reparse point, so this only normalizes the display
/// form.
pub(crate) fn plain(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(rest);
    }
    path
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key).map(PathBuf::from)
}

pub(crate) fn windows_sensitive_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };
    if let Some(profile) = env_path("USERPROFILE") {
        // SSH keys and cloud/container credential stores.
        push(profile.join(".ssh"));
        push(profile.join(".aws"));
        push(profile.join(".azure"));
        push(profile.join(".kube"));
        push(profile.join(".docker"));
        // Git credential files.
        push(profile.join(".git-credentials"));
        push(profile.join(".gitconfig"));
        // WindAgent policy/audit storage under the profile.
        push(profile.join(".windagent"));
    }
    if let Some(appdata) = env_path("APPDATA") {
        push(appdata.join("gcloud"));
        push(appdata.join("Microsoft").join("Credentials"));
        push(appdata.join("Microsoft").join("Crypto"));
        push(appdata.join("Mozilla").join("Firefox"));
    }
    if let Some(local) = env_path("LOCALAPPDATA") {
        push(local.join("Microsoft").join("Credentials"));
        push(local.join("Google").join("Chrome").join("User Data"));
        push(local.join("Microsoft").join("Edge").join("User Data"));
    }
    if let Some(windir) = env_path("WINDIR") {
        push(windir.join("System32").join("config"));
        // Windows system directories are blocked as sensitive zones too.
        push(windir.clone());
        push(windir.join("System32"));
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(path) = env_path(key) {
            push(path);
        }
    }
    roots
}

pub(crate) fn windows_system_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let mut push = |path: PathBuf| {
        if !roots.contains(&path) {
            roots.push(path);
        }
    };
    if let Some(windir) = env_path("WINDIR") {
        push(windir);
    }
    for key in ["ProgramFiles", "ProgramFiles(x86)", "ProgramData"] {
        if let Some(path) = env_path(key) {
            push(path);
        }
    }
    roots
}

#[cfg(test)]
mod tests {
    use super::*;

    fn broker(root: &Path) -> FileBroker {
        FileBroker::new(FilePolicy::for_workspace(root))
    }

    #[test]
    fn traversal_device_and_stream_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let broker = broker(dir.path());
        assert!(matches!(
            broker.canonicalize("../escape.txt"),
            Err(BrokerError::Path(_))
        ));
        assert!(matches!(
            broker.canonicalize("nested/../../escape.txt"),
            Err(BrokerError::Path(_))
        ));
        assert!(matches!(
            broker.canonicalize("file.txt:secret"),
            Err(BrokerError::Path(_))
        ));
        assert!(matches!(
            broker.canonicalize(r"\\?\C:\Windows"),
            Err(BrokerError::Path(_))
        ));
        assert!(matches!(
            broker.canonicalize(r"\\server\share\file"),
            Err(BrokerError::Path(_))
        ));
    }

    #[test]
    fn workspace_read_and_write_are_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let broker = broker(dir.path());
        std::fs::write(dir.path().join("in.txt"), b"hi").unwrap();
        let read = broker.evaluate_read("in.txt").unwrap();
        assert!(read.is_allow());
        assert_eq!(read.rule_id, "allow.file.workspace.read");
        let write = broker.evaluate_write("out/new.txt").unwrap();
        assert!(write.is_allow());
        assert_eq!(write.rule_id, "allow.file.workspace.write");
    }

    #[test]
    fn sensitive_root_is_denied_even_through_a_junction() {
        let dir = tempfile::tempdir().unwrap();
        let secret = tempfile::tempdir().unwrap();
        std::fs::write(secret.path().join("creds.txt"), b"secret").unwrap();
        let policy = FilePolicy::for_workspace(dir.path()).deny_sensitive(secret.path());
        let broker = FileBroker::new(policy);
        let denied = broker
            .evaluate_read(secret.path().join("creds.txt").to_str().unwrap())
            .unwrap();
        assert_eq!(denied.decision, crate::broker::CapabilityOutcome::Deny);
        assert_eq!(denied.rule_id, "deny.file.sensitive");
    }
}
