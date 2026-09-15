//! Workspace discovery for the product CLI (P24).
//!
//! `wind` must be runnable from any directory inside a repository without the
//! user knowing the internal layout. The resolver follows the frozen order
//! (`wind_agent_v4.md`, PHASE 3):
//!
//! 1. explicit `--workspace <path>` — always wins over auto detection;
//! 2. the current working directory when it already carries `.wind` or `.git`;
//! 3. the nearest ancestor Git root (walk up parents);
//! 4. fallback to the current working directory.
//!
//! Paths are canonicalized when they exist and Windows verbatim (`\\?\`) UNC
//! prefixes are stripped so downstream joins and comparisons stay consistent.

use std::path::{Path, PathBuf};

/// Runtime directory marker created under a workspace root.
pub const RUNTIME_DIR: &str = ".wind";
/// Git repository marker used to detect a repository root.
pub const GIT_DIR: &str = ".git";

/// Resolve the workspace root following the P24 discovery order.
///
/// An explicit `--workspace` value is used directly and always overrides
/// auto detection, even when the process runs inside another repository.
pub fn resolve_workspace_root(explicit: Option<PathBuf>) -> PathBuf {
    if let Some(explicit) = explicit {
        return normalize(explicit);
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    discover_from(&cwd)
}

/// Discover the workspace root starting from `start` (normally the CWD).
pub fn discover_from(start: &Path) -> PathBuf {
    let start = normalize(start.to_path_buf());
    if has_marker(&start) {
        return start;
    }
    if let Some(root) = git_root(&start) {
        return root;
    }
    start
}

fn has_marker(dir: &Path) -> bool {
    dir.join(RUNTIME_DIR).exists() || dir.join(GIT_DIR).exists()
}

fn git_root(start: &Path) -> Option<PathBuf> {
    let mut current: Option<&Path> = Some(start);
    while let Some(dir) = current {
        if dir.join(GIT_DIR).exists() {
            return Some(normalize(dir.to_path_buf()));
        }
        current = dir.parent();
    }
    None
}

/// Canonicalize when the path exists; otherwise keep it as-is. Verbose Windows
/// prefixes are stripped after canonicalization to avoid UNC surprises.
fn normalize(path: PathBuf) -> PathBuf {
    match std::fs::canonicalize(&path) {
        Ok(canonical) => strip_verbatim(canonical),
        Err(_) => strip_verbatim(path),
    }
}

#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{stripped}"));
    }
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        return PathBuf::from(stripped);
    }
    path
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_workspace_overrides_discovery() {
        let dir = tempfile::tempdir().unwrap();
        let explicit = dir.path().join("explicit");
        std::fs::create_dir_all(&explicit).unwrap();
        let resolved = resolve_workspace_root(Some(explicit.clone()));
        assert_eq!(resolved, normalize(explicit));
    }

    #[test]
    fn current_directory_with_marker_is_used() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(GIT_DIR)).unwrap();
        assert_eq!(
            discover_from(dir.path()),
            normalize(dir.path().to_path_buf())
        );
    }

    #[test]
    fn missing_markers_fall_back_to_start() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            discover_from(dir.path()),
            normalize(dir.path().to_path_buf())
        );
    }
}
