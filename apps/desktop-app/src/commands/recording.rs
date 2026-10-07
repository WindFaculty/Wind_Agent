//! Recording commands (V1). Owner: `desktop/10-film-recording`.
//!
//! Thin wrappers over `AppCore`: the renderer starts/pauses/resumes/stops a
//! capture through the host's integration gate and gets camelCase-tagged
//! integration receipts back. Responses carry the plugin payload verbatim
//! (`output.state`, `output.segment_records`, export metadata), so the UI can
//! show exactly what the capture plugin reported.

use tauri::State;
use wind_desktop_app::{RecordingExportQuery, RecordingIdQuery, RecordingStartQuery};

use super::AppState;

#[tauri::command]
pub fn recording_start(
    state: State<AppState>,
    query: RecordingStartQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.recording_start(query))
}

#[tauri::command]
pub fn recording_pause(
    state: State<AppState>,
    query: RecordingIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.recording_pause(query))
}

#[tauri::command]
pub fn recording_resume(
    state: State<AppState>,
    query: RecordingIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.recording_resume(query))
}

#[tauri::command]
pub fn recording_stop(
    state: State<AppState>,
    query: RecordingIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.recording_stop(query))
}

#[tauri::command]
pub fn recording_status(
    state: State<AppState>,
    query: RecordingIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.recording_status(query))
}

#[tauri::command]
pub fn recording_export(
    state: State<AppState>,
    query: RecordingExportQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.recording_export(query))
}
