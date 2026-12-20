//! Path resolution and secret-file detection (DES-G3-040, SEC-G3-004).
//!
//! Every path that reaches the file system goes through [`resolve`]. It joins
//! the input with the workspace root, normalises `.`/`..`, rejects alternate
//! data streams and reserved device names, resolves junctions and reparse
//! points to their final path, and refuses anything that leaves the root
//! unless an exact [`OutsideApproval`] is supplied.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Component, Path, PathBuf};

use windagent_protocol::v3::WorkspaceId;

use crate::registry::Workspace;

/// Directories whose `*.sqlite3` files are treated as secret (SEC-G3-004).
///
/// The list is deliberately a constant for M1; the policy layer may extend it
/// when it starts reading configuration.
pub const SECRET_DIRS: &[&str] = &[".ssh", ".aws", ".gnupg", ".config", "secrets"];

/// Error raised while resolving a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    /// The resolved path is outside the workspace root.
    OutsideWorkspace {
        path: String,
    },
    /// The input is malformed: alternate data stream, device name, ...
    Invalid {
        path: String,
        reason: String,
    },
    NotFound {
        path: String,
    },
    Io {
        path: String,
        message: String,
    },
}

impl PathError {
    /// Stable protocol error code for this failure.
    #[must_use]
    pub fn error_code(&self) -> windagent_protocol::v3::ErrorCode {
        match self {
            Self::OutsideWorkspace { .. } => windagent_protocol::v3::ErrorCode::PathOutOfScope,
            Self::Invalid { .. } | Self::Io { .. } => {
                windagent_protocol::v3::ErrorCode::InvalidParams
            }
            Self::NotFound { .. } => windagent_protocol::v3::ErrorCode::NotFound,
        }
    }
}

impl fmt::Display for PathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutsideWorkspace { path } => {
                write!(formatter, "path is outside the workspace: {path}")
            }
            Self::Invalid { path, reason } => write!(formatter, "invalid path {path}: {reason}"),
            Self::NotFound { path } => write!(formatter, "not found: {path}"),
            Self::Io { path, message } => write!(formatter, "{path}: {message}"),
        }
    }
}

impl std::error::Error for PathError {}

impl From<PathError> for crate::WorkspaceError {
    fn from(error: PathError) -> Self {
        match error {
            PathError::OutsideWorkspace { path } => Self::OutsideWorkspace { path },
            PathError::Invalid { path, reason } => {
                Self::InvalidParams(format!("invalid path {path}: {reason}"))
            }
            PathError::NotFound { path } => Self::NotFound(path),
            PathError::Io { path, message } => Self::Internal(format!("{path}: {message}")),
        }
    }
}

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
    pub fn new(path: impl AsRef<Path>) -> Result<Self, PathError> {
        let (canonical, _) = canonicalize_candidate(path.as_ref())?;
        Ok(Self { canonical })
    }

    pub fn canonical_path(&self) -> &Path {
        &self.canonical
    }

    fn matches(&self, path: &Path) -> bool {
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

/// Resolves `input` (relative or absolute) for `workspace`.
pub fn resolve(
    workspace: &Workspace,
    input: &str,
    approval: Option<&OutsideApproval>,
) -> Result<ResolvedPath, PathError> {
    let input = input.trim();
    check_alternate_data_stream(input).map_err(|reason| PathError::Invalid {
        path: input.to_string(),
        reason,
    })?;

    let raw = Path::new(input);
    let candidate = if input.is_empty() || input == "." {
        workspace.root().to_path_buf()
    } else if raw.is_absolute() {
        let absolute = normalize_absolute(raw);
        check_device_names(&absolute)?;
        absolute
    } else {
        let relative = normalize_relative(raw)?;
        check_device_names(&relative)?;
        workspace.root().join(relative)
    };

    let (canonical, _exists) = canonicalize_candidate(&candidate)?;
    let relative = workspace.relative_of(&canonical);
    let outside = relative.is_none();
    if outside {
        let allowed = approval
            .map(|approval| approval.matches(&canonical))
            .unwrap_or(false);
        if !allowed {
            return Err(PathError::OutsideWorkspace {
                path: path_string(&canonical),
            });
        }
    }

    let secret = is_secret_file(&canonical);
    let display = if outside {
        path_string(&canonical)
    } else {
        path_string(relative.as_deref().unwrap_or(Path::new("")))
    };
    Ok(ResolvedPath {
        display,
        relative: relative.unwrap_or_default(),
        absolute: canonical,
        outside,
        secret,
        workspace_id: workspace.id().clone(),
    })
}

/// Normalises a relative path; `..` that escapes the root is refused.
fn normalize_relative(path: &Path) -> Result<PathBuf, PathError> {
    let mut stack: Vec<OsString> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir => {
                return Err(PathError::Invalid {
                    path: path.to_string_lossy().into_owned(),
                    reason: "expected a relative path".to_string(),
                });
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if stack.pop().is_none() {
                    return Err(PathError::OutsideWorkspace {
                        path: path.to_string_lossy().into_owned(),
                    });
                }
            }
            Component::Normal(name) => stack.push(name.to_os_string()),
        }
    }
    Ok(stack.into_iter().collect())
}

