//! Settings commands (V1). Owner: `desktop/07-settings`.
//!
//! Every setting carries scope / source-of-truth / requires-restart /
//! hot-reload / owner metadata so "UI says saved but the runtime never sees
//! it" cannot recur (`wind_agent_v1.md` section 36). The catalog, persistence,
//! storage measurement and About projection live in
//! `wind_desktop_app::core::settings_catalog`; these functions are the thin
//! Tauri boundary.

use tauri::State;
use wind_desktop_app::AppError;

use super::AppState;

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetSettingQuery {
    key: String,
    value: serde_json::Value,
}

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResetSectionQuery {
    section: String,
}

fn encode<T: serde::Serialize>(value: T) -> Result<serde_json::Value, AppError> {
    serde_json::to_value(value).map_err(|error| AppError::State(error.to_string()))
}

#[tauri::command]
pub fn settings_catalog_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.settings_catalog()?))
}

#[tauri::command]
pub fn settings_value_set(
    state: State<AppState>,
    query: Option<SetSettingQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let query = query.ok_or_else(|| {
            AppError::State("settings_value_set requires { key, value }".to_string())
        })?;
        encode(core.settings_apply(&query.key, &query.value)?)
    })
}

#[tauri::command]
pub fn settings_reset_section(
    state: State<AppState>,
    query: Option<ResetSectionQuery>,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let query = query.ok_or_else(|| {
            AppError::State("settings_reset_section requires { section }".to_string())
        })?;
        encode(core.settings_reset(&query.section)?)
    })
}

#[tauri::command]
pub fn settings_storage_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.settings_storage_report()))
}

#[tauri::command]
pub fn settings_updates_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.settings_updates()))
}

#[tauri::command]
pub fn settings_about_get(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| encode(core.settings_about()))
}
