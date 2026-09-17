//! Workspace authority (G02-01, ADR-006; Core V2 `capabilities/workspace`, P09).
//!
//! * The local principal is derived from the host, never from a request body.
//! * A workspace is registered under its *canonical* root, so junctions and
//!   `..` cannot forge identity. Callers pass IDs around afterwards; authority
//!   is always re-read from the registry.
//! * Storage root resolution is the caller's job and always happens after the
//!   workspace is resolved — a random `cwd` never becomes authority.
//! * This crate owns `Workspace`, `PathAuthority` and `WorkspaceContext`
//!   semantics only. Handle-relative reads/writes and atomic replacement moved
//!   to `wind_platform::filesystem` at P09; the tool pipeline calls them with
//!   a root that this crate already validated.

pub mod authority;
pub mod error;
pub mod path;
pub mod ports;
pub mod resources;
pub mod rows;
pub mod worktrees;

pub use authority::{
    resolve_context, FilesystemScope, ResolvedWorkspaceContext, WorkspaceContextOptions,
};
pub use error::WorkspaceError;
pub use path::{
    hash_file, path_under, sha256_hex, FileIdentity, PathError, PathResolver, ResolvedPath,
};
pub use ports::WorkspaceStore;
pub use resources::{
    canonicalize, AdmissionError, CapacityLedger, LeaseGrant, LeaseHoldState, LeaseRequest,
    ResourceArbiter, ResourceConflict, ResourceError, ResourceKey, ResourceKind, ResourceLease,
    ResourceScope,
};
pub use rows::{PrincipalRow, WorkspaceRow};
pub use worktrees::{
    integrate, IntegrationDecision, IntegrationInput, IntegrationRejection, MergeConflict,
    WorktreePlan,
};

use std::path::Path;
use std::sync::Arc;
use wind_kernel::{Clock, IdKind, IdSource};
use wind_kernel::{PrincipalId, Timestamp, WorkspaceId};
use wind_platform::database::{Storage, StorageError};

/// Principal kind persisted for locally resolved users.
pub const LOCAL_PRINCIPAL_KIND: &str = "local_user";
/// Fallback principal when the host exposes no usable username.
pub const FALLBACK_PRINCIPAL_ID: &str = "prn_local";

/// Derive a stable, canonical local principal ID from the host identity.
pub fn local_principal_id() -> PrincipalId {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "local".to_string());
    let sanitized: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let candidate = format!("prn_{sanitized}");
    PrincipalId::new(candidate).unwrap_or_else(|_| {
        PrincipalId::new(FALLBACK_PRINCIPAL_ID).expect("fallback principal id is canonical")
    })
}

/// A workspace resolved to canonical authority fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorkspace {
    pub workspace_id: WorkspaceId,
    pub principal_id: PrincipalId,
    pub canonical_root: String,
    pub resolved_at: Timestamp,
}

/// Registry service for principals and workspaces.
#[derive(Clone)]
pub struct WorkspaceService {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    store: Arc<dyn WorkspaceStore>,
}

