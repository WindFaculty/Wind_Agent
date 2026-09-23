//! Unity scene hierarchy inspection, property mutation and checkpoint/rollback
//! (WP13.3).
//!
//! [`UnityScene`] is the serialized hierarchy oracle: game objects, their
//! `Transform` and named components with string properties. [`SceneEditor`]
//! wraps it with the WA07 [`ResourceLedger`] so a mutation takes the single
//! writer lease, refuses a stale revision, snapshots a [`Checkpoint`] and can
//! roll back to it.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::UnityError;
use crate::resource::{BinaryAssetLock, Checkpoint, ResourceLedger, Revision};

/// A scene transform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransformValue {
    pub position: [f64; 3],
    pub rotation: [f64; 4],
    pub scale: [f64; 3],
}

impl Default for TransformValue {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0],
            rotation: [0.0, 0.0, 0.0, 1.0],
            scale: [1.0, 1.0, 1.0],
        }
    }
}

/// One component with its serialized string properties.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityComponent {
    pub type_name: String,
    pub properties: BTreeMap<String, String>,
}

impl UnityComponent {
    pub fn new(type_name: impl Into<String>) -> Self {
        Self {
            type_name: type_name.into(),
            properties: BTreeMap::new(),
        }
    }

    pub fn with(mut self, property: impl Into<String>, value: impl Into<String>) -> Self {
        self.properties.insert(property.into(), value.into());
        self
    }

    pub fn get(&self, property: &str) -> Option<&str> {
        self.properties.get(property).map(String::as_str)
    }
}

/// One game object in the hierarchy.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneNode {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub transform: TransformValue,
    pub components: Vec<UnityComponent>,
}

impl SceneNode {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            parent: None,
            transform: TransformValue::default(),
            components: Vec::new(),
        }
    }

    pub fn with_component(mut self, component: UnityComponent) -> Self {
        self.components.push(component);
        self
    }

    pub fn component(&self, type_name: &str) -> Option<&UnityComponent> {
        self.components
            .iter()
            .find(|component| component.type_name == type_name)
    }

    pub fn property(&self, component: &str, property: &str) -> Option<&str> {
        self.component(component)?.get(property)
    }

    /// Mutate one property, returning the previous value for compensation.
    pub fn set_property(
        &mut self,
        component: &str,
        property: &str,
        value: impl Into<String>,
    ) -> Result<PropertyChange, UnityError> {
        let value = value.into();
        let entry = self
            .components
            .iter_mut()
            .find(|entry| entry.type_name == component)
            .ok_or_else(|| {
                UnityError::Scene(format!("{} has no component {component:?}", self.id))
            })?;
        let previous = entry.properties.insert(property.to_string(), value.clone());
        Ok(PropertyChange {
            target: self.id.clone(),
            component: component.to_string(),
            property: property.to_string(),
            previous,
            value,
        })
    }
}

/// A property mutation, carrying the previous value for rollback.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PropertyChange {
    pub target: String,
    pub component: String,
    pub property: String,
    pub previous: Option<String>,
    pub value: String,
}

/// One node as seen by an inspection (no full component bodies).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneNodeView {
    pub id: String,
    pub name: String,
    pub parent: Option<String>,
    pub components: Vec<String>,
}

/// A serialized hierarchy inspection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneHierarchy {
    pub scene_id: String,
    pub revision: u64,
    pub nodes: Vec<SceneNodeView>,
}

/// A serialized Unity scene hierarchy with a monotonic revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityScene {
    pub scene_id: String,
    pub revision: u64,
    pub roots: Vec<String>,
    pub nodes: BTreeMap<String, SceneNode>,
}

impl UnityScene {
    pub fn new(scene_id: impl Into<String>) -> Self {
        Self {
            scene_id: scene_id.into(),
            revision: 1,
            roots: Vec::new(),
            nodes: BTreeMap::new(),
        }
    }

