//! P37 shared provider-health store: two opens of the same SQLite file model
//! two Wind workers/processes sharing rate-limit cooldowns through
//! `provider + credential/account` identity.

use std::sync::Arc;
use wind_adapters::providers::SqliteProviderHealthStore;
use wind_model::domain::ProviderErrorKind;
use wind_model::routing::{HealthEvent, HealthPolicy, ProviderHealthTracker, RouteAvailability};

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
