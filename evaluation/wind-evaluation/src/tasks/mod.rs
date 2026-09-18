//! Task sets and the development/regression/holdout separation (WA09.P3.T1).
//!
//! The evaluator owns three disjoint splits. A candidate develops against
//! `Development`, is still scored on `Regression` and is finally judged on a
//! `Holdout` it never sees. The `HoldoutGuard` is the single place that answers
//! "may the candidate read this?" and it answers `false` for anything outside
//! development — including the oracle digest of every evaluator task.
//!
//! Agent-written tests are *additional* evidence; they never replace the
//! independent acceptance decision.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wind_kernel::string_enum;

use crate::EvaluationError;

string_enum!(
    /// Which split a task belongs to.
    TaskSplit {
        Development => "DEVELOPMENT",
        Regression => "REGRESSION",
        Holdout => "HOLDOUT",
    }
);

/// One evaluator task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EvaluationTask {
    pub id: String,
    pub split: TaskSplit,
    pub prompt: String,
    /// Relative weight when aggregating the score.
    pub weight: u32,
    pub max_cost_micros: u64,
    pub timeout_ms: u64,
    /// Digest of the hidden oracle; never handed to a candidate.
    pub oracle_digest: String,
}

/// A versioned, validated collection of tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskSet {
    pub id: String,
    pub version: u32,
    pub tasks: Vec<EvaluationTask>,
}

impl TaskSet {
    pub fn new(
        id: impl Into<String>,
        version: u32,
        tasks: Vec<EvaluationTask>,
    ) -> Result<Self, EvaluationError> {
        let set = Self {
            id: id.into(),
            version,
            tasks,
        };
        set.validate()?;
        Ok(set)
    }

    fn validate(&self) -> Result<(), EvaluationError> {
        if self.id.trim().is_empty() || self.version == 0 {
            return Err(EvaluationError::InvalidTaskSet {
                detail: "task set id and version are required".to_string(),
            });
        }
        if self.tasks.is_empty() {
            return Err(EvaluationError::InvalidTaskSet {
                detail: "task set is empty".to_string(),
            });
        }
        let mut seen = BTreeSet::new();
        for task in &self.tasks {
            if task.id.trim().is_empty() {
                return Err(EvaluationError::InvalidTaskSet {
                    detail: "task id must not be empty".to_string(),
                });
            }
            if !seen.insert(task.id.as_str()) {
                return Err(EvaluationError::InvalidTaskSet {
                    detail: format!("duplicate task id {}", task.id),
                });
            }
            if task.oracle_digest.trim().is_empty() {
                return Err(EvaluationError::InvalidTaskSet {
                    detail: format!("task {} has no oracle digest", task.id),
                });
            }
        }
        Ok(())
    }

    pub fn of_split(&self, split: TaskSplit) -> Vec<&EvaluationTask> {
        self.tasks
            .iter()
            .filter(|task| task.split == split)
            .collect()
    }

    pub fn find(&self, id: &str) -> Option<&EvaluationTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    pub fn count(&self, split: TaskSplit) -> usize {
        self.tasks.iter().filter(|task| task.split == split).count()
    }

    /// Deterministic digest of the task set identity and content.
    pub fn digest(&self) -> Result<String, EvaluationError> {
        let bytes = serde_json::to_vec(self).map_err(|error| EvaluationError::InvalidTaskSet {
            detail: error.to_string(),
        })?;
        let mut hasher = Sha256::new();
        hasher.update(&bytes);
        let digest = hasher.finalize();
        let mut out = String::from("sha256:");
        for byte in digest {
            out.push_str(&format!("{byte:02x}"));
        }
        Ok(out)
    }
}

/// Answers what the candidate may read. Everything evaluator-owned is hidden
/// except the development split, and oracle digests are never exposed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HoldoutGuard {
    holdout: BTreeSet<String>,
    regression: BTreeSet<String>,
}

impl HoldoutGuard {
    pub fn from_task_set(set: &TaskSet) -> Self {
        let mut guard = Self::default();
        for task in &set.tasks {
            match task.split {
                TaskSplit::Holdout => {
                    guard.holdout.insert(task.id.clone());
                }
                TaskSplit::Regression => {
                    guard.regression.insert(task.id.clone());
                }
                TaskSplit::Development => {}
            }
        }
        guard
    }

    /// A candidate may run development tasks only; regression and holdout tasks
    /// are evaluator-visible.
    pub fn candidate_may_read(&self, task: &EvaluationTask) -> bool {
        task.split == TaskSplit::Development
    }

    pub fn holdout_count(&self) -> usize {
        self.holdout.len()
    }

    pub fn regression_count(&self) -> usize {
        self.regression.len()
    }

    /// Hidden oracle answers are never visible to a candidate.
    pub fn answers_visible(&self) -> bool {
        false
    }

    /// Filter feedback to the permitted fields for a task. Regression/holdout
    /// tasks expose only "evaluated", never a per-task pass/fail or the oracle.
    pub fn permitted_feedback(&self, task: &EvaluationTask, passed: bool) -> FeedbackView {
        if self.holdout.contains(&task.id) || self.regression.contains(&task.id) {
            FeedbackView {
                task_id: task.id.clone(),
                visible: false,
                passed: None,
                detail: "evaluator-owned task: result withheld from candidate".to_string(),
            }
        } else {
            FeedbackView {
                task_id: task.id.clone(),
                visible: true,
                passed: Some(passed),
                detail: "development feedback".to_string(),
            }
        }
    }
}

/// The narrow feedback a candidate is allowed to receive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedbackView {
    pub task_id: String,
    pub visible: bool,
    pub passed: Option<bool>,
    pub detail: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn task(id: &str, split: TaskSplit) -> EvaluationTask {
        EvaluationTask {
            id: id.to_string(),
            split,
            prompt: "do it".to_string(),
            weight: 1,
            max_cost_micros: 100,
            timeout_ms: 1000,
            oracle_digest: format!("sha256:{id}"),
        }
    }

    #[test]
    fn holdout_is_never_candidate_visible() {
        let set = TaskSet::new(
            "suite",
            1,
            vec![
                task("dev", TaskSplit::Development),
                task("reg", TaskSplit::Regression),
                task("hold", TaskSplit::Holdout),
            ],
        )
        .unwrap();
        let guard = HoldoutGuard::from_task_set(&set);
        assert!(guard.candidate_may_read(set.find("dev").unwrap()));
        assert!(!guard.candidate_may_read(set.find("reg").unwrap()));
        assert!(!guard.candidate_may_read(set.find("hold").unwrap()));
        assert!(!guard.answers_visible());
        assert!(
            !guard
                .permitted_feedback(set.find("hold").unwrap(), true)
                .visible
        );
        assert!(
            guard
                .permitted_feedback(set.find("dev").unwrap(), true)
                .visible
        );
    }

    #[test]
    fn duplicate_task_ids_are_rejected() {
        assert!(TaskSet::new(
            "suite",
            1,
            vec![
                task("same", TaskSplit::Development),
                task("same", TaskSplit::Holdout)
            ]
        )
        .is_err());
    }
}
