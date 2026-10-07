//! Global asset library commands (V1). Owner: `desktop/02-assets`.
//!
//! Thin wrappers over `AppCore`: the renderer gets camelCase JSON views from
//! the host control plane and never a database handle or a file path it can
//! write to. Query structs are the camelCase feature contract; Tauri only
//! renames the top-level `query` argument.

use tauri::State;
use wind_desktop_app::{AssetIdQuery, AssetsImportQuery, AssetsListQuery, AssetsUpdateQuery};

use super::AppState;

#[tauri::command]
pub fn assets_list(
    state: State<AppState>,
    query: Option<AssetsListQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_list(query.unwrap_or_default()))
}

#[tauri::command]
pub fn assets_get(
    state: State<AppState>,
    query: AssetIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_get(query))
}

#[tauri::command]
pub fn assets_import(
    state: State<AppState>,
    query: AssetsImportQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_import(query))
}

#[tauri::command]
pub fn assets_update(
    state: State<AppState>,
    query: AssetsUpdateQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_update(query))
}

#[tauri::command]
pub fn assets_delete(
    state: State<AppState>,
    query: AssetIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_delete(query))
}

#[tauri::command]
pub fn assets_usage_get(
    state: State<AppState>,
    query: AssetIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_usage(query))
}

#[tauri::command]
pub fn assets_versions_list(
    state: State<AppState>,
    query: AssetIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.assets_versions(query))
}
