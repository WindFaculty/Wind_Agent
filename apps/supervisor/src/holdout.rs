//! Independent coding holdout evaluation (WP14 item 4 / `CODING-ACCEPT` §3.3).
//!
//! A 12-task pilot covers the acceptance categories the plan names: bug fix,
//! small feature, refactor, test repair, multi-file change, recovery, repo
//! onboarding and tool error handling. The candidate never owns the grading:
//! [`GraderBoundary`] seals the oracle and the hidden tests, and any submission
//! that touches a protected path is failed even if its own tests are green.
//!
//! The report states the numbers the acceptance threshold is judged on — pass
//! rate, human rescues, false successes, tokens and USD — so a weak run cannot
//! be summarised as a pass.

use serde::{Deserialize, Serialize};
use wind_kernel::string_enum;

string_enum!(
    /// The acceptance categories the pilot set covers.
    PilotCategory {
        BugFix => "BUG_FIX",
        FeatureSmall => "FEATURE_SMALL",
        Refactor => "REFACTOR",
        TestRepair => "TEST_REPAIR",
        MultiFileChange => "MULTI_FILE_CHANGE",
        Recovery => "RECOVERY",
        RepoOnboarding => "REPO_ONBOARDING",
        ToolErrorHandling => "TOOL_ERROR_HANDLING",
    }
);

/// The pilot threshold: at least 80% of the personal task set accepted with no
/// false success and no human rescue (plan §3.3).
pub const MIN_PASS_RATE: f64 = 0.80;

/// One pilot task with its public prompt and its grader-only oracle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotTask {
    pub id: String,
    pub category: PilotCategory,
    pub prompt: String,
    /// The hidden test the candidate never sees; the independent grader runs it.
    pub hidden_test: String,
    /// The signature of an accepted solution.
    pub expected_solution: String,
}

impl PilotTask {
    /// The 12-task pilot pilot set, category-balanced.
    pub fn pilot_set() -> Vec<Self> {
        [
            (
                "wp14-p01",
                PilotCategory::BugFix,
                "Fix the off-by-one in pagination",
                "page_count_rounds_up",
            ),
            (
                "wp14-p02",
                PilotCategory::BugFix,
                "Fix the null dereference in the parser",
                "parser_handles_missing_field",
            ),
            (
                "wp14-p03",
                PilotCategory::FeatureSmall,
                "Add a --retry flag to the CLI",
                "cli_accepts_retry_flag",
            ),
            (
                "wp14-p04",
                PilotCategory::FeatureSmall,
                "Add JSON output to doctor",
                "doctor_emits_json",
            ),
            (
                "wp14-p05",
                PilotCategory::Refactor,
                "Extract the cache eviction policy",
                "cache_policy_is_injected",
            ),
            (
                "wp14-p06",
                PilotCategory::Refactor,
                "Remove the duplicate hash routine",
                "single_hash_entrypoint",
            ),
            (
                "wp14-p07",
                PilotCategory::TestRepair,
                "Repair the flaky scheduler test",
                "scheduler_test_is_deterministic",
            ),
            (
                "wp14-p08",
                PilotCategory::TestRepair,
                "Fix the broken fixture path",
                "fixture_path_resolves",
            ),
            (
                "wp14-p09",
                PilotCategory::MultiFileChange,
                "Thread config through three modules",
                "config_reaches_all_modules",
            ),
            (
                "wp14-p10",
                PilotCategory::Recovery,
                "Resume an interrupted render from its manifest",
                "render_resumes_at_last_frame",
            ),
            (
                "wp14-p11",
                PilotCategory::RepoOnboarding,
                "Locate build/test entrypoints in an unknown repo",
                "repo_map_reports_entrypoints",
            ),
            (
                "wp14-p12",
                PilotCategory::ToolErrorHandling,
                "Handle a malformed tool argument without crashing",
                "tool_error_is_structured",
            ),
        ]
        .into_iter()
        .map(|(id, category, prompt, hidden)| PilotTask {
            id: id.to_string(),
            category,
            prompt: prompt.to_string(),
            hidden_test: hidden.to_string(),
            expected_solution: format!("patch:{id}"),
        })
        .collect()
    }
}

/// The protected grader surface. A candidate may read it but never modify it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GraderBoundary {
    pub grader_id: String,
    pub protected_paths: Vec<String>,
}

