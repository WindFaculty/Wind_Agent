//! Durable workflow checkpoints and resume-after-crash.
//!
//! A long task writes a checkpoint after every important stage (chapter, tool
//! receipt, asset render). Recovery reads the latest checkpoint, revalidates and
//! continues from there instead of redoing finished work.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::error::ScheduleError;

/// One durable checkpoint of a workflow run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkflowCheckpoint {
    pub workflow_run_id: String,
    /// 1-based ordinal; the latest sequence is the resume point.
    pub sequence: u32,
    pub stage: String,
    pub state_digest: String,
    pub artifacts: Vec<String>,
    pub deliverable: Option<String>,
    pub created_at_ms: i64,
}

/// Persistence contract for checkpoints.
pub trait CheckpointLedger: Send + Sync {
    fn append(&self, checkpoint: &WorkflowCheckpoint) -> Result<(), ScheduleError>;
    fn latest(&self, run_id: &str) -> Result<Option<WorkflowCheckpoint>, ScheduleError>;
    fn checkpoints(&self, run_id: &str) -> Result<Vec<WorkflowCheckpoint>, ScheduleError>;
}

/// What one stage produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StageOutcome {
    pub state_digest: String,
    pub artifacts: Vec<String>,
    pub deliverable: Option<String>,
}

impl StageOutcome {
    pub fn new(state_digest: impl Into<String>, artifacts: Vec<String>) -> Self {
        Self {
            state_digest: state_digest.into(),
            artifacts,
            deliverable: None,
        }
    }

    pub fn with_deliverable(mut self, deliverable: impl Into<String>) -> Self {
        self.deliverable = Some(deliverable.into());
        self
    }
}

/// Ordered stages of a long workflow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowPlan {
    pub run_id: String,
    pub steps: Vec<String>,
}

impl WorkflowPlan {
    pub fn new<S: Into<String>>(run_id: impl Into<String>, steps: Vec<S>) -> Self {
        Self {
            run_id: run_id.into(),
            steps: steps.into_iter().map(Into::into).collect(),
        }
    }
}

/// Result of a run or a resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkflowRunReport {
    pub run_id: String,
    /// Sequence of the last checkpoint read before this run (0 for a fresh run).
    pub resumed_from_sequence: u32,
    /// Sequence of the last checkpoint persisted.
    pub completed_sequence: u32,
    pub checkpoints_created: usize,
    pub deliverable: Option<String>,
    pub artifacts: Vec<String>,
}

