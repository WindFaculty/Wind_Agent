//! Presentation worktree and step rehearsal (FX06-W2).
//!
//! Code drafting happens in a *preparation* worktree. The *presentation*
//! worktree is a separate, controlled copy that only receives the prepared
//! state through an explicit [`PresentationWorktree::sync`], so drafting never
//! leaks into the demonstration workspace by itself.
//!
//! A rehearsal turns a prepared file into a sequence of [`RehearsalStep`]s.
//! Every step names a range and the chunk of text to type there together with
//! the SHA-256 of the buffer that must result. [`RehearsalRunner`] applies the
//! steps one at a time through a [`VscodeBridge`] revision guard, verifies the
//! resulting buffer hash (the bridge reports the SHA-256 of the buffer) against
//! the expected hash, and halts on the first mismatch or external user edit
//! instead of writing over the user's buffer.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::bridge::{DocumentVersion, Edit, Range, VscodeBridge, VscodeError};

/// Lowercase hex SHA-256 digest of `content`.
pub fn sha256_hex(content: &str) -> String {
    Sha256::digest(content.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Why a worktree sync or rehearsal must stop.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PresentationError {
    #[error("presentation buffer hash mismatch: expected {expected}, actual {actual}")]
    HashMismatch { expected: String, actual: String },
    #[error(
        "presentation buffer was edited by the user; rehearsal aborted without overwriting it"
    )]
    BufferConflict,
    #[error(transparent)]
    Vscode(#[from] VscodeError),
}

/// Separates the source/preparation worktree from the presentation worktree.
///
/// Drafting writes into the source side only; the presentation side keeps its
/// own copy until [`PresentationWorktree::sync`] is called explicitly. This
/// keeps in-progress code from contaminating the demonstration workspace.
#[derive(Debug, Clone)]
pub struct PresentationWorktree {
    source_root: PathBuf,
    presentation_root: PathBuf,
    source: BTreeMap<String, String>,
    presentation: BTreeMap<String, String>,
}

impl PresentationWorktree {
    pub fn new(source_root: impl Into<PathBuf>, presentation_root: impl Into<PathBuf>) -> Self {
        Self {
            source_root: source_root.into(),
            presentation_root: presentation_root.into(),
            source: BTreeMap::new(),
            presentation: BTreeMap::new(),
        }
    }

    /// Root of the preparation worktree where code is drafted.
    pub fn source_root(&self) -> &Path {
        &self.source_root
    }

    /// Root of the presentation worktree that is shown to the audience.
    pub fn presentation_root(&self) -> &Path {
        &self.presentation_root
    }

    /// Draft `content` for `path` in the preparation worktree. The presentation
    /// worktree is not touched until a controlled [`Self::sync`].
    pub fn stage(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.source.insert(path.into(), content.into());
    }

    /// Write directly into the presentation worktree (e.g. an editor buffer the
    /// audience already sees).
    pub fn write_presentation(&mut self, path: impl Into<String>, content: impl Into<String>) {
        self.presentation.insert(path.into(), content.into());
    }

    pub fn source_content(&self, path: &str) -> Option<&str> {
        self.source.get(path).map(String::as_str)
    }

    pub fn presentation_content(&self, path: &str) -> Option<&str> {
        self.presentation.get(path).map(String::as_str)
    }

    /// SHA-256 of the current presentation copy of `path`, if present.
    pub fn presentation_hash(&self, path: &str) -> Option<String> {
        self.presentation
            .get(path)
            .map(|content| sha256_hex(content))
    }

    /// True when the presentation copy exactly matches the prepared source.
    pub fn is_synced(&self, path: &str) -> bool {
        matches!(
            (self.source.get(path), self.presentation.get(path)),
            (Some(source), Some(presentation)) if source == presentation
        )
    }

    /// Controlled sync: copy the prepared source of `path` into the
    /// presentation worktree. Returns `false` when there is nothing prepared
    /// for that path (a no-op rather than a destructive write).
    pub fn sync(&mut self, path: &str) -> bool {
        match self.source.get(path) {
            Some(content) => {
                self.presentation.insert(path.to_string(), content.clone());
                true
            }
            None => false,
        }
    }

    /// Sync every prepared path. Returns how many paths were copied.
    pub fn sync_all(&mut self) -> usize {
        let paths: Vec<String> = self.source.keys().cloned().collect();
        paths.into_iter().filter(|path| self.sync(path)).count()
    }
}

/// One incremental chunk of a rehearsal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalStep {
    /// Stable step identifier reported in progress records.
    pub step_id: String,
    /// Workspace-relative file the chunk is typed into.
    pub file_path: String,
    /// Range the chunk replaces (an empty range inserts).
    pub range: Range,
    /// The text to type in this step.
    pub chunk: String,
    /// SHA-256 of the buffer that must result from applying this step.
    pub expected_hash: String,
}

