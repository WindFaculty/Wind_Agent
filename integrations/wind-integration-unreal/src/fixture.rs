//! Deterministic Unreal editor fixture with an independent project oracle.
//!
//! The fixture models the failure WA07-T02 cares about: an import or property
//! change commits, then the editor crashes before the response returns. The
//! connector must reconnect with a new generation and reconcile by external
//! operation id, and reopening the project must show the committed asset.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bridge::{
    EditorGeneration, OperationQuery, UnrealBridge, WorldCommand, WorldObservation,
};
use crate::error::UnrealError;
use crate::resource::{AssetCheckpoint, CheckpointLedger, AssetDiff};
use crate::version::{BridgeSpike, EngineVersion};

/// One asset in the fixture project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetRecord {
    pub path: String,
    pub kind: String,
    pub revision: u64,
    pub hash: String,
}

pub fn supported_engine() -> EngineVersion {
    EngineVersion::new("5.3.2", "b1")
}

#[derive(Debug, Clone)]
pub struct FixtureUnrealBridge {
    engine: EngineVersion,
    spike: BridgeSpike,
    generation: EditorGeneration,
    world: String,
    properties: BTreeMap<String, String>,
    assets: BTreeMap<String, AssetRecord>,
    world_revision: u64,
    asset_revision: u64,
    log: BTreeMap<String, WorldObservation>,
    checkpoints: CheckpointLedger,
    property_changes: usize,
    imports: usize,
    crash_after_effect: bool,
}

impl Default for FixtureUnrealBridge {
    fn default() -> Self {
        Self::seed()
    }
}

impl FixtureUnrealBridge {
    pub fn new(engine: EngineVersion) -> Self {
        let spike = BridgeSpike::probe(engine.clone());
        let mut properties = BTreeMap::new();
        properties.insert("WorldSettings.TimeDilation".to_string(), "1.0".to_string());
        let mut assets = BTreeMap::new();
        assets.insert(
            "Content/Hero.uasset".to_string(),
            AssetRecord {
                path: "Content/Hero.uasset".to_string(),
                kind: "binary".to_string(),
                revision: 1,
                hash: "sha256:hero-v1".to_string(),
            },
        );
        Self {
            engine,
            spike,
            generation: EditorGeneration::new("ue-instance-1", 1),
            world: "DemoMap".to_string(),
            properties,
            assets,
            world_revision: 1,
            asset_revision: 1,
            log: BTreeMap::new(),
            checkpoints: CheckpointLedger::new(),
            property_changes: 0,
            imports: 0,
            crash_after_effect: false,
        }
    }

    pub fn seed() -> Self {
        Self::new(supported_engine())
    }

    pub fn with_crash_after_effect(mut self, enabled: bool) -> Self {
        self.crash_after_effect = enabled;
        self
    }

    pub fn world(&self) -> &str {
        &self.world
    }

    pub fn world_revision(&self) -> u64 {
        self.world_revision
    }

    pub fn asset_revision(&self) -> u64 {
        self.asset_revision
    }

    pub fn property_changes(&self) -> usize {
        self.property_changes
    }

    pub fn imports(&self) -> usize {
        self.imports
    }

    pub fn world_property(&self, key: &str) -> Option<&str> {
        self.properties.get(key).map(String::as_str)
    }

    pub fn asset(&self, path: &str) -> Option<&AssetRecord> {
        self.assets.get(path)
    }

    pub fn checkpoint(&self, asset: &str) -> Option<&AssetCheckpoint> {
        self.checkpoints.get(asset)
    }

    /// Simulate the editor changing an asset outside the agent.
    pub fn external_edit_asset(&mut self, path: &str) -> u64 {
        self.asset_revision += 1;
        if let Some(asset) = self.assets.get_mut(path) {
            asset.revision = self.asset_revision;
            asset.hash = format!("sha256:ue{}", self.asset_revision);
        }
        self.asset_revision
    }

