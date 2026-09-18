//! Unity application resource identity, writer lease, binary asset lock and
//! checkpoint model (WA07.P1.T2/T3).
//!
//! Identity is `application instance / project / scene / asset` plus a
//! revision. A domain reload replaces the *instance generation* while the
//! project/scene/asset identity is stable. Only one writer lease may hold a
//! project/editor at a time, a binary asset is locked while mutated, and no
//! binary asset is ever text-merged.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use crate::error::UnityError;

/// Stable identity of the Unity content an operation touches.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityInstance {
    pub application_instance: String,
    pub project: String,
    pub scene: String,
    #[serde(default)]
    pub asset: Option<String>,
}

impl UnityInstance {
    pub fn new(
        application_instance: impl Into<String>,
        project: impl Into<String>,
        scene: impl Into<String>,
    ) -> Self {
        Self {
            application_instance: application_instance.into(),
            project: project.into(),
            scene: scene.into(),
            asset: None,
        }
    }

    pub fn with_asset(mut self, asset: impl Into<String>) -> Self {
        self.asset = Some(asset.into());
        self
    }

    /// Canonical key ignoring the instance generation: reopening the project
    /// keeps the same identity.
    pub fn key(&self) -> String {
        match &self.asset {
            Some(asset) => format!("{}:{}:{}", self.project, self.scene, asset),
            None => format!("{}:{}", self.project, self.scene),
        }
    }
}

/// Monotonic revision of a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub value: u64,
}

impl Revision {
    pub const fn new(value: u64) -> Self {
        Self { value }
    }

    pub const fn zero() -> Self {
        Self { value: 0 }
    }

    pub const fn next(self) -> Self {
        Self {
            value: self.value + 1,
        }
    }
}

impl Default for Revision {
    fn default() -> Self {
        Self::zero()
    }
}

/// Exactly one writer lease per project/editor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriterLease {
    pub holder: String,
    pub project: String,
    pub exclusive: bool,
}

/// A locked binary asset. Binary assets are never text-merged; the lock holder
/// owns the checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BinaryAssetLock {
    pub holder: String,
    pub asset: String,
    pub revision: Revision,
}

/// A crash-safe snapshot taken before a mutation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub checkpoint_id: String,
    pub resource: String,
    pub revision: Revision,
    pub snapshot_hash: String,
}

/// Lease, binary lock, revision and checkpoint registry.
///
/// The registry is deliberately in-memory and deterministic; the adapter owns
/// the durable wiring. It enforces the writer-exclusion and stale-revision
/// invariants the editor must respect.
#[derive(Debug, Default)]
pub struct ResourceLedger {
    writer: Option<WriterLease>,
    binary_locks: BTreeMap<String, BinaryAssetLock>,
    revisions: BTreeMap<String, Revision>,
    checkpoints: BTreeMap<String, Checkpoint>,
}

