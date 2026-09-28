//! P16.4 working-set contract: the task-scoped state of the current run.
//!
//! A working set is **task/session scoped, not long-term memory**. It never
//! crosses tasks: every mutation carries the task it came from and a foreign
//! task is rejected. P19 adds the durable form ([`WorkingSetSnapshot`]), the
//! restore path and the restart revalidation that invalidates stale entries
//! whose content hash moved while the task was suspended.
//!
//! This file holds the whole `WorkingSet` contract — construction, accessors,
//! scope-checked mutation, snapshot/restore and revalidation — so a reader who
//! greps for a method finds it beside the struct it belongs to. `snapshot.rs`
//! holds only the wire form ([`WorkingSetSnapshot`],
//! [`WorkingSetInvalidation`]) that persistence serializes.

mod snapshot;

pub use snapshot::{WorkingSetInvalidation, WorkingSetSnapshot, WORKING_SET_SCHEMA_VERSION};

use crate::evidence::ContentHash;
use crate::history::{RuntimeObservation, VerificationObservation};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use thiserror::Error;

/// The task/session identity of one working set (P16.4).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TaskScope {
    id: String,
    description: String,
}

impl TaskScope {
    pub fn new(id: impl Into<String>, description: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            description: description.into(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn description(&self) -> &str {
        &self.description
    }
}

/// One active or changed file in the working set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileState {
    pub path: String,
    /// Short deterministic detail (`read ok`, `edited ok`).
    pub detail: String,
    pub succeeded: bool,
    /// True when the observed action changed workspace state.
    pub mutating: bool,
    /// Last seen content hash, when the runtime captured one.
    pub hash: Option<ContentHash>,
}

impl FileState {
    /// A file state without a captured hash (the observation carried none).
    pub fn observed(path: impl Into<String>, detail: impl Into<String>, mutating: bool) -> Self {
        Self {
            path: path.into(),
            detail: detail.into(),
            succeeded: true,
            mutating,
            hash: None,
        }
    }

    /// Capture the last seen content hash of this file (P19.3).
    pub fn with_hash(mut self, hash: Option<ContentHash>) -> Self {
        self.hash = hash;
        self
    }
}

/// One active symbol in the working set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolRef {
    pub name: String,
    pub path: Option<String>,
}

/// A working hypothesis. Unlike a fact, it always carries its confidence and
/// the evidence ids that support it (P19.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Hypothesis {
    pub statement: String,
    pub confidence: f64,
    pub evidence: Vec<String>,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum WorkingSetError {
    #[error("task {found:?} cannot enter the working set of task {expected:?}")]
    ForeignTask { expected: String, found: String },
    #[error("unsupported working-set snapshot version {found}; expected {expected}")]
    SnapshotVersion { found: u32, expected: u32 },
    #[error("cannot record a hash for unobserved file {path:?}")]
    UnknownFile { path: String },
}

/// The full contents of one working set, as mapped/restored by the
/// composition root. P19 persistence uses the same shape.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WorkingSetParts {
    pub active_files: Vec<FileState>,
    pub active_symbols: Vec<SymbolRef>,
    pub changed_files: Vec<FileState>,
    pub observations: Vec<RuntimeObservation>,
    pub failed_verifications: Vec<VerificationObservation>,
    pub resolved_questions: Vec<String>,
    pub unresolved_questions: Vec<String>,
    pub hypotheses: Vec<Hypothesis>,
    pub effect_revision: u64,
}

/// P16.4: the task-scoped working set of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkingSet {
    task: TaskScope,
    active_files: Vec<FileState>,
    active_symbols: Vec<SymbolRef>,
    changed_files: Vec<FileState>,
    observations: Vec<RuntimeObservation>,
    failed_verifications: Vec<VerificationObservation>,
    resolved_questions: Vec<String>,
    unresolved_questions: Vec<String>,
    hypotheses: Vec<Hypothesis>,
    effect_revision: u64,
}

impl WorkingSet {
    pub fn new(task: TaskScope) -> Self {
        Self {
            task,
            active_files: Vec::new(),
            active_symbols: Vec::new(),
            changed_files: Vec::new(),
            observations: Vec::new(),
            failed_verifications: Vec::new(),
            resolved_questions: Vec::new(),
            unresolved_questions: Vec::new(),
            hypotheses: Vec::new(),
            effect_revision: 0,
        }
    }

