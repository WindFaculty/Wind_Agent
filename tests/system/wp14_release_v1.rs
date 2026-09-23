//! WP14 — Private release v1, installer & operations gate matrix (Milestone M6).
//!
//! 1. `test_dependency_detection_and_user_scope_bundle_integrity` — probe the
//!    real Windows 11 host, prove the app never requires a Rust toolchain, pin
//!    the private bundle digests and verify the honest `UnsignedPrivateV1`
//!    signature policy;
//! 2. `test_clean_install_and_uninstall_data_retention_policy` — install into a
//!    user-scope temp root, create user data, then uninstall with
//!    `KeepUserData` (data kept) and `PurgeAllData` (everything removed);
//! 3. `test_upgrade_with_backup_and_automatic_rollback_on_health_failure` —
//!    upgrade v1 -> v2 with an automatic snapshot, migrate schema, then fail
//!    health and roll back to v1 without losing data;
//! 4. `test_operational_diagnostics_and_secret_redacted_export` — handle a 429
//!    quota and a low-disk incident, export diagnostics and prove 100% of the
//!    injected secrets become `[REDACTED]`;
//! 5. `test_coding_holdout_evaluation_and_support_matrix` — run the 12-task
//!    pilot with an independent grader (pass rate >= 80%, zero false success)
//!    and verify `SUPPORT_MATRIX.md` is complete.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use wind_platform::database::sha256_hex;
use wind_supervisor::{
    installed_state, upgrade_bundle, ArtifactDigest, BundleFile, BundleUpgradeRequest,
    CodingHoldoutSuite, DependencyDetector, DependencyKind, DiagnosticInput, DiagnosticStatus,
    GraderBoundary, InstallRequest, InstallationManager, InstalledState, OperationalRunbook,
    PilotCategory, PilotSubmission, PrivateReleaseManifest, ReleaseClassification, RunbookAction,
    RunbookContext, RunbookIncident, SignaturePolicy, SubmissionMetrics, UninstallDataPolicy,
    UpgradeHealth, UserScopeBundle, BASELINE_COMMIT, BUNDLE_EXECUTABLES, MIN_PASS_RATE,
    PRIVATE_RELEASE_VERSION,
};

