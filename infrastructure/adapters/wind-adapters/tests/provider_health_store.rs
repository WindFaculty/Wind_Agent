//! P37 shared provider-health store: two opens of the same SQLite file model
//! two Wind workers/processes sharing rate-limit cooldowns through
//! `provider + credential/account` identity.

use std::sync::Arc;
use wind_adapters::providers::SqliteProviderHealthStore;
use wind_model::domain::ProviderErrorKind;
use wind_model::routing::{
    HealthEvent, HealthPolicy, InMemoryProviderHealthStore, ProviderHealthStore,
    ProviderHealthTracker, RouteAvailability,
};

fn policy() -> HealthPolicy {
    HealthPolicy {
        rate_limit_cooldown_ms: 60_000,
        rate_limit_cooldown_max_ms: 60_000,
        ..HealthPolicy::default()
    }
}

#[test]
fn two_opens_of_the_same_file_share_a_429_cooldown() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider_health.db");
    let worker_a = ProviderHealthTracker::with_store(
        policy(),
        Arc::new(SqliteProviderHealthStore::open(&path).unwrap()),
    );
    let worker_b = ProviderHealthTracker::with_store(
        policy(),
        Arc::new(SqliteProviderHealthStore::open(&path).unwrap()),
    );
    let key = "openrouter|credential:SHARED_ACCOUNT";
    let now = wind_model::routing::now_ms();

    let event = worker_a.record_failure(key, ProviderErrorKind::RateLimit, None, now);
    assert_eq!(
        event,
        HealthEvent::RateLimited {
            cooldown_ms: 60_000
        }
    );

    assert_eq!(
        worker_b.acquire(key, now + 1),
        RouteAvailability::Cooling,
        "worker B (another connection/process) must see worker A's cooldown"
    );
    assert_eq!(
        worker_b.acquire(key, now + 60_001),
        RouteAvailability::Probe,
        "cooldown expiry hands the single half-open probe to the first caller"
    );
    assert_eq!(
        worker_a.acquire(key, now + 60_001),
        RouteAvailability::CircuitOpen,
        "the probe slot is shared across processes too"
    );
}

/// Telemetry dates a health record with the store's last write; a store that
/// has no timestamp must answer `None` instead of a fake clock reading.
#[test]
fn updated_at_is_persisted_and_absent_for_the_in_memory_store() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider_health.db");
    let store = SqliteProviderHealthStore::open(&path).unwrap();
    let key = "openrouter|credential:ACCOUNT";
    assert_eq!(store.updated_at(key), None, "no row, no timestamp");
    store.store(key, &wind_model::routing::HealthRecord::healthy());
    let stamped = store.updated_at(key).expect("sqlite store dates its rows");
    assert!(stamped > 0);

    let memory = InMemoryProviderHealthStore::new();
    memory.store(key, &wind_model::routing::HealthRecord::healthy());
    assert_eq!(memory.updated_at(key), None);
}

#[test]
fn cooldown_survives_a_store_restart() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("provider_health.db");
    let key = "kira|credential:KIRA_ACCOUNT";
    let now = wind_model::routing::now_ms();
    {
        let process_one = ProviderHealthTracker::with_store(
            policy(),
            Arc::new(SqliteProviderHealthStore::open(&path).unwrap()),
        );
        process_one.record_failure(key, ProviderErrorKind::RateLimit, None, now);
    }

    // "Restart": drop the connection and reopen the same file.
    let process_two = ProviderHealthTracker::with_store(
        policy(),
        Arc::new(SqliteProviderHealthStore::open(&path).unwrap()),
    );
    assert_eq!(
        process_two.acquire(key, now + 1),
        RouteAvailability::Cooling,
        "a restarted worker still honors the persisted cooldown"
    );
    let snapshot = process_two.snapshot(key, now + 1).unwrap();
    assert_eq!(
        snapshot.state,
        wind_model::routing::HealthState::RateLimited
    );
}
