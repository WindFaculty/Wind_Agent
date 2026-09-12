//! Canonical path resolution and workspace scope validation (G04-02).
//!
//! Every path a tool touches passes through this resolver: normalize -> join
//! workspace root -> canonicalize -> reparse/symlink inspection -> scope check.
//! String-prefix checks alone are never sufficient on Windows; junctions,
//! symlinks, UNC/device paths, drive-relative paths and alternate data streams
//! are all rejected or resolved before validation.

use crate::authority::ResolvedWorkspaceContext;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use std::path::{Component, Path, PathBuf};

/// Path resolution failure. Every variant maps to a safe failure: no
/// filesystem operation happens after one is returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    AbsoluteOrRooted(String),
    DevicePath(String),
    AlternateDataStream(String),
    ParentTraversal(String),
    OutsideScope(String),
    Protected(String),
    PreconditionChanged(String),
    NotFound(String),
    NotAFile(String),
    Io(String),
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::Empty => write!(f, "path must not be empty"),
            PathError::AbsoluteOrRooted(value) => {
                write!(f, "absolute/rooted paths are not allowed: {value:?}")
            }
            PathError::DevicePath(value) => write!(f, "device paths are not allowed: {value:?}"),
            PathError::AlternateDataStream(value) => {
                write!(f, "alternate data streams are not allowed: {value:?}")
            }
            PathError::ParentTraversal(value) => {
                write!(f, "parent traversal is not allowed: {value:?}")
            }
            PathError::OutsideScope(value) => {
                write!(f, "path escapes the workspace scope: {value}")
            }
            PathError::Protected(value) => write!(f, "path is protected: {value}"),
            PathError::PreconditionChanged(value) => {
                write!(f, "precondition changed: {value}")
            }
            PathError::NotFound(value) => write!(f, "path does not exist: {value}"),
            PathError::NotAFile(value) => write!(f, "path is not a regular file: {value}"),
            PathError::Io(value) => write!(f, "{value}"),
        }
    }
}

impl std::error::Error for PathError {}

/// Portable file identity captured before a mutation so a replaced file can be
/// detected. The content hash (when recorded) is the authoritative guard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileIdentity {
    pub len: u64,
    pub modified_unix_nanos: Option<i128>,
}

impl FileIdentity {
    pub fn of(path: &Path) -> Result<Option<Self>, PathError> {
        match std::fs::metadata(path) {
            Ok(metadata) => Ok(Some(Self {
                len: metadata.len(),
                modified_unix_nanos: metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|duration| duration.as_nanos() as i128),
            })),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(PathError::Io(format!(
                "cannot read identity of {}: {error}",
                path.display()
            ))),
        }
    }
}

/// A validated path bound to the workspace context that authorized it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    pub input: String,
    /// Normalized workspace-relative path (forward slashes).
    pub relative: String,
    /// Canonical absolute path. For a not-yet-existing write target this is
    /// the canonical parent joined with the validated file name.
    pub canonical: PathBuf,
    pub exists: bool,
    pub symlink: bool,
    pub identity: Option<FileIdentity>,
}

impl ResolvedPath {
    pub fn is_dir(&self) -> bool {
        self.canonical.is_dir()
    }
}

/// Path authority for one immutable workspace context.
pub struct PathResolver<'a> {
    context: &'a ResolvedWorkspaceContext,
}

impl<'a> PathResolver<'a> {
    pub fn new(context: &'a ResolvedWorkspaceContext) -> Self {
        Self { context }
    }

    pub fn context(&self) -> &ResolvedWorkspaceContext {
        self.context
    }

    /// Resolve an existing file for reading.
    pub fn resolve_read(&self, input: &str) -> Result<ResolvedPath, PathError> {
        let resolved = self.resolve(input, false)?;
        if !resolved.exists {
            return Err(PathError::NotFound(input.to_string()));
        }
        Ok(resolved)
    }

    /// Resolve a write target. The final component may not exist yet; its
    /// canonical parent must already be inside scope.
    pub fn resolve_write(&self, input: &str) -> Result<ResolvedPath, PathError> {
        if !self.context.filesystem_scope.writable {
            return Err(PathError::OutsideScope(
                "workspace scope is read-only".to_string(),
            ));
        }
        let resolved = self.resolve(input, true)?;
        let canonical = resolved.canonical.clone();
        if let Some(protected) = self.protected_hit(&canonical) {
            return Err(PathError::Protected(protected.display().to_string()));
        }
        if !self.under_any(&canonical, &self.context.filesystem_scope.write_roots) {
            return Err(PathError::OutsideScope(input.to_string()));
        }
        Ok(resolved)
    }

    /// Re-run resolution immediately before a mutation. Detects a path or
    /// junction replaced after the first validation (TOCTOU).
    pub fn revalidate(&self, resolved: &ResolvedPath) -> Result<ResolvedPath, PathError> {
        let fresh = self.resolve(&resolved.relative, true)?;
        if fresh.canonical != resolved.canonical {
            return Err(PathError::OutsideScope(format!(
                "path target changed between validation and execution: {} -> {}",
                resolved.canonical.display(),
                fresh.canonical.display()
            )));
        }
        if let Some(expected) = &resolved.identity {
            if fresh.identity.as_ref() != Some(expected) {
                return Err(PathError::PreconditionChanged(format!(
                    "file identity changed: {}",
                    fresh.canonical.display()
                )));
            }
        }
        Ok(fresh)
    }

