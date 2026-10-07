//! App-level commands: status, settings snapshot, diagnostics, integrations.

use tauri::State;

use super::AppState;

#[tauri::command]
pub fn app_status(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        Ok(serde_json::json!({
            "channel": core.channel().as_str(),
            "badge": core.badge(),
            "version": wind_desktop_app::APP_VERSION,
            "build_digest": core.build_digest(),
            "pipe": core.pipe_name(),
            "data_dir": core.app_data_dir().display().to_string(),
            "workspace_root": core.settings().workspace_root,
            "budget_usd": core.settings().budget_usd,
            "model": core.settings().model,
            "recording_profile": core.settings().recording_profile,
            "config_revision": core.config_revision(),
        }))
    })
}

#[tauri::command]
pub fn settings_snapshot(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let snapshot = core.settings_snapshot()?;
        Ok(serde_json::to_value(snapshot).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn diagnostic_export(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let bundle = core.diagnostic_export()?;
        Ok(serde_json::to_value(bundle).unwrap_or(serde_json::Value::Null))
    })
}

#[tauri::command]
pub fn integration_status(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.integration_status();
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}

/// The host's approval queue. `available: false` means the queue could not be
/// read — the renderer must not present that as "nothing to approve".
#[tauri::command]
pub fn grants(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| {
        let view = core.grants();
        Ok(serde_json::to_value(view).unwrap_or(serde_json::Value::Null))
    })
}
