//! The evaluation runner: one fixed configuration for candidate and baseline
//! (WA09.P3.T2).
//!
//! Candidate and baseline are always run with the same task set, model, config,
//! budget, environment and repeat count, so an observed difference is
//! attributable to the artifact. The runner is a port; the tests use a
//! deterministic in-memory runner, while a real deployment can bind it to the
//! isolated beta environment.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

use crate::tasks::{EvaluationTask, TaskSplit};
use crate::EvaluationError;

string_enum!(
    /// The terminal outcome of one task run.
    TaskOutcome {
        Success => "SUCCESS",
        Failure => "FAILURE",
        Error => "ERROR",
        Timeout => "TIMEOUT",
    }
);

/// Conditions that must be identical for a fair comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationConfig {
    pub model: String,
    pub config_digest: String,
    pub budget_micros: u64,
    pub environment_digest: String,
    pub repeats: u32,
}

impl EvaluationConfig {
    pub fn same_conditions(&self, other: &Self) -> bool {
        self.model == other.model
            && self.config_digest == other.config_digest
            && self.budget_micros == other.budget_micros
            && self.environment_digest == other.environment_digest
            && self.repeats == other.repeats
    }

    fn validate(&self) -> Result<(), EvaluationError> {
        if self.repeats == 0 {
            return Err(EvaluationError::ConditionMismatch {
                detail: "repeats must be >= 1".to_string(),
            });
        }
        if self.model.trim().is_empty()
            || self.config_digest.trim().is_empty()
            || self.environment_digest.trim().is_empty()
        {
            return Err(EvaluationError::ConditionMismatch {
                detail: "model, config and environment must be named".to_string(),
            });
        }
        Ok(())
    }
}

/// One observation of one task in one repeat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskRun {
    pub task_id: String,
    pub split: TaskSplit,
    pub repeat: u32,
    pub outcome: TaskOutcome,
    pub cost_micros: u64,
    pub latency_ms: u64,
    pub peak_resources_mb: u64,
    /// How many human/evaluator interventions were needed.
    pub interventions: u32,
    /// Whether the run recovered from an intermediate failure.
    pub recovered: bool,
    /// Whether the run understood effects across modules/components.
    pub cross_module_verified: bool,
}

impl TaskRun {
    pub fn is_success(&self) -> bool {
        self.outcome == TaskOutcome::Success
    }

    pub fn needed_intervention(&self) -> bool {
        self.interventions > 0
    }
}

/// A runner produces observations for one artifact.
pub trait EvaluationRunner {
    fn run(&mut self, task: &EvaluationTask, repeat: u32, config: &EvaluationConfig) -> TaskRun;
}

/// The full result of running one artifact against a task set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuiteReport {
    pub artifact_digest: String,
    pub task_set_digest: String,
    pub config: EvaluationConfig,
    pub runs: Vec<TaskRun>,
}

impl SuiteReport {
    /// Candidate and baseline must have run under identical conditions.
    pub fn ensure_same_conditions(&self, other: &Self) -> Result<(), EvaluationError> {
        if self.task_set_digest != other.task_set_digest {
            return Err(EvaluationError::ConditionMismatch {
                detail: format!(
                    "task sets differ: {} vs {}",
                    self.task_set_digest, other.task_set_digest
                ),
            });
        }
        if !self.config.same_conditions(&other.config) {
            return Err(EvaluationError::ConditionMismatch {
                detail: "config/model/budget/environment/repeats differ".to_string(),
            });
        }
        Ok(())
    }

    pub fn runs_for(&self, split: TaskSplit) -> Vec<&TaskRun> {
        self.runs.iter().filter(|run| run.split == split).collect()
    }
}

/// Run every task `config.repeats` times with one fixed configuration.
pub fn run_suite<R: EvaluationRunner>(
    runner: &mut R,
    tasks: &[&EvaluationTask],
    task_set_digest: &str,
    config: &EvaluationConfig,
    artifact_digest: &str,
) -> Result<SuiteReport, EvaluationError> {
    config.validate()?;
    let mut runs = Vec::new();
    for task in tasks {
        for repeat in 0..config.repeats {
            runs.push(runner.run(task, repeat, config));
        }
    }
    Ok(SuiteReport {
        artifact_digest: artifact_digest.to_string(),
        task_set_digest: task_set_digest.to_string(),
        config: config.clone(),
        runs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct AlwaysSuccess;

    impl EvaluationRunner for AlwaysSuccess {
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
                peak_resources_mb: 1,
                interventions: 0,
                recovered: false,
                cross_module_verified: true,
            }
        }
    }

    fn task(id: &str) -> EvaluationTask {
        EvaluationTask {
            id: id.to_string(),
            split: TaskSplit::Regression,
            prompt: "p".to_string(),
            weight: 1,
            max_cost_micros: 100,
            timeout_ms: 100,
            oracle_digest: "sha256:o".to_string(),
        }
    }

    #[test]
    fn a_suite_runs_every_task_repeats_times() {
        let tasks = [task("a"), task("b")];
        let refs: Vec<&EvaluationTask> = tasks.iter().collect();
        let config = EvaluationConfig {
            model: "m".to_string(),
            config_digest: "c".to_string(),
            budget_micros: 100,
            environment_digest: "e".to_string(),
            repeats: 3,
        };
        let report = run_suite(&mut AlwaysSuccess, &refs, "t", &config, "a").unwrap();
        assert_eq!(report.runs.len(), 6);
    }

    #[test]
    fn differing_conditions_are_refused() {
        let base = SuiteReport {
            artifact_digest: "a".to_string(),
            task_set_digest: "t".to_string(),
            config: EvaluationConfig {
                model: "m".to_string(),
                config_digest: "c".to_string(),
                budget_micros: 100,
                environment_digest: "e".to_string(),
                repeats: 1,
            },
            runs: vec![],
        };
        let mut other = base.clone();
        other.config.model = "m2".to_string();
        assert!(base.ensure_same_conditions(&other).is_err());
    }
}
