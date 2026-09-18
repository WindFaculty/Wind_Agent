//! WA10 upgrade gate matrix (WA10-T03).
//!
//! A crash at any upgrade boundary leaves a consistent release/schema pair: the
//! last-good stable release and the schema it ran under are restored, and the
//! accepted digest is not replaced by a partially applied candidate.

use wind_supervisor::{
    apply_update, check_preconditions, drain_or_pin, DrainMode, ReleaseManifest, ReleaseRegistry,
    RunningWork, UpdateOutcome, UpdatePhase, UpdatePreconditions, UpdateRejection,
};

fn stable() -> ReleaseManifest {
    ReleaseManifest {
        release_id: "rel-1".to_string(),
        candidate_id: "cand-1".to_string(),
        candidate_digest: "sha256:cand-1".to_string(),
        artifact_digest: "sha256:artifact-1".to_string(),
        parent_release_digest: None,
        schema_version: 1,
        rollback_compatible: true,
    }
}

fn candidate() -> ReleaseManifest {
    ReleaseManifest {
        release_id: "rel-2".to_string(),
        candidate_id: "cand-2".to_string(),
        candidate_digest: "sha256:cand-2".to_string(),
        artifact_digest: "sha256:artifact-2".to_string(),
        parent_release_digest: Some("sha256:cand-1".to_string()),
        schema_version: 2,
        rollback_compatible: true,
    }
}

fn preconditions() -> UpdatePreconditions {
    UpdatePreconditions {
        manifest_release_id: "rel-2".to_string(),
        current_release_digest: "sha256:artifact-1".to_string(),
        target_release_digest: "sha256:artifact-2".to_string(),
        expected_artifact_digest: "sha256:artifact-2".to_string(),
        free_bytes: 100_000,
        required_bytes: 10_000,
        backup_present: true,
        current_schema: 1,
        target_schema: 2,
        schema_compatible: true,
        signature_required: true,
        signature_present: true,
        drain_complete: true,
    }
}

/// WA10-T03 / S13 — upgrade crash + schema rollback keeps release/schema
/// consistent and preserves the accepted digest.
#[test]
fn wa10_t03_a_crash_at_any_upgrade_boundary_keeps_release_and_schema_consistent() {
    assert!(check_preconditions(&preconditions()).ok);

    // A missing backup or an incompatible schema is refused before mutation.
    let mut no_backup = preconditions();
    no_backup.backup_present = false;
    assert_eq!(
        check_preconditions(&no_backup).rejection,
        Some(UpdateRejection::MissingBackup)
    );
    let mut incompatible = preconditions();
    incompatible.schema_compatible = false;
    assert_eq!(
        check_preconditions(&incompatible).rejection,
        Some(UpdateRejection::SchemaIncompatible)
    );

    let work = vec![RunningWork {
        work_id: "task-1".to_string(),
        pinned_release_digest: "sha256:artifact-1".to_string(),
        compatible_with_target: true,
        drainable: false,
    }];
    let drain = drain_or_pin(&work, DrainMode::Drain);
    assert_eq!(drain.kept_pinned, vec!["task-1".to_string()]);

    // Crash in every pre-commit phase restores the last-good release/schema.
    for phase in [
        UpdatePhase::Download,
        UpdatePhase::Verify,
        UpdatePhase::Migrate,
        UpdatePhase::Activate,
        UpdatePhase::Health,
    ] {
        let mut registry = ReleaseRegistry::new();
        registry.select_stable(stable());
        let outcome = apply_update(&mut registry, candidate(), &drain, Some(phase));
        assert!(!outcome.committed, "{phase:?} must not commit");
        assert_eq!(outcome.crash_phase, Some(phase));
        assert_eq!(outcome.schema, 1, "{phase:?} leaves schema 1");
        assert_eq!(registry.stable_digest(), Some("sha256:cand-1"));
        assert_eq!(outcome.kept_pinned, vec!["task-1".to_string()]);
    }

    // A clean upgrade commits the new release/schema atomically and update
    // outcome exposes what the user accepted.
    let mut registry = ReleaseRegistry::new();
    registry.select_stable(stable());
    let clean: UpdateOutcome = apply_update(&mut registry, candidate(), &drain, None);
    assert!(clean.committed);
    assert_eq!(clean.schema, 2);
    assert_eq!(
        clean.active_release_digest.as_deref(),
        Some("sha256:cand-2")
    );
    assert_eq!(
        registry.stable.as_ref().unwrap().candidate_digest,
        "sha256:cand-2",
        "the accepted candidate digest is the activated one"
    );
}
