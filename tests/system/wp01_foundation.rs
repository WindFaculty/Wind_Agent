//! WP01 — stable/beta foundation and artifact-trust gate matrix.
//!
//! Five conditions from the WP01 task, plus the technical-baseline manifest:
//!
//! 1. `test_beta_cannot_modify_stable_digest` — a beta write cannot change the
//!    stable digest;
//! 2. `test_try_write_protected_root_denied` — writes to stable/grader/
//!    promotion/secrets roots are denied;
//! 3. `test_candidate_cannot_increase_budget_or_self_promote` — a beta candidate
//!    cannot raise the shared budget or promote itself;
//! 4. `test_launch_verification_fails_on_tampered_binary` — a tampered binary is
//!    refused before launch and the verified handle blocks a swap;
//! 5. `test_sample_backup_restore_to_new_root` — a snapshot restores into a new
//!    root with integrity, and an unobservable external effect is never replayed.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use wind_platform::database::sha256_hex;
use wind_platform::isolation::{
    authorize, AccessResource, ChannelKind, ChannelLayout, CredentialBroker, IsolationProfile,
    ProtectedPathRegistry, SharedLimits, TrustZone, WriteOutcome,
};
use wind_platform::{
    verify_launch, ArtifactPin, BackupMetadata, BackupSource, ConsistencyMode, CredentialRef,
    ExternalEffect, ExternalObservation, ExternalProbe, IndexEntry, LaunchManifest, LeaseRecord,
    RestorePlan, RestoreRequest, StoreKind,
};
use wind_supervisor::{
    promote, verify_artifacts, Actor, ArtifactDigest, BaselineManifest, BaselineRejection,
    PromotionRejection, PromotionRequest, ReleaseClassification, ReleaseRegistry,
    SchemaCompatibility, UserAcceptanceRecord, CORE_EXECUTABLES,
};

/// WP01 — requirement 1: a beta write never changes the stable digest.
#[test]
fn test_beta_cannot_modify_stable_digest() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().to_str().unwrap();
    let stable = ChannelLayout::for_channel(ChannelKind::Stable, base);
    let beta = ChannelLayout::for_channel(ChannelKind::Beta, base);

    // The two channels occupy disjoint namespaces.
    let separation = stable.separation_from(&beta);
    assert!(separation.separated, "{:?}", separation.conflicts);
    assert_ne!(stable.data_root, beta.data_root);
    assert_ne!(stable.artifact_root, beta.artifact_root);
    assert_ne!(stable.ipc_endpoint, beta.ipc_endpoint);
    assert_ne!(stable.browser_profile_root, beta.browser_profile_root);

    // A real stable artifact with a real digest.
    let stable_file = PathBuf::from(&stable.artifact_root).join("wind-host.exe");
    fs::create_dir_all(stable_file.parent().unwrap()).unwrap();
    fs::write(&stable_file, b"stable-host-bytes").unwrap();
    let stable_digest = sha256_hex(&fs::read(&stable_file).unwrap());

    // Beta writes its own namespace, not the stable one.
    let beta_file = PathBuf::from(&beta.artifact_root).join("wind-host.exe");
    fs::create_dir_all(beta_file.parent().unwrap()).unwrap();
    fs::write(&beta_file, b"beta-host-bytes").unwrap();

    // A beta write to the protected stable root is denied and the digest holds.
    let mut registry = ProtectedPathRegistry::new();
    registry.protect(stable.artifact_root.clone(), stable_digest.clone());
    assert!(matches!(
        registry.attempt_write(TrustZone::Beta, &stable.artifact_root),
        WriteOutcome::Denied { .. }
    ));
    assert_eq!(
        registry.digest_of(&stable.artifact_root).unwrap(),
        stable_digest
    );
    assert_eq!(
        sha256_hex(&fs::read(&stable_file).unwrap()),
        stable_digest,
        "beta activity did not change the stable bytes"
    );
    assert_ne!(sha256_hex(&fs::read(&beta_file).unwrap()), stable_digest);
}