    /// Rebuild a working set from its parts.
    ///
    /// `WorkingSetParts` carries no task of its own, so this is the one
    /// ingress where the scope invariant cannot be checked: the caller
    /// *declares* the task rather than proving it. The caller owns that
    /// promise — the composition root maps a port view that was already
    /// scoped to the turn, and [`Self::restore`] reads the task out of the
    /// snapshot. Every incremental update after this point goes through the
    /// scope-checked methods below, and they stay armed on a working set that
    /// arrived this way.
    pub fn from_parts(task: TaskScope, parts: WorkingSetParts) -> Self {
        Self {
            task,
            active_files: parts.active_files,
            active_symbols: parts.active_symbols,
            changed_files: parts.changed_files,
            observations: parts.observations,
            failed_verifications: parts.failed_verifications,
            resolved_questions: parts.resolved_questions,
            unresolved_questions: parts.unresolved_questions,
            hypotheses: parts.hypotheses,
            effect_revision: parts.effect_revision,
        }
    }

    pub fn task(&self) -> &TaskScope {
        &self.task
    }

    pub fn active_files(&self) -> &[FileState] {
        &self.active_files
    }

    pub fn active_symbols(&self) -> &[SymbolRef] {
        &self.active_symbols
    }

    pub fn changed_files(&self) -> &[FileState] {
        &self.changed_files
    }

    pub fn observations(&self) -> &[RuntimeObservation] {
        &self.observations
    }

    pub fn failed_verifications(&self) -> &[VerificationObservation] {
        &self.failed_verifications
    }

    pub fn resolved_questions(&self) -> &[String] {
        &self.resolved_questions
    }

    pub fn unresolved_questions(&self) -> &[String] {
        &self.unresolved_questions
    }

    pub fn hypotheses(&self) -> &[Hypothesis] {
        &self.hypotheses
    }

    /// Count of state-changing actions observed so far. The verification cache
    /// is only valid while this revision is unchanged.
    pub fn effect_revision(&self) -> u64 {
        self.effect_revision
    }

    /// Record one runtime observation. The observation's task must match this
    /// working set; a foreign task can never contribute state (P16.4).
    pub fn apply_observation(
        &mut self,
        origin: &TaskScope,
        observation: RuntimeObservation,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        if let Some(path) = observation.path.as_deref() {
            let normalized = path.replace('\\', "/");
            let state = FileState {
                path: normalized,
                detail: observation.detail.clone(),
                succeeded: observation.succeeded,
                mutating: observation.mutating,
                hash: None,
            };
            upsert_file(&mut self.active_files, state.clone());
            if observation.mutating {
                upsert_file(&mut self.changed_files, state);
            }
        }
        if observation.mutating {
            self.effect_revision = self.effect_revision.saturating_add(1);
        }
        self.observations.push(observation);
        Ok(())
    }

    /// Record one deterministic verification outcome. Only failures are kept
    /// as first-class state (P19 preserves failing verification).
    pub fn apply_verification(
        &mut self,
        origin: &TaskScope,
        observation: VerificationObservation,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        if !observation.passed {
            self.failed_verifications.push(observation);
        }
        Ok(())
    }

    /// Capture the last seen content hash of a file the working set already
    /// observed (P19.3). The hash is a runtime fact: recording it for a file
    /// the task never observed is an error, never a silent insert.
    pub fn record_hash(
        &mut self,
        origin: &TaskScope,
        path: &str,
        hash: ContentHash,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        let normalized = path.replace('\\', "/");
        let mut recorded = false;
        for files in [&mut self.active_files, &mut self.changed_files] {
            for file in files.iter_mut() {
                if file.path == normalized {
                    file.hash = Some(hash.clone());
                    recorded = true;
                }
            }
        }
        if !recorded {
            return Err(WorkingSetError::UnknownFile { path: normalized });
        }
        Ok(())
    }

    pub fn activate_symbol(
        &mut self,
        origin: &TaskScope,
        symbol: SymbolRef,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        self.active_symbols.retain(|known| known != &symbol);
        self.active_symbols.push(symbol);
        Ok(())
    }

    /// Hypotheses always carry confidence and evidence references; they are
    /// never stored as facts.
    pub fn note_hypothesis(
        &mut self,
        origin: &TaskScope,
        hypothesis: Hypothesis,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        self.hypotheses.push(hypothesis);
        Ok(())
    }