impl ResourceLedger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn writer(&self) -> Option<&WriterLease> {
        self.writer.as_ref()
    }

    pub fn revision(&self, resource: &str) -> Revision {
        self.revisions
            .get(resource)
            .copied()
            .unwrap_or(Revision::zero())
    }

    pub fn checkpoint_for(&self, resource: &str) -> Option<&Checkpoint> {
        self.checkpoints.get(resource)
    }

    pub fn binary_lock(&self, asset: &str) -> Option<&BinaryAssetLock> {
        self.binary_locks.get(asset)
    }

    /// Acquire the single writer lease. A different holder gets a conflict.
    pub fn acquire_writer(
        &mut self,
        holder: impl Into<String>,
        project: impl Into<String>,
    ) -> Result<WriterLease, UnityError> {
        let holder = holder.into();
        let project = project.into();
        match &self.writer {
            Some(existing) if existing.holder != holder => Err(UnityError::Conflict(format!(
                "{project} is owned by writer {:?}",
                existing.holder
            ))),
            _ => {
                let lease = WriterLease {
                    holder,
                    project,
                    exclusive: true,
                };
                self.writer = Some(lease.clone());
                Ok(lease)
            }
        }
    }

    pub fn release_writer(&mut self, holder: &str) {
        if self.writer.as_ref().is_some_and(|lease| lease.holder == holder) {
            self.writer = None;
        }
    }

    /// Lock a binary asset for exclusive mutation.
    pub fn lock_binary_asset(
        &mut self,
        holder: impl Into<String>,
        asset: impl Into<String>,
        revision: Revision,
    ) -> Result<BinaryAssetLock, UnityError> {
        let holder = holder.into();
        let asset = asset.into();
        if let Some(existing) = self.binary_locks.get(&asset) {
            if existing.holder != holder {
                return Err(UnityError::Conflict(format!(
                    "binary asset {asset:?} is locked by {:?}",
                    existing.holder
                )));
            }
        }
        let lock = BinaryAssetLock {
            holder,
            asset: asset.clone(),
            revision,
        };
        self.binary_locks.insert(asset, lock.clone());
        Ok(lock)
    }

    pub fn release_binary_asset(&mut self, asset: &str) {
        self.binary_locks.remove(asset);
    }

    /// Snapshot before a mutation. Returns the checkpoint and remembers it as
    /// the compensation source.
    pub fn checkpoint(
        &mut self,
        resource: impl Into<String>,
        revision: Revision,
        snapshot_hash: impl Into<String>,
    ) -> Checkpoint {
        let resource = resource.into();
        let checkpoint = Checkpoint {
            checkpoint_id: format!("ckpt_{}", self.checkpoints.len() + 1),
            resource: resource.clone(),
            revision,
            snapshot_hash: snapshot_hash.into(),
        };
        self.checkpoints.insert(resource, checkpoint.clone());
        checkpoint
    }

    /// Record a new revision after a successful mutation.
    pub fn record_revision(&mut self, resource: &str, revision: Revision) {
        self.revisions.insert(resource.to_string(), revision);
    }

    /// Refuse a mutation whose base revision is stale (an external editor
    /// changed the resource).
    pub fn ensure_fresh(
        &self,
        resource: &str,
        expected: Revision,
    ) -> Result<(), UnityError> {
        let found = self.revision(resource);
        if found != expected {
            return Err(UnityError::StaleRevision {
                resource: resource.to_string(),
                expected: expected.value,
                found: found.value,
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_writer_may_own_a_project() {
        let mut registry = ResourceLedger::new();
        registry.acquire_writer("w1", "demo").unwrap();
        let conflict = registry.acquire_writer("w2", "demo").unwrap_err();
        assert!(matches!(conflict, UnityError::Conflict(_)));
        registry.release_writer("w1");
        assert!(registry.acquire_writer("w2", "demo").is_ok());
    }

    #[test]
    fn a_stale_revision_is_refused() {
        let mut registry = ResourceLedger::new();
        registry.record_revision("scene-a", Revision::new(4));
        assert!(registry
            .ensure_fresh("scene-a", Revision::new(4))
            .is_ok());
        assert!(matches!(
            registry.ensure_fresh("scene-a", Revision::new(3)),
            Err(UnityError::StaleRevision { .. })
        ));
    }

    #[test]
    fn a_binary_asset_lock_is_exclusive_and_checkpointed() {
        let mut registry = ResourceLedger::new();
        registry
            .lock_binary_asset("w1", "assets/hero.fbx", Revision::new(1))
            .unwrap();
        assert!(matches!(
            registry.lock_binary_asset("w2", "assets/hero.fbx", Revision::new(1)),
            Err(UnityError::Conflict(_))
        ));
        let checkpoint = registry.checkpoint("assets/hero.fbx", Revision::new(1), "sha256:abc");
        assert_eq!(checkpoint.snapshot_hash, "sha256:abc");
        assert!(registry.checkpoint_for("assets/hero.fbx").is_some());
    }

    #[test]
    fn reopened_projects_keep_their_identity() {
        let first = UnityInstance::new("instance-1", "demo", "Main").with_asset("Hero");
        let second = UnityInstance::new("instance-2", "demo", "Main").with_asset("Hero");
        assert_eq!(first.key(), second.key());
    }
}