    pub fn add_root(&mut self, node: SceneNode) {
        let id = node.id.clone();
        self.nodes.insert(id.clone(), node);
        if !self.roots.contains(&id) {
            self.roots.push(id);
        }
    }

    pub fn add_child(&mut self, parent: impl Into<String>, mut node: SceneNode) {
        let parent = parent.into();
        node.parent = Some(parent.clone());
        let id = node.id.clone();
        self.nodes.insert(id, node);
        if !self.nodes.contains_key(&parent) {
            self.roots.push(parent);
        }
    }

    pub fn node(&self, id: &str) -> Option<&SceneNode> {
        self.nodes.get(id)
    }

    pub fn node_mut(&mut self, id: &str) -> Option<&mut SceneNode> {
        self.nodes.get_mut(id)
    }

    pub fn property(&self, target: &str, component: &str, property: &str) -> Option<&str> {
        self.nodes.get(target)?.property(component, property)
    }

    /// Inspect the hierarchy: stable, ordered views of every node.
    pub fn inspect(&self) -> SceneHierarchy {
        let nodes = self
            .nodes
            .values()
            .map(|node| SceneNodeView {
                id: node.id.clone(),
                name: node.name.clone(),
                parent: node.parent.clone(),
                components: node
                    .components
                    .iter()
                    .map(|component| component.type_name.clone())
                    .collect(),
            })
            .collect();
        SceneHierarchy {
            scene_id: self.scene_id.clone(),
            revision: self.revision,
            nodes,
        }
    }

    /// Mutate a property and advance the scene revision.
    pub fn set_property(
        &mut self,
        target: &str,
        component: &str,
        property: &str,
        value: impl Into<String>,
    ) -> Result<PropertyChange, UnityError> {
        let node = self
            .nodes
            .get_mut(target)
            .ok_or_else(|| UnityError::Scene(format!("unknown scene target {target:?}")))?;
        let change = node.set_property(component, property, value)?;
        self.revision += 1;
        Ok(change)
    }

