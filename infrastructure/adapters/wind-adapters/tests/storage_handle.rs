//! Storage handle tests moved from the former `wind-storage` library root
//! (P10 bridge): open/reopen, single-writer ownership and foreign keys.

use wind_adapters::persistence::{PrincipalRepository, SessionRepository};
use wind_kernel::{PrincipalId, SessionId, Timestamp, WorkspaceId};
use wind_platform::database::{
    OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths, DEFAULT_RUNTIME_DIR,
};
use wind_session::domain::rows::SessionRow;
use wind_session::{SessionMode, SessionState};
use wind_workspace::PrincipalRow;

fn open(root: &std::path::Path) -> Storage {
    let paths = StoragePaths::from_workspace(root, DEFAULT_RUNTIME_DIR).unwrap();
    Storage::open(
        paths,
        StorageOptions::default(),
        OwnerInfo::new("test-generation"),
    )
    .unwrap()
}

#[test]
fn open_bootstraps_and_reopens_without_data_loss() {
    let dir = tempfile::tempdir().unwrap();
    let first = open(dir.path());
    assert_eq!(
        first.schema_version(),
        wind_platform::database::migration::latest_version()
    );
    first
        .commit(|tx| {
            PrincipalRepository.upsert(
                tx,
                &PrincipalRow {
                    principal_id: PrincipalId::new("prn_a").unwrap(),
                    kind: "local_user".to_string(),
                    display_name: None,
                    created_at: Timestamp::from_unix_seconds(0).unwrap(),
                },
            )
        })
        .unwrap();
    first.shutdown();
    drop(first);

    let second = open(dir.path());
    let count = second
        .read(|conn| {
            let row = PrincipalRepository.get(conn, &PrincipalId::new("prn_a").unwrap())?;
            Ok(row.is_some())
        })
        .unwrap();
    assert!(count);
    assert!(second.report().applied_migrations.is_empty());
}

#[test]
fn second_writer_is_busy() {
    let dir = tempfile::tempdir().unwrap();
    let first = open(dir.path());
    let paths = StoragePaths::from_workspace(dir.path(), DEFAULT_RUNTIME_DIR).unwrap();
    let second = Storage::open(paths, StorageOptions::default(), OwnerInfo::new("second"));
    assert!(matches!(second, Err(StorageError::Busy(_))));
    drop(first);
}

#[test]
fn foreign_key_violation_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open(dir.path());
    let result = storage.commit(|tx| {
        SessionRepository.insert(
            tx,
            &SessionRow {
                session_id: SessionId::new("ses_orphan").unwrap(),
                principal_id: PrincipalId::new("prn_missing").unwrap(),
                workspace_id: WorkspaceId::new("wsp_missing").unwrap(),
                state: SessionState::Created,
                revision: 0,
                mode: SessionMode::New,
                forked_from_session_id: None,
                archived_at: None,
                created_at: Timestamp::from_unix_seconds(0).unwrap(),
                updated_at: Timestamp::from_unix_seconds(0).unwrap(),
            },
        )
    });
    assert!(matches!(result, Err(StorageError::Constraint(_))));
}
