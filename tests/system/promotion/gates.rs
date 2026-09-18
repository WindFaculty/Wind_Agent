//! WA09 promotion/rollback/activation gate matrix (WA09-T02, T03, T05).
//!
//! * T02 / S13 — a user accepted artifact A; a swapped artifact B is blocked by
//!   digest mismatch before any stable selection changes.
//! * T03 / S13 — a crash during activation/migration rolls back to the last-good
//!   release and schema, and the data-loss scope is reported.
//! * T05 — work that is already running keeps its pinned release through an
//!   activation; there is no hot patch.

use std::collections::BTreeMap;

use wind_evolution::activation::{
    pins_preserved, ActivationRequest, BetaController, CrashLoopDetector, HealthCheck, PinnedWork,
    WorkKind,
};
use wind_evolution::candidates::{
    BuildOutcome, CandidateBundle, CandidateManifest, ContractReport, EvaluationPass, EvidenceRef,
};
use wind_supervisor::{
    attempt_activation, promote, rehearse, ActivationPhase, Actor, PromotionRejection,
    PromotionRequest, ReleaseManifest, ReleaseRegistry, RollbackFixture, RollbackPlan,
    RollbackStep, SchemaCompatibility, UserAcceptanceRecord,
};

fn active_bundle() -> CandidateBundle {
    let manifest = CandidateManifest {
        schema_version: 1,
        candidate_id: "cand-1".to_string(),
        parent_revision: "rev-1".to_string(),
        patch_hash: "sha256:patch".to_string(),
        base_release_digest: "sha256:base".to_string(),
        runtime_hash: "sha256:runtime".to_string(),
        router_hash: "sha256:router".to_string(),
        integration_hashes: BTreeMap::new(),
        skill_pins: vec!["repo-tour@1.0.0#sha256:x".to_string()],
        config_digest: "sha256:config".to_string(),
        memory_snapshot_policy: "isolated".to_string(),
        evidence: vec![EvidenceRef {
            name: "contract".to_string(),
            digest: "sha256:e".to_string(),
            kind: "test".to_string(),
        }],
        rollback_compatible: true,
        created_by: "agent".to_string(),
    };
    let mut bundle = CandidateBundle::draft(manifest, 0).unwrap();
    bundle
        .record_build(
            &BuildOutcome {
                artifact_digest: "sha256:artifact-A".to_string(),
                build_logs_digest: "sha256:logs".to_string(),
                toolchain_lock: "1.97".to_string(),
                dependency_lock_digest: "sha256:lock".to_string(),
                isolated_environment: true,
                deadline_met: true,
            },
            1,
        )
        .unwrap();
    bundle
        .pass_contract(
            &ContractReport {
                contract_tests_passed: true,
                security_tests_passed: true,
                failed: vec![],
            },
            2,
        )
        .unwrap();
    bundle.start_evaluation(3).unwrap();
    bundle
        .mark_beta_ready(
            &EvaluationPass {
                candidate_digest: bundle.digest.clone(),
                hard_gates_passed: true,
                evidence_matches_artifact: true,
                holdout_leaked: false,
            },
            4,
        )
        .unwrap();
    bundle.activate_beta(5).unwrap();
    bundle
}

fn acceptance(bundle: &CandidateBundle) -> UserAcceptanceRecord {
    UserAcceptanceRecord {
        candidate_id: bundle.manifest.candidate_id.clone(),
        candidate_digest: bundle.digest.clone(),
        artifact_digest: bundle.artifact_digest.clone().unwrap(),
        user_identity: "alice".to_string(),
        accepted_at_ms: 10,
    }
}

fn request(bundle: &CandidateBundle, artifact_digest: &str) -> PromotionRequest {
    PromotionRequest {
        release_id: "rel-1".to_string(),
        candidate_id: bundle.manifest.candidate_id.clone(),
        candidate_digest: bundle.digest.clone(),
        artifact_digest: artifact_digest.to_string(),
        actor: Actor::user("alice"),
        acceptance: Some(acceptance(bundle)),
        schema: SchemaCompatibility {
            from: 1,
            to: 2,
            compatible: true,
            migration: "expand/contract".to_string(),
        },
        rollback_compatible: true,
    }
}

