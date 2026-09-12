//! Resolved workspace authority and path resolution (G04-02).
//!
//! One execution scope has exactly one workspace authority. Everything the
//! tool pipeline needs (principal, canonical root, filesystem scope, policy
//! profile) is resolved once here and then treated as immutable. A
//! `workspace_id` coming from a model tool call or client is only a lookup
//! key — never authority.

use crate::path::{PathError, PathResolver, ResolvedPath};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use wind_domain::{PrincipalId, Timestamp, WorkspaceId};

/// Canonical filesystem scope of one workspace context.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FilesystemScope {
    /// Canonical roots a read may touch (workspace root plus explicit extras).
    pub read_roots: Vec<PathBuf>,
    /// Canonical roots a mutation may touch (always a subset of read roots).
    pub write_roots: Vec<PathBuf>,
    /// Paths that are never writable, even inside the workspace (`.wind`,
    /// `.git`, credential stores and audit data).
    pub protected_paths: Vec<PathBuf>,
    /// Whether any mutation is allowed at all (read-only profiles).
    pub writable: bool,
}

impl FilesystemScope {
    pub fn workspace_root(root: &Path, writable: bool) -> Self {
        Self {
            read_roots: vec![root.to_path_buf()],
            write_roots: if writable {
                vec![root.to_path_buf()]
            } else {
                Vec::new()
            },
            protected_paths: Vec::new(),
            writable,
        }
    }

    /// Add protected paths (canonical) that writes may never touch.
    pub fn protect(mut self, paths: impl IntoIterator<Item = PathBuf>) -> Self {
        for path in paths {
            if !self.protected_paths.contains(&path) {
                self.protected_paths.push(path);
            }
        }
        self
    }
}

/// Immutable, fully resolved execution scope. After construction the runtime
/// never consults the registry again for this scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedWorkspaceContext {
    pub principal_id: PrincipalId,
    pub workspace_id: WorkspaceId,
    /// Workspace root exactly as registered (display form).
    pub workspace_root: String,
    /// Canonical root (re-verified at resolution time).
    pub canonical_root: PathBuf,
    pub allowed_capabilities: BTreeSet<String>,
    /// Policy profile name applied to this context.
    pub workspace_policy: String,
    pub filesystem_scope: FilesystemScope,
    pub resolution_version: u64,
    pub resolved_at: Timestamp,
}

impl ResolvedWorkspaceContext {
    pub fn path_resolver(&self) -> PathResolver<'_> {
        PathResolver::new(self)
    }

    pub fn allows(&self, capability: &str) -> bool {
        self.allowed_capabilities.contains(capability)
    }

    pub fn resolve_read(&self, input: &str) -> Result<ResolvedPath, PathError> {
        self.path_resolver().resolve_read(input)
    }

    pub fn resolve_write(&self, input: &str) -> Result<ResolvedPath, PathError> {
        self.path_resolver().resolve_write(input)
    }
}

/// Options used when building a context.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkspaceContextOptions {
    /// Capability names granted inside the workspace (e.g. `fs.read`,
    /// `fs.write`, `process.exec`).
    pub capabilities: BTreeSet<String>,
    pub policy_profile: Option<String>,
    /// Extra canonical read roots (e.g. scratch space).
    pub extra_read_roots: Vec<PathBuf>,
    /// Extra canonical root names that must never be written.
    pub protected_paths: Vec<PathBuf>,
    /// Allow workspace mutation at all.
    pub writable: Option<bool>,
}

impl WorkspaceContextOptions {
    pub fn with_capabilities<I: IntoIterator<Item = S>, S: Into<String>>(
        mut self,
        names: I,
    ) -> Self {
        self.capabilities = names.into_iter().map(Into::into).collect();
        self
    }

    pub fn read_only(mut self) -> Self {
        self.writable = Some(false);
        self
    }
}

/// Build a `ResolvedWorkspaceContext` from a registered workspace. The root is
/// re-canonicalized here so a path replaced between registration and use is
/// detected (or degraded to a safe failure).
pub fn resolve_context(
    resolved: &crate::ResolvedWorkspace,
    options: WorkspaceContextOptions,
    resolution_version: u64,
) -> Result<ResolvedWorkspaceContext, PathError> {
    let canonical = std::fs::canonicalize(&resolved.canonical_root).map_err(|error| {
        PathError::Io(format!(
            "workspace root {} is not resolvable: {error}",
            resolved.canonical_root
        ))
    })?;
    if !canonical.is_dir() {
        return Err(PathError::Io(format!(
            "workspace root {} is not a directory",
            canonical.display()
        )));
    }
    if canonical.display().to_string() != resolved.canonical_root {
        // The registered path no longer canonicalizes to itself. This is a
        // material change of authority; refuse rather than silently adopt it.
        return Err(PathError::OutsideScope(format!(
            "workspace root changed on disk: registered {:?}, now {:?}",
            resolved.canonical_root,
            canonical.display().to_string()
        )));
    }

    let writable = options.writable.unwrap_or(true);
    let mut read_roots = vec![canonical.clone()];
    read_roots.extend(options.extra_read_roots.iter().cloned());
    let mut scope = FilesystemScope {
        read_roots,
        write_roots: if writable {
            vec![canonical.clone()]
        } else {
            Vec::new()
        },
        protected_paths: options.protected_paths.clone(),
        writable,
    };
    // The runtime root (`<workspace>/.wind`) and Git metadata are protected by
    // default whenever they exist inside the workspace.
    for candidate in [".wind", ".git"] {
        let path = canonical.join(candidate);
        if !scope.protected_paths.contains(&path) {
            scope.protected_paths.push(path);
        }
    }
    Ok(ResolvedWorkspaceContext {
        principal_id: resolved.principal_id.clone(),
        workspace_id: resolved.workspace_id.clone(),
        workspace_root: resolved.canonical_root.clone(),
        canonical_root: canonical,
        allowed_capabilities: options.capabilities,
        workspace_policy: options
            .policy_profile
            .unwrap_or_else(|| "default".to_string()),
        filesystem_scope: scope,
        resolution_version,
        resolved_at: resolved.resolved_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_contracts::fixtures::DeterministicIds;
    use wind_contracts::SystemClock;
    use wind_storage::{OwnerInfo, Storage, StorageOptions, StoragePaths};

    fn context(root: &Path) -> ResolvedWorkspaceContext {
        let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
        let storage =
            Storage::open(paths, StorageOptions::default(), OwnerInfo::new("test")).unwrap();
        let service = crate::WorkspaceService::new(
            std::sync::Arc::new(storage),
            std::sync::Arc::new(DeterministicIds::new()),
            std::sync::Arc::new(SystemClock),
        );
        let principal = PrincipalId::new("prn_test").unwrap();
        let resolved = service.ensure_workspace(&principal, root).unwrap();
        resolve_context(&resolved, WorkspaceContextOptions::default(), 1).unwrap()
    }

    #[test]
    fn context_protects_runtime_and_git_paths() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".git")).unwrap();
        let context = context(dir.path());
        let canonical = std::fs::canonicalize(dir.path()).unwrap();
        assert!(context
            .filesystem_scope
            .protected_paths
            .contains(&canonical.join(".wind")));
        assert!(context
            .filesystem_scope
            .protected_paths
            .contains(&canonical.join(".git")));
        assert!(context.resolve_read("missing.txt").is_err());
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        assert!(context.resolve_write("src/new.rs").is_ok());
    }
}
