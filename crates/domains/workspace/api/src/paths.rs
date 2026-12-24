//! Paths that were checked against a workspace.

use std::path::{Component, Path, PathBuf};

use windagent_disk::paths_equal_ci;
use windagent_types::WorkspaceId;

/// Directories whose `*.sqlite3` files are treated as secret (SEC-G3-004).
///
/// The list is deliberately a constant for M1; the policy layer may extend it
/// when it starts reading configuration.
pub const SECRET_DIRS: &[&str] = &[".ssh", ".aws", ".gnupg", ".config", "secrets"];

/// Approval for one exact canonical path outside the workspace root.
///
/// The caller obtains it from the policy layer after the user agrees. It is
/// bound to the canonical path, so a different path (even with the same prefix)
/// is still refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutsideApproval {
    canonical: PathBuf,
}

impl OutsideApproval {
    /// `canonical` must come from the engine: see [`Workspace::approve_outside`].
    ///
    /// [`Workspace::approve_outside`]: crate::Workspace::approve_outside
    #[must_use]
    pub fn for_canonical(canonical: PathBuf) -> Self {
        Self { canonical }
    }

    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    #[must_use]
    pub fn matches(&self, path: &Path) -> bool {
        paths_equal_ci(&self.canonical, path)
    }
}

/// A path that passed resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    /// Canonical absolute path.
    pub absolute: PathBuf,
    /// Path relative to the workspace root; empty when [`Self::outside`].
    pub relative: PathBuf,
    /// Relative display path with forward slashes (absolute when outside).
    pub display: String,
    /// True when an outside approval was supplied for this exact path.
    pub outside: bool,
    /// True when SEC-G3-004 marks this file secret.
    pub secret: bool,
    /// Workspace this path was resolved against.
    pub workspace_id: WorkspaceId,
}

/// True when SEC-G3-004 marks `path` as a secret file.
pub fn is_secret_file(path: &Path) -> bool {
    let Some(name) = path.file_name() else {
        return false;
    };
    let name = name.to_string_lossy().to_ascii_lowercase();
    if name == ".env"
        || name.starts_with(".env.")
        || name == ".npmrc"
        || name == ".pypirc"
        || name == ".git-credentials"
        || name.starts_with("id_rsa")
        || name.starts_with("id_ed25519")
        || name.starts_with("secrets.")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.ends_with(".pfx")
        || name.ends_with(".p12")
        || name.ends_with(".kdbx")
    {
        return true;
    }
    if name.starts_with("credentials") && name.ends_with(".json") {
        return true;
    }
    if name.ends_with(".sqlite3") {
        return path.components().any(|component| {
            matches!(component, Component::Normal(dir)
                if SECRET_DIRS
                    .iter()
                    .any(|secret| dir.to_string_lossy().eq_ignore_ascii_case(secret)))
        });
    }
    false
}