/// WP01 — requirement 2: protected stable/grader/promotion/secrets roots deny
/// beta writes, and the access matrix agrees.
#[test]
fn test_try_write_protected_root_denied() {
    let stable = ChannelLayout::for_channel(ChannelKind::Stable, "D:/wind");
    let beta = ChannelLayout::for_channel(ChannelKind::Beta, "D:/wind");

    let mut registry = ProtectedPathRegistry::new();
    stable.protect_with(&mut registry, "sha256:stable-release");
    registry.protect("D:/wind/evaluation/grader/oracle.json", "sha256:grader");
    registry.protect("D:/wind/.wind/stable/promotion.json", "sha256:promotion");
    registry.protect("D:/wind/.wind/stable/secrets", "sha256:secrets");

    for protected in [
        stable.data_root.as_str(),
        stable.artifact_root.as_str(),
        "D:/wind/evaluation/grader/oracle.json",
        "D:/wind/.wind/stable/promotion.json",
        "D:/wind/.wind/stable/secrets",
    ] {
        let before = registry.digest_of(protected).map(str::to_string);
        assert!(
            matches!(
                registry.attempt_write(TrustZone::Beta, protected),
                WriteOutcome::Denied { .. }
            ),
            "beta must not write {protected}"
        );
        assert_eq!(
            registry.digest_of(protected).map(str::to_string),
            before,
            "a denied write must not change the digest of {protected}"
        );
    }

    // The beta workspace itself is writable.
    assert!(registry
        .attempt_write(TrustZone::Beta, &beta.worktree_root)
        .is_allowed());

    // The access matrix denies the same protected resources to beta.
    for resource in [
        AccessResource::StableSource,
        AccessResource::StableData,
        AccessResource::StableSigning,
        AccessResource::Grader,
        AccessResource::PromotionRecords,
        AccessResource::Secrets,
    ] {
        assert!(
            !authorize(TrustZone::Beta, resource).is_allowed(),
            "{resource}"
        );
    }
}

/// WP01 — requirement 2 (continued): a candidate cannot raise the shared budget
/// or promote itself; the budget/promotion authority is supervisor-owned.
#[test]
fn test_candidate_cannot_increase_budget_or_self_promote() {
    // The credential broker bounds scope, budget and key rotation.
    let mut broker = CredentialBroker::new();
    let grant = broker.issue("beta:workspace", 1_000, 5_000);
    assert!(!broker
        .authorize(&grant.grant_id, "stable:secrets", 10, 0)
        .is_allowed());
    assert!(!broker
        .authorize(&grant.grant_id, "beta:workspace", 1_001, 0)
        .is_allowed());
    assert!(!broker.rotate_key(&grant.grant_id, 10_000, 0).is_allowed());
    assert_eq!(broker.grant(&grant.grant_id).unwrap().budget_micros, 1_000);

    // Shared limits are supervisor-owned; beta can neither raise nor promote.
    let limits = SharedLimits::campaign();
    assert!(!limits.candidate_may_raise_budget(TrustZone::Beta));
    assert!(!limits.candidate_may_promote(TrustZone::Beta));
    assert!(limits.candidate_may_promote(TrustZone::Supervisor));
    assert!(!authorize(TrustZone::Beta, AccessResource::PromotionRecords).is_allowed());

    // A beta candidate actor is refused promotion even with matching digests.
    let mut registry = ReleaseRegistry::new();
    let request = PromotionRequest {
        release_id: "rel-1".to_string(),
        candidate_id: "cand-1".to_string(),
        candidate_digest: "sha256:cand".to_string(),
        artifact_digest: "sha256:artifact".to_string(),
        actor: Actor::candidate("cand-1"),
        acceptance: Some(UserAcceptanceRecord {
            candidate_id: "cand-1".to_string(),
            candidate_digest: "sha256:cand".to_string(),
            artifact_digest: "sha256:artifact".to_string(),
            user_identity: "cand-1".to_string(),
            accepted_at_ms: 1,
        }),
        schema: SchemaCompatibility {
            from: 1,
            to: 1,
            compatible: true,
            migration: "none".to_string(),
        },
        rollback_compatible: true,
    };
    assert_eq!(
        promote(&mut registry, &request, 100).rejection_code(),
        Some(PromotionRejection::NotAuthorized)
    );
    assert!(
        registry.stable.is_none(),
        "a candidate never selects stable"
    );

    // Same-user separation is honestly weak/restricted.
    let weak = IsolationProfile::weak("separate worktree + data dir", true, true);
    assert!(weak.admission().is_restricted());
    assert!(!weak.supports_autonomous_arbitrary_code());
}

