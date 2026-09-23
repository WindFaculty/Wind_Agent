//! Unreal binary asset checkpoints and semantic preview/diff (WA07.P3.T3).
//!
//! A binary `.uasset` cannot be text-merged. Before an import/property change
//! the editor records a checkpoint; after the effect a semantic diff (not a
//! byte merge) explains what changed.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// A crash-safe checkpoint of one asset's semantic state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetCheckpoint {
    pub asset: String,
    pub revision: u64,
    pub checkpoint_hash: String,
    pub properties: BTreeMap<String, String>,
}

impl AssetCheckpoint {
    pub fn new(
        asset: impl Into<String>,
        revision: u64,
        checkpoint_hash: impl Into<String>,
        properties: BTreeMap<String, String>,
    ) -> Self {
        Self {
            asset: asset.into(),
            revision,
            checkpoint_hash: checkpoint_hash.into(),
            properties,
        }
    }
}

/// A semantic diff between two checkpoints of the same asset.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AssetDiff {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

impl AssetDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.removed.is_empty() && self.changed.is_empty()
    }

    pub fn changed_properties(&self) -> usize {
        self.added.len() + self.removed.len() + self.changed.len()
    }
}

/// Compare two checkpoints of one asset. `checkpoint_hash` differences explain
/// a binary change; the property diff explains *what* changed semantically.
pub fn semantic_diff(before: &AssetCheckpoint, after: &AssetCheckpoint) -> AssetDiff {
    let mut diff = AssetDiff::default();
    for (key, value) in &after.properties {
        match before.properties.get(key) {
            None => diff.added.push(key.clone()),
            Some(previous) if previous != value => diff.changed.push(key.clone()),
            Some(_) => {}
        }
    }
    for key in before.properties.keys() {
        if !after.properties.contains_key(key) {
            diff.removed.push(key.clone());
        }
    }
    diff.added.sort();
    diff.removed.sort();
    diff.changed.sort();
    diff
}

/// Registry of the checkpoint protecting each binary asset.
#[derive(Debug, Clone, Default)]
pub struct CheckpointLedger {
    checkpoints: BTreeMap<String, AssetCheckpoint>,
}

impl CheckpointLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record(&mut self, checkpoint: AssetCheckpoint) {
        self.checkpoints
            .insert(checkpoint.asset.clone(), checkpoint);
    }

    pub fn get(&self, asset: &str) -> Option<&AssetCheckpoint> {
        self.checkpoints.get(asset)
    }

    /// Diff the recorded checkpoint against the current state.
    pub fn diff_against(&self, current: &AssetCheckpoint) -> Option<AssetDiff> {
        self.get(&current.asset)
            .map(|before| semantic_diff(before, current))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn checkpoint(revision: u64, health: &str) -> AssetCheckpoint {
        let mut properties = BTreeMap::new();
        properties.insert("health".to_string(), health.to_string());
        properties.insert("mesh".to_string(), "HeroMesh".to_string());
        AssetCheckpoint::new("Content/Hero.uasset", revision, "sha256:x", properties)
    }

    #[test]
    fn a_semantic_diff_explains_the_change() {
        let before = checkpoint(1, "100");
        let after = checkpoint(2, "75");
        let diff = semantic_diff(&before, &after);
        assert_eq!(diff.changed, vec!["health".to_string()]);
        assert!(!diff.is_empty());
    }

    #[test]
    fn the_ledger_diffs_against_the_recorded_checkpoint() {
        let mut registry = CheckpointLedger::new();
        registry.record(checkpoint(1, "100"));
        let diff = registry
            .diff_against(&checkpoint(2, "75"))
            .expect("known asset");
        assert_eq!(diff.changed_properties(), 1);
        assert!(registry.diff_against(&checkpoint(2, "75")).is_some());
    }
}
