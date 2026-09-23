//! Deterministic Unity project fixture with an independent state oracle.
//!
//! The fixture models a real editor: a serialized scene/property store, an
//! asset catalogue with revisions, an external editor that can change assets
//! behind the agent's back, and a domain reload that loses the response after
//! the effect already committed. Tests assert on the oracle, not on a
//! screenshot.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::bridge::{
    BridgeCommand, BridgeGeneration, BridgeObservation, OperationQuery, UnityBridge,
};
use crate::error::UnityError;
use crate::version::{EngineVersion, SupportMatrix};

/// One asset in the fixture project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetRecord {
    pub path: String,
    /// `binary` assets are locked and never text-merged.
    pub kind: String,
    pub revision: u64,
    pub hash: String,
}

/// A scripted Unity editor.
#[derive(Debug, Clone)]
pub struct FixtureUnityBridge {
    engine: EngineVersion,
    support: SupportMatrix,
    generation: BridgeGeneration,
    project: String,
    scenes: BTreeMap<String, BTreeMap<String, String>>,
    assets: BTreeMap<String, AssetRecord>,
    scene_revision: u64,
    asset_revision: u64,
    log: BTreeMap<String, BridgeObservation>,
    apply_count: usize,
    test_runs: usize,
    builds: usize,
    domain_reload_after_effect: bool,
}

/// A pinned, supported engine used by the default fixture.
pub fn supported_engine() -> EngineVersion {
    EngineVersion::new("2021.3.42f1", "b42", "netstandard")
}

impl Default for FixtureUnityBridge {
    fn default() -> Self {
        Self::seed()
    }
}

impl FixtureUnityBridge {
    pub fn new(engine: EngineVersion) -> Self {
        let support = SupportMatrix::probe(engine.clone());
        let mut scenes = BTreeMap::new();
        let mut main = BTreeMap::new();
        main.insert("WorldLight.intensity".to_string(), "1.0".to_string());
        main.insert("Player.health".to_string(), "100".to_string());
        scenes.insert("Main".to_string(), main);

        let mut assets = BTreeMap::new();
        assets.insert(
            "Assets/Scenes/Main.unity".to_string(),
            AssetRecord {
                path: "Assets/Scenes/Main.unity".to_string(),
                kind: "scene".to_string(),
                revision: 1,
                hash: "sha256:scene-v1".to_string(),
            },
        );
        assets.insert(
            "Assets/Hero.fbx".to_string(),
            AssetRecord {
                path: "Assets/Hero.fbx".to_string(),
                kind: "binary".to_string(),
                revision: 1,
                hash: "sha256:hero-v1".to_string(),
            },
        );

        Self {
            engine,
            support,
            generation: BridgeGeneration::new("unity-instance-1", 1),
            project: "demo-project".to_string(),
            scenes,
            assets,
            scene_revision: 1,
            asset_revision: 1,
            log: BTreeMap::new(),
            apply_count: 0,
            test_runs: 0,
            builds: 0,
            domain_reload_after_effect: false,
        }
    }

    pub fn seed() -> Self {
        Self::new(supported_engine())
    }

    /// A fixture that loses the response after a mutating effect commits.
    pub fn with_domain_reload_after_effect(mut self, enabled: bool) -> Self {
        self.domain_reload_after_effect = enabled;
        self
    }

    pub fn project(&self) -> &str {
        &self.project
    }

    pub fn scene_revision(&self) -> u64 {
        self.scene_revision
    }

    pub fn asset_revision(&self) -> u64 {
        self.asset_revision
    }

    pub fn apply_count(&self) -> usize {
        self.apply_count
    }

    pub fn test_runs(&self) -> usize {
        self.test_runs
    }

    pub fn builds(&self) -> usize {
        self.builds
    }

    pub fn asset(&self, path: &str) -> Option<&AssetRecord> {
        self.assets.get(path)
    }

    /// The scene/property oracle used as independent ground truth.
    pub fn scene_property(&self, scene: &str, target: &str, property: &str) -> Option<&str> {
        self.scenes
            .get(scene)?
            .get(&format!("{target}.{property}"))
            .map(String::as_str)
    }