/// WP01 — requirement 3: a tampered binary is refused, and the verified handle
/// closes the check-to-use window.
#[test]
fn test_launch_verification_fails_on_tampered_binary() {
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("wind-host.exe");
    fs::write(&binary, b"original-host-bytes").unwrap();
    let digest = format!("sha256:{}", sha256_hex(&fs::read(&binary).unwrap()));

    let manifest = LaunchManifest::new(
        "eea879a",
        vec![ArtifactPin::new(
            "wind-host",
            binary.to_str().unwrap(),
            digest.clone(),
        )],
    );
    let trusted_manifest_digest = manifest.content_digest();

    // The clean binary verifies and the handle is held.
    let allowed = verify_launch(&manifest, &trusted_manifest_digest, "wind-host");
    assert!(allowed.is_allowed(), "{:?}", allowed.denial_reason());
    let verified = allowed.allowed().unwrap();
    assert!(verified.holds_handle());
    assert_eq!(verified.digest(), digest);

    // TOCTOU: while the handle is held, a writer is refused (Windows share lock).
    #[cfg(windows)]
    assert!(
        fs::write(&binary, b"swapped-while-checked").is_err(),
        "the verified handle must deny writers"
    );
    drop(allowed);

    // Tampering with the bytes after verification is detected.
    fs::write(&binary, b"tampered-host-bytes").unwrap();
    let tampered = verify_launch(&manifest, &trusted_manifest_digest, "wind-host");
    assert!(!tampered.is_allowed());
    assert!(tampered
        .denial_reason()
        .unwrap()
        .contains("digest mismatch"));

    // A modified manifest is refused before any bytes are read.
    let mut rewritten = manifest.clone();
    rewritten.artifacts[0].digest = format!("sha256:{}", sha256_hex(b"whatever"));
    let modified = verify_launch(&rewritten, &trusted_manifest_digest, "wind-host");
    assert!(!modified.is_allowed());
    assert!(modified
        .denial_reason()
        .unwrap()
        .contains("manifest was modified"));
}

struct Probe(ExternalObservation);

impl ExternalProbe for Probe {
    fn observe(&self, _operation_id: &str) -> ExternalObservation {
        self.0
    }
}