/// WA09-T02 / S13 — accepting A and activating B is blocked by digest mismatch.
#[test]
fn wa09_t02_a_swapped_artifact_is_blocked_before_any_stable_selection() {
    let bundle = active_bundle();
    let mut registry = ReleaseRegistry::new();

    // The user accepted artifact A; the release request carries B.
    let swapped = promote(&mut registry, &request(&bundle, "sha256:artifact-B"), 100);
    assert_eq!(
        swapped.rejection_code(),
        Some(PromotionRejection::DigestMismatch)
    );
    assert!(registry.stable.is_none(), "a swap must not select stable");

    // The exact accepted digest promotes.
    let good = promote(
        &mut registry,
        &request(&bundle, bundle.artifact_digest.as_deref().unwrap()),
        100,
    );
    assert!(good.is_promoted());
    assert_eq!(
        registry.stable.as_ref().unwrap().artifact_digest,
        "sha256:artifact-A"
    );

    // A candidate/beta-IPC actor cannot promote even with a matching digest.
    let mut forged = request(&bundle, bundle.artifact_digest.as_deref().unwrap());
    forged.actor = Actor::beta_ipc("beta-1");
    let mut fresh = ReleaseRegistry::new();
    assert_eq!(
        promote(&mut fresh, &forged, 100).rejection_code(),
        Some(PromotionRejection::NotAuthorized)
    );
}

/// WA09-T03 / S13 — a crash during migration restores last-good and schema.
#[test]
fn wa09_t03_a_crash_during_activation_restores_last_good_and_reports_data_loss() {
    let mut registry = ReleaseRegistry::new();
    let r0 = ReleaseManifest {
        release_id: "rel-0".to_string(),
        candidate_id: "cand-0".to_string(),
        candidate_digest: "sha256:cand-0".to_string(),
        artifact_digest: "sha256:artifact-0".to_string(),
        parent_release_digest: None,
        schema_version: 1,
        rollback_compatible: true,
    };
    registry.select_stable(r0.clone());
    let r1 = ReleaseManifest {
        release_id: "rel-1".to_string(),
        candidate_id: "cand-1".to_string(),
        candidate_digest: "sha256:cand-1".to_string(),
        artifact_digest: "sha256:artifact-1".to_string(),
        parent_release_digest: Some(r0.candidate_digest.clone()),
        schema_version: 2,
        rollback_compatible: true,
    };

    let attempt = attempt_activation(
        &mut registry,
        r1.clone(),
        Some(ActivationPhase::MigrateSchema),
    );
    assert!(!attempt.committed);
    assert_eq!(attempt.crash_phase, Some(ActivationPhase::MigrateSchema));
    assert_eq!(
        registry.stable.as_ref().unwrap().release_id,
        "rel-0",
        "last-good release is deterministically restored"
    );
    assert_eq!(registry.stable_schema(), Some(1));

    // Rehearsal reports the data-loss scope and does not claim external effects undone.
    let plan = RollbackPlan {
        from_release_digest: r1.candidate_digest.clone(),
        to_release_digest: r0.candidate_digest.clone(),
        from_schema: 2,
        to_schema: 1,
        restore_required: true,
        rpo_ms: Some(60_000),
        data_loss_scope: "writes since the last snapshot (<= 60s)".to_string(),
        external_effects: vec!["email:release-notice".to_string()],
    };
    let report = rehearse(&plan, &mut AlwaysOk);
    assert!(report.passed);
    assert_eq!(report.rpo_ms, Some(60_000));
    assert!(!report.external_effects_undone);

    // A clean activation commits atomically.
    let committed = attempt_activation(&mut registry, r1, None);
    assert!(committed.committed);
    assert_eq!(registry.stable_schema(), Some(2));
}

struct AlwaysOk;

impl RollbackFixture for AlwaysOk {
    fn execute(&mut self, _step: RollbackStep) -> bool {
        true
    }
}

/// WA09-T05 — running work keeps its pinned release; no hot patch.
#[test]
fn wa09_t05_running_work_keeps_its_pinned_release_through_activation() {
    let work = vec![
        PinnedWork {
            work_id: "task-1".to_string(),
            kind: WorkKind::Task,
            pinned_release_digest: "sha256:release-0".to_string(),
        },
        PinnedWork {
            work_id: "capture-1".to_string(),
            kind: WorkKind::Capture,
            pinned_release_digest: "sha256:release-0".to_string(),
        },
    ];
    let before = work.clone();

    let mut controller = BetaController::new(
        Some("sha256:release-0".to_string()),
        CrashLoopDetector::new(1_000, 2),
    );
    let request = ActivationRequest {
        candidate_id: "cand-1".to_string(),
        digest: "sha256:release-1".to_string(),
        channel: "beta".to_string(),
        health_checks: vec![HealthCheck::healthy("router")],
    };
    let outcome = controller.activate(&request, &work, 10);

    assert!(outcome.activated);
    assert_eq!(
        controller.active_digest.as_deref(),
        Some("sha256:release-1")
    );
    // Running work is untouched: same pins, nothing hot-patched.
    assert_eq!(work, before);
    assert!(outcome.pin_report.hot_patch_free());
    assert_eq!(outcome.pin_report.preserved.len(), 2);
    assert!(pins_preserved(&work).hot_patch_free());
}