/// Lexically normalises an absolute path (`C:\a\..\b` -> `C:\b`).
fn normalize_absolute(path: &Path) -> PathBuf {
    let mut prefix: Option<OsString> = None;
    let mut rooted = false;
    let mut stack: Vec<OsString> = Vec::new();
    for component in path.components() {
        match component {
            Component::Prefix(value) => prefix = Some(value.as_os_str().to_os_string()),
            Component::RootDir => rooted = true,
            Component::CurDir => {}
            Component::ParentDir => {
                stack.pop();
            }
            Component::Normal(name) => stack.push(name.to_os_string()),
        }
    }
    let mut out = PathBuf::new();
    if let Some(prefix) = prefix {
        out.push(prefix);
    }
    if rooted {
        out.push(Component::RootDir.as_os_str());
    }
    for name in stack {
        out.push(name);
    }
    out
}

/// Resolves the existing prefix of `candidate` to its final path and appends
/// the not-yet-existing suffix.
fn canonicalize_candidate(candidate: &Path) -> Result<(PathBuf, bool), PathError> {
    if candidate.exists() {
        return windagent_platform::fs::final_path(candidate)
            .map(|path| (path, true))
            .map_err(|error| PathError::Io {
                path: path_string(candidate),
                message: error.to_string(),
            });
    }
    let mut existing = candidate.to_path_buf();
    let mut tail: Vec<OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name() else {
            return Err(PathError::NotFound {
                path: path_string(candidate),
            });
        };
        tail.push(name.to_os_string());
        let Some(parent) = existing.parent() else {
            return Err(PathError::NotFound {
                path: path_string(candidate),
            });
        };
        existing = parent.to_path_buf();
    }
    let mut resolved =
        windagent_platform::fs::final_path(&existing).map_err(|error| PathError::Io {
            path: path_string(&existing),
            message: error.to_string(),
        })?;
    if !resolved.is_dir() {
        return Err(PathError::Invalid {
            path: path_string(candidate),
            reason: "a parent component is not a directory".to_string(),
        });
    }
    for name in tail.iter().rev() {
        resolved.push(name);
    }
    Ok((resolved, false))
}

fn check_device_names(path: &Path) -> Result<(), PathError> {
    for component in path.components() {
        if let Component::Normal(name) = component {
            let name = name.to_string_lossy();
            if windagent_platform::fs::is_device_name(&name) {
                return Err(PathError::Invalid {
                    path: path_string(path),
                    reason: format!("reserved device name {name}"),
                });
            }
        }
    }
    Ok(())
}

