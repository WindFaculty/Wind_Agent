//! G02-08 artifact evidence: atomic finalize, hash verification, active
//! finalize protection and orphan reconciliation.

use std::sync::Arc;
use std::time::Duration;
use wind_adapters::filesystem::{ArtifactStore, WriteRequest};
use wind_adapters::messaging::EventStore;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{CorrelationId, SessionId};
use wind_platform::database::{OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths};
use wind_platform::messaging::EventBus;

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<Storage>,
    store: ArtifactStore,
    session: SessionId,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    events: EventStore,
}

fn fixture(grace: Duration) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("artifact-test"),
        )
        .unwrap(),
    );
    let session = SessionId::new("ses_artifacts").unwrap();
    storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "INSERT INTO principals(principal_id, kind, created_at)
                     VALUES ('prn_a', 'local_user', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                     VALUES ('wsp_a', 'prn_a', 'C:/a', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision,
                                          mode, created_at, updated_at)
                     VALUES ('ses_artifacts', 'prn_a', 'wsp_a', 'ACTIVE', 1, 'new',
                             '2026-09-11T00:00:00Z', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            Ok(())
        })
        .unwrap();
    let ids = Arc::new(DeterministicIds::new());
    let clock = Arc::new(FakeClock::at_epoch());
    let events = EventStore::new(
        Arc::clone(&storage),
        Arc::clone(&ids) as Arc<dyn IdSource>,
        Arc::clone(&clock) as Arc<dyn Clock>,
    );
    let store = ArtifactStore::new(
        Arc::clone(&storage),
        ids.clone() as Arc<dyn IdSource>,
        clock.clone() as Arc<dyn Clock>,
        events.clone(),
        Arc::new(EventBus::new()),
        grace,
    );
    Fixture {
        _dir: dir,
        storage,
        store,
        session,
        ids: ids as Arc<dyn IdSource>,
        clock: clock as Arc<dyn Clock>,
        events,
    }
}

/// WA01 B07: a store whose free-space probe is deterministic.
fn store_with_probe(fixture: &Fixture, available: Option<u64>) -> ArtifactStore {
    struct Fixed(Option<u64>);
    impl wind_platform::filesystem::SpaceProbe for Fixed {
        fn available_bytes(&self, _path: &std::path::Path) -> Option<u64> {
            self.0
        }
    }
    ArtifactStore::new(
        Arc::clone(&fixture.storage),
        Arc::clone(&fixture.ids),
        Arc::clone(&fixture.clock),
        fixture.events.clone(),
        Arc::new(EventBus::new()),
        Duration::ZERO,
    )
    .with_space_probe(Arc::new(Fixed(available)))
    .with_min_free_bytes(64 * 1024 * 1024)
}

fn write_to(
    fixture: &Fixture,
    store: &ArtifactStore,
    bytes: &[u8],
) -> Result<wind_adapters::filesystem::ArtifactView, wind_adapters::filesystem::ArtifactError> {
    store.write(WriteRequest {
        session_id: fixture.session.clone(),
        turn_id: None,
        kind: "test".to_string(),
        mime_type: Some("application/octet-stream".to_string()),
        provenance: None,
        correlation_id: CorrelationId::new("corr_artifacts").unwrap(),
        bytes: bytes.to_vec(),
    })
}

fn write(fixture: &Fixture, bytes: &[u8]) -> wind_adapters::filesystem::ArtifactView {
    fixture
        .store
        .write(WriteRequest {
            session_id: fixture.session.clone(),
            turn_id: None,
            kind: "test".to_string(),
            mime_type: Some("application/octet-stream".to_string()),
            provenance: None,
            correlation_id: CorrelationId::new("corr_artifacts").unwrap(),
            bytes: bytes.to_vec(),
        })
        .unwrap()
}

#[test]
fn normal_write_finalizes_with_verified_hash() {
    let fixture = fixture(Duration::from_secs(300));
    let bytes = b"artifact contents";
    let view = write(&fixture, bytes);
    assert_eq!(view.size, bytes.len() as u64);
    assert_eq!(
        view.content_hash,
        wind_platform::database::sha256_hex(bytes)
    );
    assert_eq!(view.status, "FINALIZED");

    let inspection = fixture.store.inspect(&view.artifact_id).unwrap();
    assert!(inspection.is_healthy());
    assert!(!fixture
        .storage
        .paths()
        .tmp_dir()
        .join(format!("{}.tmp.inflight", view.artifact_id.as_str()))
        .exists());
}

