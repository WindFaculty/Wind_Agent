//! Onboarding and host lifecycle commands (pre-V1 surface, still real).
//!
//! Declared in `UNUSED_COMMANDS` while the V1 Settings/Workspace surfaces
//! migrate onto it; the panels that called these were replaced by Desktop V1.

use tauri::State;
use wind_desktop::PrivacyMode;
use wind_desktop_app::AppCore;

use super::AppState;

#[tauri::command]
pub fn onboarding(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let snapshot = core.onboarding()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn set_workspace(state: State<AppState>, path: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_workspace(&path)?;
        Ok(serde_json::to_value(core.onboarding()?).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn set_budget(state: State<AppState>, budget_usd: f64) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_budget(budget_usd)?;
        Ok(serde_json::to_value(core.onboarding()?).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn set_model(state: State<AppState>, model: String) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_model(&model)?;
        Ok(serde_json::to_value(core.onboarding()?).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn start_host(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.ensure_host()?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn stop_host(state: State<AppState>) -> Result<bool, String> {
    state.with(AppCore::stop_host)
}

#[tauri::command]
pub fn save_credential(
    state: State<AppState>,
    secret: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.configure_credential(&secret)?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn delete_credential(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let status = core.delete_credential()?;
        Ok(serde_json::to_value(status).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn set_privacy_mode(
    state: State<AppState>,
    privacy_mode: PrivacyMode,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_privacy_mode(privacy_mode)?;
        Ok(serde_json::json!({
            "privacy_mode": core.settings().privacy_mode.as_str(),
        }))
    })
}

#[tauri::command]
pub fn write_provider_profile(
    state: State<AppState>,
    force: Option<bool>,
) -> Result<String, String> {
    state.with(|core| {
        let path = core.write_provider_profile(force.unwrap_or(false))?;
        Ok(path.display().to_string())
    })
}

#[tauri::command]
pub fn probe_dependencies(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let report = core.probe_dependencies()?;
        Ok(serde_json::to_value(report).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn set_recording_profile(
    state: State<AppState>,
    profile: String,
) -> Result<serde_json::Value, String> {
    state.with(|core| {
        core.set_recording_profile(&profile)?;
        Ok(serde_json::json!({
            "recording_profile": core.settings().recording_profile,
        }))
    })
}