/// Run (or resume) a checkpointed workflow. A stage error aborts before its
/// checkpoint is written, so recovery resumes from the last durable stage.
pub fn run_checkpointed_workflow(
    plan: &WorkflowPlan,
    ledger: &dyn CheckpointLedger,
    now_ms: i64,
    mut execute: impl FnMut(&str, u32) -> Result<StageOutcome, ScheduleError>,
) -> Result<WorkflowRunReport, ScheduleError> {
    let existing = ledger.checkpoints(&plan.run_id)?;
    let resume_from = existing
        .last()
        .map(|checkpoint| checkpoint.sequence)
        .unwrap_or(0);
    let mut artifacts: Vec<String> = existing
        .iter()
        .flat_map(|checkpoint| checkpoint.artifacts.iter().cloned())
        .collect();
    let mut deliverable = existing
        .iter()
        .rev()
        .find_map(|checkpoint| checkpoint.deliverable.clone());

    let mut checkpoints_created = 0usize;
    let mut completed_sequence = resume_from;
    for (index, stage) in plan.steps.iter().enumerate() {
        let sequence = index as u32 + 1;
        if sequence <= resume_from {
            continue;
        }
        let outcome = execute(stage, sequence)?;
        artifacts.extend(outcome.artifacts.iter().cloned());
        if outcome.deliverable.is_some() {
            deliverable = outcome.deliverable.clone();
        }
        let checkpoint = WorkflowCheckpoint {
            workflow_run_id: plan.run_id.clone(),
            sequence,
            stage: stage.clone(),
            state_digest: outcome.state_digest,
            artifacts: outcome.artifacts,
            deliverable: outcome.deliverable,
            created_at_ms: now_ms,
        };
        ledger.append(&checkpoint)?;
        checkpoints_created += 1;
        completed_sequence = sequence;
    }

    Ok(WorkflowRunReport {
        run_id: plan.run_id.clone(),
        resumed_from_sequence: resume_from,
        completed_sequence,
        checkpoints_created,
        deliverable,
        artifacts,
    })
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct CheckpointState {
    runs: BTreeMap<String, BTreeMap<u32, WorkflowCheckpoint>>,
}

struct CheckpointCore {
    state: Mutex<CheckpointState>,
    path: Option<PathBuf>,
}

impl CheckpointCore {
    fn new(state: CheckpointState, path: Option<PathBuf>) -> Self {
        Self {
            state: Mutex::new(state),
            path,
        }
    }

    fn append(&self, checkpoint: &WorkflowCheckpoint) -> Result<(), ScheduleError> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| ScheduleError::Checkpoint("checkpoint lock poisoned".to_string()))?;
        guard
            .runs
            .entry(checkpoint.workflow_run_id.clone())
            .or_default()
            .insert(checkpoint.sequence, checkpoint.clone());
        self.persist(&guard)
    }

    fn latest(&self, run_id: &str) -> Result<Option<WorkflowCheckpoint>, ScheduleError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| ScheduleError::Checkpoint("checkpoint lock poisoned".to_string()))?;
        Ok(guard
            .runs
            .get(run_id)
            .and_then(|run| run.values().next_back().cloned()))
    }

    fn checkpoints(&self, run_id: &str) -> Result<Vec<WorkflowCheckpoint>, ScheduleError> {
        let guard = self
            .state
            .lock()
            .map_err(|_| ScheduleError::Checkpoint("checkpoint lock poisoned".to_string()))?;
        Ok(guard
            .runs
            .get(run_id)
            .map(|run| run.values().cloned().collect())
            .unwrap_or_default())
    }

    fn persist(&self, state: &CheckpointState) -> Result<(), ScheduleError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_string_pretty(state)
            .map_err(|error| ScheduleError::Json(error.to_string()))?;
        wind_platform::filesystem::write_atomic(path, json.as_bytes())
            .map_err(|error| ScheduleError::Checkpoint(error.to_string()))
    }
}

macro_rules! impl_checkpoint_ledger {
    ($ty:ty, $core:ident) => {
        impl CheckpointLedger for $ty {
            fn append(&self, checkpoint: &WorkflowCheckpoint) -> Result<(), ScheduleError> {
                self.$core.append(checkpoint)
            }
            fn latest(&self, run_id: &str) -> Result<Option<WorkflowCheckpoint>, ScheduleError> {
                self.$core.latest(run_id)
            }
            fn checkpoints(&self, run_id: &str) -> Result<Vec<WorkflowCheckpoint>, ScheduleError> {
                self.$core.checkpoints(run_id)
            }
        }
    };
}

/// Volatile checkpoint ledger for deterministic tests.
pub struct MemoryCheckpointLedger {
    core: CheckpointCore,
}

impl Default for MemoryCheckpointLedger {
    fn default() -> Self {
        Self {
            core: CheckpointCore::new(CheckpointState::default(), None),
        }
    }
}

impl MemoryCheckpointLedger {
    pub fn new() -> Self {
        Self::default()
    }
}

impl_checkpoint_ledger!(MemoryCheckpointLedger, core);

/// File-backed checkpoint ledger; survives a host restart.
pub struct DurableCheckpointLedger {
    core: CheckpointCore,
}

impl DurableCheckpointLedger {
    pub fn open(path: impl Into<PathBuf>) -> Result<Self, ScheduleError> {
        let path = path.into();
        let state = load_state(&path)?;
        Ok(Self {
            core: CheckpointCore::new(state, Some(path)),
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.core.path.as_deref()
    }
}

impl_checkpoint_ledger!(DurableCheckpointLedger, core);

fn load_state(path: &Path) -> Result<CheckpointState, ScheduleError> {
    if !path.exists() {
        return Ok(CheckpointState::default());
    }
    let text = std::fs::read_to_string(path).map_err(|error| ScheduleError::io(path, error))?;
    if text.trim().is_empty() {
        return Ok(CheckpointState::default());
    }
    serde_json::from_str(&text).map_err(|error| ScheduleError::Json(error.to_string()))
}