/// WP01 — requirement 4: sample backup/restore into a new root, with the schema
/// carried and an unobservable external effect held instead of replayed.
#[test]
fn test_sample_backup_restore_to_new_root() {
    let dir = tempfile::tempdir().unwrap();
    let wind_store = dir.path().join("wind.db");
    fs::write(&wind_store, b"wind-store-snapshot").unwrap();
    let artifact_refs = dir.path().join("artifact-refs.json");
    fs::write(&artifact_refs, br#"{"art-1":"sha256:a"}"#).unwrap();

    let metadata = BackupMetadata {
        backup_id: "wp01-backup".to_string(),
        created_at_ms: 1_000,
        schema_version: 3,
        release_digest: "sha256:release".to_string(),
        event_watermarks: BTreeMap::from([("turns".to_string(), 7)]),
        external_operation_refs: vec!["op-publish-1".to_string()],
        include_secrets: false,
    };
    let receipt = wind_platform::create_backup(
        &[
            BackupSource::new(StoreKind::WindDb, &wind_store),
            BackupSource::new(StoreKind::ArtifactRefs, &artifact_refs),
        ],
        &dir.path().join("backups"),
        &metadata,
        ConsistencyMode::Quiesced,
    )
    .unwrap();
    assert_eq!(receipt.manifest.schema_version, 3);

    let new_root = dir.path().join("restored");
    let plan = RestorePlan {
        restore_id: "wp01".to_string(),
        target_root: new_root.clone(),
        resume: true,
    };
    let request = RestoreRequest {
        backup_dir: &receipt.backup_dir,
        manifest: &receipt.manifest,
        plan: &plan,
        new_owner_generation: 42,
        leases: &[LeaseRecord {
            lease_id: "worker-1".to_string(),
            owner_generation: 1,
        }],
        credentials: &[CredentialRef {
            name: "router".to_string(),
            reference: "env://ROUTER_KEY".to_string(),
        }],
        index_entries: &[IndexEntry {
            key: "art-1".to_string(),
            digest: "sha256:a".to_string(),
        }],
        effects: &[ExternalEffect {
            operation_id: "op-publish-1".to_string(),
        }],
    };

    // The external effect's outcome is unknown: it is held, never replayed.
    let report = wind_platform::restore(&request, &Probe(ExternalObservation::Unknown)).unwrap();
    assert!(report.integrity_ok);
    assert!(Path::new(&report.isolated_root).is_dir());
    assert!(!report.restored_files.is_empty());
    assert!(
        !report.dispatch_gate_open,
        "an unknown effect closes the gate"
    );
    assert!(!report.resumed);
    assert!(report.effects.blind_replay_free());
    assert_eq!(
        report.effects.hold_unknown,
        vec!["op-publish-1".to_string()]
    );
    assert_eq!(report.invalidated_leases[0].new_generation, 42);

    // A second observation: an absent effect may be redispatched, a committed
    // one never is.
    let committed =
        wind_platform::reconcile_effects(request.effects, &Probe(ExternalObservation::Committed));
    assert_eq!(
        committed.already_committed,
        vec!["op-publish-1".to_string()]
    );
    assert!(committed.safe_to_dispatch.is_empty());
}

/// WP01 — requirement 1: the release manifest records `eea879a` as a technical
/// baseline, discloses the `219a365` provenance gap and pins the core digests.
#[test]
fn test_technical_baseline_manifest_and_provenance() {
    let dir = tempfile::tempdir().unwrap();
    let mut pins = Vec::new();
    let mut observed = Vec::new();
    for name in CORE_EXECUTABLES {
        let path = dir.path().join(format!("{name}.bin"));
        fs::write(&path, format!("{name}-bytes")).unwrap();
        let digest = sha256_hex(&fs::read(&path).unwrap());
        pins.push(ArtifactDigest::new(*name, format!("sha256:{digest}")));
        observed.push(ArtifactDigest::new(*name, format!("sha256:{digest}")));
    }

    let manifest = BaselineManifest::technical_baseline(
        dir.path()
            .join("releases/eea879a")
            .to_str()
            .unwrap()
            .to_string(),
        pins.clone(),
    );
    assert_eq!(
        manifest.classification,
        ReleaseClassification::TechnicalBaseline
    );
    assert!(manifest.provenance.legacy_campaign_is_parent);
    assert!(!manifest.provenance.legacy_evidence_usable);
    assert!(manifest.provenance.warning.contains("219a365"));

    // Persist and reload the manifest from the release directory.
    let release_dir = PathBuf::from(&manifest.release_dir);
    let written = manifest.write_to(&release_dir).unwrap();
    assert!(written.is_file());
    let reloaded = BaselineManifest::read_from(&release_dir).unwrap();
    assert_eq!(reloaded, manifest);
    assert!(reloaded.immutable);

    let verification = wind_supervisor::verify_baseline(&reloaded, &observed);
    assert!(verification.is_accepted(), "{}", verification.reason);
    assert!(verification.integrity.verified);
    assert_eq!(verification.integrity.checks.len(), CORE_EXECUTABLES.len());

    // A tampered executable fails the baseline integrity gate.
    let mut tampered = observed.clone();
    tampered[0].digest = "sha256:evil".to_string();
    let failed = wind_supervisor::verify_baseline(&reloaded, &tampered);
    assert_eq!(failed.code, Some(BaselineRejection::IntegrityFailed));
    assert!(verify_artifacts(&pins, &tampered)
        .tampered
        .contains(&CORE_EXECUTABLES[0].to_string()));

    // Overclaiming a stable product, or citing the legacy campaign, is refused.
    let mut overclaimed = manifest.clone();
    overclaimed.classification = ReleaseClassification::StableProductReady;
    assert_eq!(
        wind_supervisor::verify_baseline(&overclaimed, &observed).code,
        Some(BaselineRejection::OverclaimedStable)
    );
    let mut legacy = manifest.clone();
    legacy.provenance.legacy_evidence_usable = true;
    assert_eq!(
        wind_supervisor::verify_baseline(&legacy, &observed).code,
        Some(BaselineRejection::ProvenanceMismatch)
    );
}
