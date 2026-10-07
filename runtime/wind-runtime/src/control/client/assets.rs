//! Asset Library methods on the shared control client (desktop/02-assets).
//!
//! Kept in a child module so `client.rs` stays under the file-size gate; child
//! modules can extend the same `impl` block and reach the parent's privates.

use serde_json::{Map, Value};
use wind_protocol::control::ControlMethod;

use super::{ControlClient, ControlClientError, ControlTransport};

impl<T: ControlTransport> ControlClient<T> {
    /// Search/list the library. Every filter is optional; the service treats
    /// an empty string / empty list as "no filter", not as "match nothing".
    pub fn assets_list(
        &mut self,
        search: Option<&str>,
        asset_type: Option<&str>,
        tags: &[String],
        sort: Option<&str>,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        for (field, value) in [
            ("search", search),
            ("type", asset_type),
            ("sort", sort),
        ] {
            if let Some(value) = value {
                payload.insert(field.to_string(), Value::String(value.to_string()));
            }
        }
        if !tags.is_empty() {
            payload.insert("tags".to_string(), serde_json::json!(tags));
        }
        self.request(ControlMethod::AssetsList, payload, None)
    }

    pub fn assets_get(&mut self, asset_id: &str) -> Result<Value, ControlClientError> {
        let payload = asset_payload(asset_id);
        self.request(ControlMethod::AssetsGet, payload, None)
    }

    /// Import a file. The host copies it into asset storage and hashes it; the
    /// source path is the only required field.
    pub fn assets_import(
        &mut self,
        source_path: &str,
        asset_type: Option<&str>,
        tags: &[String],
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert(
            "source_path".to_string(),
            Value::String(source_path.to_string()),
        );
        if let Some(asset_type) = asset_type {
            payload.insert(
                "type".to_string(),
                Value::String(asset_type.to_string()),
            );
        }
        if !tags.is_empty() {
            payload.insert("tags".to_string(), serde_json::json!(tags));
        }
        self.request(ControlMethod::AssetsImport, payload, Some(idempotency_key))
    }

    /// Metadata-only update. `None` leaves a field untouched; an empty tags
    /// list clears the tags.
    pub fn assets_update(
        &mut self,
        asset_id: &str,
        name: Option<&str>,
        tags: Option<&[String]>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = asset_payload(asset_id);
        if let Some(name) = name {
            payload.insert("name".to_string(), Value::String(name.to_string()));
        }
        if let Some(tags) = tags {
            payload.insert("tags".to_string(), serde_json::json!(tags));
        }
        self.request(ControlMethod::AssetsUpdate, payload, Some(idempotency_key))
    }

    pub fn assets_delete(
        &mut self,
        asset_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::AssetsDelete,
            asset_payload(asset_id),
            Some(idempotency_key),
        )
    }

    pub fn assets_usage(&mut self, asset_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::AssetsUsageGet, asset_payload(asset_id), None)
    }

    pub fn assets_versions(&mut self, asset_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::AssetsVersionsList,
            asset_payload(asset_id),
            None,
        )
    }
}

fn asset_payload(asset_id: &str) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert(
        "asset_id".to_string(),
        Value::String(asset_id.to_string()),
    );
    payload
}
