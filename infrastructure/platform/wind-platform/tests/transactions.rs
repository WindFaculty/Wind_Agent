//! G02-03 transaction evidence: rollback on mutation/event failure, busy
//! handling, transaction timeout surface and reader isolation.

use std::sync::Arc;
use std::time::Duration;
use wind_platform::database::{OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths};

fn open(root: &std::path::Path, busy_timeout_ms: u64) -> Storage {
    let paths = StoragePaths::from_workspace(root, ".wind").unwrap();
    Storage::open(
        paths,
        StorageOptions {
            busy_timeout_ms,
            ..StorageOptions::default()
        },
        OwnerInfo::new("tx-test"),
    )
    .unwrap()
}

#[test]
fn rollback_when_mutation_fails() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open(dir.path(), 1_000);
    let result: Result<(), StorageError> = storage.commit(|tx| {
        tx.raw()
            .execute(
                "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_rollback', 'local_user', '2026-09-11T00:00:00Z')",
                [],
            )
            .map_err(StorageError::from)?;
        Err(StorageError::Invariant("mutation failed".to_string()))
    });
    assert!(result.is_err());
    let count = storage
        .read(|conn| {
            conn.raw()
                .query_row("SELECT COUNT(*) FROM principals", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(StorageError::from)
        })
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(storage.writer_failed(), 1);
}

#[test]
fn rollback_when_event_append_fails() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open(dir.path(), 1_000);
    storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "INSERT INTO principals(principal_id, kind, created_at)
                     VALUES ('prn_p', 'local_user', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                     VALUES ('wsp_e', 'prn_p', 'C:/e', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision, mode,
                                          created_at, updated_at)
                     VALUES ('ses_e', 'prn_p', 'wsp_e', 'CREATED', 0, 'new',
                             '2026-09-11T00:00:00Z', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            // Event insert with a duplicate sequence must fail and roll the
            // whole unit of work back.
            tx.raw()
                .execute(
                    "INSERT INTO events(event_id, session_id, sequence, kind, schema_version,
                                        correlation_id, occurred_at, durability, payload)
                     VALUES ('evt_1', 'ses_e', 1, 'session.created', 1, 'corr_x',
                             '2026-09-11T00:00:00Z', 'durable', '{}')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO events(event_id, session_id, sequence, kind, schema_version,
                                        correlation_id, occurred_at, durability, payload)
                     VALUES ('evt_2', 'ses_e', 1, 'session.created', 1, 'corr_x',
                             '2026-09-11T00:00:00Z', 'durable', '{}')",
                    [],
                )
                .map_err(StorageError::from)?;
            Ok(())
        })
        .unwrap_err();
    let sessions = storage
        .read(|conn| {
            conn.raw()
                .query_row("SELECT COUNT(*) FROM sessions", [], |row| {
                    row.get::<_, i64>(0)
                })
                .map_err(StorageError::from)
        })
        .unwrap();
    assert_eq!(
        sessions, 0,
        "state insert rolled back with the failed event"
    );
}

#[test]
fn external_write_lock_surfaces_busy_not_hang() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open(dir.path(), 25);
    // Hold an exclusive write transaction from a separate connection.
    let blocker = rusqlite::Connection::open(storage.database_path()).unwrap();
    blocker.busy_timeout(Duration::from_millis(0)).unwrap();
    blocker.execute_batch("BEGIN IMMEDIATE").unwrap();

    let started = std::time::Instant::now();
    let result = storage.commit(|tx| {
        tx.raw()
            .execute(
                "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_busy', 'local_user', '2026-09-11T00:00:00Z')",
                [],
            )
            .map_err(StorageError::from)?;
        Ok(())
    });
    assert!(matches!(result, Err(StorageError::DatabaseBusy)));
    assert!(started.elapsed() < Duration::from_secs(5), "must not hang");
    blocker.execute_batch("ROLLBACK").unwrap();
}

#[test]
fn writer_queue_timeout_is_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions {
                busy_timeout_ms: 1_000,
                writer_queue_size: 1,
                enqueue_timeout_ms: 50,
                ..StorageOptions::default()
            },
            OwnerInfo::new("queue-test"),
        )
        .unwrap(),
    );

    // Occupy the writer thread, fill the single queue slot, then verify the
    // next enqueue fails in bounded time instead of blocking forever.
    let blocker = {
        let storage = Arc::clone(&storage);
        std::thread::spawn(move || {
            storage
                .commit(|tx| {
                    std::thread::sleep(Duration::from_millis(300));
                    tx.raw()
                        .execute(
                            "INSERT INTO principals(principal_id, kind, created_at)
                             VALUES ('prn_blocker', 'local_user', '2026-09-11T00:00:00Z')",
                            [],
                        )
                        .map_err(StorageError::from)?;
                    Ok(())
                })
                .unwrap();
        })
    };
    std::thread::sleep(Duration::from_millis(50));

    // Slot one is accepted (and waits in the queue); the next one hits the
    // bound and fails in bounded time.
    let queued = {
        let storage = Arc::clone(&storage);
        std::thread::spawn(move || {
            storage.commit(|tx| {
                tx.raw()
                    .execute(
                        "INSERT INTO principals(principal_id, kind, created_at)
                             VALUES ('prn_queued', 'local_user', '2026-09-11T00:00:00Z')",
                        [],
                    )
                    .map_err(StorageError::from)?;
                Ok(())
            })
        })
    };
    std::thread::sleep(Duration::from_millis(30));
    let started = std::time::Instant::now();
    let overflow = storage.commit(|tx| {
        tx.raw()
            .execute(
                "INSERT INTO principals(principal_id, kind, created_at)
                 VALUES ('prn_overflow', 'local_user', '2026-09-11T00:00:00Z')",
                [],
            )
            .map_err(StorageError::from)?;
        Ok(())
    });
    assert!(
        matches!(overflow, Err(StorageError::WriterUnavailable)),
        "queue overflow must be a bounded error"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    blocker.join().unwrap();
    queued.join().unwrap().unwrap();
}

#[test]
fn read_only_connection_cannot_mutate() {
    let dir = tempfile::tempdir().unwrap();
    let storage = open(dir.path(), 1_000);
    let error = storage
        .read(|conn| {
            conn.raw()
                .execute(
                    "INSERT INTO principals(principal_id, kind, created_at)
                     VALUES ('prn_ro', 'local_user', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)
                .map(|_| ())
        })
        .unwrap_err();
    assert!(matches!(error, StorageError::Database(_)));
}
