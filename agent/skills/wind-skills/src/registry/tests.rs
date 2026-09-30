//! Registry tests: the install lifecycle and the event log it must leave behind.

use super::*;
use crate::manifest::tests::base_manifest;

fn install(registry: &mut SkillRegistry, version: &str, at_ms: u64) {
    let mut manifest = base_manifest("demo");
    manifest.version = version.to_string();
    registry.install(&manifest, at_ms).unwrap();
}

#[test]
fn install_then_disable_records_events() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Installed
    );
    registry.disable("demo", 2, "operator").unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Disabled
    );
    assert_eq!(registry.events().len(), 2);
    assert_eq!(registry.events()[1].kind, RegistryEventKind::Disabled);
}

#[test]
fn a_downgrade_requires_rollback() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    install(&mut registry, "2.0.0", 2);
    let mut old = base_manifest("demo");
    old.version = "1.0.0".to_string();
    assert!(matches!(
        registry.install(&old, 3),
        Err(SkillError::IllegalState { .. })
    ));
    registry.rollback("demo", "1.0.0", 4).unwrap();
    assert_eq!(registry.get("demo").unwrap().version, "1.0.0");
    assert_eq!(
        registry.events().last().unwrap().kind,
        RegistryEventKind::RolledBack
    );
}

#[test]
fn revoke_overrides_a_running_tasks_pins() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    let pin = SkillPin {
        id: "demo".to_string(),
        version: "1.0.0".to_string(),
        digest: "d".to_string(),
    };
    let effective = registry.effective_pins(std::slice::from_ref(&pin));
    assert_eq!(effective.active, vec![pin.clone()]);
    assert!(effective.revoked.is_empty());

    registry.revoke("demo", 2, "emergency").unwrap();
    let effective = registry.effective_pins(std::slice::from_ref(&pin));
    assert!(effective.active.is_empty());
    assert_eq!(effective.revoked, vec!["demo".to_string()]);
}

#[test]
fn a_revoke_is_terminal_across_every_transition() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    install(&mut registry, "2.0.0", 2);
    registry.revoke("demo", 3, "cve").unwrap();
    let before = registry.events().len();

    // Every way back out of the lifecycle, tried in turn.
    assert!(registry.enable("demo", 4).is_err());
    assert!(registry.disable("demo", 5, "operator").is_err());
    assert!(registry.rollback("demo", "1.0.0", 6).is_err());
    let mut upgrade = base_manifest("demo");
    upgrade.version = "3.0.0".to_string();
    assert!(registry.install(&upgrade, 7).is_err());

    assert!(registry.is_revoked("demo"));
    assert_eq!(registry.get("demo").unwrap().version, "2.0.0");
    assert_eq!(
        registry.events().len(),
        before,
        "a refused transition wrote an event"
    );
}

#[test]
fn a_revoke_survives_a_process_restart_that_replays_the_event_log() {
    // The revoke is the last event for this skill, so a replayed log cannot
    // reconstruct a state where the skill is usable again.
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    registry.disable("demo", 2, "operator").unwrap();
    registry.revoke("demo", 3, "cve").unwrap();
    let replay: Vec<RegistryEvent> = registry.events().to_vec();
    assert_eq!(replay.last().unwrap().kind, RegistryEventKind::Revoked);
    assert!(registry.is_revoked("demo"));
}

#[test]
fn beta_staging_is_not_a_stable_install() {
    let mut registry = SkillRegistry::new();
    let manifest = base_manifest("demo");
    registry.stage_beta(&manifest, 1).unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Beta
    );
}

#[test]
fn rollback_must_not_resurrect_a_revoked_skill() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    install(&mut registry, "2.0.0", 2);
    registry.revoke("demo", 3, "cve").unwrap();
    assert!(registry.is_revoked("demo"));

    // The emergency revoke must survive a rollback attempt.
    assert!(
        registry.rollback("demo", "1.0.0", 4).is_err(),
        "rollback resurrected a revoked skill"
    );
    assert!(registry.is_revoked("demo"));
    assert_eq!(registry.get("demo").unwrap().version, "2.0.0");

    let pin = SkillPin {
        id: "demo".to_string(),
        version: "2.0.0".to_string(),
        digest: "d".to_string(),
    };
    let effective = registry.effective_pins(std::slice::from_ref(&pin));
    assert!(effective.active.is_empty());
    assert_eq!(effective.revoked, vec!["demo".to_string()]);
}

