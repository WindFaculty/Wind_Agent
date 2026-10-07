//! Final-output catalog commands (V1). Owner: `desktop/04-projects`.
//!
//! Projects manages final outputs only — not intermediate renders. Thin
//! wrappers over `AppCore`: the renderer gets camelCase JSON views from the
//! host control plane, never a database handle. Query structs are the
//! camelCase feature contract; Tauri only renames the top-level `query`
//! argument.
//!
//! `projects_outputs_list` deliberately takes no `query`: the frozen renderer
//! contract declares no arguments (`src/bindings.ts`), so filters and sorting
//! stay a service capability and the UI filters client-side.

use tauri::State;
use wind_desktop_app::{OutputIdQuery, ProjectsExportQuery};

use super::AppState;

#[tauri::command]
pub fn projects_outputs_list(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| core.projects_outputs_list())
}

#[tauri::command]
pub fn projects_output_get(
    state: State<AppState>,
    query: OutputIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.projects_output_get(query))
}

#[tauri::command]
pub fn projects_open_folder(
    state: State<AppState>,
    query: OutputIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.projects_open_folder(query))
}

#[tauri::command]
pub fn projects_export(
    state: State<AppState>,
    query: ProjectsExportQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.projects_export(query))
}