impl WorkspaceService {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        store: Arc<dyn WorkspaceStore>,
    ) -> Self {
        Self {
            storage,
            ids,
            clock,
            store,
        }
    }

    /// Ensure the principal row exists.
    pub fn ensure_principal(&self, principal_id: &PrincipalId) -> Result<(), WorkspaceError> {
        let principal_id = principal_id.clone();
        let now = self.clock.now();
        let store = Arc::clone(&self.store);
        self.storage.commit(move |tx| {
            store.upsert_principal(
                tx,
                &PrincipalRow {
                    principal_id,
                    kind: LOCAL_PRINCIPAL_KIND.to_string(),
                    display_name: None,
                    created_at: now,
                },
            )
        })?;
        Ok(())
    }

    /// Register or resolve the workspace for a canonical root path.
    ///
    /// The path is canonicalized before it ever reaches the database. An
    /// existing registration under the same root is returned only when it
    /// belongs to the same principal.
    pub fn ensure_workspace(
        &self,
        principal_id: &PrincipalId,
        root: &Path,
    ) -> Result<ResolvedWorkspace, WorkspaceError> {
        let canonical = std::fs::canonicalize(root).map_err(|error| {
            WorkspaceError::InvalidRoot(format!("{} ({error})", root.display()))
        })?;
        if !canonical.is_dir() {
            return Err(WorkspaceError::InvalidRoot(format!(
                "{} is not a directory",
                canonical.display()
            )));
        }
        let canonical_root = canonical
            .to_str()
            .ok_or_else(|| {
                WorkspaceError::InvalidRoot("canonical root is not valid UTF-8".to_string())
            })?
            .to_string();

        self.ensure_principal(principal_id)?;

        let principal = principal_id.clone();
        let root_key = canonical_root.clone();
        let ids = Arc::clone(&self.ids);
        let clock = Arc::clone(&self.clock);
        let store = Arc::clone(&self.store);
        self.storage
            .commit(move |tx| {
                if let Some(existing) = store.find_workspace_by_root(&tx.as_read(), &root_key)? {
                    if existing.principal_id == principal {
                        return Ok(ResolvedWorkspace {
                            workspace_id: existing.workspace_id,
                            principal_id: existing.principal_id,
                            canonical_root: existing.canonical_root,
                            resolved_at: clock.now(),
                        });
                    }
                    return Err(StorageError::Constraint(format!(
                        "workspace {} at {} belongs to another principal",
                        existing.workspace_id, root_key
                    )));
                }
                let workspace_id = WorkspaceId::new(ids.next_id(IdKind::Workspace))
                    .map_err(|error| StorageError::Invariant(error.to_string()))?;
                let created_at = clock.now();
                let row = WorkspaceRow {
                    workspace_id: workspace_id.clone(),
                    principal_id: principal.clone(),
                    canonical_root: root_key.clone(),
                    created_at,
                    archived_at: None,
                };
                store.insert_workspace(tx, &row)?;
                Ok(ResolvedWorkspace {
                    workspace_id,
                    principal_id: principal,
                    canonical_root: root_key,
                    resolved_at: created_at,
                })
            })
            .map_err(|error| match error {
                StorageError::Constraint(reason) => WorkspaceError::Conflict(reason),
                other => WorkspaceError::Storage(other),
            })
    }

    /// Resolve an existing workspace by ID, verifying principal ownership.
    pub fn resolve(
        &self,
        principal_id: &PrincipalId,
        workspace_id: &WorkspaceId,
    ) -> Result<ResolvedWorkspace, WorkspaceError> {
        let lookup = workspace_id.clone();
        let store = Arc::clone(&self.store);
        let row = self
            .storage
            .read(move |conn| store.get_workspace(conn, &lookup))
            .map_err(WorkspaceError::from)?;
        let Some(row) = row else {
            return Err(WorkspaceError::Storage(StorageError::NotFound {
                kind: "workspace",
                id: workspace_id.to_string(),
            }));
        };
        if row.principal_id != *principal_id {
            return Err(WorkspaceError::Conflict(format!(
                "workspace {} belongs to another principal",
                row.workspace_id
            )));
        }
        Ok(ResolvedWorkspace {
            workspace_id: row.workspace_id,
            principal_id: row.principal_id,
            canonical_root: row.canonical_root,
            resolved_at: self.clock.now(),
        })
    }

    pub fn list_workspaces(
        &self,
        principal_id: &PrincipalId,
    ) -> Result<Vec<WorkspaceRow>, WorkspaceError> {
        let principal = principal_id.clone();
        let store = Arc::clone(&self.store);
        self.storage
            .read(move |conn| store.list_workspaces(conn, &principal))
            .map_err(WorkspaceError::from)
    }
}