    /// Simulate the editor changing a scene outside the agent: the revision
    /// advances so a stale write must be refused.
    pub fn external_edit_scene(&mut self) -> u64 {
        self.scene_revision += 1;
        self.scene_revision
    }

    /// Simulate the editor changing an asset outside the agent.
    pub fn external_edit_asset(&mut self, path: &str) -> u64 {
        self.asset_revision += 1;
        if let Some(asset) = self.assets.get_mut(path) {
            asset.revision = self.asset_revision;
            asset.hash = format!("sha256:{}", self.asset_revision);
        }
        self.asset_revision
    }

    /// Simulate a domain reload that drops the connector's generation.
    pub fn force_domain_reload(&mut self) -> BridgeGeneration {
        self.generation = self.generation.next();
        self.generation.clone()
    }

    fn apply(&mut self, command: &BridgeCommand) -> Result<BridgeObservation, UnityError> {
        let mut observation = BridgeObservation {
            external_operation_id: command.external_operation_id.clone(),
            scene_revision: self.scene_revision,
            asset_revision: self.asset_revision,
            payload: Value::Null,
        };
        match command.operation.as_str() {
            "unity.inspect_scene" => {
                let scene = argument_str(&command.arguments, "scene").unwrap_or("Main");
                let properties = self
                    .scenes
                    .get(scene)
                    .ok_or_else(|| UnityError::Invalid(format!("unknown scene {scene:?}")))?;
                observation.payload = json!({
                    "scene": scene,
                    "revision": self.scene_revision,
                    "properties": properties,
                });
            }
            "unity.list_assets" => {
                let assets: Vec<&AssetRecord> = self.assets.values().collect();
                observation.payload = json!({"assets": assets});
            }
            "unity.set_property" => {
                if let Some(expected) = command
                    .arguments
                    .get("expected_revision")
                    .and_then(Value::as_u64)
                {
                    if expected != self.scene_revision {
                        return Err(UnityError::StaleRevision {
                            resource: "scene".to_string(),
                            expected,
                            found: self.scene_revision,
                        });
                    }
                }
                let scene = argument_str(&command.arguments, "scene")
                    .unwrap_or("Main")
                    .to_string();
                let target = argument_str(&command.arguments, "target")
                    .ok_or_else(|| UnityError::Invalid("target is required".to_string()))?
                    .to_string();
                let property = argument_str(&command.arguments, "property")
                    .ok_or_else(|| UnityError::Invalid("property is required".to_string()))?
                    .to_string();
                let value = command
                    .arguments
                    .get("value")
                    .map(Value::to_string)
                    .unwrap_or_else(|| "null".to_string());
                let properties = self
                    .scenes
                    .get_mut(&scene)
                    .ok_or_else(|| UnityError::Invalid(format!("unknown scene {scene:?}")))?;
                properties.insert(format!("{target}.{property}"), value.clone());
                self.scene_revision += 1;
                self.apply_count += 1;
                observation.scene_revision = self.scene_revision;
                observation.payload = json!({
                    "scene": scene,
                    "target": target,
                    "property": property,
                    "value": value,
                    "revision": self.scene_revision,
                });
            }
            "unity.run_tests" => {
                self.test_runs += 1;
                let revision = self.scene_revision;
                observation.payload = json!({
                    "passed": true,
                    "tests": 3 + self.assets.len(),
                    "scene_revision": revision,
                });
            }
            "unity.build" => {
                self.builds += 1;
                observation.payload = json!({
                    "succeeded": true,
                    "output": "Builds/demo",
                });
            }
            "unity.screenshot" => {
                observation.payload = json!({
                    "artifact": "unity://screenshot/demo.png",
                    "scene_revision": self.scene_revision,
                });
            }
            other => return Err(UnityError::Unsupported(other.to_string())),
        }
        Ok(observation)
    }
}

fn argument_str<'a>(arguments: &'a Value, key: &str) -> Option<&'a str> {
    arguments.get(key).and_then(Value::as_str)
}

impl UnityBridge for FixtureUnityBridge {
    fn engine_version(&self) -> EngineVersion {
        self.engine.clone()
    }