    pub fn ask_question(
        &mut self,
        origin: &TaskScope,
        question: impl Into<String>,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        self.unresolved_questions.push(question.into());
        Ok(())
    }

    /// Move one unresolved question to the resolved list.
    pub fn resolve_question(
        &mut self,
        origin: &TaskScope,
        question: impl Into<String>,
    ) -> Result<(), WorkingSetError> {
        self.ensure_scope(origin)?;
        let question = question.into();
        if let Some(index) = self
            .unresolved_questions
            .iter()
            .position(|known| known == &question)
        {
            self.unresolved_questions.remove(index);
        }
        self.resolved_questions.push(question);
        Ok(())
    }

    fn ensure_scope(&self, origin: &TaskScope) -> Result<(), WorkingSetError> {
        if origin.id != self.task.id {
            return Err(WorkingSetError::ForeignTask {
                expected: self.task.id.clone(),
                found: origin.id.clone(),
            });
        }
        Ok(())
    }

    /// Capture this working set in its durable form (P19.3).
    pub fn snapshot(&self) -> WorkingSetSnapshot {
        WorkingSetSnapshot::capture(&self.task, &self.parts())
    }

    /// Restore a working set from its durable form. The schema version is
    /// validated; the task identity comes from the snapshot.
    pub fn restore(snapshot: WorkingSetSnapshot) -> Result<Self, WorkingSetError> {
        snapshot.validate()?;
        let task = snapshot.task();
        let parts = WorkingSetParts {
            active_files: snapshot.active_files,
            active_symbols: snapshot.active_symbols,
            changed_files: snapshot.changed_files,
            failed_verifications: snapshot.failed_verifications,
            resolved_questions: snapshot.resolved_questions,
            unresolved_questions: snapshot.unresolved_questions,
            hypotheses: snapshot.hypotheses,
            effect_revision: snapshot.effect_revision,
            observations: Vec::new(),
        };
        Ok(Self::from_parts(task, parts))
    }

    /// P19.3 restart validation: compare every captured hash with the current
    /// workspace and invalidate (drop) entries whose content moved or whose
    /// file disappeared. A file without a captured hash is left untouched.
    ///
    /// A foreign task can never be revalidated against this working set.
    pub fn revalidate(
        &mut self,
        origin: &TaskScope,
        current: &mut dyn FnMut(&str) -> Option<ContentHash>,
    ) -> Result<WorkingSetInvalidation, WorkingSetError> {
        self.ensure_scope(origin)?;
        let mut stale: BTreeSet<String> = BTreeSet::new();
        let mut missing: BTreeSet<String> = BTreeSet::new();
        let mut valid = |file: &FileState| -> bool {
            let Some(captured) = &file.hash else {
                return true;
            };
            match current(&file.path) {
                None => {
                    missing.insert(file.path.clone());
                    false
                }
                Some(now) if &now != captured => {
                    stale.insert(file.path.clone());
                    false
                }
                Some(_) => true,
            }
        };
        self.active_files.retain(&mut valid);
        self.changed_files.retain(&mut valid);
        Ok(WorkingSetInvalidation {
            stale_files: stale.into_iter().collect(),
            missing_files: missing.into_iter().collect(),
        })
    }

    /// The parts of this working set, in persistence order.
    fn parts(&self) -> WorkingSetParts {
        WorkingSetParts {
            active_files: self.active_files.clone(),
            active_symbols: self.active_symbols.clone(),
            changed_files: self.changed_files.clone(),
            observations: self.observations.clone(),
            failed_verifications: self.failed_verifications.clone(),
            resolved_questions: self.resolved_questions.clone(),
            unresolved_questions: self.unresolved_questions.clone(),
            hypotheses: self.hypotheses.clone(),
            effect_revision: self.effect_revision,
        }
    }
}