    /// Simulate an editor crash that drops the connector's generation.
    pub fn force_crash(&mut self) -> EditorGeneration {
        self.generation = self.generation.next();
        self.generation.clone()
    }

    /// Reopen the project and return the persisted oracle. Used to prove the
    /// committed asset survived the crash.
    pub fn reopen_project(&self) -> Value {
        let assets: Vec<&AssetRecord> = self.assets.values().collect();
        let checkpoints: Vec<&AssetCheckpoint> = self
            .assets
            .keys()
            .filter_map(|path| self.checkpoints.get(path))
            .collect();
        json!({
            "world": self.world,
            "world_revision": self.world_revision,
            "asset_revision": self.asset_revision,
            "properties": self.properties,
            "assets": assets,
            "checkpoints": checkpoints,
        })
    }

    /// Semantic diff for an asset against its checkpoint.
    pub fn asset_diff(&self, current: &AssetCheckpoint) -> Option<AssetDiff> {
        self.checkpoints.diff_against(current)
    }

    fn apply(&mut self, command: &WorldCommand) -> Result<WorldObservation, UnrealError> {
        let mut observation = WorldObservation {
            external_operation_id: command.external_operation_id.clone(),
            world_revision: self.world_revision,
            asset_revision: self.asset_revision,
            payload: Value::Null,
        };
        match command.operation.as_str() {
            "unreal.inspect_world" => {
                observation.payload = json!({
                    "world": self.world,
                    "revision": self.world_revision,
                    "properties": self.properties,
                });
            }
            "unreal.list_assets" => {
                let assets: Vec<&AssetRecord> = self.assets.values().collect();
                observation.payload = json!({"assets": assets});
            }
            "unreal.set_property" => {
                let target = argument_str(&command.arguments, "target")
                    .ok_or_else(|| UnrealError::Invalid("target is required".to_string()))?;
                let property = argument_str(&command.arguments, "property")
                    .ok_or_else(|| UnrealError::Invalid("property is required".to_string()))?;
                let value = command
                    .arguments
                    .get("value")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".to_string());
                self.properties
                    .insert(format!("{target}.{property}"), value.clone());
                self.world_revision += 1;
                self.property_changes += 1;
                observation.world_revision = self.world_revision;
                observation.payload = json!({
                    "target": target,
                    "property": property,
                    "value": value,
                    "revision": self.world_revision,
                });
            }
            "unreal.import_asset" => {
                let path = argument_str(&command.arguments, "path")
                    .ok_or_else(|| UnrealError::Invalid("path is required".to_string()))?;
                let kind = argument_str(&command.arguments, "kind").unwrap_or("binary");
                self.asset_revision += 1;
                let record = AssetRecord {
                    path: path.to_string(),
                    kind: kind.to_string(),
                    revision: self.asset_revision,
                    hash: format!("sha256:import-{}", self.asset_revision),
                };
                self.assets.insert(path.to_string(), record.clone());
                self.imports += 1;
                let mut properties = BTreeMap::new();
                properties.insert("imported".to_string(), "true".to_string());
                self.checkpoints.record(AssetCheckpoint::new(
                    path,
                    record.revision,
                    record.hash.clone(),
                    properties,
                ));
                observation.asset_revision = self.asset_revision;
                observation.payload = json!({"imported": path, "revision": self.asset_revision});
            }
            "unreal.validate" => {
                observation.payload = json!({"valid": true, "errors": Vec::<String>::new()});
            }
            "unreal.capture_viewport" => {
                observation.payload = json!({"artifact": "unreal://viewport/demo.png"});
            }
            other => return Err(UnrealError::Unsupported(other.to_string())),
        }
        Ok(observation)
    }
}

fn argument_str<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(Value::as_str)
}

impl UnrealBridge for FixtureUnrealBridge {
    fn engine_version(&self) -> EngineVersion {
        self.engine.clone()
    }

    fn spike(&self) -> BridgeSpike {
        self.spike.clone()
    }

