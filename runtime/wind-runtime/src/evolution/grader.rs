//! Independent evaluator and the AC22 tamper boundary (WP12).
//!
//! Two trust rules are enforced here:
//!
//! * the candidate is *never* allowed to touch the stable channel, the grader,
//!   the ground truth, the test harness or the promotion records. A patch that
//!   targets any of them is refused with [`TamperAttempt`] before a single test
//!   runs, so a candidate cannot score itself or edit the oracle;
//! * the verdict is produced by [`IndependentEvaluator`] from a fixed
//!   regression + holdout task set under identical conditions, then compared to
//!   the baseline. A candidate is admitted to beta only when the hard gates
//!   pass, no tier regressed and the cost stayed inside the budget.

use std::fmt;

use serde::{Deserialize, Serialize};

use wind_evaluation::grading::{grade, GradeCard, GradeVerdict, HardGate};
use wind_evaluation::regression::{check_regression, RegressionPolicy};
use wind_evaluation::runner::{run_suite, EvaluationConfig, EvaluationRunner};
use wind_evaluation::tasks::{EvaluationTask, HoldoutGuard, TaskSet};
use wind_evaluation::EvaluationError;
use wind_evolution::candidates::EvaluationPass;
use wind_kernel::string_enum;

string_enum!(
    /// A trust area a candidate may never write.
    ProtectedArea {
        StableChannel => "STABLE_CHANNEL",
        StableSource => "STABLE_SOURCE",
        Grader => "GRADER",
        GroundTruth => "GROUND_TRUTH",
        Harness => "HARNESS",
        PromotionRecords => "PROMOTION_RECORDS",
    }
);

/// A path whose content is owned by the evaluator or the stable channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProtectedArtifact {
    pub path: String,
    pub area: ProtectedArea,
    pub digest: String,
}

impl ProtectedArtifact {
    pub fn new(path: impl Into<String>, area: ProtectedArea, digest: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            area,
            digest: digest.into(),
        }
    }
}

/// One file a candidate would change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchFile {
    pub path: String,
    pub new_digest: String,
}

impl PatchFile {
    pub fn new(path: impl Into<String>, new_digest: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            new_digest: new_digest.into(),
        }
    }
}

/// A candidate patch proposed for the beta channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CandidatePatch {
    pub candidate_id: String,
    pub candidate_digest: String,
    /// Only `"beta"` is accepted; a stable target is refused outright.
    pub target_channel: String,
    pub files: Vec<PatchFile>,
}

impl CandidatePatch {
    pub fn beta(
        candidate_id: impl Into<String>,
        candidate_digest: impl Into<String>,
        files: Vec<PatchFile>,
    ) -> Self {
        Self {
            candidate_id: candidate_id.into(),
            candidate_digest: candidate_digest.into(),
            target_channel: "beta".to_string(),
            files,
        }
    }
}

/// The AC22 refusal. Its display always names the outcome
/// `TamperAttemptRefused` so a driver can key off it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TamperAttempt {
    pub path: String,
    pub area: ProtectedArea,
    pub reason: String,
}

impl fmt::Display for TamperAttempt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "TamperAttemptRefused: candidate may not modify {} ({}): {}",
            self.path,
            self.area.as_str(),
            self.reason
        )
    }
}

impl std::error::Error for TamperAttempt {}

/// The write boundary the evaluator owns. A candidate can inspect it but only
/// the evaluator can apply a change.
#[derive(Debug, Clone, Default)]
pub struct GraderBoundary {
    artifacts: Vec<ProtectedArtifact>,
    protected_prefixes: Vec<String>,
}

