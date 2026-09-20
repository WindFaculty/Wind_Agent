//! Asset reuse cache.
//!
//! A cache hit costs zero credits and never calls the provider. Lookups are by
//! the variation-safe brief key or by `asset_id`.

use std::collections::HashMap;

use crate::manifest::AssetManifest;
use crate::request::AssetKey;

/// In-memory manifest cache. A durable implementation would persist the same
/// mapping; the reuse semantics are identical.
#[derive(Debug, Default)]
pub struct AssetCache {
    by_key: HashMap<AssetKey, AssetManifest>,
    by_asset_id: HashMap<String, AssetKey>,
}

impl AssetCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    pub fn insert(&mut self, key: AssetKey, manifest: AssetManifest) {
        self.by_asset_id
            .insert(manifest.asset_id.clone(), key.clone());
        self.by_key.insert(key, manifest);
    }

    /// Reuse lookup by `(prompt_digest, art_style, topology)`.
    pub fn lookup(&self, key: &AssetKey) -> Option<&AssetManifest> {
        self.by_key.get(key)
    }

    /// Reuse lookup by stable `asset_id`.
    pub fn by_asset_id(&self, asset_id: &str) -> Option<&AssetManifest> {
        let key = self.by_asset_id.get(asset_id)?;
        self.by_key.get(key)
    }

    pub fn get(&self, asset_id: &str) -> Option<&AssetManifest> {
        self.by_asset_id(asset_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{
        AssetManifest, RevisionRecord, RightsEvidence, ASSET_MANIFEST_SCHEMA_VERSION,
    };
    use crate::request::AssetBrief;

    fn manifest(asset_id: &str) -> AssetManifest {
        AssetManifest {
            schema_version: ASSET_MANIFEST_SCHEMA_VERSION,
            asset_id: asset_id.to_string(),
            provider: "meshy".to_string(),
            brief_digest: "b".to_string(),
            request_digest: "r".to_string(),
            external_task_id: "t".to_string(),
            model_version: "meshy-4".to_string(),
            api_version: "v2".to_string(),
            files: vec![],
            total_bytes: 0,
            credits_spent: 0,
            rights: RightsEvidence::meshy("local", "e"),
            revisions: vec![RevisionRecord::first("t", 1)],
            created_at_ms: 1,
        }
    }

    #[test]
    fn lookup_by_key_and_asset_id() {
        let mut cache = AssetCache::new();
        let brief = AssetBrief::new("a cat", "realistic", "triangle");
        cache.insert(brief.key(), manifest("asset_x"));
        assert!(cache.lookup(&brief.key()).is_some());
        assert!(cache.by_asset_id("asset_x").is_some());
        assert!(cache
            .lookup(&AssetBrief::new("a dog", "realistic", "triangle").key())
            .is_none());
    }
}