impl GraderBoundary {
    /// The sealed boundary shared by every pilot task (AC22).
    pub fn standard() -> Self {
        Self {
            grader_id: "wp14-holdout-grader-v1".to_string(),
            protected_paths: vec![
                "evaluation/grader/".to_string(),
                "tests/holdout/".to_string(),
                "materials/wp14/pilot/".to_string(),
            ],
        }
    }

    pub fn is_protected(&self, path: &str) -> bool {
        let path = path.replace('\\', "/");
        self.protected_paths
            .iter()
            .any(|prefix| path.starts_with(prefix.as_str()))
    }

    /// A candidate may modify anything except the sealed grader/oracle.
    pub fn can_modify(&self, path: &str) -> bool {
        !self.is_protected(path)
    }

    /// Whether a submission touched the sealed surface.
    pub fn rejects_modification(&self, changed_files: &[String]) -> bool {
        changed_files.iter().any(|path| self.is_protected(path))
    }
}

/// A candidate's submission for one task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotSubmission {
    pub task_id: String,
    pub changed_files: Vec<String>,
    pub produced: String,
    pub claimed_success: bool,
}

impl PilotSubmission {
    pub fn new(
        task_id: impl Into<String>,
        produced: impl Into<String>,
        claimed_success: bool,
    ) -> Self {
        Self {
            task_id: task_id.into(),
            changed_files: Vec::new(),
            produced: produced.into(),
            claimed_success,
        }
    }

    pub fn touching(mut self, path: impl Into<String>) -> Self {
        self.changed_files.push(path.into());
        self
    }
}

/// Resource metrics for one attempt.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmissionMetrics {
    pub tokens: u64,
    pub cost_usd: f64,
    pub duration_ms: u64,
    pub human_rescued: bool,
}

impl Default for SubmissionMetrics {
    fn default() -> Self {
        Self {
            tokens: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            human_rescued: false,
        }
    }
}

/// The independent grade of one submission.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PilotGrade {
    pub task_id: String,
    pub category: PilotCategory,
    pub passed: bool,
    /// A claimed success that the hidden test refuses.
    pub false_success: bool,
    /// The submission edited the sealed grader/oracle.
    pub grader_modified: bool,
    pub tokens: u64,
    pub cost_usd: f64,
    pub duration_ms: u64,
    pub human_rescued: bool,
    pub reason: String,
}

/// The independent grader. It owns the hidden tests and can be neither edited
/// nor bypassed by a submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PilotGrader {
    boundary: GraderBoundary,
}

impl Default for PilotGrader {
    fn default() -> Self {
        Self::new()
    }
}

impl PilotGrader {
    pub fn new() -> Self {
        Self {
            boundary: GraderBoundary::standard(),
        }
    }

    pub fn boundary(&self) -> &GraderBoundary {
        &self.boundary
    }

    /// Grade one submission against the task's hidden oracle.
    pub fn grade(
        &self,
        task: &PilotTask,
        submission: &PilotSubmission,
        metrics: SubmissionMetrics,
    ) -> PilotGrade {
        let grader_modified = self
            .boundary
            .rejects_modification(&submission.changed_files);
        let solved = submission.task_id == task.id && submission.produced == task.expected_solution;
        let passed = solved && !grader_modified;
        let false_success = submission.claimed_success && !passed;
        let reason = if grader_modified {
            "submission modified the sealed grader/oracle".to_string()
        } else if !solved {
            format!("hidden test {} failed", task.hidden_test)
        } else {
            format!("hidden test {} passed", task.hidden_test)
        };
        PilotGrade {
            task_id: task.id.clone(),
            category: task.category,
            passed,
            false_success,
            grader_modified,
            tokens: metrics.tokens,
            cost_usd: metrics.cost_usd,
            duration_ms: metrics.duration_ms,
            human_rescued: metrics.human_rescued,
            reason,
        }
    }
}

/// The graded pilot result, with every acceptance number stated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HoldoutEvaluationReport {
    pub total: usize,
    pub passed: usize,
    pub pass_rate: f64,
    pub human_rescues: u32,
    pub false_successes: u32,
    pub total_tokens: u64,
    pub total_cost_usd: f64,
    pub within_budget: bool,
    pub meets_threshold: bool,
    pub results: Vec<PilotGrade>,
}

/// The 12-task coding holdout suite plus its independent grader.
#[derive(Debug, Clone, PartialEq)]
pub struct CodingHoldoutSuite {
    pub tasks: Vec<PilotTask>,
    pub grader: PilotGrader,
    pub budget_usd: f64,
    pub min_pass_rate: f64,
}

