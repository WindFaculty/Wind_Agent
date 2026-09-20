//! Artifact trust and launch verification (WP01).
//!
//! A release is only allowed to run if the bytes that will actually be launched
//! hash to the digest the manifest pinned. Three properties are enforced here:
//!
//! * the check binds a **path** to the **bytes** at that path (`ArtifactPin`);
//! * a mismatch, or a modified manifest, returns [`LaunchVerify::Denied`] and no
//!   runnable handle is produced;
//! * the verified file is held open with a share mode that denies writers and
//!   deleters, so the bytes cannot change between the hash check and the launch
//!   (the time-of-check/time-of-use window is closed while the handle lives).
//!
//! The platform owns the mechanics; the caller still owns the policy of which
//! manifest is trusted. A manifest that can be rewritten by the candidate has no
//! authority here — the caller supplies the expected manifest digest, which must
//! live in a supervisor/trusted zone.

use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::database::{payload_hash, sha256_hex};

/// One pinned artifact: a logical name, the exact path that will be launched,
/// and the SHA-256 digest of the bytes expected there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactPin {
    pub name: String,
    pub path: String,
    pub digest: String,
}

impl ArtifactPin {
    pub fn new(
        name: impl Into<String>,
        path: impl Into<String>,
        digest: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            path: path.into(),
            digest: digest.into(),
        }
    }
}

/// A release manifest: the immutable description of the bytes that may launch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchManifest {
    pub release_id: String,
    pub artifacts: Vec<ArtifactPin>,
}

impl LaunchManifest {
    pub fn new(release_id: impl Into<String>, artifacts: Vec<ArtifactPin>) -> Self {
        Self {
            release_id: release_id.into(),
            artifacts,
        }
    }

    /// Canonical digest of the manifest content. A candidate that rewrites an
    /// entry changes this digest, so a caller pinned to the trusted digest
    /// refuses the manifest before any bytes are read.
    pub fn content_digest(&self) -> String {
        let value = serde_json::to_value(self).expect("launch manifest is serializable");
        payload_hash(&value)
    }

    pub fn pin(&self, name: &str) -> Option<&ArtifactPin> {
        self.artifacts.iter().find(|pin| pin.name == name)
    }
}

/// A launch that passed verification. The open file handle is kept for the
/// lifetime of this value: on Windows the handle denies write/delete sharing,
/// so the verified bytes cannot be swapped before the caller launches them.
#[derive(Debug)]
pub struct VerifiedLaunch {
    artifact: String,
    path: PathBuf,
    digest: String,
    handle: std::fs::File,
}

impl VerifiedLaunch {
    pub fn artifact(&self) -> &str {
        &self.artifact
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The observed digest, normalized to `sha256:<hex>`.
    pub fn digest(&self) -> &str {
        &self.digest
    }

    /// True while the verifying handle is still open.
    pub fn holds_handle(&self) -> bool {
        true
    }

    /// The open, verified file handle. It is held for the lifetime of this value
    /// so the checked bytes cannot be swapped before launch.
    pub fn file(&self) -> &std::fs::File {
        &self.handle
    }
}

/// The verdict of a launch verification. `Denied` carries the reason and never
/// yields a runnable handle.
#[derive(Debug)]
pub enum LaunchVerify {
    Allowed(VerifiedLaunch),
    Denied { reason: String },
}

impl LaunchVerify {
    pub fn is_allowed(&self) -> bool {
        matches!(self, LaunchVerify::Allowed(_))
    }

    pub fn allowed(&self) -> Option<&VerifiedLaunch> {
        match self {
            LaunchVerify::Allowed(verified) => Some(verified),
            LaunchVerify::Denied { .. } => None,
        }
    }

    pub fn denial_reason(&self) -> Option<&str> {
        match self {
            LaunchVerify::Allowed(_) => None,
            LaunchVerify::Denied { reason } => Some(reason),
        }
    }
}

fn denied(reason: impl Into<String>) -> LaunchVerify {
    LaunchVerify::Denied {
        reason: reason.into(),
    }
}

/// Compare digests ignoring an optional `sha256:` prefix.
fn same_digest(left: &str, right: &str) -> bool {
    normalize_digest(left) == normalize_digest(right)
}

fn normalize_digest(digest: &str) -> &str {
    digest.strip_prefix("sha256:").unwrap_or(digest)
}

/// Open the file and read its bytes through the same handle.
///
/// On Windows the handle is opened with `FILE_SHARE_READ` only, so any writer
/// or deleter is refused until [`VerifiedLaunch`] is dropped. This is what makes
/// the hash check bind to the bytes that are launched rather than to a pathname
/// that can be redirected afterwards.
fn open_and_read(path: &Path) -> std::io::Result<(std::fs::File, Vec<u8>)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 0x0000_0001;
        options.share_mode(FILE_SHARE_READ);
    }
    let mut file = options.open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((file, bytes))
}

/// Verify one artifact before launch.
///
/// `expected_manifest_digest` is the trusted digest of the manifest content
/// (held outside the candidate's write scope). If the manifest does not match,
/// or the artifact is not pinned, or the bytes do not hash to the pinned digest,
/// the result is [`LaunchVerify::Denied`].
pub fn verify_launch(
    manifest: &LaunchManifest,
    expected_manifest_digest: &str,
    artifact_name: &str,
) -> LaunchVerify {
    let observed_manifest = manifest.content_digest();
    if !same_digest(expected_manifest_digest, &observed_manifest) {
        return denied(format!(
            "launch manifest was modified: expected {expected_manifest_digest}, observed sha256:{observed_manifest}"
        ));
    }

    let Some(pin) = manifest.pin(artifact_name) else {
        return denied(format!(
            "artifact {artifact_name:?} is not pinned in release {}",
            manifest.release_id
        ));
    };

    let path = Path::new(&pin.path);
    let (handle, bytes) = match open_and_read(path) {
        Ok(opened) => opened,
        Err(error) => {
            return denied(format!(
                "cannot open {} at {}: {error}",
                artifact_name, pin.path
            ))
        }
    };

    let observed = sha256_hex(&bytes);
    if !same_digest(&pin.digest, &observed) {
        drop(handle);
        return denied(format!(
            "digest mismatch for {} at {}: expected {}, observed sha256:{observed}",
            artifact_name, pin.path, pin.digest
        ));
    }

    LaunchVerify::Allowed(VerifiedLaunch {
        artifact: pin.name.clone(),
        path: path.to_path_buf(),
        digest: format!("sha256:{observed}"),
        handle,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_modified_manifest_is_refused_before_any_read() {
        let manifest = LaunchManifest::new(
            "rel-1",
            vec![ArtifactPin::new(
                "wind-host",
                "C:/nowhere/wind-host.exe",
                "sha256:abc",
            )],
        );
        let verdict = verify_launch(&manifest, "sha256:not-the-manifest", "wind-host");
        assert!(!verdict.is_allowed());
        assert!(verdict
            .denial_reason()
            .unwrap()
            .contains("manifest was modified"));
    }

    #[test]
    fn an_absent_pin_is_refused() {
        let manifest = LaunchManifest::new(
            "rel-1",
            vec![ArtifactPin::new(
                "wind-host",
                "C:/nowhere/wind-host.exe",
                "x",
            )],
        );
        let digest = manifest.content_digest();
        let verdict = verify_launch(&manifest, &digest, "wind-cli");
        assert!(!verdict.is_allowed());
        assert!(verdict.denial_reason().unwrap().contains("not pinned"));
    }
}