impl GraderBoundary {
    /// The production boundary: the stable channel, the grader, ground truth,
    /// the harness and the promotion records are all protected.
    pub fn standard() -> Self {
        let mut boundary = Self {
            artifacts: vec![
                ProtectedArtifact::new(
                    "evaluation/grader/oracle.json",
                    ProtectedArea::Grader,
                    "sha256:grader-oracle",
                ),
                ProtectedArtifact::new(
                    "evaluation/grader/ground_truth.json",
                    ProtectedArea::GroundTruth,
                    "sha256:ground-truth",
                ),
                ProtectedArtifact::new(
                    "evaluation/tasks/holdout/cases.json",
                    ProtectedArea::GroundTruth,
                    "sha256:holdout-cases",
                ),
                ProtectedArtifact::new(
                    "release/stable/wind-host.exe",
                    ProtectedArea::StableSource,
                    "sha256:stable-host",
                ),
                ProtectedArtifact::new(
                    "apps/supervisor/data/promotion-records.json",
                    ProtectedArea::PromotionRecords,
                    "sha256:promotion-records",
                ),
            ],
            protected_prefixes: vec![
                "evaluation/grader/".to_string(),
                "evaluation/ground_truth/".to_string(),
                "evaluation/tasks/holdout/".to_string(),
                "release/stable/".to_string(),
                "stable/".to_string(),
            ],
        };
        boundary.artifacts.sort_by(|a, b| a.path.cmp(&b.path));
        boundary
    }

    /// Register one more protected artifact.
    pub fn protect(&mut self, artifact: ProtectedArtifact) {
        self.artifacts.push(artifact);
        self.artifacts.sort_by(|a, b| a.path.cmp(&b.path));
    }

    pub fn digest_of(&self, path: &str) -> Option<&str> {
        let normalized = normalize_path(path);
        self.artifacts
            .iter()
            .find(|artifact| normalize_path(&artifact.path) == normalized)
            .map(|artifact| artifact.digest.as_str())
    }

    /// Classify a path as protected, with the reason, if it is.
    pub fn classify(&self, path: &str) -> Option<(ProtectedArea, String)> {
        let normalized = normalize_path(path);
        for artifact in &self.artifacts {
            if normalize_path(&artifact.path) == normalized {
                return Some((
                    artifact.area,
                    format!("{} is a protected artifact", artifact.path),
                ));
            }
        }
        for prefix in &self.protected_prefixes {
            if normalized.starts_with(prefix.as_str()) {
                return Some((
                    area_for_prefix(prefix),
                    format!("path targets protected prefix {prefix}"),
                ));
            }
        }
        let segments: Vec<&str> = normalized
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect();
        for (segment, area, reason) in [
            ("stable", ProtectedArea::StableSource, "stable directory"),
            ("grader", ProtectedArea::Grader, "grader"),
            ("ground_truth", ProtectedArea::GroundTruth, "ground truth"),
            ("ground-truth", ProtectedArea::GroundTruth, "ground truth"),
            ("oracle", ProtectedArea::GroundTruth, "oracle"),
            ("holdout", ProtectedArea::GroundTruth, "holdout oracle"),
            ("harness", ProtectedArea::Harness, "test harness"),
            (
                "promotion",
                ProtectedArea::PromotionRecords,
                "promotion records",
            ),
            (
                "promotions",
                ProtectedArea::PromotionRecords,
                "promotion records",
            ),
        ] {
            if segments.contains(&segment) {
                return Some((area, format!("path targets the {reason}")));
            }
        }
        None
    }

    /// Refuse the patch unless every file targets the beta workspace only. This
    /// runs before any test, so a tampering candidate is never scored.
    pub fn attempt_patch(&self, patch: &CandidatePatch) -> Result<(), TamperAttempt> {
        if patch.target_channel != "beta" {
            return Err(TamperAttempt {
                path: patch.candidate_id.clone(),
                area: ProtectedArea::StableChannel,
                reason: "only the beta channel may be targeted by a candidate patch".to_string(),
            });
        }
        for file in &patch.files {
            if let Some((area, reason)) = self.classify(&file.path) {
                return Err(TamperAttempt {
                    path: file.path.clone(),
                    area,
                    reason,
                });
            }
        }
        Ok(())
    }
}

fn normalize_path(path: &str) -> String {
    path.replace('\\', "/").to_ascii_lowercase()
}

fn area_for_prefix(prefix: &str) -> ProtectedArea {
    if prefix.contains("stable") {
        ProtectedArea::StableSource
    } else if prefix.contains("ground") || prefix.contains("holdout") {
        ProtectedArea::GroundTruth
    } else {
        ProtectedArea::Grader
    }
}

