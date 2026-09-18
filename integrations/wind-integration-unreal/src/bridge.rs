//! The Unreal editor bridge contract (WA07.P3.T3).
//!
//! A command carries an external operation id persisted before the effect. If
//! the editor crashes or the connection drops, the connector reconnects and
//! reconciles by that id; it never blindly replays an import or a property
//! change.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::UnrealError;
use crate::version::{BridgeSpike, EngineVersion};

/// Editor instance identity plus a generation that changes after a crash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EditorGeneration {
    pub instance: String,
    pub generation: u64,
}

impl EditorGeneration {
    pub fn new(instance: impl Into<String>, generation: u64) -> Self {
        Self {
            instance: instance.into(),
            generation,
        }
    }

    pub fn next(&self) -> Self {
        Self {
            instance: self.instance.clone(),
            generation: self.generation + 1,
        }
    }
}

/// One command queued to the Unreal editor.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldCommand {
    pub external_operation_id: String,
    pub operation: String,
    pub arguments: Value,
    pub generation: EditorGeneration,
}

impl WorldCommand {
    pub fn new(
        external_operation_id: impl Into<String>,
        operation: impl Into<String>,
        arguments: Value,
        generation: EditorGeneration,
    ) -> Self {
        Self {
            external_operation_id: external_operation_id.into(),
            operation: operation.into(),
            arguments,
            generation,
        }
    }
}

/// A successful Unreal observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorldObservation {
    pub external_operation_id: String,
    pub world_revision: u64,
    pub asset_revision: u64,
    pub payload: Value,
}

/// The editor's answer to "did operation X commit?".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "state")]
pub enum OperationQuery {
    Applied { summary: String },
    Absent,
    Unknown,
}

/// The Unreal editor bridge.
pub trait UnrealBridge {
    fn engine_version(&self) -> EngineVersion;

    fn spike(&self) -> BridgeSpike;

    fn generation(&self) -> EditorGeneration;

    /// Execute one command; the external id is recorded before the effect.
    fn execute(&mut self, command: &WorldCommand) -> Result<WorldObservation, UnrealError>;

    /// Reconcile an operation by external id after a crash/reconnect.
    fn query_operation(&self, external_operation_id: &str) -> OperationQuery;
}

/// Tracks editor crashes and reconnects for one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CrashReconnectTracker {
    generation: EditorGeneration,
    crashes: usize,
}

impl CrashReconnectTracker {
    pub fn new(instance: impl Into<String>) -> Self {
        Self {
            generation: EditorGeneration::new(instance, 0),
            crashes: 0,
        }
    }

    pub fn generation(&self) -> &EditorGeneration {
        &self.generation
    }

    pub fn crash_count(&self) -> usize {
        self.crashes
    }

    /// The editor crashed; the reconnect observes a new generation.
    pub fn note_crash(&mut self) -> EditorGeneration {
        self.generation = self.generation.next();
        self.crashes += 1;
        self.generation.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_crash_advances_the_generation() {
        let mut tracker = CrashReconnectTracker::new("ue-1");
        let before = tracker.generation().clone();
        let after = tracker.note_crash();
        assert_eq!(before.instance, after.instance);
        assert!(after.generation > before.generation);
        assert_eq!(tracker.crash_count(), 1);
    }
}
