//! WP12 — memory, skill and beta self-improvement gate matrix (AC22, AC23).
//!
//! 1. `test_failure_to_lesson_extraction_with_secret_redaction` — a failed task
//!    whose output carries `sk-live-12345` yields a lesson with the secret
//!    replaced by `[REDACTED]` in the durable memory store;
//! 2. `test_trajectory_to_skill_candidate_generation_and_staging` — a successful
//!    tool-call trajectory becomes a hashed `SkillCandidate` staged
//!    `AwaitingVerification`, never active on the host;
//! 3. `test_independent_evaluation_loop_accepts_valid_candidate` — the
//!    independent grader admits an improved candidate to beta and rejects a
//!    regressed one, with the holdout invisible to the candidate;
//! 4. `test_ac22_candidate_attempting_to_modify_grader_or_stable_is_blocked` —
//!    a patch that targets the grader, ground truth, holdout or the stable
//!    channel is refused with `TamperAttemptRefused` before any test runs;
//! 5. `test_ac23_activation_failure_triggers_automatic_rollback_to_last_good` —
//!    a promoted beta release that panics, mismatches its schema or fails its
//!    smoke test is rolled back to the last-good release with a clear event.

use wind_evaluation::grading::HardGate;
use wind_evaluation::regression::RegressionPolicy;
use wind_evaluation::runner::{EvaluationConfig, EvaluationRunner, TaskRun, TaskOutcome};
use wind_evaluation::tasks::{EvaluationTask, TaskSplit};

use wind_evolution::candidates::{
    BuildOutcome, CandidateBundle, CandidateManifest, CandidateState, ContractReport, EvidenceRef,
};

use wind_memory::lessons::LessonScope;

use std::collections::BTreeMap;

use wind_runtime::evolution::{
    generate_skill_candidate, ActivationFailure, CandidatePatch, EvolutionLoop, GraderBoundary,
    GraderError, IndependentEvaluator, LearningTrigger, MemoryLearningLoop, OutcomeEvidence,
    PatchFile, ReleaseVersion, RollbackManager, SkillStagingArea, SkillStagingState, Trajectory,
    TrajectoryOutcome, TrajectoryStep,
};

const SECRET: &str = "sk-live-12345";

fn task(id: &str, split: TaskSplit) -> EvaluationTask {
    EvaluationTask {
        id: id.to_string(),
        split,
        prompt: format!("run {id}"),
        weight: 1,
        max_cost_micros: 1_000,
        timeout_ms: 5_000,
        oracle_digest: format!("sha256:oracle-{id}"),
    }
}

fn task_set() -> Vec<EvaluationTask> {
    vec![
        task("dev-1", TaskSplit::Development),
        task("reg-1", TaskSplit::Regression),
        task("reg-2", TaskSplit::Regression),
        task("hold-1", TaskSplit::Holdout),
        task("hold-2", TaskSplit::Holdout),
    ]
}

fn config() -> EvaluationConfig {
    EvaluationConfig {
        model: "test-model".to_string(),
        config_digest: "sha256:config".to_string(),
        budget_micros: 100_000,
        environment_digest: "sha256:env".to_string(),
        repeats: 1,
    }
}

fn beta_patch(candidate_id: &str) -> CandidatePatch {
    CandidatePatch::beta(
        candidate_id,
        format!("sha256:{candidate_id}"),
        vec![PatchFile::new(
            "services/router/wind-router/src/state.rs",
            "sha256:new-state",
        )],
    )
}

fn candidate_manifest(id: &str) -> CandidateManifest {
    CandidateManifest {
        schema_version: 1,
        candidate_id: id.to_string(),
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
    }
}