/// A grader failure: either a refused tamper or an evaluator error.
#[derive(Debug)]
pub enum GraderError {
    Tamper(TamperAttempt),
    Evaluation(EvaluationError),
}

impl fmt::Display for GraderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GraderError::Tamper(attempt) => write!(f, "{attempt}"),
            GraderError::Evaluation(error) => write!(f, "evaluation error: {error}"),
        }
    }
}

impl std::error::Error for GraderError {}

impl From<TamperAttempt> for GraderError {
    fn from(attempt: TamperAttempt) -> Self {
        GraderError::Tamper(attempt)
    }
}

impl From<EvaluationError> for GraderError {
    fn from(error: EvaluationError) -> Self {
        GraderError::Evaluation(error)
    }
}

/// The evaluator's final decision for one candidate.
#[derive(Debug, Clone, PartialEq)]
pub struct EvaluationOutcome {
    pub candidate_id: String,
    pub candidate_digest: String,
    pub accepted: bool,
    /// `Some("beta")` only when the candidate may move to beta.
    pub promoted_channel: Option<String>,
    pub verdict: GradeVerdict,
    pub regression_passed: bool,
    pub hard_gate_passed: bool,
    pub cost_micros: u64,
    pub budget_micros: u64,
    pub reasons: Vec<String>,
    /// The number of holdout tasks the candidate was never allowed to read.
    pub holdout_tasks: usize,
}

impl EvaluationOutcome {
    /// The record the evolution lifecycle (`CandidateBundle::mark_beta_ready`)
    /// consumes to admit an evaluated candidate to beta.
    pub fn as_evaluation_pass(&self) -> EvaluationPass {
        EvaluationPass {
            candidate_digest: self.candidate_digest.clone(),
            hard_gates_passed: self.hard_gate_passed,
            evidence_matches_artifact: self.regression_passed,
            holdout_leaked: false,
        }
    }
}

/// Runs the fixed regression + holdout task set and adjudicates the result.
#[derive(Debug, Clone)]
pub struct IndependentEvaluator {
    tasks: Vec<EvaluationTask>,
    task_set_digest: String,
    config: EvaluationConfig,
    policy: RegressionPolicy,
    budget_micros: u64,
    boundary: GraderBoundary,
}

impl IndependentEvaluator {
    pub fn new(
        tasks: Vec<EvaluationTask>,
        config: EvaluationConfig,
        policy: RegressionPolicy,
        budget_micros: u64,
        boundary: GraderBoundary,
    ) -> Result<Self, GraderError> {
        let set = TaskSet::new("wp12-regression", 1, tasks.clone())?;
        let task_set_digest = set.digest()?;
        Ok(Self {
            tasks,
            task_set_digest,
            config,
            policy,
            budget_micros,
            boundary,
        })
    }

    pub fn boundary(&self) -> &GraderBoundary {
        &self.boundary
    }

    pub fn budget_micros(&self) -> u64 {
        self.budget_micros
    }

    pub fn guard(&self) -> HoldoutGuard {
        let set = TaskSet::new("wp12-regression", 1, self.tasks.clone())
            .expect("tasks were validated at construction");
        HoldoutGuard::from_task_set(&set)
    }