    fn support(&self) -> SupportMatrix {
        self.support.clone()
    }

    fn generation(&self) -> BridgeGeneration {
        self.generation.clone()
    }

    fn execute(&mut self, command: &BridgeCommand) -> Result<BridgeObservation, UnityError> {
        if command.generation != self.generation {
            return Err(UnityError::DomainReload(
                command.external_operation_id.clone(),
            ));
        }
        // Idempotent replay of a committed command is reported, never applied.
        if let Some(previous) = self.log.get(&command.external_operation_id) {
            return Ok(previous.clone());
        }
        let observation = self.apply(command)?;
        self.log
            .insert(command.external_operation_id.clone(), observation.clone());
        if self.domain_reload_after_effect {
            self.domain_reload_after_effect = false;
            self.generation = self.generation.next();
            return Err(UnityError::DomainReload(
                command.external_operation_id.clone(),
            ));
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
pub struct SharedUnityBridge(pub Rc<RefCell<FixtureUnityBridge>>);

impl SharedUnityBridge {
    pub fn new(fixture: Rc<RefCell<FixtureUnityBridge>>) -> Self {
        Self(fixture)
    }

    pub fn handle(&self) -> Rc<RefCell<FixtureUnityBridge>> {
        Rc::clone(&self.0)
    }
}

impl UnityBridge for SharedUnityBridge {
    fn engine_version(&self) -> EngineVersion {
        self.0.borrow().engine_version()
    }

    fn support(&self) -> SupportMatrix {
        self.0.borrow().support()
    }

    fn generation(&self) -> BridgeGeneration {
        self.0.borrow().generation()
    }

    fn execute(&mut self, command: &BridgeCommand) -> Result<BridgeObservation, UnityError> {
        self.0.borrow_mut().execute(command)
    }

    fn query_operation(&self, external_operation_id: &str) -> OperationQuery {
        self.0.borrow().query_operation(external_operation_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn command(fixture: &FixtureUnityBridge, operation: &str, arguments: Value) -> BridgeCommand {
        BridgeCommand::new(
            format!("op_{operation}"),
            operation,
            arguments,
            fixture.generation(),
        )
    }

    #[test]
    fn property_change_is_idempotent_and_auditable() {
        let mut fixture = FixtureUnityBridge::seed();
        let command = command(
            &fixture,
            "unity.set_property",
            json!({"scene": "Main", "target": "WorldLight", "property": "intensity", "value": 2.0, "expected_revision": 1}),
        );
        fixture.execute(&command).unwrap();
        fixture.execute(&command).unwrap();
        assert_eq!(
            fixture.apply_count(),
            1,
            "replayed command is not applied twice"
        );
        assert_eq!(
            fixture.scene_property("Main", "WorldLight", "intensity"),
            Some("2.0")
        );
    }

    #[test]
    fn a_domain_reload_loses_the_response_but_keeps_the_effect() {
        let mut fixture = FixtureUnityBridge::seed().with_domain_reload_after_effect(true);
        let command = command(
            &fixture,
            "unity.set_property",
            json!({"scene": "Main", "target": "Player", "property": "health", "value": 75, "expected_revision": 1}),
        );
        let error = fixture.execute(&command).unwrap_err();
        assert!(matches!(error, UnityError::DomainReload(_)));
        assert_eq!(fixture.apply_count(), 1);
        assert_eq!(
            fixture.scene_property("Main", "Player", "health"),
            Some("75")
        );
        assert!(matches!(
            fixture.query_operation("op_unity.set_property"),
            OperationQuery::Applied { .. }
        ));
    }

    #[test]
    fn an_external_edit_makes_a_stale_write_fail() {
        let mut fixture = FixtureUnityBridge::seed();
        fixture.external_edit_scene();
        let command = command(
            &fixture,
            "unity.set_property",
            json!({"scene": "Main", "target": "Player", "property": "health", "value": 50, "expected_revision": 1}),
        );
        assert!(matches!(
            fixture.execute(&command),
            Err(UnityError::StaleRevision { .. })
        ));
        assert_eq!(fixture.apply_count(), 0);
    }
}
