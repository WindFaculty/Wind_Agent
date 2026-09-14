//! G02-01 storage bootstrap evidence: layout creation, reopen, pragmas,
//! foreign keys, concurrent readers, bounded writer and failure-closed roots.

use std::fs;
use std::path::Path;
use std::sync::Arc;
use wind_adapters::persistence::PrincipalRepository;
use wind_kernel::{PrincipalId, Timestamp};
use wind_platform::database::{
    migration, Durability, OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths,
};
use wind_workspace::PrincipalRow;

fn options() -> StorageOptions {
    StorageOptions::default()
}

fn open(root: &Path) -> Result<Storage, StorageError> {
    let paths = StoragePaths::from_workspace(root, ".wind")?;
    Storage::open(paths, options(), OwnerInfo::new("test"))
}

fn principal(id: &str) -> PrincipalRow {
    PrincipalRow {
        principal_id: PrincipalId::new(id).unwrap(),
        kind: "local_user".to_string(),
        display_name: None,
        created_at: Timestamp::from_unix_seconds(0).unwrap(),
    }
}

#[test]
fn t01_storage_root_does_not_exist_is_created() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("nested").join("workspace");
    fs::create_dir_all(&root).unwrap();
    let storage = open(&root).unwrap();
    for path in [
        storage.paths().state_dir(),
        storage.paths().artifacts_dir(),
        storage.paths().snapshots_dir(),
        storage.paths().backups_dir(),
        storage.paths().tmp_dir(),
    ] {
        assert!(path.is_dir(), "{} must exist", path.display());
    }
    assert!(storage.paths().database_path().is_file());
}

#[test]
fn t02_fresh_bootstrap_and_reopen_keep_state() {
    let dir = tempfile::tempdir().unwrap();
    let first = open(dir.path()).unwrap();
    assert_eq!(first.schema_version(), migration::latest_version());
    assert_eq!(
        first.report().pragma.journal_mode.to_ascii_lowercase(),
        "wal"
    );
    assert!(first.report().pragma.foreign_keys);
    assert!(first.report().integrity_check_passed);
    first
        .commit(|tx| PrincipalRepository.upsert(tx, &principal("prn_a")))
        .unwrap();
    first.shutdown();
    drop(first);

    let second = open(dir.path()).unwrap();
    assert!(
        second.report().applied_migrations.is_empty(),
        "reopen must not re-apply migrations"
    );
    let found = second
        .read(|conn| PrincipalRepository.get(conn, &PrincipalId::new("prn_a").unwrap()))
        .unwrap();
    assert!(found.is_some());
}

#[test]
fn t03_foreign_key_violations_are_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open(dir.path()).unwrap();
    let result = storage.commit(|tx| {
        tx.raw()
            .execute(
                "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                 VALUES ('wsp_x', 'prn_missing', 'C:/x', '2026-09-11T00:00:00Z')",
                [],
            )
            .map_err(StorageError::from)?;
        Ok(())
    });
    assert!(matches!(result, Err(StorageError::Constraint(_))));
}

#[test]
fn t04_concurrent_readers_observe_committed_state_only() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open(dir.path()).unwrap());
    storage
        .commit(|tx| PrincipalRepository.upsert(tx, &principal("prn_seed")))
        .unwrap();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let storage = Arc::clone(&storage);
        handles.push(std::thread::spawn(move || {
            for _ in 0..25 {
                let count = storage
                    .read(|conn| {
                        conn.raw()
                            .query_row("SELECT COUNT(*) FROM principals", [], |row| {
                                row.get::<_, i64>(0)
                            })
                            .map_err(StorageError::from)
                    })
                    .unwrap();
                assert!(count >= 1);
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
}

#[test]
fn t05_concurrent_writers_serialize_without_deadlock() {
    let dir = tempfile::tempdir().unwrap();
    let storage = Arc::new(open(dir.path()).unwrap());
    let mut handles = Vec::new();
    for index in 0..12 {
        let storage = Arc::clone(&storage);
        handles.push(std::thread::spawn(move || {
            storage
                .commit(move |tx| {
                    PrincipalRepository.upsert(tx, &principal(&format!("prn_{index:02}")))
                })
                .unwrap();
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }
    let count = storage
        .read(|conn| {
            conn.raw()
                .query_row("SELECT COUNT(*) FROM principals", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(StorageError::from)
        })
        .unwrap();
    assert_eq!(count, 12);
    assert_eq!(storage.writer_committed(), 12);
}

#[test]
fn t06_second_writer_is_busy_then_recovers_after_release() {
    let dir = tempfile::tempdir().unwrap();
    let first = open(dir.path()).unwrap();
    let error = open(dir.path()).unwrap_err();
    assert!(matches!(error, StorageError::Busy(_)));
    drop(first);
    let second = open(dir.path()).unwrap();
    assert_eq!(second.owner().generation, "test");
    let ownership_path = second.paths().ownership_path();
    drop(second);
    let recorded = wind_platform::database::OwnershipLock::read_owner(&ownership_path)
        .expect("owner record is readable after release");
    assert_eq!(recorded.generation, "test");
}

#[test]
fn t07_invalid_root_fails_closed() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("not-a-dir");
    fs::write(&file, b"x").unwrap();
    let paths = StoragePaths::resolve(&file).unwrap_err();
    assert!(matches!(paths, StorageError::RootInvalid(_)));

    // A parent that is a file makes directory creation impossible.
    let nested = file.join(".wind");
    let error = open(&nested).unwrap_err();
    assert!(matches!(
        error,
        StorageError::RootInvalid(_) | StorageError::Io { .. }
    ));
}

#[test]
fn t08_durability_profile_is_applied_explicitly() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let full = Storage::open(
        paths,
        StorageOptions {
            durability: Durability::Full,
            ..StorageOptions::default()
        },
        OwnerInfo::new("full"),
    )
    .unwrap();
    let synchronous: i64 = full
        .read(|conn| {
            conn.raw()
                .query_row("PRAGMA synchronous", [], |row| row.get(0))
                .map_err(StorageError::from)
        })
        .unwrap();
    assert_eq!(synchronous, 2, "FULL synchronous = 2");
}