/// Rejects NTFS alternate data streams: a `:` after the drive prefix.
fn check_alternate_data_stream(input: &str) -> Result<(), String> {
    let without_verbatim = input
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| input.strip_prefix(r"\\?\"))
        .unwrap_or(input);
    let bytes = without_verbatim.as_bytes();
    let after_drive = if bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic() {
        &without_verbatim[2..]
    } else {
        without_verbatim
    };
    if after_drive.contains(':') {
        return Err("alternate data streams are not allowed".to_string());
    }
    Ok(())
}

/// Component-wise comparison: case-insensitive on Windows, exact on POSIX.
fn component_eq(left: Component<'_>, right: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        left.as_os_str()
            .to_string_lossy()
            .to_lowercase()
            .eq(&right.as_os_str().to_string_lossy().to_lowercase())
    }
    #[cfg(not(windows))]
    {
        left.as_os_str() == right.as_os_str()
    }
}

/// Case-insensitive equality of two absolute paths.
pub fn paths_equal_ci(left: &Path, right: &Path) -> bool {
    let left: Vec<_> = left.components().collect();
    let right: Vec<_> = right.components().collect();
    left.len() == right.len() && left.iter().zip(&right).all(|(a, b)| component_eq(*a, *b))
}

/// Returns the suffix of `path` below `root`, case-insensitively.
pub fn relative_under(root: &Path, path: &Path) -> Option<PathBuf> {
    let root_components: Vec<_> = root.components().collect();
    let path_components: Vec<_> = path.components().collect();
    if path_components.len() < root_components.len() {
        return None;
    }
    if !root_components
        .iter()
        .zip(&path_components)
        .all(|(a, b)| component_eq(*a, *b))
    {
        return None;
    }
    Some(path_components[root_components.len()..].iter().collect())
}

/// Display form of a path with forward slashes.
pub fn path_string(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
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

/// Validates the parent chain of `target` below `root` without creating
/// anything: a missing suffix is accepted (it will be created at commit time,
/// `mkdir -p` style), but an existing component that is a symlink/reparse
/// point or not a directory is refused, as is a target outside `root`.
pub(crate) fn validate_parent_chain(
    root: &Path,
    target: &Path,
) -> Result<(), crate::WorkspaceError> {
    prepare_parent_chain(root, target, false)
}

/// Like [`validate_parent_chain`], but also creates the missing parent
/// directories one component at a time, re-checking each existing (or just
/// created) component instead of blindly following a raced-in symlink.
pub(crate) fn ensure_parent_dirs(root: &Path, target: &Path) -> Result<(), crate::WorkspaceError> {
    prepare_parent_chain(root, target, true)
}

fn prepare_parent_chain(
    root: &Path,
    target: &Path,
    create: bool,
) -> Result<(), crate::WorkspaceError> {
    let relative =
        relative_under(root, target).ok_or_else(|| crate::WorkspaceError::OutsideWorkspace {
            path: path_string(target),
        })?;
    let Some(parent) = relative.parent() else {
        return Err(crate::WorkspaceError::InvalidParams(format!(
            "path has no parent: {}",
            target.display()
        )));
    };
    let mut current = root.to_path_buf();
    for component in parent.components() {
        let Component::Normal(name) = component else {
            return Err(crate::WorkspaceError::InvalidParams(format!(
                "invalid parent directory in path: {}",
                target.display()
            )));
        };
        current.push(name);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => check_parent_component(&current, &metadata)?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if create {
                    match fs::create_dir(&current) {
                        Ok(()) => {}
                        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                            let metadata = fs::symlink_metadata(&current).map_err(|error| {
                                crate::WorkspaceError::io(
                                    "stat parent directory",
                                    current.clone(),
                                    error,
                                )
                            })?;
                            check_parent_component(&current, &metadata)?;
                        }
                        Err(error) => {
                            return Err(crate::WorkspaceError::io(
                                "create parent directory",
                                current.clone(),
                                error,
                            ));
                        }
                    }
                }
            }
            Err(error) => {
                return Err(crate::WorkspaceError::io(
                    "stat parent directory",
                    current.clone(),
                    error,
                ));
            }
        }
    }
    Ok(())
}