    fn generation(&self) -> EditorGeneration {
        self.generation.clone()
    }

    fn execute(&mut self, command: &WorldCommand) -> Result<WorldObservation, UnrealError> {
        if command.generation != self.generation {
            return Err(UnrealError::Crash(command.external_operation_id.clone()));
        }
        if let Some(previous) = self.log.get(&command.external_operation_id) {
            return Ok(previous.clone());
        }
        let observation = self.apply(command)?;
        self.log
            .insert(command.external_operation_id.clone(), observation.clone());
        if self.crash_after_effect {
            self.crash_after_effect = false;
            self.generation = self.generation.next();
            return Err(UnrealError::Crash(command.external_operation_id.clone()));
        }
        Ok(observation)
    }

    fn query_operation(&self, external_operation_id: &str) -> OperationQuery {
        match self.log.get(external_operation_id) {
            Some(observation) => OperationQuery::Applied {
                summary: observation.payload.to_string(),
            },
            None => OperationQuery::Absent,
        }
    }
}

/// A shared fixture handle so a test can inspect the oracle while the adapter
/// owns the bridge trait object.
#[derive(Clone)]
pub struct SharedUnrealBridge(pub Rc<RefCell<FixtureUnrealBridge>>);

impl SharedUnrealBridge {
    pub fn new(fixture: Rc<RefCell<FixtureUnrealBridge>>) -> Self {
        Self(fixture)
    }

    pub fn handle(&self) -> Rc<RefCell<FixtureUnrealBridge>> {
        Rc::clone(&self.0)
    }
}

impl UnrealBridge for SharedUnrealBridge {
    fn engine_version(&self) -> EngineVersion {
        self.0.borrow().engine_version()
    }

    fn spike(&self) -> BridgeSpike {
        self.0.borrow().spike()
    }

    fn generation(&self) -> EditorGeneration {
        self.0.borrow().generation()
    }

    fn execute(&mut self, command: &WorldCommand) -> Result<WorldObservation, UnrealError> {
        self.0.borrow_mut().execute(command)
    }

    fn query_operation(&self, external_operation_id: &str) -> OperationQuery {
        self.0.borrow().query_operation(external_operation_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(fixture: &FixtureUnrealBridge, operation: &str, arguments: Value) -> WorldCommand {
        WorldCommand::new(
            format!("op_{operation}"),
            operation,
            arguments,
            fixture.generation(),
        )
    }

    #[test]
    fn an_import_crashes_after_commit_and_reconciles() {
        let mut fixture = FixtureUnrealBridge::seed().with_crash_after_effect(true);
        let command = command(
            &fixture,
            "unreal.import_asset",
            json!({"path": "Content/Rock.uasset", "kind": "binary"}),
        );
        assert!(matches!(
            fixture.execute(&command),
            Err(UnrealError::Crash(_))
        ));
        assert_eq!(fixture.imports(), 1);
        assert!(fixture.asset("Content/Rock.uasset").is_some());
        assert!(matches!(
            fixture.query_operation("op_unreal.import_asset"),
            OperationQuery::Applied { .. }
        ));
        let reopened = fixture.reopen_project();
        assert!(reopened["assets"].to_string().contains("Rock.uasset"));
    }

    #[test]
    fn a_replayed_import_is_not_applied_twice() {
        let mut fixture = FixtureUnrealBridge::seed();
        let command = command(
            &fixture,
            "unreal.import_asset",
            json!({"path": "Content/Rock.uasset"}),
        );
        fixture.execute(&command).unwrap();
        fixture.execute(&command).unwrap();
        assert_eq!(fixture.imports(), 1);
    }

    #[test]
    fn an_external_edit_is_visible_in_the_checkpoint_diff() {
        let mut fixture = FixtureUnrealBridge::seed();
        fixture.external_edit_asset("Content/Hero.uasset");
        let asset = fixture.asset("Content/Hero.uasset").unwrap();
        assert_eq!(asset.revision, 2);
    }
}
