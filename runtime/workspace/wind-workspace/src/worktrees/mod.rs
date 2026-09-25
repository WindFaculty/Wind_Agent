//! Isolated worktrees and the integration/verify pipeline (WA04.P3.T1).
//!
//! Each worker edits its own worktree from a base revision. An artifact is only
//! merged when the base still matches, the scope is respected and verification
//! passed; a conflict is recorded as an artifact and waits, never force-merged.

use serde::{Deserialize, Serialize};

/// A merge conflict persisted for later handling. The diff is stored; nothing
/// is force-overwritten.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MergeConflict {
    pub rel_path: String,
    pub base_revision: String,
    pub theirs_revision: String,
    pub diff: String,
}

impl MergeConflict {
    pub fn new(
        rel_path: impl Into<String>,
        base_revision: impl Into<String>,
        theirs_revision: impl Into<String>,
        diff: impl Into<String>,
    ) -> Self {
        Self {
            rel_path: rel_path.into(),
            base_revision: base_revision.into(),
            theirs_revision: theirs_revision.into(),
            diff: diff.into(),
        }
    }
}

/// One isolated worktree created for a task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorktreePlan {
    pub worktree_id: String,
    pub task_id: String,
    pub base_revision: String,
    pub path: String,
}

/// Inputs to the integration step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IntegrationInput {
    pub expected_base: String,
    pub actual_base: String,
    pub changed_paths: Vec<String>,
    /// Allowed path prefixes; an empty list means "no scope restriction".
    pub allowed_scope: Vec<String>,
    pub conflict: Option<MergeConflict>,
    pub tests_passed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrationRejection {
    BaseMismatch { expected: String, actual: String },
    OutOfScope { paths: Vec<String> },
    TestsFailed,
    EmptyChange,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IntegrationDecision {
    Merged { changed_paths: Vec<String> },
    Conflict { artifact: MergeConflict },
    Rejected { rejection: IntegrationRejection },
}

/// Decide whether a worker artifact may be merged into the parent.
pub fn integrate(input: &IntegrationInput) -> IntegrationDecision {
    if input.actual_base != input.expected_base {
        return IntegrationDecision::Rejected {
            rejection: IntegrationRejection::BaseMismatch {
                expected: input.expected_base.clone(),
                actual: input.actual_base.clone(),
            },
        };
    }
    if let Some(artifact) = &input.conflict {
        return IntegrationDecision::Conflict {
            artifact: artifact.clone(),
        };
    }
    if input.changed_paths.is_empty() {
        return IntegrationDecision::Rejected {
            rejection: IntegrationRejection::EmptyChange,
        };
    }
    if !input.tests_passed {
        return IntegrationDecision::Rejected {
            rejection: IntegrationRejection::TestsFailed,
        };
    }
    let out_of_scope: Vec<String> = input
        .changed_paths
        .iter()
        .filter(|path| !in_scope(path, &input.allowed_scope))
        .cloned()
        .collect();
    if !out_of_scope.is_empty() {
        return IntegrationDecision::Rejected {
            rejection: IntegrationRejection::OutOfScope {
                paths: out_of_scope,
            },
        };
    }
    IntegrationDecision::Merged {
        changed_paths: input.changed_paths.clone(),
    }
}

fn in_scope(path: &str, allowed_scope: &[String]) -> bool {
    if allowed_scope.is_empty() {
        return true;
    }
    let normalized = path.replace('\\', "/");
    allowed_scope.iter().any(|prefix| {
        let prefix = prefix.replace('\\', "/");
        let prefix = prefix.trim_end_matches('/');
        normalized == prefix || normalized.starts_with(&format!("{prefix}/"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> IntegrationInput {
        IntegrationInput {
            expected_base: "rev_1".to_string(),
            actual_base: "rev_1".to_string(),
            changed_paths: vec!["src/lib.rs".to_string()],
            allowed_scope: vec!["src".to_string()],
            conflict: None,
            tests_passed: true,
        }
    }

    #[test]
    fn a_clean_change_inside_scope_merges() {
        assert!(matches!(
            integrate(&input()),
            IntegrationDecision::Merged { .. }
        ));
    }

    #[test]
    fn a_conflict_is_stored_not_overwritten() {
        let mut candidate = input();
        candidate.conflict = Some(MergeConflict::new(
            "src/lib.rs",
            "rev_1",
            "rev_2",
            "@@ -1 +1 @@",
        ));
        match integrate(&candidate) {
            IntegrationDecision::Conflict { artifact } => {
                assert_eq!(artifact.diff, "@@ -1 +1 @@");
            }
            other => panic!("expected a stored conflict, got {other:?}"),
        }
    }

    #[test]
    fn a_stale_base_is_rejected_before_any_merge() {
        let mut candidate = input();
        candidate.actual_base = "rev_9".to_string();
        assert!(matches!(
            integrate(&candidate),
            IntegrationDecision::Rejected {
                rejection: IntegrationRejection::BaseMismatch { .. }
            }
        ));
    }

    #[test]
    fn out_of_scope_paths_are_rejected() {
        let mut candidate = input();
        candidate
            .changed_paths
            .push("config/secret.toml".to_string());
        match integrate(&candidate) {
            IntegrationDecision::Rejected {
                rejection: IntegrationRejection::OutOfScope { paths },
            } => assert_eq!(paths, vec!["config/secret.toml".to_string()]),
            other => panic!("expected out-of-scope rejection, got {other:?}"),
        }
    }

    #[test]
    fn failing_tests_block_the_merge() {
        let mut candidate = input();
        candidate.tests_passed = false;
        assert!(matches!(
            integrate(&candidate),
            IntegrationDecision::Rejected {
                rejection: IntegrationRejection::TestsFailed
            }
        ));
    }
}
