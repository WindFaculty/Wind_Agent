//! WA10 installation gate matrix (WA10-T01).
//!
//! * clean install verifies every pinned artifact before start;
//! * a tampered artifact is refused at bootstrap, so a corrupted download can
//!   never be activated;
//! * uninstall keeps user data and backups unless the user explicitly opts in.

use wind_supervisor::{
    bootstrap, evaluate_health, safe_diagnostics, uninstall_plan, verify_artifacts, ArtifactDigest,
    BootstrapOutcome, BootstrapRejection, BootstrapRequest, DataPolicy, DiagnosticStatus,
    HealthProbe, ProbeKind,
};

fn healthy() -> wind_supervisor::HealthSnapshot {
    evaluate_health(&[HealthProbe::healthy("host", ProbeKind::Liveness)])
}

/// WA10-T01 — clean install, tampered artifact, uninstall data policy.
#[test]
fn wa10_t01_clean_install_blocks_tampering_and_keeps_data_on_uninstall() {
    // A clean install: the manifest digests match what is on disk.
    let pinned = vec![
        ArtifactDigest::new("wind-host.exe", "sha256:host"),
        ArtifactDigest::new("wind-router.exe", "sha256:router"),
        ArtifactDigest::new("config.toml", "sha256:config"),
    ];
    let observed = vec![
        ArtifactDigest::new("wind-host.exe", "sha256:host"),
        ArtifactDigest::new("wind-router.exe", "sha256:router"),
        ArtifactDigest::new("config.toml", "sha256:config"),
    ];
    let integrity = verify_artifacts(&pinned, &observed);
    assert!(integrity.verified, "a clean install must verify");

    let started = bootstrap(&BootstrapRequest {
        integrity: integrity.clone(),
        signature_required: true,
        signature_present: true,
        health: healthy(),
        max_restarts: 3,
    });
    assert!(started.is_started());

    // A corrupted download: one artifact does not match its pinned digest.
    let tampered_observed = vec![
        ArtifactDigest::new("wind-host.exe", "sha256:host"),
        ArtifactDigest::new("wind-router.exe", "sha256:evil"),
        ArtifactDigest::new("config.toml", "sha256:config"),
    ];
    let tampered = verify_artifacts(&pinned, &tampered_observed);
    assert!(!tampered.verified);
    assert_eq!(tampered.tampered, vec!["wind-router.exe".to_string()]);

    let refused = bootstrap(&BootstrapRequest {
        integrity: tampered,
        signature_required: true,
        signature_present: true,
        health: healthy(),
        max_restarts: 3,
    });
    assert!(!refused.is_started());
    assert!(matches!(
        refused,
        BootstrapOutcome::Rejected {
            code: BootstrapRejection::IntegrityFailed,
            ..
        }
    ));

    // Uninstall defaults: binaries go, user data and backups stay.
    let keep = uninstall_plan(DataPolicy::Keep, false);
    assert!(keep.remove_binaries);
    assert!(!keep.remove_data);
    assert!(!keep.remove_backups);

    // Even an explicit data removal never deletes backups silently.
    let remove = uninstall_plan(DataPolicy::Remove, false);
    assert!(remove.remove_data);
    assert!(!remove.remove_backups);

    // Diagnostics for a support bundle never leak a credential value.
    let diagnostics = safe_diagnostics(&[
        (
            "router.api_key".to_string(),
            DiagnosticStatus::Ok,
            "sk-secret-value".to_string(),
        ),
        (
            "install.path".to_string(),
            DiagnosticStatus::Ok,
            "C:/WindAgent".to_string(),
        ),
    ]);
    assert_eq!(diagnostics.redactions, 1);
    assert_eq!(diagnostics.entries[0].detail, "[REDACTED]");
}