    /// A deterministic snapshot identity used as the checkpoint hash.
    pub fn fingerprint(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

fn resource_of(scene_id: &str) -> String {
    format!("scene:{scene_id}")
}

/// A scene plus the WA07 lease/checkpoint ledger.
#[derive(Debug)]
pub struct SceneEditor {
    scene: UnityScene,
    ledger: ResourceLedger,
    snapshots: BTreeMap<String, UnityScene>,
    holder: String,
}

impl SceneEditor {
    /// Wrap a scene and take the single writer lease for its project.
    pub fn new(
        scene: UnityScene,
        holder: impl Into<String>,
        project: impl Into<String>,
    ) -> Result<Self, UnityError> {
        let holder = holder.into();
        let mut ledger = ResourceLedger::new();
        ledger.acquire_writer(holder.clone(), project)?;
        ledger.record_revision(&resource_of(&scene.scene_id), Revision::new(scene.revision));
        Ok(Self {
            scene,
            ledger,
            snapshots: BTreeMap::new(),
            holder,
        })
    }

    pub fn scene(&self) -> &UnityScene {
        &self.scene
    }

    pub fn ledger(&self) -> &ResourceLedger {
        &self.ledger
    }

    pub fn holder(&self) -> &str {
        &self.holder
    }

    pub fn inspect(&self) -> SceneHierarchy {
        self.scene.inspect()
    }

    pub fn property(&self, target: &str, component: &str, property: &str) -> Option<&str> {
        self.scene.property(target, component, property)
    }

    /// Snapshot the scene before a mutation.
    pub fn checkpoint(&mut self, label: &str) -> Checkpoint {
        let resource = resource_of(&self.scene.scene_id);
        let revision = Revision::new(self.scene.revision);
        let hash = self.scene.fingerprint();
        let checkpoint_id = format!("ckpt_{}", self.snapshots.len() + 1);
        self.ledger.checkpoint(&resource, revision, hash.clone());
        self.snapshots
            .insert(checkpoint_id.clone(), self.scene.clone());
        let _ = label;
        Checkpoint {
            checkpoint_id,
            resource,
            revision,
            snapshot_hash: hash,
        }
    }

    /// Mutate a property after proving the base revision is fresh.
    pub fn set_property(
        &mut self,
        target: &str,
        component: &str,
        property: &str,
        value: impl Into<String>,
    ) -> Result<PropertyChange, UnityError> {
        let resource = resource_of(&self.scene.scene_id);
        self.ledger
            .ensure_fresh(&resource, Revision::new(self.scene.revision))?;
        let change = self
            .scene
            .set_property(target, component, property, value)?;
        self.ledger
            .record_revision(&resource, Revision::new(self.scene.revision));
        Ok(change)
    }

    /// Restore the scene to a previously captured checkpoint.
    pub fn rollback(&mut self, checkpoint_id: &str) -> Result<(), UnityError> {
        let snapshot =
            self.snapshots.get(checkpoint_id).cloned().ok_or_else(|| {
                UnityError::Scene(format!("unknown checkpoint {checkpoint_id:?}"))
            })?;
        self.scene = snapshot;
        self.ledger.record_revision(
            &resource_of(&self.scene.scene_id),
            Revision::new(self.scene.revision),
        );
        Ok(())
    }

    /// Lock the scene binary asset for exclusive mutation.
    pub fn lock_scene_asset(
        &mut self,
        asset: impl Into<String>,
        revision: Revision,
    ) -> Result<BinaryAssetLock, UnityError> {
        self.ledger
            .lock_binary_asset(self.holder.clone(), asset, revision)
    }

    pub fn release_scene_asset(&mut self, asset: &str) {
        self.ledger.release_binary_asset(asset);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scene() -> UnityScene {
        let mut scene = UnityScene::new("Main");
        scene.add_root(
            SceneNode::new("Player", "Player")
                .with_component(UnityComponent::new("Transform"))
                .with_component(UnityComponent::new("HealthBehaviour").with("health", "100")),
        );
        scene
    }

    #[test]
    fn a_property_change_advances_the_revision() {
        let mut editor = SceneEditor::new(scene(), "agent", "PilotProject").unwrap();
        assert_eq!(
            editor.property("Player", "HealthBehaviour", "health"),
            Some("100")
        );
        let change = editor
            .set_property("Player", "HealthBehaviour", "health", "75")
            .unwrap();
        assert_eq!(change.previous.as_deref(), Some("100"));
        assert_eq!(
            editor.property("Player", "HealthBehaviour", "health"),
            Some("75")
        );
        assert_eq!(editor.scene().revision, 2);
    }

    #[test]
    fn rollback_restores_the_checkpointed_state() {
        let mut editor = SceneEditor::new(scene(), "agent", "PilotProject").unwrap();
        let checkpoint = editor.checkpoint("before");
        editor
            .set_property("Player", "HealthBehaviour", "health", "10")
            .unwrap();
        assert_eq!(
            editor.property("Player", "HealthBehaviour", "health"),
            Some("10")
        );
        editor.rollback(&checkpoint.checkpoint_id).unwrap();
        assert_eq!(
            editor.property("Player", "HealthBehaviour", "health"),
            Some("100")
        );
        assert_eq!(editor.scene().revision, 1);
    }

    #[test]
    fn the_editor_holds_the_writer_lease_and_locks_binary_assets() {
        let mut editor = SceneEditor::new(scene(), "agent-a", "PilotProject").unwrap();
        assert_eq!(editor.ledger().writer().unwrap().holder, "agent-a");
        editor
            .lock_scene_asset("Assets/Scenes/Main.unity", Revision::new(1))
            .unwrap();
        assert!(editor
            .ledger()
            .binary_lock("Assets/Scenes/Main.unity")
            .is_some());
        editor.release_scene_asset("Assets/Scenes/Main.unity");
        assert!(editor
            .ledger()
            .binary_lock("Assets/Scenes/Main.unity")
            .is_none());
    }
}
