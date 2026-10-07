//! Global Asset Library: typed queries and `AppCore` wrappers.
//!
//! Every method is a thin pass-through to the host control plane — the library
//! itself (metadata, hashes, files) lives in the host process, reached over the
//! named pipe exactly like missions and tasks. Nothing here reads the database
//! or touches asset files.
//!
//! Query structs use camelCase because the renderer sends the frozen feature
//! contract (`shared/types/assets.ts`); responses come back as `Value` and are
//! already camelCase from the host.

use serde::Deserialize;

use super::*;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetsListQuery {
    pub search: Option<String>,
    #[serde(rename = "type")]
    pub asset_type: Option<String>,
    pub tags: Option<Vec<String>>,
    pub sort: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetIdQuery {
    pub asset_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetsImportQuery {
    pub source_path: String,
    #[serde(rename = "type")]
    pub asset_type: Option<String>,
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetsUpdateQuery {
    pub asset_id: String,
    pub name: Option<String>,
    pub tags: Option<Vec<String>>,
}

impl AppCore {
    /// Run one control call against the host, spawning it if needed.
    fn asset_call<T>(
        &mut self,
        call: impl FnOnce(&mut ControlClient<PipeTransport>) -> Result<T, ControlClientError>,
    ) -> Result<T, AppError> {
        self.ensure_host()?;
        let client = self
            .client
            .as_mut()
            .ok_or_else(|| AppError::State("host client is not connected".to_string()))?;
        Ok(call(client)?)
    }

    pub fn assets_list(&mut self, query: AssetsListQuery) -> Result<serde_json::Value, AppError> {
        let tags = query.tags.unwrap_or_default();
        self.asset_call(|client| {
            client.assets_list(
                query.search.as_deref(),
                query.asset_type.as_deref(),
                &tags,
                query.sort.as_deref(),
            )
        })
    }

    pub fn assets_get(&mut self, query: AssetIdQuery) -> Result<serde_json::Value, AppError> {
        self.asset_call(|client| client.assets_get(&query.asset_id))
    }

    pub fn assets_import(
        &mut self,
        query: AssetsImportQuery,
    ) -> Result<serde_json::Value, AppError> {
        let tags = query.tags.unwrap_or_default();
        let key = self.next_key("asset-import");
        self.asset_call(|client| {
            client.assets_import(
                &query.source_path,
                query.asset_type.as_deref(),
                &tags,
                &key,
            )
        })
    }

    pub fn assets_update(
        &mut self,
        query: AssetsUpdateQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("asset-update");
        self.asset_call(|client| {
            client.assets_update(
                &query.asset_id,
                query.name.as_deref(),
                query.tags.as_deref(),
                &key,
            )
        })
    }

    pub fn assets_delete(
        &mut self,
        query: AssetIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("asset-delete");
        self.asset_call(|client| client.assets_delete(&query.asset_id, &key))
    }

    pub fn assets_usage(&mut self, query: AssetIdQuery) -> Result<serde_json::Value, AppError> {
        self.asset_call(|client| client.assets_usage(&query.asset_id))
    }

    pub fn assets_versions(&mut self, query: AssetIdQuery) -> Result<serde_json::Value, AppError> {
        self.asset_call(|client| client.assets_versions(&query.asset_id))
    }
}