fn check_parent_component(
    path: &Path,
    metadata: &fs::Metadata,
) -> Result<(), crate::WorkspaceError> {
    if metadata.file_type().is_symlink() || windagent_platform::fs::is_reparse_point(path) {
        return Err(crate::WorkspaceError::InvalidParams(format!(
            "parent component is a symlink or reparse point: {}",
            path.display()
        )));
    }
    if !metadata.is_dir() {
        return Err(crate::WorkspaceError::InvalidParams(format!(
            "parent component is not a directory: {}",
            path.display()
        )));
    }
    Ok(())
}

/// Validates a path stored in a ChangeSet or journal: relative, normal, no ADS
/// and no reserved device name.
pub fn validate_relative(path: &Path) -> Result<(), PathError> {
    if path.as_os_str().is_empty() {
        return Err(PathError::Invalid {
            path: String::new(),
            reason: "empty path".to_string(),
        });
    }
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                let text = name.to_string_lossy();
                if text.eq_ignore_ascii_case(".git") {
                    return Err(PathError::Invalid {
                        path: path_string(path),
                        reason: "protected .git path".to_string(),
                    });
                }
                if text.contains(':') {
                    return Err(PathError::Invalid {
                        path: path_string(path),
                        reason: "alternate data streams are not allowed".to_string(),
                    });
                }
                if windagent_platform::fs::is_device_name(&text) {
                    return Err(PathError::Invalid {
                        path: path_string(path),
                        reason: format!("reserved device name {text}"),
                    });
                }
            }
            _ => {
                return Err(PathError::Invalid {
                    path: path_string(path),
                    reason: "path must be relative and normal".to_string(),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_patterns_match_the_security_list() {
        for path in [
            ".env",
            ".env.local",
            "certs/server.pem",
            "keys/id_rsa",
            "keys/id_ed25519.pub",
            "store/credentials.json",
            "secrets.yaml",
            ".npmrc",
            ".pypirc",
            ".git-credentials",
            "vault.kdbx",
            "bundle.pfx",
            "bundle.p12",
            "secrets/app.sqlite3",
            "secrets/app.SQLITE3",
        ] {
            assert!(is_secret_file(Path::new(path)), "{path}");
        }
        for path in [
            "src/main.rs",
            ".envelope",
            "environment.md",
            "monkey.txt",
            "data/app.sqlite",
            "README.md",
        ] {
            assert!(!is_secret_file(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn alternate_data_streams_are_rejected() {
        for path in [
            "file.txt:stream",
            r"C:\work\file.txt:stream",
            r"\\?\C:\work\a:stream",
        ] {
            assert!(check_alternate_data_stream(path).is_err(), "{path}");
        }
        for path in [r"C:\work\file.txt", r"\\server\share\file.txt", "file.txt"] {
            assert!(check_alternate_data_stream(path).is_ok(), "{path}");
        }
    }

    #[test]
    fn relative_normalisation_rejects_parent_escape() {
        assert_eq!(
            normalize_relative(Path::new("a/./b/../c")).unwrap(),
            PathBuf::from("a/c")
        );
        assert!(matches!(
            normalize_relative(Path::new("../x")),
            Err(PathError::OutsideWorkspace { .. })
        ));
        assert!(normalize_relative(Path::new(r"C:\x")).is_err());
    }

    #[test]
    fn relative_comparison_is_case_insensitive() {
        assert_eq!(
            relative_under(Path::new(r"C:\Work"), Path::new(r"c:\work\Src\Main.rs")),
            Some(PathBuf::from("Src").join("Main.rs"))
        );
    }
}