    fn resolve(&self, input: &str, allow_missing: bool) -> Result<ResolvedPath, PathError> {
        let trimmed = input.trim();
        if trimmed.is_empty() {
            return Err(PathError::Empty);
        }
        if trimmed.contains('\0') {
            return Err(PathError::DevicePath(input.to_string()));
        }
        // UNC (`\\server`), verbatim/device (`\\?\`, `\\.\`) and rooted paths
        // are rejected before any colon handling.
        if trimmed.starts_with('\\') || trimmed.starts_with('/') {
            return Err(PathError::AbsoluteOrRooted(input.to_string()));
        }
        if trimmed.contains(':') {
            // Drives (`C:`), streams (`file:stream`) and device prefixes are
            // never valid workspace-relative inputs.
            if looks_like_drive(trimmed) {
                return Err(PathError::AbsoluteOrRooted(input.to_string()));
            }
            return Err(PathError::AlternateDataStream(input.to_string()));
        }
        let parsed = Path::new(trimmed);
        if parsed.is_absolute() {
            return Err(PathError::AbsoluteOrRooted(input.to_string()));
        }

        let mut parts: Vec<String> = Vec::new();
        for component in parsed.components() {
            match component {
                Component::Normal(value) => {
                    let text = value.to_string_lossy().to_string();
                    if text.is_empty() {
                        return Err(PathError::Empty);
                    }
                    parts.push(text);
                }
                Component::CurDir => {}
                Component::ParentDir => {
                    return Err(PathError::ParentTraversal(input.to_string()));
                }
                Component::Prefix(_) | Component::RootDir => {
                    return Err(PathError::AbsoluteOrRooted(input.to_string()));
                }
            }
        }
        if parts.is_empty() {
            return Err(PathError::Empty);
        }
        let relative = parts.join("/");
        let candidate = self.context.canonical_root.join(&relative);

        let metadata = std::fs::symlink_metadata(&candidate);
        let (canonical, exists, symlink, identity) = match metadata {
            Ok(metadata) => {
                let symlink = metadata.file_type().is_symlink();
                let canonical = std::fs::canonicalize(&candidate).map_err(|error| {
                    PathError::Io(format!(
                        "cannot canonicalize {}: {error}",
                        candidate.display()
                    ))
                })?;
                let identity = if metadata.is_file() {
                    FileIdentity::of(&canonical)?
                } else {
                    None
                };
                (canonical, true, symlink, identity)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !allow_missing {
                    return Err(PathError::NotFound(input.to_string()));
                }
                let parent = candidate
                    .parent()
                    .ok_or_else(|| PathError::AbsoluteOrRooted(input.to_string()))?;
                let canonical_parent = std::fs::canonicalize(parent).map_err(|parent_error| {
                    PathError::Io(format!(
                        "cannot canonicalize parent of {}: {parent_error}",
                        candidate.display()
                    ))
                })?;
                let name = candidate.file_name().ok_or(PathError::Empty)?;
                (canonical_parent.join(name), false, false, None)
            }
            Err(error) => {
                return Err(PathError::Io(format!(
                    "cannot inspect {}: {error}",
                    candidate.display()
                )))
            }
        };

        if !self.under_any(&canonical, &self.context.filesystem_scope.read_roots) {
            return Err(PathError::OutsideScope(input.to_string()));
        }
        Ok(ResolvedPath {
            input: input.to_string(),
            relative,
            canonical,
            exists,
            symlink,
            identity,
        })
    }

    fn protected_hit(&self, canonical: &Path) -> Option<PathBuf> {
        self.context
            .filesystem_scope
            .protected_paths
            .iter()
            .find(|protected| path_under(protected, canonical))
            .cloned()
    }

    fn under_any(&self, canonical: &Path, roots: &[PathBuf]) -> bool {
        roots.iter().any(|root| path_under(root, canonical))
    }
}

fn looks_like_drive(value: &str) -> bool {
    let bytes: Vec<char> = value.chars().take(2).collect();
    bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == ':'
}

/// Component-wise containment check with case-insensitive comparison on
/// Windows. Canonicalization already produced real (non-symlink) paths.
pub fn path_under(root: &Path, candidate: &Path) -> bool {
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

/// SHA-256 of a file's bytes, or `None` when the file does not exist.
pub fn hash_file(path: &Path) -> Result<Option<String>, PathError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(sha256_hex(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(PathError::Io(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Atomic write: the destination either keeps its old bytes or receives the
/// complete new content. Never leaves a partial file behind under the target
/// name.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), PathError> {
    let parent = path
        .parent()
        .ok_or_else(|| PathError::AbsoluteOrRooted(path.display().to_string()))?;
    std::fs::create_dir_all(parent)
        .map_err(|error| PathError::Io(format!("cannot create {}: {error}", parent.display())))?;
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let unique = format!(
        ".{file_name}.wind-tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default()
    );
    let temp = parent.join(unique);
    std::fs::write(&temp, bytes)
        .map_err(|error| PathError::Io(format!("cannot write {}: {error}", temp.display())))?;
    match std::fs::rename(&temp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(&temp);
            Err(PathError::Io(format!(
                "cannot replace {}: {error}",
                path.display()
            )))
        }
    }
}
