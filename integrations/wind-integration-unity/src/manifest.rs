//! `UnityProjectManifest`: the durable inventory of one Unity project import
//! (WP13.4).
//!
//! It records every asset placed under `Assets/...` with its stable `.meta`
//! GUID and SHA-256, plus the scene metadata. The inventory refuses duplicate
//! GUIDs so a reload/re-import can never register the same asset twice.

use std::collections::BTreeSet;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::UnityError;
use crate::ingest::UnityImporterKind;

/// Current manifest schema version.
pub const UNITY_PROJECT_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Current wall-clock time in Unix milliseconds.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// One asset placed in the Unity project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityAssetEntry {
    /// Forward-slash project-relative path (`Assets/...`).
    pub project_path: String,
    /// Stable 32-hex `.meta` GUID.
    pub guid: String,
    pub sha256: String,
    pub bytes: u64,
    pub importer: UnityImporterKind,
    /// The upstream source path the asset came from.
    pub source: String,
    /// True when an existing `.meta` GUID was preserved on re-import.
    #[serde(default)]
    pub preserved: bool,
}

/// Metadata for one scene in the project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnitySceneEntry {
    pub scene_id: String,
    pub project_path: String,
    pub guid: String,
    pub revision: u64,
}

/// The complete project import manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnityProjectManifest {
    pub schema_version: u32,
    pub project_name: String,
    pub unity_version: String,
    pub assets: Vec<UnityAssetEntry>,
    pub scenes: Vec<UnitySceneEntry>,
    pub created_at_ms: i64,
}

impl UnityProjectManifest {
    pub fn new(project_name: impl Into<String>, unity_version: impl Into<String>) -> Self {
        Self {
            schema_version: UNITY_PROJECT_MANIFEST_SCHEMA_VERSION,
            project_name: project_name.into(),
            unity_version: unity_version.into(),
            assets: Vec::new(),
            scenes: Vec::new(),
            created_at_ms: now_ms(),
        }
    }

    /// Build a manifest from one ingest result.
    pub fn from_ingest(
        project_name: impl Into<String>,
        unity_version: impl Into<String>,
        assets: &[UnityAssetEntry],
    ) -> Self {
        let mut manifest = Self::new(project_name, unity_version);
        manifest.upsert_assets(assets);
        manifest
    }

    /// Register assets, skipping any GUID/path already present.
    ///
    /// This is the reload-safety invariant: re-importing the same asset adds no
    /// second inventory row. Returns the number of newly added assets.
    pub fn upsert_assets(&mut self, assets: &[UnityAssetEntry]) -> usize {
        let mut added = 0;
        for asset in assets {
            let known = self.assets.iter().any(|existing| {
                existing.guid == asset.guid || existing.project_path == asset.project_path
            });
            if !known {
                self.assets.push(asset.clone());
                added += 1;
            }
        }
        added
    }

    pub fn record_scene(&mut self, scene: UnitySceneEntry) {
        self.scenes
            .retain(|existing| existing.scene_id != scene.scene_id);
        self.scenes.push(scene);
    }

    pub fn asset_by_guid(&self, guid: &str) -> Option<&UnityAssetEntry> {
        self.assets.iter().find(|asset| asset.guid == guid)
    }

    pub fn asset_by_path(&self, project_path: &str) -> Option<&UnityAssetEntry> {
        self.assets
            .iter()
            .find(|asset| asset.project_path == project_path)
    }

    pub fn asset_count(&self) -> usize {
        self.assets.len()
    }

    /// GUIDs that appear more than once.
    pub fn duplicate_guids(&self) -> Vec<String> {
        let mut seen = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        for asset in &self.assets {
            if !seen.insert(asset.guid.clone()) {
                duplicates.insert(asset.guid.clone());
            }
        }
        duplicates.into_iter().collect()
    }

    pub fn has_duplicates(&self) -> bool {
        !self.duplicate_guids().is_empty()
    }

    /// Fail closed when the inventory contains a duplicate asset identity.
    pub fn verify_unique(&self) -> Result<(), UnityError> {
        let duplicates = self.duplicate_guids();
        if duplicates.is_empty() {
            Ok(())
        } else {
            Err(UnityError::MetaConflict(format!(
                "duplicate asset GUID(s): {}",
                duplicates.join(", ")
            )))
        }
    }

    pub fn to_json(&self) -> Result<String, UnityError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| UnityError::Io(format!("cannot serialize project manifest: {error}")))
    }

    pub fn from_json(raw: &str) -> Result<Self, UnityError> {
        serde_json::from_str(raw).map_err(|error| {
            UnityError::ProbeUnusable(format!("invalid project manifest: {error}"))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, guid: &str) -> UnityAssetEntry {
        UnityAssetEntry {
            project_path: path.to_string(),
            guid: guid.to_string(),
            sha256: "a".repeat(64),
            bytes: 10,
            importer: UnityImporterKind::Model,
            source: "hero.glb".to_string(),
            preserved: false,
        }
    }

    #[test]
    fn re_importing_the_same_asset_never_duplicates_the_inventory() {
        let mut manifest = UnityProjectManifest::new("PilotProject", "2021.3.42f1");
        assert_eq!(
            manifest.upsert_assets(&[entry("Assets/WindImported/Models/hero.glb", "abc")]),
            1
        );
        assert_eq!(
            manifest.upsert_assets(&[entry("Assets/WindImported/Models/hero.glb", "abc")]),
            0
        );
        assert_eq!(manifest.asset_count(), 1);
        manifest.verify_unique().unwrap();
    }

    #[test]
    fn duplicate_guids_fail_closed() {
        let mut manifest = UnityProjectManifest::new("PilotProject", "2021.3.42f1");
        manifest.upsert_assets(&[entry("Assets/a.glb", "same")]);
        manifest.assets.push(entry("Assets/b.glb", "same"));
        assert!(manifest.has_duplicates());
        assert_eq!(
            manifest.verify_unique().unwrap_err().code(),
            "UNITY_META_CONFLICT"
        );
    }

    #[test]
    fn the_manifest_round_trips() {
        let mut manifest = UnityProjectManifest::new("PilotProject", "2021.3.42f1");
        manifest.upsert_assets(&[entry("Assets/WindImported/Models/hero.glb", "abc")]);
        let raw = manifest.to_json().unwrap();
        let parsed = UnityProjectManifest::from_json(&raw).unwrap();
        assert_eq!(parsed, manifest);
    }
}
