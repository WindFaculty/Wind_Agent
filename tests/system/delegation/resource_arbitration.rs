//! WA04-T02 / WA04.P3: two writers on one resource are serialized or conflict,
//! never allowed to lose data. Resource identity cannot be bypassed with an
//! alias, and the security grant is revalidated before the effect.

use wind_security::{
    check_grant, revalidate_grant, EffectAuthorization, GrantRequirement, GrantScope, GrantSet,
    Revalidation, RevocationReceipt, ResourceGrant,
};
use wind_workspace::{
    canonicalize, CapacityLedger, LeaseRequest, ResourceArbiter, ResourceConflict, ResourceKind,
};

#[test]
fn wa04_t02_two_editors_are_serialized_without_data_loss() {
    let mut arbiter = ResourceArbiter::new();
    let editor = canonicalize(ResourceKind::Editor, "C:\\Repo\\src").unwrap();
    let first = arbiter
        .acquire(
            "worker-a",
            vec![LeaseRequest::exclusive(editor.clone())],
            0,
            1000,
            None,
        )
        .expect("first writer wins the lease");
    assert!(arbiter.revalidate(first[0].fencing_token));

    let conflict = arbiter
        .acquire(
            "worker-b",
            vec![LeaseRequest::exclusive(editor.clone())],
            0,
            1000,
            None,
        )
        .unwrap_err();
    assert!(matches!(conflict, ResourceConflict::HeldBy { .. }));

    arbiter.release(&first[0].lease_id);
    assert!(arbiter
        .acquire(
            "worker-b",
            vec![LeaseRequest::exclusive(editor)],
            0,
            1000,
            None,
        )
        .is_ok());
}

#[test]
fn wa04_t02_a_path_alias_cannot_open_a_second_writer() {
    let mut arbiter = ResourceArbiter::new();
    let a = canonicalize(ResourceKind::Editor, "c:/repo/src").unwrap();
    let alias = canonicalize(ResourceKind::Editor, "C:\\Repo\\.\\src\\").unwrap();
    assert_eq!(a, alias, "aliases share one global identity");

    arbiter
        .acquire("worker-a", vec![LeaseRequest::exclusive(a)], 0, 1000, None)
        .unwrap();
    let conflict = arbiter
        .acquire(
            "worker-b",
            vec![LeaseRequest::exclusive(alias)],
            0,
            1000,
            None,
        )
        .unwrap_err();
    assert!(matches!(conflict, ResourceConflict::HeldBy { .. }));
}

#[test]
fn wa04_p3_capacity_admission_refuses_a_disk_overrun() {
    let mut ledger = CapacityLedger::new();
    let disk = canonicalize(ResourceKind::Disk, "c:").unwrap();
    ledger.register(disk.clone(), 100);
    ledger.admit(&disk, 70).unwrap();
    assert!(ledger.admit(&disk, 40).is_err());
}

#[test]
fn wa04_p3_a_grant_is_revalidated_before_the_effect() {
    let grant = ResourceGrant {
        grant_id: "g1".to_string(),
        resource: "editor:c:/repo/src".to_string(),
        scope: GrantScope::Exclusive,
        lease_id: Some("lse_1".to_string()),
        fencing_token: Some(7),
        expires_at_ms: None,
    };
    let set = GrantSet {
        grants: vec![grant],
    };
    let requirement = GrantRequirement {
        resource: "editor:c:/repo/src".to_string(),
        scope: GrantScope::Exclusive,
    };
    assert!(check_grant(&set, &requirement, 0).is_allowed());

    let authorization = EffectAuthorization {
        grant_id: "g1".to_string(),
        resource: "editor:c:/repo/src".to_string(),
        lease_id: Some("lse_1".to_string()),
        fencing_token: Some(7),
    };
    assert_eq!(
        revalidate_grant(&set, &authorization, 0, true),
        Revalidation::Valid
    );
    assert!(matches!(
        revalidate_grant(&set, &authorization, 0, false),
        Revalidation::Revoked { .. }
    ));

    // Revocation is not proof the external process stopped.
    let receipt = RevocationReceipt::after_revocation("g1");
    assert!(receipt.external_effect_unknown);
}