/// Replace the state of a file (most recent observation wins, newest last).
fn upsert_file(files: &mut Vec<FileState>, state: FileState) {
    files.retain(|known| known.path != state.path);
    files.push(state);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(path: &str, mutating: bool) -> RuntimeObservation {
        RuntimeObservation {
            path: Some(path.to_string()),
            detail: if mutating {
                "edited ok".to_string()
            } else {
                "read ok".to_string()
            },
            succeeded: true,
            mutating,
        }
    }

    #[test]
    fn a_working_set_from_parts_keeps_its_scope_checks_armed() {
        // `from_parts` is the one ingress that cannot check the scope: the
        // caller declares the task. It must not disarm the checks that follow.
        let owner = TaskScope::new("turn_1", "fix the bug");
        let foreign = TaskScope::new("turn_2", "unrelated");
        let mut working_set = WorkingSet::from_parts(
            owner.clone(),
            WorkingSetParts {
                changed_files: vec![FileState::observed("a.rs", "edited ok", true)],
                effect_revision: 7,
                ..WorkingSetParts::default()
            },
        );

        assert_eq!(working_set.task(), &owner);
        assert_eq!(working_set.changed_files().len(), 1);
        assert_eq!(working_set.effect_revision(), 7);

        let error = working_set
            .apply_observation(&foreign, observation("b.rs", true))
            .unwrap_err();
        assert_eq!(
            error,
            WorkingSetError::ForeignTask {
                expected: "turn_1".to_string(),
                found: "turn_2".to_string(),
            }
        );
        assert_eq!(
            working_set.observations().len(),
            0,
            "a foreign observation never lands, not even through from_parts"
        );
        assert!(
            working_set.revalidate(&foreign, &mut |_| None).is_err(),
            "revalidation is refused for a foreign task too"
        );

        working_set
            .apply_observation(&owner, observation("b.rs", true))
            .expect("the owning task still writes");
        assert_eq!(working_set.effect_revision(), 8);
    }

    #[test]
    fn observations_from_another_task_are_rejected() {
        let owner = TaskScope::new("turn_1", "fix the bug");
        let foreign = TaskScope::new("turn_2", "unrelated");
        let mut working_set = WorkingSet::new(owner.clone());

        let error = working_set
            .apply_observation(&foreign, observation("a.rs", true))
            .unwrap_err();
        assert_eq!(
            error,
            WorkingSetError::ForeignTask {
                expected: "turn_1".to_string(),
                found: "turn_2".to_string(),
            }
        );
        assert!(working_set.observations().is_empty());
        assert!(working_set.changed_files().is_empty());
        assert_eq!(working_set.effect_revision(), 0);

        working_set
            .apply_observation(&owner, observation("a.rs", true))
            .unwrap();
        assert_eq!(working_set.effect_revision(), 1);
    }

    #[test]
    fn latest_observation_per_file_wins() {
        let task = TaskScope::new("turn_1", "fix");
        let mut working_set = WorkingSet::new(task.clone());
        working_set
            .apply_observation(&task, observation("a.rs", false))
            .unwrap();
        working_set
            .apply_observation(&task, observation("a.rs", true))
            .unwrap();
        assert_eq!(working_set.active_files().len(), 1);
        assert_eq!(working_set.changed_files().len(), 1);
        assert!(working_set.active_files()[0].mutating);
    }

    #[test]
    fn failed_verifications_are_kept_and_passing_ones_are_not_stored() {
        let task = TaskScope::new("turn_1", "fix");
        let mut working_set = WorkingSet::new(task.clone());
        working_set
            .apply_verification(
                &task,
                VerificationObservation {
                    verification_id: "ver_1".to_string(),
                    passed: false,
                    detail: "tests failed".to_string(),
                },
            )
            .unwrap();
        working_set
            .apply_verification(
                &task,
                VerificationObservation {
                    verification_id: "ver_2".to_string(),
                    passed: true,
                    detail: "tests passed".to_string(),
                },
            )
            .unwrap();
        assert_eq!(working_set.failed_verifications().len(), 1);
        assert_eq!(
            working_set.failed_verifications()[0].verification_id,
            "ver_1"
        );
    }

    #[test]
    fn hypotheses_carry_confidence_and_evidence() {
        let task = TaskScope::new("turn_1", "fix");
        let mut working_set = WorkingSet::new(task.clone());
        working_set
            .note_hypothesis(
                &task,
                Hypothesis {
                    statement: "the duplicate comes from the retry path".to_string(),
                    confidence: 0.6,
                    evidence: vec!["ev_edge_17".to_string()],
                },
            )
            .unwrap();
        assert_eq!(working_set.hypotheses().len(), 1);
        assert_eq!(working_set.hypotheses()[0].evidence, vec!["ev_edge_17"]);
    }
}
