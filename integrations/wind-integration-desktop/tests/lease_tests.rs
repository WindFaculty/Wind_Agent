//! FX05-W2: the single interaction lease and emergency takeover, exercised
//! through the public `lease` surface only.
//!
//! 1. `test_single_interaction_lease_exclusive_ownership` — only one worker can
//!    hold the interaction lease; a second worker is rejected until release;
//! 2. `test_emergency_takeover_revokes_lease_immediately` — an emergency
//!    takeover revokes the active lease, advances the fencing token and blocks
//!    further verification;
//! 3. `test_stale_lease_fencing_token_rejected` — a superseded fencing token is
//!    rejected as stale;
//! 4. `test_expired_lease_permits_reacquisition` — an expired lease lets a new
//!    worker acquire a fresh lease with an incremented fencing token.

use wind_integration_desktop::bridge::BridgeError;
use wind_integration_desktop::lease::{LeaseError, SingleInteractionLeaseManager};
use wind_kernel::Timestamp;

fn at(seconds: i64) -> Timestamp {
    Timestamp::from_unix_seconds(seconds).expect("valid timestamp")
}

#[test]
fn test_single_interaction_lease_exclusive_ownership() {
    let mut manager = SingleInteractionLeaseManager::new();
    let now = at(1_800_000_000);

    let lease_a = manager
        .acquire("worker-a", now, 60)
        .expect("worker-a acquires the free lease");
    assert_eq!(lease_a.holder_id, "worker-a");
    assert_eq!(lease_a.fencing_token, 1);
    assert!(manager.verify(&lease_a, now).is_ok());
    assert_eq!(
        manager.active_lease().map(|lease| lease.holder_id.as_str()),
        Some("worker-a")
    );

    // A second worker is rejected while the first still holds the lease.
    let denied = manager.acquire("worker-b", now, 60);
    assert!(matches!(
        denied,
        Err(LeaseError::AlreadyHeld { ref held_by }) if held_by == "worker-a"
    ));
    assert_eq!(
        manager.active_lease().map(|lease| lease.holder_id.as_str()),
        Some("worker-a")
    );

    // Only the holder can act: a torn/foreign lease is stale, not accepted.
    let mut foreign = lease_a.clone();
    foreign.holder_id = "worker-b".to_string();
    assert!(matches!(
        manager.verify(&foreign, now),
        Err(LeaseError::StaleToken { .. })
    ));

    // Once released, the second worker can acquire and gets a fresh token.
    manager
        .release(&lease_a)
        .expect("the holder releases the lease");
    assert!(manager.active_lease().is_none());

    let lease_b = manager
        .acquire("worker-b", now, 60)
        .expect("worker-b acquires after release");
    assert_eq!(lease_b.holder_id, "worker-b");
    assert_eq!(lease_b.fencing_token, 2);
    assert!(manager.verify(&lease_b, now).is_ok());
}

#[test]
fn test_emergency_takeover_revokes_lease_immediately() {
    let mut manager = SingleInteractionLeaseManager::new();
    let now = at(1_800_000_000);

    let lease = manager
        .acquire("worker-a", now, 60)
        .expect("worker-a acquires the lease");
    assert_eq!(lease.fencing_token, 1);

    let revoked = manager
        .emergency_takeover()
        .expect("an active lease is revoked immediately");
    assert_eq!(revoked, lease);
    assert!(manager.active_lease().is_none());
    assert!(manager.takeover_active());
    assert_eq!(manager.last_takeover_token(), Some(1));

    // The revoked holder can no longer submit actions.
    assert!(matches!(
        manager.verify(&lease, now),
        Err(LeaseError::EmergencyTakeover)
    ));

    // The fencing token advanced: the next acquisition gets token 2.
    let next = manager
        .acquire("worker-b", now, 60)
        .expect("a new worker acquires after the takeover");
    assert_eq!(next.fencing_token, 2);
    assert!(manager.verify(&next, now).is_ok());

    // The revoked holder stays blocked even after a new lease exists.
    assert!(matches!(
        manager.verify(&lease, now),
        Err(LeaseError::EmergencyTakeover)
    ));

    // Automated input aborts as a user takeover on the bridge surface.
    assert_eq!(
        BridgeError::from(LeaseError::EmergencyTakeover),
        BridgeError::UserTakeover
    );
}

#[test]
fn test_stale_lease_fencing_token_rejected() {
    let mut manager = SingleInteractionLeaseManager::new();
    let now = at(1_800_000_000);

    let first = manager
        .acquire("worker-a", now, 60)
        .expect("worker-a acquires the first lease");
    assert_eq!(first.fencing_token, 1);
    manager.release(&first).expect("release the first lease");

    let second = manager
        .acquire("worker-a", now, 60)
        .expect("worker-a reacquires with a new token");
    assert_eq!(second.fencing_token, 2);

    // The superseded token is rejected as stale, the current one verifies.
    assert!(matches!(
        manager.verify(&first, now),
        Err(LeaseError::StaleToken {
            presented: 1,
            current: 2
        })
    ));
    assert!(manager.verify(&second, now).is_ok());

    // A stale holder cannot release the current holder's lease either.
    assert!(matches!(
        manager.release(&first),
        Err(LeaseError::StaleToken { .. })
    ));
    assert_eq!(
        manager.active_lease().map(|lease| lease.fencing_token),
        Some(2)
    );
}

#[test]
fn test_expired_lease_permits_reacquisition() {
    let mut manager = SingleInteractionLeaseManager::new();
    let start = at(1_800_000_000);

    let first = manager
        .acquire("worker-a", start, 30)
        .expect("worker-a acquires a 30s lease");
    assert_eq!(first.fencing_token, 1);

    // Still valid just before the bound.
    let almost = start.plus_seconds(29).unwrap();
    assert!(manager.verify(&first, almost).is_ok());

    // Past the bound the holder can no longer act...
    let after = start.plus_seconds(31).unwrap();
    assert!(matches!(
        manager.verify(&first, after),
        Err(LeaseError::Expired { .. })
    ));

    // ...and a new worker can acquire a fresh, incrementing lease.
    let second = manager
        .acquire("worker-b", after, 30)
        .expect("an expired lease permits reacquisition");
    assert_eq!(second.holder_id, "worker-b");
    assert_eq!(second.fencing_token, 2);
    assert!(manager.verify(&second, after).is_ok());
}