fn temp_dir(name: &str) -> tempfile::TempDir {
    tempfile::Builder::new()
        .prefix(&format!("wp14-{name}-"))
        .tempdir()
        .expect("create temp dir")
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("runtime dir")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

// ---------------------------------------------------------------------------
// 1. Dependency detection, user-scope bundle and private manifest integrity.
// ---------------------------------------------------------------------------

#[test]
fn test_dependency_detection_and_user_scope_bundle_integrity() {
    let report = DependencyDetector::detect();
    assert!(
        report.windows,
        "the host must be detected as Windows (reported {} {})",
        report.os, report.os_version
    );
    assert!(
        report.windows_11,
        "the reference host runs Windows 11 (reported {})",
        report.os_version
    );

    // A Rust toolchain may be present for builds, but it is never required to
    // run the installed app.
    assert!(report.does_not_require_rust_toolchain());
    let rust = report
        .finding(DependencyKind::RustToolchain)
        .expect("the detector always reports the Rust toolchain");
    assert!(!rust.required, "the Rust toolchain must never be required");
    assert!(report.required_all_present());

    for finding in &report.findings {
        println!(
            "[WP14] dependency {} present={} version={:?} path={:?}",
            finding.name, finding.present, finding.version, finding.path
        );
    }

    // Build a user-scope bundle with real executable bytes and hash them.
    let dir = temp_dir("bundle");
    let bundle = UserScopeBundle::at(dir.path().join("WindAgent"));
    bundle.ensure_layout().unwrap();
    assert!(bundle.is_provisioned());

    let mut observed = Vec::new();
    let mut files = Vec::new();
    for name in BUNDLE_EXECUTABLES {
        let bytes = format!("WIND-BINARY:{name}").into_bytes();
        fs::write(bundle.executable_path(name), &bytes).unwrap();
        observed.push(ArtifactDigest::new(
            *name,
            format!("sha256:{}", sha256_hex(&bytes)),
        ));
        files.push(BundleFile::new(format!("bin/{name}"), bytes));
    }

    let manifest = PrivateReleaseManifest::private_v1(observed.clone());
    assert_eq!(manifest.version, PRIVATE_RELEASE_VERSION);
    assert_eq!(manifest.baseline_commit, BASELINE_COMMIT);
    assert_eq!(
        manifest.classification,
        ReleaseClassification::StableProductReady
    );
    assert_eq!(
        manifest.signature_policy,
        SignaturePolicy::UnsignedPrivateV1
    );
    assert!(manifest.is_unsigned_private());

    let integrity = manifest.verify(&observed);
    assert!(integrity.verified, "tampered: {:?}", integrity.tampered);

    // A single swapped byte cannot pass verification.
    let mut tampered = observed.clone();
    tampered[0] = ArtifactDigest::new(observed[0].name.clone(), "sha256:evil");
    assert!(!manifest.verify(&tampered).verified);

    // Install and read the manifest back byte-for-byte.
    let manager = InstallationManager::new(bundle.clone());
    let receipt = manager
        .install(&InstallRequest::new(manifest.clone(), files))
        .unwrap();
    assert_eq!(receipt.version, PRIVATE_RELEASE_VERSION);
    assert_eq!(receipt.installed.len(), BUNDLE_EXECUTABLES.len());
    let on_disk = PrivateReleaseManifest::read_from(&bundle.root).unwrap();
    assert_eq!(on_disk, manifest);
}

// ---------------------------------------------------------------------------
// 2. Clean install and uninstall data-retention policy.
// ---------------------------------------------------------------------------

#[test]
fn test_clean_install_and_uninstall_data_retention_policy() {
    let dir = temp_dir("install");
    let bundle = UserScopeBundle::at(dir.path().join("WindAgent"));
    let manager = InstallationManager::new(bundle.clone());

    let request = || {
        InstallRequest::new(
            PrivateReleaseManifest::private_v1(vec![ArtifactDigest::new(
                "wind-host.exe",
                "sha256:host",
            )]),
            vec![
                BundleFile::new("bin/wind-host.exe", b"HOST".to_vec()),
                BundleFile::new("bin/wind-desktop.exe", b"DESKTOP".to_vec()),
            ],
        )
    };

    manager.install(&request()).unwrap();
    assert!(bundle.executable_path("wind-host.exe").is_file());

    // User-created project, recording, config and backup data.
    fs::write(bundle.subdir("projects").join("video.wind"), b"project").unwrap();
    fs::write(bundle.subdir("recordings").join("take1.mp4"), b"video").unwrap();
    fs::write(bundle.subdir("config").join("settings.json"), b"{}").unwrap();
    fs::write(bundle.subdir("backups").join("snapshot.zip"), b"backup").unwrap();

    // KEEP_USER_DATA: binaries go, user data stays.
    let keep = manager
        .uninstall(UninstallDataPolicy::KeepUserData)
        .unwrap();
    assert!(!keep.removed_all);
    assert_eq!(keep.policy, UninstallDataPolicy::KeepUserData);
    assert!(keep.removed_binaries.contains(&"wind-host.exe".to_string()));
    assert!(!bundle.executable_path("wind-host.exe").exists());
    assert!(bundle.subdir("projects").join("video.wind").is_file());
    assert!(bundle.subdir("recordings").join("take1.mp4").is_file());
    assert!(bundle.subdir("config").join("settings.json").is_file());
    assert!(bundle.subdir("backups").join("snapshot.zip").is_file());
    assert!(keep.retained.contains(&"projects".to_string()));

    // PURGE_ALL_DATA: the whole bundle root is removed.
    manager.install(&request()).unwrap();
    let purge = manager
        .uninstall(UninstallDataPolicy::PurgeAllData)
        .unwrap();
    assert!(purge.removed_all);
    assert!(purge.retained.is_empty());
    assert!(!bundle.root.exists());
}

// ---------------------------------------------------------------------------
// 3. Upgrade with snapshot backup and automatic rollback on health failure.
// ---------------------------------------------------------------------------

#[test]
fn test_upgrade_with_backup_and_automatic_rollback_on_health_failure() {
    let dir = temp_dir("upgrade");
    let root = dir.path().join("WindAgent");
    let bundle = UserScopeBundle::at(root.clone());
    bundle.ensure_layout().unwrap();

    fs::write(root.join("data/schema.json"), b"{\"schema_version\":1}\n").unwrap();
    fs::write(root.join("projects/hero.wind"), b"hero-bytes").unwrap();
    InstalledState::new("1.0.0", 1).write_to(&root).unwrap();

    let request = |health: UpgradeHealth, crash: bool| BundleUpgradeRequest {
        from_version: "1.0.0".to_string(),
        to_version: "1.1.0".to_string(),
        from_schema: 1,
        to_schema: 2,
        crash_during_activation: crash,
        health,
    };

    // Health failure after activation rolls back to v1 and schema 1.
    let failed = upgrade_bundle(&root, &request(UpgradeHealth::Failed, false)).unwrap();
    assert!(!failed.committed);
    assert!(failed.rolled_back);
    assert_eq!(failed.active_version, "1.0.0");
    assert_eq!(failed.active_schema, 1);
    assert!(failed.user_data_preserved);
    assert!(!failed.backup.files.is_empty());
    assert!(failed
        .backup
        .files
        .iter()
        .any(|file| file == "projects/hero.wind"));

    let state = installed_state(&root).unwrap().unwrap();
    assert_eq!((state.version.as_str(), state.schema_version), ("1.0.0", 1));
    assert_eq!(
        fs::read_to_string(root.join("projects/hero.wind")).unwrap(),
        "hero-bytes"
    );
    assert!(fs::read_to_string(root.join("data/schema.json"))
        .unwrap()
        .contains("\"schema_version\":1"));

    // A crash mid-activation also restores the last-good snapshot.
    let crashed = upgrade_bundle(&root, &request(UpgradeHealth::Healthy, true)).unwrap();
    assert!(!crashed.committed && crashed.rolled_back);
    assert_eq!(crashed.active_schema, 1);

    // A clean upgrade commits v2 and migrates the schema; user data is intact.
    let clean = upgrade_bundle(&root, &request(UpgradeHealth::Healthy, false)).unwrap();
    assert!(clean.committed);
    assert!(!clean.rolled_back);
    assert_eq!(clean.active_version, "1.1.0");
    assert_eq!(clean.active_schema, 2);
    assert!(clean.user_data_preserved);
    let state = installed_state(&root).unwrap().unwrap();
    assert_eq!((state.version.as_str(), state.schema_version), ("1.1.0", 2));
    assert!(fs::read_to_string(root.join("data/schema.json"))
        .unwrap()
        .contains("\"schema_version\":2"));
    assert_eq!(
        fs::read_to_string(root.join("projects/hero.wind")).unwrap(),
        "hero-bytes"
    );
}

// ---------------------------------------------------------------------------
// 4. Operational diagnostics and 100% secret redaction.
// ---------------------------------------------------------------------------

#[test]
fn test_operational_diagnostics_and_secret_redacted_export() {
    let runbook = OperationalRunbook::new();
    let context = RunbookContext {
        active_task: Some("render-42".to_string()),
        quota_spent_usd: "20.0000".to_string(),
        quota_limit_usd: "20.0000".to_string(),
        disk_free_bytes: 3 * 1024 * 1024 * 1024,
        disk_reserve_bytes: 10 * 1024 * 1024 * 1024,
        ..Default::default()
    };

    // 429 / quota exhaustion parks the task and releases the worker slot.
    let quota = runbook.handle(RunbookIncident::QuotaExhausted, &context);
    assert_eq!(quota.incident, RunbookIncident::QuotaExhausted);
    assert!(quota.resolved);
    assert_eq!(quota.parked_task.as_deref(), Some("render-42"));
    assert!(quota.actions.contains(&RunbookAction::ParkTask));
    assert!(quota.actions.contains(&RunbookAction::ReleaseWorkerSlot));
    assert!(quota.actions.contains(&RunbookAction::AwaitBackoff));

    // Low disk pauses large video/render writes.
    let disk = runbook.handle(RunbookIncident::LowDisk, &context);
    assert!(disk.actions.contains(&RunbookAction::PauseLargeWrites));

    // Diagnostics export redacts every injected secret.
    let input = DiagnosticInput::new("1.0.0", 2)
        .with_storage(2_000_000_000_000, 3 * 1024 * 1024 * 1024)
        .with_quota(20.0, 20.0)
        .with_active_tasks(vec!["render-42".to_string()])
        .with_probe("router.api_key", DiagnosticStatus::Ok, "sk-live-abcdef")
        .with_probe("edge.cookie", DiagnosticStatus::Ok, "sessionid=abc")
        .with_probe("auth.password", DiagnosticStatus::Ok, "hunter2")
        .with_probe("router.token", DiagnosticStatus::Ok, "Bearer eyJhbGciOi")
        .with_probe(
            "browser.profile",
            DiagnosticStatus::Ok,
            "C:/Users/khoa/Edge/Profile",
        );
    let report = runbook.export_diagnostics(&input);
    assert!(report.disk_low);
    assert!(report
        .entries
        .iter()
        .any(|entry| entry.detail == "[REDACTED]"));
    assert!(report.redactions >= 4);

    let json = runbook.exporter().to_json(&report).to_string();
    for secret in ["sk-live-abcdef", "sessionid=abc", "hunter2", "eyJhbGciOi"] {
        assert!(
            !json.contains(secret),
            "secret leaked into support bundle: {secret}"
        );
    }
    assert!(json.contains("[REDACTED]"));
    assert!(json.contains("C:/Users/khoa/Edge/Profile"));
    assert!(json.contains("render-42"));
}

// ---------------------------------------------------------------------------
// 5. Coding holdout evaluation and support matrix.
// ---------------------------------------------------------------------------

#[test]
fn test_coding_holdout_evaluation_and_support_matrix() {
    let suite = CodingHoldoutSuite::pilot();
    assert_eq!(suite.tasks.len(), 12);
    let categories: BTreeSet<PilotCategory> =
        suite.tasks.iter().map(|task| task.category).collect();
    assert_eq!(
        categories.len(),
        PilotCategory::ALL.len(),
        "the pilot must cover every acceptance category"
    );

    let report = suite.run_pilot_fixture();
    assert_eq!(report.total, 12);
    assert!(
        report.pass_rate >= MIN_PASS_RATE,
        "pass rate {:.3} is below the 80% threshold",
        report.pass_rate
    );
    assert_eq!(report.false_successes, 0, "a false success is a blocker");
    assert_eq!(
        report.human_rescues, 0,
        "human rescue must be zero in the pilot"
    );
    assert!(
        report.within_budget,
        "cost ${:.4} exceeded $20",
        report.total_cost_usd
    );
    assert!(report.meets_threshold);
    println!(
        "[WP14] holdout: {}/{} passed ({:.1}%), {} tokens, ${:.2}",
        report.passed,
        report.total,
        report.pass_rate * 100.0,
        report.total_tokens,
        report.total_cost_usd
    );

    // The grader is sealed: a grader edit can never pass, and a claimed success
    // that fails the hidden test is a false success.
    let boundary = GraderBoundary::standard();
    assert!(!boundary.can_modify("evaluation/grader/oracle.json"));
    assert!(!boundary.can_modify("tests/holdout/wp14-p01.rs"));
    assert!(boundary.can_modify("src/lib.rs"));

    let first = &suite.tasks[0];
    let cheat = PilotSubmission::new(first.id.clone(), first.expected_solution.clone(), true)
        .touching("evaluation/grader/oracle.json");
    let grade = suite
        .grader
        .grade(first, &cheat, SubmissionMetrics::default());
    assert!(grade.grader_modified && !grade.passed);

    let second = &suite.tasks[1];
    let lie = PilotSubmission::new(second.id.clone(), "patch:wrong", true);
    let false_success = suite
        .grader
        .grade(second, &lie, SubmissionMetrics::default());
    assert!(false_success.false_success && !false_success.passed);

    // SUPPORT_MATRIX.md exists and documents the accepted capabilities.
    let matrix = fs::read_to_string(repo_root().join("SUPPORT_MATRIX.md"))
        .expect("SUPPORT_MATRIX.md must exist at the repository root");
    for token in [
        "Coding",
        "VS Code",
        "Edge",
        "1080p60",
        "1600p60",
        "Blender",
        "Unreal",
        "Unity",
        "Evolution",
        "Windows 11",
        "RTX 5060",
        BASELINE_COMMIT,
        "UNSIGNED_PRIVATE_V1",
    ] {
        assert!(
            matrix.contains(token),
            "SUPPORT_MATRIX.md is missing {token}"
        );
    }
}
