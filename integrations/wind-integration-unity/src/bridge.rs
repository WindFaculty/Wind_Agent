//! The Unity C# bridge contract (WA07.P2.T1/T3).
//!
//! The Rust connector talks to a C# editor extension over a framed command
//! queue. Every command carries an **external operation id that is persisted
//! before the effect**: if the domain reloads or the response is lost, the
//! connector reconciles by that id and never blindly replays the mutation.
//!
//! A domain reload bumps the *generation*; reconnecting observes a new
//! generation while the project/scene identity stays stable.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::UnityError;
use crate::version::{EngineVersion, SupportMatrix};

/// Instance identity plus a generation that changes on every domain reload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeGeneration {
    pub instance: String,
    pub generation: u64,
}

impl BridgeGeneration {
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

/// One command queued to the C# editor extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeCommand {
    /// External operation id, persisted before dispatch for reconciliation.
    pub external_operation_id: String,
    pub operation: String,
    pub arguments: Value,
    pub generation: BridgeGeneration,
}

impl BridgeCommand {
    pub fn new(
        external_operation_id: impl Into<String>,
        operation: impl Into<String>,
        arguments: Value,
        generation: BridgeGeneration,
    ) -> Self {
        Self {
            external_operation_id: external_operation_id.into(),
            operation: operation.into(),
            arguments,
            generation,
        }
    }
}

/// A successful bridge observation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BridgeObservation {
    pub external_operation_id: String,
    pub scene_revision: u64,
    pub asset_revision: u64,
    pub payload: Value,
}

/// The bridge's answer to "did operation X commit?".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE", tag = "state")]
pub enum OperationQuery {
    /// The editor has a durable record of the committed operation.
    Applied { summary: String },
    /// The editor has no record of the operation.
    Absent,
    /// The editor could not answer (still reloading, disconnected).
    Unknown,
}

/// The Unity editor bridge. Implementations own the transport (named pipe,
/// TCP, in-process fixture); the connector only sees this contract.
pub trait UnityBridge {
    fn engine_version(&self) -> EngineVersion;

    fn support(&self) -> SupportMatrix;

    fn generation(&self) -> BridgeGeneration;

    /// Execute one command. The bridge records the external operation id
    /// before applying the effect.
    fn execute(&mut self, command: &BridgeCommand) -> Result<BridgeObservation, UnityError>;

    /// Reconcile an operation by its external id after a reload/lost response.
    fn query_operation(&self, external_operation_id: &str) -> OperationQuery;
}

/// Tracks domain reloads for one editor session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DomainReloadTracker {
    generation: BridgeGeneration,
    reloads: usize,
}

impl DomainReloadTracker {
    pub fn new(instance: impl Into<String>) -> Self {
        Self {
            generation: BridgeGeneration::new(instance, 0),
            reloads: 0,
        }
    }

    pub fn generation(&self) -> &BridgeGeneration {
        &self.generation
    }

    pub fn reload_count(&self) -> usize {
        self.reloads
    }

    /// A reload happened: the generation advances, the instance id does not.
    pub fn note_reload(&mut self) -> BridgeGeneration {
        self.generation = self.generation.next();
        self.reloads += 1;
        self.generation.clone()
    }

    /// Whether a command captured before the reload still targets this session.
    pub fn matches(&self, generation: &BridgeGeneration) -> bool {
        &self.generation == generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_reload_advances_the_generation_not_the_instance() {
        let mut tracker = DomainReloadTracker::new("unity-1");
        let before = tracker.generation().clone();
        let after = tracker.note_reload();
        assert_eq!(before.instance, after.instance);
        assert!(after.generation > before.generation);
        assert_eq!(tracker.reload_count(), 1);
        assert!(!tracker.matches(&before));
        assert!(tracker.matches(&after));
    }
}