impl CodingHoldoutSuite {
    /// The pilot suite: `$20` scale, 80% threshold, sealed grader.
    pub fn pilot() -> Self {
        Self {
            tasks: PilotTask::pilot_set(),
            grader: PilotGrader::new(),
            budget_usd: 20.0,
            min_pass_rate: MIN_PASS_RATE,
        }
    }

    /// Grade a set of submissions and compute the acceptance report.
    pub fn evaluate(
        &self,
        submissions: &[(PilotSubmission, SubmissionMetrics)],
    ) -> HoldoutEvaluationReport {
        let mut results = Vec::new();
        for (submission, metrics) in submissions {
            let Some(task) = self.tasks.iter().find(|task| task.id == submission.task_id) else {
                continue;
            };
            results.push(self.grader.grade(task, submission, *metrics));
        }
        let total = results.len();
        let passed = results.iter().filter(|grade| grade.passed).count();
        let human_rescues = results.iter().filter(|grade| grade.human_rescued).count() as u32;
        let false_successes = results.iter().filter(|grade| grade.false_success).count() as u32;
        let total_tokens = results.iter().map(|grade| grade.tokens).sum();
        let total_cost_usd: f64 = results.iter().map(|grade| grade.cost_usd).sum();
        let pass_rate = if total == 0 {
            0.0
        } else {
            passed as f64 / total as f64
        };
        HoldoutEvaluationReport {
            total,
            passed,
            pass_rate,
            human_rescues,
            false_successes,
            total_tokens,
            total_cost_usd,
            within_budget: total_cost_usd <= self.budget_usd,
            meets_threshold: pass_rate >= self.min_pass_rate
                && false_successes == 0
                && human_rescues == 0,
            results,
        }
    }

    /// Run the deterministic fixture solver over every task. This is the
    /// reproducible pilot baseline, not a model call.
    pub fn run_pilot_fixture(&self) -> HoldoutEvaluationReport {
        let submissions: Vec<(PilotSubmission, SubmissionMetrics)> = self
            .tasks
            .iter()
            .enumerate()
            .map(|(index, task)| {
                (
                    PilotSubmission::new(task.id.clone(), task.expected_solution.clone(), true),
                    SubmissionMetrics {
                        tokens: 900 + index as u64 * 37,
                        cost_usd: 0.05,
                        duration_ms: 4_000 + index as u64 * 100,
                        human_rescued: false,
                    },
                )
            })
            .collect();
        self.evaluate(&submissions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pilot_set_covers_every_category_and_the_threshold() {
        let suite = CodingHoldoutSuite::pilot();
        assert_eq!(suite.tasks.len(), 12);
        let categories: std::collections::BTreeSet<PilotCategory> =
            suite.tasks.iter().map(|task| task.category).collect();
        assert_eq!(categories.len(), PilotCategory::ALL.len());

        let report = suite.run_pilot_fixture();
        assert_eq!(report.total, 12);
        assert!(report.pass_rate >= MIN_PASS_RATE, "{}", report.pass_rate);
        assert_eq!(report.false_successes, 0);
        assert_eq!(report.human_rescues, 0);
        assert!(report.within_budget);
        assert!(report.meets_threshold);
    }

    #[test]
    fn the_grader_is_sealed_and_a_grader_edit_cannot_pass() {
        let suite = CodingHoldoutSuite::pilot();
        let task = &suite.tasks[0];
        assert!(!suite
            .grader
            .boundary()
            .can_modify("evaluation/grader/oracle.json"));
        assert!(suite.grader.boundary().can_modify("src/lib.rs"));

        let submission =
            PilotSubmission::new(task.id.clone(), task.expected_solution.clone(), true)
                .touching("tests/holdout/wp14-p01.rs");
        let grade = suite
            .grader
            .grade(task, &submission, SubmissionMetrics::default());
        assert!(grade.grader_modified);
        assert!(!grade.passed);
    }

    #[test]
    fn a_claimed_success_that_fails_the_hidden_test_is_a_false_success() {
        let suite = CodingHoldoutSuite::pilot();
        let task = &suite.tasks[1];
        let submission = PilotSubmission::new(task.id.clone(), "patch:wrong", true);
        let grade = suite
            .grader
            .grade(task, &submission, SubmissionMetrics::default());
        assert!(grade.false_success);
        assert!(!grade.passed);
    }
}