#[test]
fn a_failed_rollback_leaves_the_event_log_untouched() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    install(&mut registry, "2.0.0", 2);
    registry.revoke("demo", 3, "cve").unwrap();
    let before = registry.events().len();
    assert!(registry.rollback("demo", "1.0.0", 4).is_err());
    assert_eq!(registry.events().len(), before);
}

#[test]
fn enable_restores_beta_staging_instead_of_promoting_it_to_stable() {
    let mut registry = SkillRegistry::new();
    let manifest = base_manifest("demo");
    registry.stage_beta(&manifest, 1).unwrap();
    registry.disable("demo", 2, "operator").unwrap();
    registry.enable("demo", 3).unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Beta,
        "disable -> enable promoted a staged beta to a stable install"
    );
}

#[test]
fn install_cannot_walk_past_a_disable() {
    // `disable` is an operator decision. The documented way back is
    // `enable`, which restores the status the record held *before* — so a
    // disabled record can never be talked into a fresh stable install.
    // `install` used to check only `Revoked`, so re-installing the same
    // version over a disabled record silently undid the disable and
    // promoted it to `Installed`.
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    registry.disable("demo", 2, "operator").unwrap();

    let mut same = base_manifest("demo");
    same.version = "1.0.0".to_string();
    let error = registry.install(&same, 3).unwrap_err();
    assert!(
        matches!(&error, SkillError::IllegalState { detail, .. } if detail.contains("disabled")),
        "install walked past a disable: {error:?}"
    );
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Disabled,
        "the refused install still changed the record"
    );
    assert_eq!(
        registry.events().len(),
        2,
        "the refused install appended an INSTALLED event anyway"
    );
}

#[test]
fn staging_a_beta_cannot_walk_past_a_disable_either() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    registry.disable("demo", 2, "operator").unwrap();

    let error = registry.stage_beta(&base_manifest("demo"), 3).unwrap_err();
    assert!(
        matches!(&error, SkillError::IllegalState { detail, .. } if detail.contains("disabled")),
        "beta staging walked past a disable: {error:?}"
    );
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Disabled
    );
}

#[test]
fn a_newer_version_cannot_be_installed_over_a_disabled_record_either() {
    // Same gate, reached by the upgrade path rather than the re-install path:
    // bumping the version must not be a way around it.
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    registry.disable("demo", 2, "operator").unwrap();

    let mut newer = base_manifest("demo");
    newer.version = "2.0.0".to_string();
    let error = registry.install_granted(&newer, &[], 3).unwrap_err();
    assert!(
        matches!(&error, SkillError::IllegalState { detail, .. } if detail.contains("disabled")),
        "an upgrade walked past a disable: {error:?}"
    );
    assert_eq!(registry.get("demo").unwrap().version, "1.0.0");
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Disabled
    );
}

#[test]
fn rollback_does_not_resurrect_a_version_into_an_unreachable_disabled_record() {
    // Walk a record into history while it is disabled, then try to roll back
    // to it. The restored record would be `Disabled` with no
    // `previous_status` — and both ways out of that state refuse: `enable`
    // will not guess a status, `install` will not walk past a disable. So the
    // rollback itself is what has to refuse, or it manufactures a record
    // nothing can move again.
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    install(&mut registry, "2.0.0", 2);
    registry.disable("demo", 3, "operator").unwrap();
    registry.rollback("demo", "1.0.0", 4).unwrap();
    assert_eq!(
        registry
            .history()
            .iter()
            .find(|e| e.version == "2.0.0")
            .unwrap()
            .status,
        InstallationStatus::Disabled,
        "the disabled record never reached history"
    );

    let mut newer = base_manifest("demo");
    newer.version = "1.1.0".to_string();
    registry.install(&newer, 5).unwrap();
    registry.disable("demo", 6, "operator").unwrap();

    let error = registry.rollback("demo", "2.0.0", 7).unwrap_err();
    assert!(
        matches!(&error, SkillError::IllegalState { detail, .. } if detail.contains("disabled")),
        "rollback produced an unreachable record: {error:?}"
    );
    assert_eq!(
        registry.get("demo").unwrap().version,
        "1.1.0",
        "the refused rollback changed the current record"
    );
    assert!(
        registry.history().iter().any(|e| e.version == "2.0.0"),
        "the refused rollback dropped the target from history"
    );
}

#[test]
fn enable_returns_a_stable_install_to_stable() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    registry.disable("demo", 2, "operator").unwrap();
    registry.enable("demo", 3).unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Installed
    );
    assert!(registry.get("demo").unwrap().reason.is_none());
}

