//! P19.3 durable working set: the wire form persistence serializes.
//!
//! The working set survives a suspended task as a [`WorkingSetSnapshot`]. On
//! resume the snapshot is restored and every file that captured a content hash
//! is revalidated against the current workspace: a hash that moved and a file
//! that disappeared both invalidate the entry (it is dropped, never silently
//! kept). Entries without a captured hash cannot be compared and stay as they
//! were.
//!
//! The `snapshot`/`restore`/`revalidate` methods themselves live in
//! `super`, beside the `WorkingSet` they belong to; this file is the
//! serializable shape and its validation.

use super::{FileState, Hypothesis, SymbolRef, TaskScope, WorkingSetError, WorkingSetParts};
use crate::history::VerificationObservation;
use serde::{Deserialize, Serialize};

/// Snapshot schema of the durable working set (P19.3).
pub const WORKING_SET_SCHEMA_VERSION: u32 = 1;

/// The serializable state of one task-scoped working set.
///
/// Persisted and restored by the composition root; it never contains
/// speculative reasoning as fact — hypotheses keep their confidence and
/// evidence references.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorkingSetSnapshot {
    pub schema_version: u32,
    pub task_id: String,
    pub task_description: String,
    pub active_files: Vec<FileState>,
    pub active_symbols: Vec<SymbolRef>,
    pub changed_files: Vec<FileState>,
    pub failed_verifications: Vec<VerificationObservation>,
    pub resolved_questions: Vec<String>,
    pub unresolved_questions: Vec<String>,
    pub hypotheses: Vec<Hypothesis>,
    pub effect_revision: u64,
}

impl WorkingSetSnapshot {
    /// Capture the parts of a working set under its task identity.
    pub fn capture(task: &TaskScope, parts: &WorkingSetParts) -> Self {
        Self {
            schema_version: WORKING_SET_SCHEMA_VERSION,
            task_id: task.id.clone(),
            task_description: task.description.clone(),
            active_files: parts.active_files.clone(),
            active_symbols: parts.active_symbols.clone(),
            changed_files: parts.changed_files.clone(),
            failed_verifications: parts.failed_verifications.clone(),
            resolved_questions: parts.resolved_questions.clone(),
            unresolved_questions: parts.unresolved_questions.clone(),
            hypotheses: parts.hypotheses.clone(),
            effect_revision: parts.effect_revision,
        }
    }

    /// Reject a snapshot written by an incompatible schema.
    pub fn validate(&self) -> Result<(), WorkingSetError> {
        if self.schema_version != WORKING_SET_SCHEMA_VERSION {
            return Err(WorkingSetError::SnapshotVersion {
                found: self.schema_version,
                expected: WORKING_SET_SCHEMA_VERSION,
            });
        }
        Ok(())
    }

    /// The task identity this snapshot belongs to.
    pub fn task(&self) -> TaskScope {
        TaskScope::new(self.task_id.clone(), self.task_description.clone())
    }
}

/// What a restart invalidated (P19.3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkingSetInvalidation {
    /// Files whose captured hash no longer matches the workspace.
    pub stale_files: Vec<String>,
    /// Files that disappeared from the workspace.
    pub missing_files: Vec<String>,
}

impl WorkingSetInvalidation {
    pub fn is_empty(&self) -> bool {
        self.stale_files.is_empty() && self.missing_files.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::evidence::ContentHash;
    use crate::history::{RuntimeObservation, VerificationObservation};
    use crate::working_set::WorkingSet;

    fn hash(value: &str) -> ContentHash {
        ContentHash::new(value).unwrap()
    }

    fn working_set() -> WorkingSet {
        let task = TaskScope::new("turn_1", "fix the bug");
        let mut working_set = WorkingSet::new(task.clone());
        working_set
            .apply_observation(
                &task,
                RuntimeObservation {
                    path: Some("bug.txt".to_string()),
                    detail: "edited ok".to_string(),
                    succeeded: true,
                    mutating: true,
                },
            )
            .unwrap();
        working_set
            .apply_verification(
                &task,
                VerificationObservation {
                    verification_id: "ver_1".to_string(),
                    passed: false,
                    detail: "check failed".to_string(),
                },
            )
            .unwrap();
        working_set
            .activate_symbol(
                &task,
                SymbolRef {
                    name: "CodingLoop::try_complete".to_string(),
                    path: Some("execution_loop.rs".to_string()),
                },
            )
            .unwrap();
        working_set
            .ask_question(&task, "is the cache invalidated?")
            .unwrap();
        working_set
            .note_hypothesis(
                &task,
                Hypothesis {
                    statement: "the retry path duplicates".to_string(),
                    confidence: 0.5,
                    evidence: vec!["ev_1".to_string()],
                },
            )
            .unwrap();
        working_set
    }

    #[test]
    fn snapshot_round_trip_preserves_the_working_set() {
        let original = working_set();
        let restored = WorkingSet::restore(original.snapshot()).unwrap();
        assert_eq!(
            restored.snapshot(),
            original.snapshot(),
            "every durable field survives the round trip"
        );
        assert!(
            restored.observations().is_empty(),
            "observations are not durable state"
        );
        assert_eq!(
            restored.unresolved_questions(),
            original.unresolved_questions()
        );
        assert_eq!(restored.hypotheses()[0].confidence, 0.5);
        assert_eq!(restored.hypotheses()[0].evidence, vec!["ev_1"]);
    }

    #[test]
    fn incompatible_schema_versions_are_rejected() {
        let mut snapshot = working_set().snapshot();
        snapshot.schema_version = 99;
        assert_eq!(
            WorkingSet::restore(snapshot).unwrap_err(),
            WorkingSetError::SnapshotVersion {
                found: 99,
                expected: WORKING_SET_SCHEMA_VERSION,
            }
        );
    }

    #[test]
    fn revalidation_drops_moved_and_missing_files() {
        let mut working_set = working_set();
        // Capture a hash for the file that exists, and record a second file
        // that will be missing.
        working_set.active_files[0].hash = Some(hash("before"));
        working_set.changed_files[0].hash = Some(hash("before"));
        working_set.active_files.push(FileState {
            path: "gone.rs".to_string(),
            detail: "read ok".to_string(),
            succeeded: true,
            mutating: false,
            hash: Some(hash("old")),
        });
        working_set.active_files.push(FileState {
            path: "unknown.rs".to_string(),
            detail: "read ok".to_string(),
            succeeded: true,
            mutating: false,
            hash: None,
        });

        let task = working_set.task().clone();
        let invalidation = working_set
            .revalidate(&task, &mut |path| match path {
                "bug.txt" => Some(hash("after")),
                "unknown.rs" => Some(hash("whatever")),
                _ => None,
            })
            .unwrap();
        assert_eq!(invalidation.stale_files, vec!["bug.txt"]);
        assert_eq!(invalidation.missing_files, vec!["gone.rs"]);
        assert!(
            working_set.changed_files().is_empty(),
            "a stale changed file never stays authoritative state"
        );
        let active: Vec<&str> = working_set
            .active_files()
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(active, vec!["unknown.rs"], "fresh and hash-less survive");
    }

    #[test]
    fn revalidation_rejects_a_foreign_task() {
        let mut working_set = working_set();
        let error = working_set
            .revalidate(&TaskScope::new("turn_2", "other"), &mut |_| None)
            .unwrap_err();
        assert!(matches!(error, WorkingSetError::ForeignTask { .. }));
    }
}
