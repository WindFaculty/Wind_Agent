//! Workspace authority (G02-01, ADR-006; Core V2 `core/workspace`, P09).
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

pub use authority::{
    resolve_context, FilesystemScope, ResolvedWorkspaceContext, WorkspaceContextOptions,
};
pub use error::WorkspaceError;
pub use path::{
    hash_file, path_under, sha256_hex, FileIdentity, PathError, PathResolver, ResolvedPath,
};

use std::path::Path;
use std::sync::Arc;
use wind_contracts::{Clock, IdKind, IdSource};
use wind_domain::{PrincipalId, Timestamp, WorkspaceId};
use wind_storage::{
    PrincipalRepository, PrincipalRow, ReadConn, Storage, WorkspaceRepository, WorkspaceRow,
    WriteTx,
};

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
}

impl WorkspaceService {
    pub fn new(storage: Arc<Storage>, ids: Arc<dyn IdSource>, clock: Arc<dyn Clock>) -> Self {
        Self {
            storage,
            ids,
            clock,
        }
    }

    /// Ensure the principal row exists.
    pub fn ensure_principal(&self, principal_id: &PrincipalId) -> Result<(), WorkspaceError> {
        let principal_id = principal_id.clone();
        let now = self.clock.now();
        self.storage.commit(move |tx| {
            PrincipalRepository.upsert(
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
        self.storage
            .commit(move |tx| {
                if let Some(existing) =
                    WorkspaceRepository.find_by_root(&tx.as_read(), &root_key)?
                {
                    if existing.principal_id == principal {
                        return Ok(ResolvedWorkspace {
                            workspace_id: existing.workspace_id,
                            principal_id: existing.principal_id,
                            canonical_root: existing.canonical_root,
                            resolved_at: clock.now(),
                        });
                    }
                    return Err(wind_storage::StorageError::Constraint(format!(
                        "workspace {} at {} belongs to another principal",
                        existing.workspace_id, root_key
                    )));
                }
                let workspace_id = WorkspaceId::new(ids.next_id(IdKind::Workspace))
                    .map_err(|error| wind_storage::StorageError::Invariant(error.to_string()))?;
                let created_at = clock.now();
                let row = WorkspaceRow {
                    workspace_id: workspace_id.clone(),
                    principal_id: principal.clone(),
                    canonical_root: root_key.clone(),
                    created_at,
                    archived_at: None,
                };
                WorkspaceRepository.insert(tx, &row)?;
                Ok(ResolvedWorkspace {
                    workspace_id,
                    principal_id: principal,
                    canonical_root: root_key,
                    resolved_at: created_at,
                })
            })
            .map_err(|error| match error {
                wind_storage::StorageError::Constraint(reason) => WorkspaceError::Conflict(reason),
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
        let row = self
            .storage
            .read(move |conn| WorkspaceRepository.get(conn, &lookup))
            .map_err(WorkspaceError::from)?;
        let Some(row) = row else {
            return Err(WorkspaceError::Storage(
                wind_storage::StorageError::NotFound {
                    kind: "workspace",
                    id: workspace_id.to_string(),
                },
            ));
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
        self.storage
            .read(move |conn| WorkspaceRepository.list(conn, &principal))
            .map_err(WorkspaceError::from)
    }
}

/// Read helper for callers that already hold connection tokens.
pub fn workspace_by_id(
    conn: &ReadConn<'_>,
    id: &WorkspaceId,
) -> Result<Option<WorkspaceRow>, wind_storage::StorageError> {
    WorkspaceRepository.get(conn, id)
}

/// Read helper for callers that already hold a transaction token.
pub fn workspace_by_id_tx(
    tx: &WriteTx<'_>,
    id: &WorkspaceId,
) -> Result<Option<WorkspaceRow>, wind_storage::StorageError> {
    WorkspaceRepository.get(&tx.as_read(), id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_contracts::fixtures::DeterministicIds;
    use wind_contracts::SystemClock;
    use wind_storage::{OwnerInfo, StorageOptions, StoragePaths};

    fn service(root: &Path) -> WorkspaceService {
        let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
        let storage = Arc::new(
            Storage::open(paths, StorageOptions::default(), OwnerInfo::new("test")).unwrap(),
        );
        WorkspaceService::new(
            storage,
            Arc::new(DeterministicIds::new()),
            Arc::new(SystemClock),
        )
    }

    #[test]
    fn workspace_registration_is_idempotent_and_principal_scoped() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let principal = PrincipalId::new("prn_test").unwrap();
        let first = service.ensure_workspace(&principal, dir.path()).unwrap();
        let second = service.ensure_workspace(&principal, dir.path()).unwrap();
        assert_eq!(first.workspace_id, second.workspace_id);

        let other = PrincipalId::new("prn_other").unwrap();
        let error = service.ensure_workspace(&other, dir.path()).unwrap_err();
        assert!(matches!(error, WorkspaceError::Conflict(_)));
    }

    #[test]
    fn unknown_workspace_id_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let service = service(dir.path());
        let principal = PrincipalId::new("prn_test").unwrap();
        let error = service
            .resolve(&principal, &WorkspaceId::new("wsp_missing").unwrap())
            .unwrap_err();
        assert!(matches!(
            error,
            WorkspaceError::Storage(wind_storage::StorageError::NotFound { .. })
        ));
    }
}