impl RehearsalStep {
    pub fn new(
        step_id: impl Into<String>,
        file_path: impl Into<String>,
        range: Range,
        chunk: impl Into<String>,
        expected_hash: impl Into<String>,
    ) -> Self {
        Self {
            step_id: step_id.into(),
            file_path: file_path.into(),
            range,
            chunk: chunk.into(),
            expected_hash: expected_hash.into(),
        }
    }

    /// Strictly compare an editor-reported buffer hash against the expected
    /// SHA-256, failing closed on any difference.
    pub fn verify_hash(&self, actual_hash: &str) -> Result<(), PresentationError> {
        if actual_hash == self.expected_hash {
            Ok(())
        } else {
            Err(PresentationError::HashMismatch {
                expected: self.expected_hash.clone(),
                actual: actual_hash.to_string(),
            })
        }
    }

    /// Compute the SHA-256 of `content` with `sha2` and validate it against the
    /// expected hash.
    pub fn verify_content(&self, content: &str) -> Result<(), PresentationError> {
        self.verify_hash(&sha256_hex(content))
    }
}

/// Reported after each successfully verified rehearsal step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RehearsalProgress {
    pub step_index: usize,
    pub step_id: String,
    pub file_path: String,
    pub document_version: u64,
    pub buffer_hash: String,
}

/// Applies rehearsal steps in order and stops at the first problem.
///
/// The runner observes a document's revision once and then applies the next
/// step against that exact revision. If the user edits the buffer in between,
/// the revision guard rejects the write with a buffer conflict; the runner
/// turns that into [`PresentationError::BufferConflict`] and halts. It never
/// re-observes and retries, so it cannot clobber the user's edit.
#[derive(Debug, Clone)]
pub struct RehearsalRunner {
    steps: Vec<RehearsalStep>,
    progress: Vec<RehearsalProgress>,
    observed: BTreeMap<String, DocumentVersion>,
    halt_error: Option<PresentationError>,
}

impl RehearsalRunner {
    pub fn new(steps: Vec<RehearsalStep>) -> Self {
        Self {
            steps,
            progress: Vec::new(),
            observed: BTreeMap::new(),
            halt_error: None,
        }
    }

    pub fn steps(&self) -> &[RehearsalStep] {
        &self.steps
    }

    /// Progress records for the steps applied so far.
    pub fn progress(&self) -> &[RehearsalProgress] {
        &self.progress
    }

    /// True when every step has been applied and verified.
    pub fn completed(&self) -> bool {
        self.halt_error.is_none() && self.progress.len() == self.steps.len()
    }

    /// True once the rehearsal stopped because of a mismatch, conflict, or
    /// bridge error. A halted runner is sticky: it refuses to continue.
    pub fn is_halted(&self) -> bool {
        self.halt_error.is_some()
    }

    /// Apply the next step. `Ok(true)` when a step was applied, `Ok(false)`
    /// when every step already completed, `Err(..)` when the rehearsal halted.
    pub fn advance(&mut self, bridge: &mut dyn VscodeBridge) -> Result<bool, PresentationError> {
        if let Some(error) = &self.halt_error {
            return Err(error.clone());
        }
        let index = self.progress.len();
        if index >= self.steps.len() {
            return Ok(false);
        }
        let step = self.steps[index].clone();
        match self.apply_step(bridge, index, &step) {
            Ok(record) => {
                self.progress.push(record);
                Ok(true)
            }
            Err(error) => {
                self.halt_error = Some(error.clone());
                Err(error)
            }
        }
    }

    /// Run every remaining step, halting on the first error.
    pub fn run(
        &mut self,
        bridge: &mut dyn VscodeBridge,
    ) -> Result<&[RehearsalProgress], PresentationError> {
        while self.advance(bridge)? {}
        Ok(&self.progress)
    }

    fn apply_step(
        &mut self,
        bridge: &mut dyn VscodeBridge,
        index: usize,
        step: &RehearsalStep,
    ) -> Result<RehearsalProgress, PresentationError> {
        let observed = match self.observed.get(&step.file_path) {
            Some(version) => version.clone(),
            None => {
                let state = bridge.open_file(&step.file_path)?;
                let version = state.version();
                self.observed
                    .insert(step.file_path.clone(), version.clone());
                version
            }
        };
        let edit = Edit {
            range: step.range,
            new_text: step.chunk.clone(),
        };
        let applied = match bridge.apply_edits(&step.file_path, &[edit], &observed) {
            Ok(state) => state,
            Err(VscodeError::BufferConflict(_)) => return Err(PresentationError::BufferConflict),
            Err(other) => return Err(PresentationError::Vscode(other)),
        };
        step.verify_hash(&applied.content_hash)?;
        self.observed
            .insert(step.file_path.clone(), applied.version());
        Ok(RehearsalProgress {
            step_index: index,
            step_id: step.step_id.clone(),
            file_path: step.file_path.clone(),
            document_version: applied.document_version,
            buffer_hash: applied.content_hash,
        })
    }
}
