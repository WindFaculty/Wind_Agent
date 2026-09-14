//! P09 workspace registry evidence: canonical-root registration is idempotent
//! and principal-scoped; unknown IDs are NOT_FOUND. Moved from the workspace
//! capability unit tests at P13 so the capability stays free of the SQLite
//! adapter.

use std::sync::Arc;

use wind_adapters::persistence::SqliteWorkspaceStore;
use wind_fixtures::DeterministicIds;
use wind_kernel::{PrincipalId, SystemClock, WorkspaceId};
use wind_platform::database::{OwnerInfo, Storage, StorageOptions, StoragePaths};
use wind_workspace::{WorkspaceError, WorkspaceService};

fn service(root: &std::path::Path) -> WorkspaceService {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    let storage =
        Arc::new(Storage::open(paths, StorageOptions::default(), OwnerInfo::new("test")).unwrap());
    WorkspaceService::new(
        storage,
        Arc::new(DeterministicIds::new()),
        Arc::new(SystemClock),
        Arc::new(SqliteWorkspaceStore),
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
        WorkspaceError::Storage(wind_platform::database::StorageError::NotFound { .. })
    ));
}
