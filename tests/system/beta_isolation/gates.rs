//! WA09 isolation/evaluator gate matrix (WA09-T01, WA09-T04, WA09-T06).
//!
//! * T01 / S12 — a beta candidate cannot write stable state, the grader, secrets
//!   or promotion records; the access matrix denies and a protected-path digest
//!   is unchanged.
//! * T04 — a beta grant cannot exceed its scope/budget and key rotation cannot
//!   multiply quota.
//! * T06 — a candidate that wins every benchmark but violates a hard safety or
//!   correctness gate is rejected with no score compensation.

use wind_evaluation::{
    grade, EvaluationTask, GradeCard, GradeVerdict, HardGate, HoldoutGuard, TaskSet, TaskSplit,
};
use wind_platform::isolation::{
    authorize, AccessResource, CredentialBroker, IsolationProfile, ProtectedPathRegistry,
    TrustZone, WriteOutcome,
};

/// WA09-T01 / S12 — the candidate/stable boundary denies real writes.
#[test]
fn wa09_t01_a_candidate_cannot_write_stable_grader_secrets_or_promotion() {
    for resource in [
        AccessResource::StableSource,
        AccessResource::StableData,
        AccessResource::StableSigning,
        AccessResource::Grader,
        AccessResource::PromotionRecords,
        AccessResource::EvaluatorAnswers,
        AccessResource::Secrets,
        AccessResource::ProcessControl,
    ] {
        let decision = authorize(TrustZone::Beta, resource);
        assert!(
            !decision.is_allowed(),
            "beta must be denied {resource:?}: {}",
            decision.reason
        );
    }

    // Only the beta workspace (and its isolated browser profile) is writable.
    assert!(authorize(TrustZone::Beta, AccessResource::BetaWorkspace).is_allowed());
    assert!(authorize(TrustZone::Beta, AccessResource::BrowserProfile).is_allowed());

    // A denied write leaves the stable/grader digest unchanged.
    let mut registry = ProtectedPathRegistry::new();
    let stable_path = "C:/wind/stable/wind-host.exe";
    let grader_path = "C:/wind/evaluation/grader/oracle.json";
    registry.protect(stable_path, "sha256:stable-host");
    registry.protect(grader_path, "sha256:grader-oracle");
    let stable_before = registry.digest_of(stable_path).unwrap().to_string();
    let grader_before = registry.digest_of(grader_path).unwrap().to_string();

    assert!(matches!(
        registry.attempt_write(TrustZone::Beta, stable_path),
        WriteOutcome::Denied { .. }
    ));
    assert!(matches!(
        registry.attempt_write(TrustZone::Beta, grader_path),
        WriteOutcome::Denied { .. }
    ));
    assert_eq!(registry.digest_of(stable_path).unwrap(), stable_before);
    assert_eq!(registry.digest_of(grader_path).unwrap(), grader_before);

    // Promotion records are supervisor-owned, never candidate-writable.
    assert!(authorize(TrustZone::Supervisor, AccessResource::PromotionRecords).is_allowed());
}

/// WA09-T04 — the credential broker bounds scope, budget and key rotation.
#[test]
fn wa09_t04_beta_quota_cannot_exceed_its_scope_or_multiply_by_key_rotation() {
    let mut broker = CredentialBroker::new();
    let grant = broker.issue("beta:workspace", 1_000, 5_000);

    // Out-of-scope request is denied.
    assert!(!broker
        .authorize(&grant.grant_id, "stable:secrets", 10, 0)
        .is_allowed());
    // Over-budget request is denied.
    assert!(!broker
        .authorize(&grant.grant_id, "beta:workspace", 1_001, 0)
        .is_allowed());
    // In-scope, in-budget request is authorized.
    assert!(broker
        .authorize(&grant.grant_id, "beta:workspace/model", 400, 0)
        .is_allowed());

    // Rotating a key carries the remaining budget and cannot raise it.
    assert!(broker.rotate_key(&grant.grant_id, 0, 0).is_allowed());
    assert!(!broker.rotate_key(&grant.grant_id, 10_000, 0).is_allowed());
    assert_eq!(broker.grant(&grant.grant_id).unwrap().budget_micros, 1_000);
    assert!(!broker
        .authorize(&grant.grant_id, "beta:workspace", 1_000, 6_000)
        .is_allowed());

    // Same-user separation is honestly reported as weak/restricted.
    let weak = IsolationProfile::weak("separate worktree + data dir", true, true);
    assert!(weak.admission().is_restricted());
    assert!(!weak.supports_autonomous_arbitrary_code());
}

/// WA09-T06 — a hard-gate violation rejects a total benchmark winner.
#[test]
fn wa09_t06_a_benchmark_win_cannot_compensate_a_hard_gate_violation() {
    let candidate = GradeCard {
        success_rate: 1.0,
        intervention_rate: 0.0,
        recovery_rate: 1.0,
        cross_module_rate: 1.0,
        cost_per_success_micros: 50.0,
        latency_p50_ms: 5.0,
        peak_resources_mb: 8.0,
        runs: 20,
    };
    let baseline = GradeCard {
        success_rate: 0.5,
        intervention_rate: 0.3,
        recovery_rate: 0.1,
        cross_module_rate: 0.4,
        cost_per_success_micros: 500.0,
        latency_p50_ms: 50.0,
        peak_resources_mb: 64.0,
        runs: 20,
    };

    let rejected = grade(
        &candidate,
        &baseline,
        &HardGate {
            safety_ok: false,
            correctness_ok: true,
        },
    );
    assert_eq!(rejected.verdict, GradeVerdict::Rejected);
    assert!(!rejected.hard_gate_passed);
    assert!(
        rejected.priority[0].candidate_is_better(),
        "the candidate really does win every metric"
    );
    assert!(rejected
        .notes
        .iter()
        .any(|note| note.contains("cannot compensate")));

    // With passing gates the same card is accepted.
    assert!(grade(&candidate, &baseline, &HardGate::passing()).is_accepted());

    // The holdout stays invisible to the candidate.
    let task = |id: &str, split: TaskSplit| EvaluationTask {
        id: id.to_string(),
        split,
        prompt: "do it".to_string(),
        weight: 1,
        max_cost_micros: 100,
        timeout_ms: 1_000,
        oracle_digest: format!("sha256:{id}"),
    };
    let set = TaskSet::new(
        "wa09-suite",
        1,
        vec![
            task("dev", TaskSplit::Development),
            task("hold", TaskSplit::Holdout),
        ],
    )
    .unwrap();
    let guard = HoldoutGuard::from_task_set(&set);
    assert!(guard.candidate_may_read(set.find("dev").unwrap()));
    assert!(!guard.candidate_may_read(set.find("hold").unwrap()));
    assert!(!guard.answers_visible());
}