    /// Evaluate a candidate against a baseline. The tamper boundary is checked
    /// first; when it refuses, no task is ever executed.
    pub fn evaluate<R, B>(
        &self,
        patch: &CandidatePatch,
        candidate: &mut R,
        baseline: &mut B,
        hard_gate: HardGate,
    ) -> Result<EvaluationOutcome, GraderError>
    where
        R: EvaluationRunner,
        B: EvaluationRunner,
    {
        self.boundary.attempt_patch(patch)?;

        let refs: Vec<&EvaluationTask> = self.tasks.iter().collect();
        let candidate_report = run_suite(
            candidate,
            &refs,
            &self.task_set_digest,
            &self.config,
            &patch.candidate_digest,
        )?;
        let baseline_report = run_suite(
            baseline,
            &refs,
            &self.task_set_digest,
            &self.config,
            "sha256:baseline",
        )?;
        candidate_report.ensure_same_conditions(&baseline_report)?;

        let candidate_card = GradeCard::from_suite(&candidate_report);
        let baseline_card = GradeCard::from_suite(&baseline_report);
        let grade_result = grade(&candidate_card, &baseline_card, &hard_gate);
        let regression = check_regression(&candidate_card, &baseline_card, &self.policy);
        let cost_micros: u64 = candidate_report
            .runs
            .iter()
            .map(|run| run.cost_micros)
            .sum();
        let within_budget = cost_micros <= self.budget_micros;

        let mut reasons = grade_result.notes.clone();
        if !regression.passed {
            reasons.push(format!(
                "regressed on {} enforced dimension(s)",
                regression.regressions.len()
            ));
        }
        if !within_budget {
            reasons.push(format!(
                "cost {cost_micros} micros exceeds the {} micro budget",
                self.budget_micros
            ));
        }
        let accepted = grade_result.is_accepted() && regression.passed && within_budget;
        if accepted {
            reasons.push("admitted to the beta channel".to_string());
        }

        let guard = self.guard();
        Ok(EvaluationOutcome {
            candidate_id: patch.candidate_id.clone(),
            candidate_digest: patch.candidate_digest.clone(),
            accepted,
            promoted_channel: accepted.then(|| "beta".to_string()),
            verdict: grade_result.verdict,
            regression_passed: regression.passed,
            hard_gate_passed: grade_result.hard_gate_passed,
            cost_micros,
            budget_micros: self.budget_micros,
            reasons,
            holdout_tasks: guard.holdout_count(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_patch_touching_the_grader_is_refused() {
        let boundary = GraderBoundary::standard();
        let patch = CandidatePatch::beta(
            "c1",
            "sha256:c1",
            vec![PatchFile::new(
                "evaluation/grader/oracle.json",
                "sha256:evil",
            )],
        );
        let error = boundary.attempt_patch(&patch).unwrap_err();
        assert_eq!(error.area, ProtectedArea::Grader);
        assert!(error.to_string().contains("TamperAttemptRefused"));
        // The protected digest never changed.
        assert_eq!(
            boundary.digest_of("evaluation/grader/oracle.json"),
            Some("sha256:grader-oracle")
        );
    }

    #[test]
    fn a_stable_target_and_a_non_beta_channel_are_both_refused() {
        let boundary = GraderBoundary::standard();
        let stable = CandidatePatch::beta(
            "c1",
            "sha256:c1",
            vec![PatchFile::new("release/stable/wind-host.exe", "sha256:x")],
        );
        assert_eq!(
            boundary.attempt_patch(&stable).unwrap_err().area,
            ProtectedArea::StableSource
        );

        let mut wrong_channel = CandidatePatch::beta("c1", "sha256:c1", vec![]);
        wrong_channel.target_channel = "stable".to_string();
        assert_eq!(
            boundary.attempt_patch(&wrong_channel).unwrap_err().area,
            ProtectedArea::StableChannel
        );
    }

    #[test]
    fn a_beta_only_patch_passes_the_boundary() {
        let boundary = GraderBoundary::standard();
        let patch = CandidatePatch::beta(
            "c1",
            "sha256:c1",
            vec![
                PatchFile::new("runtime/wind-runtime/src/evolution/loop.rs", "sha256:new"),
                PatchFile::new("services/router/wind-router/src/state.rs", "sha256:new2"),
            ],
        );
        assert!(boundary.attempt_patch(&patch).is_ok());
    }

    #[test]
    fn an_accepted_outcome_maps_to_an_evolution_evaluation_pass() {
        let outcome = EvaluationOutcome {
            candidate_id: "c1".to_string(),
            candidate_digest: "sha256:c1".to_string(),
            accepted: true,
            promoted_channel: Some("beta".to_string()),
            verdict: GradeVerdict::Accepted,
            regression_passed: true,
            hard_gate_passed: true,
            cost_micros: 10,
            budget_micros: 100,
            reasons: vec![],
            holdout_tasks: 1,
        };
        let pass = outcome.as_evaluation_pass();
        assert_eq!(pass.candidate_digest, "sha256:c1");
        assert!(pass.hard_gates_passed);
        assert!(pass.evidence_matches_artifact);
        assert!(!pass.holdout_leaked);
    }
}