#[test]
fn enable_refuses_a_record_that_never_recorded_what_it_was() {
    // A record persisted before `previous_status` existed deserializes with
    // `None` while already `Disabled`. Restoring it by guessing `Installed`
    // would turn that record into a stable install — the exact promotion the
    // round trip exists to prevent. Unknown means unknown: refuse.
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    let version = registry.get("demo").unwrap().version.clone();
    let legacy = SkillInstallation {
        id: "demo".to_string(),
        version,
        digest: registry.get("demo").unwrap().digest.clone(),
        status: InstallationStatus::Disabled,
        installed_at_ms: 1,
        reason: Some("operator".to_string()),
        previous_status: None,
    };
    // The same record as it comes back from a store written by an older build.
    let restored: SkillInstallation =
        serde_json::from_str(&serde_json::to_string(&legacy).unwrap()).unwrap();
    assert!(
        restored.previous_status.is_none(),
        "a record without the field must not acquire one by round-tripping"
    );

    registry.current.insert("demo".to_string(), restored);
    let error = registry.enable("demo", 2).unwrap_err();
    match error {
        SkillError::IllegalState { skill, detail } => {
            assert_eq!(skill, "demo");
            assert!(
                detail.contains("previous_status"),
                "the error must name the missing field, got: {detail}"
            );
        }
        other => panic!("expected IllegalState, got {other:?}"),
    }
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Disabled,
        "a refused enable must leave the record untouched"
    );
}

#[test]
fn a_stable_install_rejects_a_permission_no_grant_covers() {
    let mut registry = SkillRegistry::new();
    let mut manifest = base_manifest("demo");
    manifest.permissions = vec![
        "shell.exec".to_string(),
        "trading.execute".to_string(),
        "fs.write".to_string(),
    ];
    let error = registry.install(&manifest, 1).unwrap_err();
    match error {
        SkillError::PermissionNotGranted { skill, permissions } => {
            assert_eq!(skill, "demo");
            assert_eq!(
                permissions,
                vec![
                    "shell.exec".to_string(),
                    "trading.execute".to_string(),
                    "fs.write".to_string()
                ]
            );
        }
        other => panic!("expected a permission rejection, got {other:?}"),
    }
    assert!(registry.get("demo").is_none());
    assert!(registry.events().is_empty());
}

#[test]
fn a_fully_granted_package_installs() {
    let mut registry = SkillRegistry::new();
    let mut manifest = base_manifest("demo");
    manifest.permissions = vec!["repo.read".to_string(), "shell.exec".to_string()];
    registry
        .install_granted(&manifest, &["repo.read", "shell.exec", "fs.write"], 1)
        .unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Installed
    );
}

#[test]
fn a_partially_granted_package_is_still_rejected() {
    let mut registry = SkillRegistry::new();
    let mut manifest = base_manifest("demo");
    manifest.permissions = vec!["repo.read".to_string(), "trading.execute".to_string()];
    let error = registry
        .install_granted(&manifest, &["repo.read"], 1)
        .unwrap_err();
    match error {
        SkillError::PermissionNotGranted { permissions, .. } => {
            assert_eq!(permissions, vec!["trading.execute".to_string()]);
        }
        other => panic!("expected a permission rejection, got {other:?}"),
    }
    assert!(registry.get("demo").is_none());
}

#[test]
fn beta_staging_is_exempt_from_the_grant_check() {
    // Beta is the stage a package occupies *before* its permissions are
    // granted, so staging must not demand them.
    let mut registry = SkillRegistry::new();
    let mut manifest = base_manifest("demo");
    manifest.permissions = vec!["trading.execute".to_string()];
    registry.stage_beta(&manifest, 1).unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Beta
    );
}

#[test]
fn rollback_restores_the_status_the_target_version_held() {
    let mut registry = SkillRegistry::new();
    let mut beta = base_manifest("demo");
    beta.version = "1.0.0".to_string();
    registry.stage_beta(&beta, 1).unwrap();
    let mut newer = base_manifest("demo");
    newer.version = "2.0.0".to_string();
    registry.stage_beta(&newer, 2).unwrap();
    registry.rollback("demo", "1.0.0", 3).unwrap();
    assert_eq!(
        registry.get("demo").unwrap().status,
        InstallationStatus::Beta,
        "rollback promoted a beta version to a stable install"
    );
}

#[test]
fn a_revoked_record_carries_no_previous_status_to_restore() {
    let mut registry = SkillRegistry::new();
    install(&mut registry, "1.0.0", 1);
    registry.disable("demo", 2, "operator").unwrap();
    registry.revoke("demo", 3, "cve").unwrap();
    assert!(registry.get("demo").unwrap().previous_status.is_none());
    assert!(registry.enable("demo", 4).is_err());
}
