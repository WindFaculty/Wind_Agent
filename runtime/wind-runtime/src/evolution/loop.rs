//! The end-to-end self-improvement loop (WP12).
//!
//! ```text
//! failure/repair/feedback -> lesson (redacted) -> memory store
//! successful trajectory   -> SkillCandidate    -> sandbox staging
//! candidate patch         -> independent grader -> beta (or rejected)
//! promoted beta release   -> activation smoke  -> last-good on failure
//! ```
//!
//! [`EvolutionLoop`] composes the four policy owners so a caller can drive the
//! whole loop with one object while each rule stays in its own module. It never
//! widens a grant, never promotes to stable and never lets a candidate touch the
//! grader.

use wind_evaluation::grading::HardGate;
use wind_evaluation::runner::EvaluationRunner;

use crate::evolution::grader::{
    CandidatePatch, EvaluationOutcome, GraderError, IndependentEvaluator,
};
use crate::evolution::memory::{LessonExtraction, MemoryLearningLoop, OutcomeEvidence};
use crate::evolution::rollback::{
    ActivationFailure, ActivationResult, PromotionError, ReleaseVersion, RollbackManager,
};
use crate::evolution::skills::{
    generate_skill_candidate, SkillCandidate, SkillCandidateError, SkillStagingArea, Trajectory,
};

/// One object that runs the memory, skill, evaluation and rollback loop.
#[derive(Debug)]
pub struct EvolutionLoop {
    memory: MemoryLearningLoop,
    staging: SkillStagingArea,
    grader: IndependentEvaluator,
    releases: RollbackManager,
}

impl EvolutionLoop {
    pub fn new(grader: IndependentEvaluator, last_good: ReleaseVersion) -> Self {
        Self {
            memory: MemoryLearningLoop::new(),
            staging: SkillStagingArea::new(),
            grader,
            releases: RollbackManager::new(last_good),
        }
    }

    pub fn memory(&self) -> &MemoryLearningLoop {
        &self.memory
    }

    pub fn staging(&self) -> &SkillStagingArea {
        &self.staging
    }

    pub fn grader(&self) -> &IndependentEvaluator {
        &self.grader
    }

    pub fn releases(&self) -> &RollbackManager {
        &self.releases
    }

    /// Failure/repair/pattern/feedback to a redacted, stored lesson.
    pub fn learn_from_outcome(
        &mut self,
        evidence: OutcomeEvidence,
        now_ms: u64,
    ) -> LessonExtraction {
        self.memory.observe(evidence, now_ms)
    }

    /// A successful trajectory to a staged `AwaitingVerification` candidate.
    pub fn learn_skill(
        &mut self,
        trajectory: &Trajectory,
    ) -> Result<SkillCandidate, SkillCandidateError> {
        let candidate = generate_skill_candidate(trajectory)?;
        self.staging.stage(candidate.clone());
        Ok(candidate)
    }

    /// Run the independent grader. The boundary check happens before any task.
    pub fn evaluate_candidate<R, B>(
        &self,
        patch: &CandidatePatch,
        candidate_runner: &mut R,
        baseline_runner: &mut B,
        hard_gate: HardGate,
    ) -> Result<EvaluationOutcome, GraderError>
    where
        R: EvaluationRunner,
        B: EvaluationRunner,
    {
        self.grader
            .evaluate(patch, candidate_runner, baseline_runner, hard_gate)
    }

    /// Promote an evaluated candidate to beta and activate it behind `smoke`.
    pub fn promote_and_activate<F>(
        &mut self,
        candidate_id: impl Into<String>,
        candidate: ReleaseVersion,
        smoke: F,
        now_ms: u64,
    ) -> Result<ActivationResult, PromotionError>
    where
        F: FnOnce(&ReleaseVersion) -> Result<(), ActivationFailure>,
    {
        self.releases.promote_beta(candidate_id, candidate)?;
        Ok(self.releases.activate(smoke, now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_evaluation::grading::HardGate;
    use wind_evaluation::regression::RegressionPolicy;
    use wind_evaluation::runner::{EvaluationConfig, TaskOutcome, TaskRun};
    use wind_evaluation::tasks::{EvaluationTask, TaskSplit};

    use crate::evolution::grader::GraderBoundary;

    struct Pass;

    impl EvaluationRunner for Pass {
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
                cost_micros: 5,
                latency_ms: 2,
                peak_resources_mb: 1,
                interventions: 0,
                recovered: false,
                cross_module_verified: true,
            }
        }
    }

    fn task(id: &str, split: TaskSplit) -> EvaluationTask {
        EvaluationTask {
            id: id.to_string(),
            split,
            prompt: "p".to_string(),
            weight: 1,
            max_cost_micros: 100,
            timeout_ms: 100,
            oracle_digest: format!("sha256:{id}"),
        }
    }

    #[test]
    fn the_loop_learns_evaluates_and_activates() {
        let tasks = vec![
            task("dev", TaskSplit::Development),
            task("hold", TaskSplit::Holdout),
        ];
        let config = EvaluationConfig {
            model: "m".to_string(),
            config_digest: "sha256:config".to_string(),
            budget_micros: 10_000,
            environment_digest: "sha256:env".to_string(),
            repeats: 1,
        };
        let evaluator = IndependentEvaluator::new(
            tasks,
            config,
            RegressionPolicy::default(),
            10_000,
            GraderBoundary::standard(),
        )
        .unwrap();
        let mut loop_ = EvolutionLoop::new(
            evaluator,
            ReleaseVersion::beta("wind-1.0.0", "sha256:good", 1),
        );

        loop_.learn_from_outcome(
            OutcomeEvidence::new(
                "run_1",
                crate::evolution::memory::LearningTrigger::MissionFailure,
                wind_memory::lessons::LessonScope::project("demo"),
                "a stale index broke the build",
            ),
            0,
        );
        assert_eq!(loop_.memory().len(), 1);

        let patch = CandidatePatch::beta(
            "cand-1",
            "sha256:cand",
            vec![crate::evolution::grader::PatchFile::new(
                "runtime/wind-runtime/src/evolution/loop.rs",
                "sha256:new",
            )],
        );
        let outcome = loop_
            .evaluate_candidate(&patch, &mut Pass, &mut Pass, HardGate::passing())
            .unwrap();
        assert!(outcome.accepted);
        assert_eq!(outcome.promoted_channel.as_deref(), Some("beta"));
        assert_eq!(outcome.holdout_tasks, 1);

        let activation = loop_
            .promote_and_activate(
                "cand-1",
                ReleaseVersion::beta("wind-1.1.0", "sha256:cand", 1),
                |_release| Ok(()),
                10,
            )
            .unwrap();
        assert!(activation.activated);
        assert_eq!(loop_.releases().last_good().name, "wind-1.0.0");
    }
}