#[test]
fn corrupted_content_is_an_integrity_error() {
    let fixture = fixture(Duration::from_secs(300));
    let view = write(&fixture, b"original");
    let path = fixture
        .storage
        .paths()
        .runtime_root()
        .join(&view.storage_key);
    std::fs::write(&path, b"tampered!").unwrap();

    let inspection = fixture.store.inspect(&view.artifact_id).unwrap();
    assert!(!inspection.hash_ok);
    let scan = fixture.store.scan_orphans().unwrap();
    assert!(scan.hash_mismatches.contains(&view.storage_key));
}

#[test]
fn missing_file_for_metadata_is_not_reported_healthy() {
    let fixture = fixture(Duration::from_secs(300));
    let view = write(&fixture, b"gone soon");
    std::fs::remove_file(
        fixture
            .storage
            .paths()
            .runtime_root()
            .join(&view.storage_key),
    )
    .unwrap();
    let inspection = fixture.store.inspect(&view.artifact_id).unwrap();
    assert!(!inspection.is_healthy());
    let scan = fixture.store.scan_orphans().unwrap();
    assert!(scan.metadata_unresolved.contains(&view.storage_key));
}

#[test]
fn scanner_protects_an_active_finalize() {
    let fixture = fixture(Duration::ZERO);
    // A temp file whose inflight marker belongs to this live process.
    let artifact_id = "art_live_finalize";
    let tmp = fixture
        .storage
        .paths()
        .tmp_dir()
        .join(format!("{artifact_id}.tmp"));
    std::fs::write(&tmp, b"in progress").unwrap();
    std::fs::write(
        fixture
            .storage
            .paths()
            .tmp_dir()
            .join(format!("{artifact_id}.tmp.inflight")),
        format!("pid={} started=1", std::process::id()),
    )
    .unwrap();

    let scan = fixture.store.scan_orphans().unwrap();
    assert!(tmp.exists(), "active finalize must not be deleted");
    assert!(scan
        .protected
        .iter()
        .any(|path| path.ends_with(&format!("{artifact_id}.tmp"))));
}

#[test]
fn dead_owner_temp_is_cleaned_and_ledgered() {
    let fixture = fixture(Duration::ZERO);
    let tmp = fixture.storage.paths().tmp_dir().join("art_dead.tmp");
    std::fs::write(&tmp, b"leftover").unwrap();
    std::fs::write(
        fixture
            .storage
            .paths()
            .tmp_dir()
            .join("art_dead.tmp.inflight"),
        b"pid=999999 started=1",
    )
    .unwrap();

    let scan = fixture.store.scan_orphans().unwrap();
    assert!(scan
        .temp_removed
        .iter()
        .any(|path| path.ends_with("art_dead.tmp")));
    assert!(!tmp.exists());
    let ledger = fixture
        .storage
        .read(|conn| wind_adapters::persistence::ArtifactOrphanRepository.list(conn))
        .unwrap();
    let row = ledger
        .iter()
        .find(|row| row.rel_path.ends_with("art_dead.tmp"))
        .expect("orphan recorded");
    assert!(row.resolved_at.is_some());
}

/// WA01 B07: the admission floor rejects the write before any temp file or
/// metadata exists — no partial state, typed finite reason.
#[test]
fn full_volume_is_rejected_without_partial_state() {
    let fixture = fixture(Duration::ZERO);
    let store = store_with_probe(&fixture, Some(1024));
    let error = write_to(&fixture, &store, b"a payload larger than the floor").unwrap_err();
    assert!(
        error.is_insufficient_space(),
        "expected the typed out-of-space failure: {error}"
    );
    assert!(
        error.to_string().contains("insufficient disk space"),
        "the reason must be finite and explicit: {error}"
    );

    let count: i64 = fixture
        .storage
        .read(|conn| {
            conn.raw()
                .query_row("SELECT COUNT(*) FROM artifacts", [], |row| row.get(0))
                .map_err(StorageError::from)
        })
        .unwrap();
    assert_eq!(count, 0, "no artifact row may exist after a rejected write");
    let leftovers = std::fs::read_dir(fixture.storage.paths().tmp_dir())
        .unwrap()
        .count();
    assert_eq!(leftovers, 0, "no temp file may survive a rejected write");
}

/// A volume that cannot be measured is not treated as full (the write may
/// still succeed; a real short write is mapped by the store).
#[test]
fn unmeasurable_volume_is_not_treated_as_full() {
    let fixture = fixture(Duration::ZERO);
    let store = store_with_probe(&fixture, None);
    let view = write_to(&fixture, &store, b"still writable").expect("write succeeds");
    assert!(fixture.store.inspect(&view.artifact_id).is_ok());
}
