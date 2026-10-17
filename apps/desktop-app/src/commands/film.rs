//! Film Studio commands (V1). Owner: `desktop/03-film-core`.
//!
//! Thin wrappers over `AppCore`: the renderer gets camelCase JSON views from
//! the host control plane and never a database handle. The pipeline is a list
//! of stages, not an enum: `film_pipeline_update` takes a `PipelineOperation`
//! and every mutation persists (`wind_agent_v1.md` section 29).
//!
//! Arity is unchanged from the foundation stubs: `film_projects_list` takes no
//! argument, every other command takes exactly one `query`.

use tauri::State;
use wind_desktop_app::{
    ArtifactsQuery, CreateFilmRequest, FilmArtifactAttachQuery, FilmIdQuery, PipelineUpdateQuery,
    RenderShotQuery, ScriptSaveQuery, ShotsQuery, StageQuery, StorySaveQuery,
};

use super::AppState;

#[tauri::command]
pub fn film_projects_list(state: State<AppState>) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_projects_list())
}

#[tauri::command]
pub fn film_project_create(
    state: State<AppState>,
    query: CreateFilmRequest,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_project_create(query))
}

#[tauri::command]
pub fn film_project_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_project_get(query))
}

#[tauri::command]
pub fn film_pipeline_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_pipeline_get(query))
}

#[tauri::command]
pub fn film_pipeline_update(
    state: State<AppState>,
    query: PipelineUpdateQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_pipeline_update(query))
}

#[tauri::command]
pub fn film_stage_get(
    state: State<AppState>,
    query: StageQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_stage_get(query))
}

#[tauri::command]
pub fn film_story_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_story_get(query))
}

#[tauri::command]
pub fn film_story_save(
    state: State<AppState>,
    query: StorySaveQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_story_save(query))
}

#[tauri::command]
pub fn film_script_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_script_get(query))
}

#[tauri::command]
pub fn film_script_save(
    state: State<AppState>,
    query: ScriptSaveQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_script_save(query))
}

#[tauri::command]
pub fn film_storyboard_list(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_storyboard_list(query))
}

#[tauri::command]
pub fn film_characters_list(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_characters_list(query))
}

#[tauri::command]
pub fn film_scenes_list(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_scenes_list(query))
}

#[tauri::command]
pub fn film_shots_list(
    state: State<AppState>,
    query: ShotsQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_shots_list(query))
}

#[tauri::command]
pub fn film_shooting_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_shooting_get(query))
}

#[tauri::command]
pub fn film_shooting_render(
    state: State<AppState>,
    query: RenderShotQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_shooting_render(query))
}

#[tauri::command]
pub fn film_edit_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_edit_get(query))
}

#[tauri::command]
pub fn film_edit_submit(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_edit_submit(query))
}

#[tauri::command]
pub fn film_review_get(
    state: State<AppState>,
    query: FilmIdQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_review_get(query))
}

#[tauri::command]
pub fn film_artifacts_list(
    state: State<AppState>,
    query: ArtifactsQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_artifacts_list(query))
}

#[tauri::command]
pub fn film_artifact_attach(
    state: State<AppState>,
    query: FilmArtifactAttachQuery,
) -> Result<serde_json::Value, String> {
    state.with(|core| core.film_artifact_attach(query))
}