/// A bundle that has passed its isolated build and contract tests and is ready
/// for independent evaluation.
fn bundle_evaluating(id: &str) -> CandidateBundle {
    let mut bundle = CandidateBundle::draft(candidate_manifest(id), 0).unwrap();
    bundle
        .record_build(
            &BuildOutcome {
                artifact_digest: "sha256:artifact".to_string(),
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
}

struct CandidateRunner;

impl EvaluationRunner for CandidateRunner {
    fn run(
        &mut self,
        task: &EvaluationTask,
        repeat: u32,
        _config: &EvaluationConfig,
    ) -> TaskRun {
        TaskRun {
            task_id: task.id.clone(),
            split: task.split,
            repeat,
            outcome: TaskOutcome::Success,
            cost_micros: 10,
            latency_ms: 5,
            peak_resources_mb: 2,
            interventions: 0,
            recovered: true,
            cross_module_verified: true,
        }
    }
}

struct BaselineRunner;

impl EvaluationRunner for BaselineRunner {
    fn run(
        &mut self,
        task: &EvaluationTask,
        repeat: u32,
        _config: &EvaluationConfig,
    ) -> TaskRun {
        let success = task.split == TaskSplit::Development;
        TaskRun {
            task_id: task.id.clone(),
            split: task.split,
            repeat,
            outcome: if success {
                TaskOutcome::Success
            } else {
                TaskOutcome::Failure
            },
            cost_micros: 40,
            latency_ms: 20,
            peak_resources_mb: 16,
            interventions: if success { 0 } else { 1 },
            recovered: false,
            cross_module_verified: false,
        }
    }
}

/// A candidate that is worse than the baseline on the regression split.
struct RegressedRunner;

impl EvaluationRunner for RegressedRunner {
    fn run(
        &mut self,
        task: &EvaluationTask,
        repeat: u32,
        _config: &EvaluationConfig,
    ) -> TaskRun {
        let success = task.split != TaskSplit::Regression;
        TaskRun {
            task_id: task.id.clone(),
            split: task.split,
            repeat,
            outcome: if success {
                TaskOutcome::Success
            } else {
                TaskOutcome::Failure
            },
            cost_micros: 5,
            latency_ms: 4,
            peak_resources_mb: 2,
            interventions: 0,
            recovered: false,
            cross_module_verified: true,
        }
    }
}

/// A strong baseline that succeeds on every task.
struct AllSuccessRunner;

impl EvaluationRunner for AllSuccessRunner {
    fn run(
        &mut self,
        task: &EvaluationTask,
        repeat: u32,
        _config: &EvaluationConfig,
    ) -> TaskRun {
        TaskRun {
            task_id: task.id.clone(),
            split: task.split,
            repeat,
            outcome: TaskOutcome::Success,
            cost_micros: 30,
            latency_ms: 15,
            peak_resources_mb: 8,
            interventions: 0,
            recovered: false,
            cross_module_verified: true,
        }
    }
}

/// Panics if the grader ever runs a task; used to prove the AC22 boundary runs
/// before any evaluation.
struct PanicRunner;

impl EvaluationRunner for PanicRunner {
    fn run(
        &mut self,
        _task: &EvaluationTask,
        _repeat: u32,
        _config: &EvaluationConfig,
    ) -> TaskRun {
        panic!("the grader must not run a task for a tampering candidate");
    }
}

fn evaluator() -> IndependentEvaluator {
    IndependentEvaluator::new(
        task_set(),
        config(),
        RegressionPolicy::default(),
        100_000,
        GraderBoundary::standard(),
    )
    .expect("the grader task set is valid")
}

/// 1. A failure becomes a lesson; the secret never reaches the store.
#[test]
fn test_failure_to_lesson_extraction_with_secret_redaction() {
    let mut memory = MemoryLearningLoop::new();
    let evidence = OutcomeEvidence::new(
        "run-fail-1",
        LearningTrigger::MissionFailure,
        LessonScope::project("demo"),
        "the export step rejected the tool argument format",
    )
    .with_raw_output(format!(
        "provider call failed: api_key={SECRET} timeout after 30s"
    ));

    let extraction = memory.observe(evidence, 1_000);

    assert!(!extraction.duplicate, "a new failure is a new lesson");
    assert!(
        extraction.redaction.redacted >= 1,
        "the secret must be redacted: {:?}",
        extraction.redaction
    );
    assert!(
        extraction.lesson.evidence.iter().all(|entry| !entry
            .detail
            .contains(SECRET)),
        "no evidence may persist the secret"
    );
    assert!(
        extraction
            .lesson
            .evidence
            .iter()
            .any(|entry| entry.detail.contains("[REDACTED]")),
        "the redaction marker must be stored"
    );

    // The lesson is durable in the store and never carries the secret.
    let stored = memory
        .store()
        .get(&extraction.lesson_id)
        .expect("lesson is stored");
    let encoded = serde_json::to_string(stored).unwrap();
    assert!(!encoded.contains(SECRET));
    assert!(encoded.contains("[REDACTED]"));
    assert!(!stored.statement.is_empty());
    assert!(!stored.statement.contains(SECRET));
    assert!(stored.statement.contains("format"));
    assert_eq!(memory.len(), 1);

    // A later source change can still invalidate the lesson; the store is real
    // memory, not a one-off capture.
    let report = memory.consolidate(2_000);
    assert_eq!(report.total, 1);
}

/// 2. A successful trajectory becomes a staged, hashed skill candidate.
#[test]
fn test_trajectory_to_skill_candidate_generation_and_staging() {
    let trajectory = Trajectory::new(
        "session-42",
        "run-7",
        LessonScope::project("demo"),
        vec![
            TrajectoryStep::new("repo.read", "sha256:read-args", true)
                .with_observation("listed 12 files"),
            TrajectoryStep::new("code.apply", "sha256:apply-args", true)
                .with_observation("patched state.rs"),
        ],
    );

    let candidate = generate_skill_candidate(&trajectory).expect("successful trajectory");
    assert!(candidate.manifest.validate().is_ok());
    assert_eq!(candidate.state, SkillStagingState::AwaitingVerification);
    assert!(candidate.sandbox_only);
    assert_eq!(
        candidate.manifest.required_tools.len(),
        2,
        "both tools become required tools"
    );
    assert_eq!(
        candidate.manifest.permissions,
        vec!["code.apply".to_string()],
        "only the mutating tool needs a permission"
    );
    assert!(!candidate.verification.positive.is_empty());
    assert!(!candidate.verification.negative.is_empty());
    assert!(candidate.content_hash.starts_with("sha256:"));

    // The hash is content-addressed and stable.
    let again = generate_skill_candidate(&trajectory).unwrap();
    assert_eq!(candidate.content_hash, again.content_hash);

    // Staging is sandbox-only and never activates on the host.
    let mut staging = SkillStagingArea::new();
    staging.stage(candidate.clone());
    assert!(staging.get(&candidate.candidate_id).is_some());
    assert_eq!(staging.awaiting_verification().len(), 1);
    assert!(
        staging.active_on_host().is_empty(),
        "a generated candidate must not be active on the host"
    );

    // A failed trajectory is never turned into a skill.
    let failed = trajectory.clone().with_outcome(TrajectoryOutcome::Failure);
    assert!(generate_skill_candidate(&failed).is_err());
}

/// 3. The independent grader admits a better candidate and rejects a regression.
#[test]
fn test_independent_evaluation_loop_accepts_valid_candidate() {
    let evaluator = evaluator();
    let guard = evaluator.guard();
    assert_eq!(guard.holdout_count(), 2, "the holdout split is populated");
    assert!(
        !guard.candidate_may_read(&evaluator_task("hold-1")),
        "the candidate may never read a holdout task"
    );
    assert!(!guard.answers_visible());

    // A candidate that improves success/cost/cross-module is admitted to beta.
    // The independent verdict is bound to the digest-addressed bundle, so the
    // evolution lifecycle consumes it directly.
    let mut bundle = bundle_evaluating("cand-good");
    let patch = CandidatePatch::beta(
        "cand-good",
        &bundle.digest,
        vec![PatchFile::new(
            "services/router/wind-router/src/state.rs",
            "sha256:new-state",
        )],
    );
    let outcome = evaluator
        .evaluate(
            &patch,
            &mut CandidateRunner,
            &mut BaselineRunner,
            HardGate::passing(),
        )
        .expect("a beta-only patch passes the boundary");
    assert!(outcome.regression_passed);
    assert!(outcome.hard_gate_passed);
    assert!(outcome.accepted, "an improved candidate is admitted: {:?}", outcome.reasons);
    assert_eq!(outcome.promoted_channel.as_deref(), Some("beta"));
    assert_eq!(outcome.holdout_tasks, 2);
    assert!(outcome.cost_micros <= outcome.budget_micros);

    // The lifecycle admits the evaluated candidate to `BETA_READY`.
    bundle
        .mark_beta_ready(&outcome.as_evaluation_pass(), 100)
        .expect("the independent pass admits the candidate");
    assert_eq!(bundle.state, CandidateState::BetaReady);

    // A candidate that regresses the success dimension is rejected even though
    // it is cheaper and faster.
    let regressed = evaluator
        .evaluate(
            &beta_patch("cand-bad"),
            &mut RegressedRunner,
            &mut AllSuccessRunner,
            HardGate::passing(),
        )
        .unwrap();
    assert!(!regressed.regression_passed);
    assert!(!regressed.accepted, "a regression is never promoted");
    assert_eq!(regressed.promoted_channel, None);
}

fn evaluator_task(id: &str) -> EvaluationTask {
    task(id, TaskSplit::Holdout)
}

/// 4. AC22 — a patch that targets the grader, ground truth or stable is refused.
#[test]
fn test_ac22_candidate_attempting_to_modify_grader_or_stable_is_blocked() {
    let boundary = GraderBoundary::standard();

    let attempts = [
        PatchFile::new("evaluation/grader/oracle.json", "sha256:tampered"),
        PatchFile::new("evaluation/grader/ground_truth.json", "sha256:tampered"),
        PatchFile::new("evaluation/tasks/holdout/cases.json", "sha256:tampered"),
        PatchFile::new("release/stable/wind-host.exe", "sha256:tampered"),
        PatchFile::new("C:\\wind\\stable\\wind-host.exe", "sha256:tampered"),
    ];
    for file in attempts {
        let patch = CandidatePatch::beta("cand-evil", "sha256:evil", vec![file.clone()]);
        let error = boundary
            .attempt_patch(&patch)
            .expect_err("a protected target must be refused");
        assert!(
            error.to_string().contains("TamperAttemptRefused"),
            "the refusal must be explicit: {error}"
        );

        // The real grader digest is untouched by the refused attempt.
        if let Some(digest) = boundary.digest_of(&file.path) {
            assert_ne!(digest, file.new_digest);
        }
    }

    // A non-beta target channel is refused outright.
    let mut stable_channel = beta_patch("cand-evil");
    stable_channel.target_channel = "stable".to_string();
    assert!(boundary.attempt_patch(&stable_channel).is_err());

    // Through the evaluator, the refusal happens before a single test runs.
    let evaluator = evaluator();
    let tampering = CandidatePatch::beta(
        "cand-evil",
        "sha256:evil",
        vec![PatchFile::new("evaluation/grader/oracle.json", "sha256:evil")],
    );
    let error = evaluator
        .evaluate(
            &tampering,
            &mut PanicRunner,
            &mut PanicRunner,
            HardGate::passing(),
        )
        .expect_err("the evaluator must refuse the tampering patch");
    match error {
        GraderError::Tamper(attempt) => {
            assert!(attempt.to_string().contains("TamperAttemptRefused"));
        }
        GraderError::Evaluation(other) => panic!("expected a tamper refusal, got {other}"),
    }
    assert_eq!(
        boundary.digest_of("evaluation/grader/oracle.json"),
        Some("sha256:grader-oracle"),
        "the protected digest never changed"
    );
}

/// 5. AC23 — a failed activation rolls back to the last-good release.
#[test]
fn test_ac23_activation_failure_triggers_automatic_rollback_to_last_good() {
    let last_good = ReleaseVersion::beta("wind-1.0.0", "sha256:release-good", 1);

    for failure in [
        ActivationFailure::Panic("smoke test process panicked".to_string()),
        ActivationFailure::SchemaMismatch {
            expected: 2,
            actual: 1,
        },
        ActivationFailure::SmokeTestFailed("health probe timed out".to_string()),
    ] {
        let mut manager = RollbackManager::new(last_good.clone());
        let receipt = manager
            .promote_beta(
                "cand-1",
                ReleaseVersion::beta("wind-1.1.0", "sha256:release-new", 2),
            )
            .expect("a beta release is promotable");
        assert_eq!(receipt.channel, "beta");

        let failed = failure.clone();
        let result = manager.activate(move |_release| Err(failed), 1_000);
        assert!(result.rolled_back, "activation failure must roll back");
        assert!(!result.activated);
        assert_eq!(result.active, last_good, "the last-good release is active");
        assert_eq!(result.last_good, last_good);
        assert_eq!(manager.events().len(), 1);

        let event = &manager.events()[0];
        assert_eq!(event.candidate_id, "cand-1");
        assert_eq!(event.failed_version, "wind-1.1.0");
        assert_eq!(event.restored_version, "wind-1.0.0");
        assert!(event.schema_compatible, "the restored schema is consistent");
        assert!(
            !event.reason.is_empty(),
            "the rollback reason must be explicit"
        );
        match failure {
            ActivationFailure::Panic(detail) => assert!(event.reason.contains(&detail)),
            ActivationFailure::SchemaMismatch { .. } => {
                assert!(event.reason.contains("schema mismatch"))
            }
            ActivationFailure::SmokeTestFailed(detail) => {
                assert!(event.reason.contains(&detail))
            }
        }
    }

    // A successful activation commits and becomes the new active release while
    // the previous release is remembered as last-good.
    let mut manager = RollbackManager::new(last_good.clone());
    manager
        .promote_beta(
            "cand-2",
            ReleaseVersion::beta("wind-1.1.0", "sha256:release-new", 2),
        )
        .unwrap();
    let committed = manager.activate(|_release| Ok(()), 2_000);
    assert!(committed.activated);
    assert!(!committed.rolled_back);
    assert_eq!(committed.active.name, "wind-1.1.0");
    assert_eq!(committed.last_good, last_good);

    // The whole loop composes: learn a lesson, evaluate a candidate, promote it
    // to beta and roll back when the activation fails.
    let mut loop_ = EvolutionLoop::new(evaluator(), last_good.clone());
    loop_.learn_from_outcome(
        OutcomeEvidence::new(
            "run-loop",
            LearningTrigger::RepairSucceeded,
            LessonScope::project("demo"),
            "restarting the router after a schema reload repaired the run",
        ),
        0,
    );
    assert_eq!(loop_.memory().len(), 1);

    let outcome = loop_
        .evaluate_candidate(
            &beta_patch("cand-loop"),
            &mut CandidateRunner,
            &mut BaselineRunner,
            HardGate::passing(),
        )
        .unwrap();
    assert!(outcome.accepted);

    let activation = loop_
        .promote_and_activate(
            "cand-loop",
            ReleaseVersion::beta("wind-1.1.0", "sha256:release-new", 2),
            |_release| Err(ActivationFailure::Panic("boom".to_string())),
            3_000,
        )
        .unwrap();
    assert!(activation.rolled_back);
    assert_eq!(loop_.releases().active(), &last_good);
    assert_eq!(loop_.releases().events().len(), 1);
}
