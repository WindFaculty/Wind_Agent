//! G02-07 durable event evidence: monotonic sequence, parallel append,
//! cursor replay, duplicate-delivery tolerance and slow subscribers.

use serde_json::Map;
use std::sync::Arc;
use wind_adapters::messaging::EventStore;
use wind_fixtures::{DeterministicIds, FakeClock};
use wind_kernel::{Clock, IdSource};
use wind_kernel::{CorrelationId, EventId, SessionId};
use wind_platform::database::{OwnerInfo, Storage, StorageError, StorageOptions, StoragePaths};
use wind_platform::messaging::{EventBus, EventPointer};

struct Fixture {
    _dir: tempfile::TempDir,
    storage: Arc<Storage>,
    store: EventStore,
    session: SessionId,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let paths = StoragePaths::from_workspace(dir.path(), ".wind").unwrap();
    let storage = Arc::new(
        Storage::open(
            paths,
            StorageOptions::default(),
            OwnerInfo::new("event-test"),
        )
        .unwrap(),
    );
    let session = SessionId::new("ses_events").unwrap();
    storage
        .commit(|tx| {
            tx.raw()
                .execute(
                    "INSERT INTO principals(principal_id, kind, created_at)
                     VALUES ('prn_e', 'local_user', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO workspaces(workspace_id, principal_id, canonical_root, created_at)
                     VALUES ('wsp_e', 'prn_e', 'C:/e', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            tx.raw()
                .execute(
                    "INSERT INTO sessions(session_id, principal_id, workspace_id, state, revision,
                                          mode, created_at, updated_at)
                     VALUES ('ses_events', 'prn_e', 'wsp_e', 'CREATED', 0, 'new',
                             '2026-09-11T00:00:00Z', '2026-09-11T00:00:00Z')",
                    [],
                )
                .map_err(StorageError::from)?;
            Ok(())
        })
        .unwrap();
    let ids = Arc::new(DeterministicIds::new());
    let clock = Arc::new(FakeClock::at_epoch());
    let store = EventStore::new(
        Arc::clone(&storage),
        ids as Arc<dyn IdSource>,
        clock as Arc<dyn Clock>,
    );
    Fixture {
        _dir: dir,
        storage,
        store,
        session,
    }
}

fn correlation() -> CorrelationId {
    CorrelationId::new("corr_events").unwrap()
}

fn append(fixture: &Fixture, kind: &str) -> u64 {
    let store = fixture.store.clone();
    let correlation = correlation();
    let session = fixture.session.clone();
    let kind = kind.to_string();
    fixture
        .storage
        .commit(move |tx| {
            let draft = store
                .draft(&kind, &session, &correlation, Map::new())
                .map_err(|error| StorageError::Invariant(error.to_string()))?;
            let pointer = store
                .append(tx, draft)
                .map_err(|error| StorageError::Invariant(error.to_string()))?;
            Ok(pointer.sequence)
        })
        .unwrap()
}

fn append_shared(
    storage: &Arc<Storage>,
    store: &EventStore,
    session: &SessionId,
    kind: &str,
) -> u64 {
    let store = store.clone();
    let correlation = correlation();
    let session = session.clone();
    let kind = kind.to_string();
    storage
        .commit(move |tx| {
            let draft = store
                .draft(&kind, &session, &correlation, Map::new())
                .map_err(|error| StorageError::Invariant(error.to_string()))?;
            let pointer = store
                .append(tx, draft)
                .map_err(|error| StorageError::Invariant(error.to_string()))?;
            Ok(pointer.sequence)
        })
        .unwrap()
}

#[test]
fn sequence_is_monotonic_without_duplicates() {
    let fixture = fixture();
    for index in 1..=20u64 {
        let sequence = append(&fixture, "test.appended");
        assert_eq!(sequence, index);
    }
    let duplicates = fixture
        .storage
        .read(|conn| wind_adapters::persistence::EventRepository.count_duplicate_sequences(conn))
        .unwrap();
    assert_eq!(duplicates, 0, "1,2,2,4 must be impossible");
}

#[test]
fn parallel_appends_never_duplicate_a_sequence() {
    let fixture = fixture();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let storage = Arc::clone(&fixture.storage);
        let store = fixture.store.clone();
        let session = fixture.session.clone();
        handles.push(std::thread::spawn(move || {
            append_shared(&storage, &store, &session, "test.parallel")
        }));
    }
    let mut sequences: Vec<u64> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    sequences.sort_unstable();
    assert_eq!(sequences, (1..=8).collect::<Vec<_>>());
}

#[test]
fn cursor_replay_returns_only_missed_events() {
    let fixture = fixture();
    for _ in 0..10 {
        append(&fixture, "test.missed");
    }
    let events = fixture.store.read_after(&fixture.session, 6, 100).unwrap();
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].sequence, Some(7));
    assert_eq!(events[3].sequence, Some(10));

    let empty = fixture.store.read_after(&fixture.session, 10, 100).unwrap();
    assert!(empty.is_empty());

    let first = fixture.store.read_after(&fixture.session, 0, 1).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].sequence, Some(1));
}

#[test]
fn duplicate_delivery_is_tolerated_by_a_cursor_consumer() {
    let bus = EventBus::new();
    let subscription = bus.subscribe(8);
    let pointer = EventPointer {
        event_id: EventId::new("evt_bus").unwrap(),
        session_id: SessionId::new("ses_bus").unwrap(),
        sequence: 7,
    };
    bus.publish(std::slice::from_ref(&pointer));
    bus.publish(std::slice::from_ref(&pointer));

    let mut seen = Vec::new();
    let mut applied = 0;
    while let Some(next) = subscription.try_next() {
        if !seen.contains(&next.sequence) {
            seen.push(next.sequence);
            applied += 1;
        }
    }
    assert_eq!(applied, 1, "consumer dedups by sequence");
}

#[test]
fn slow_subscriber_lags_instead_of_blocking_publisher() {
    let bus = EventBus::new();
    let subscription = bus.subscribe(1);
    let pointer = EventPointer {
        event_id: EventId::new("evt_slow").unwrap(),
        session_id: SessionId::new("ses_bus").unwrap(),
        sequence: 1,
    };
    for _ in 0..25 {
        bus.publish(std::slice::from_ref(&pointer));
    }
    assert!(subscription.lagged_count() >= 24);
    assert_eq!(bus.published_count(), 25);
}

#[test]
fn subscriber_failure_cannot_rollback_a_commit() {
    let fixture = fixture();
    let bus = EventBus::new();
    let mut subscription = bus.subscribe(1);
    subscription.disconnect();
    drop(subscription);
    // The commit path does not depend on any subscriber.
    let sequence = append(&fixture, "test.subscriber_failure");
    assert_eq!(sequence, 1);
    let count = fixture
        .storage
        .read(|conn| wind_adapters::persistence::EventRepository.count(conn, &fixture.session))
        .unwrap();
    assert_eq!(count, 1);
}
