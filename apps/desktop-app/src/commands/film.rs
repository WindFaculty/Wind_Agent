//! Film Studio commands (V1). Owners: `desktop/03-film-core` first, then the
//! Wave B branches for shooting/edit/review production paths.
//!
//! The pipeline is a list of stages, not an enum: `film_pipeline_update` takes
//! a `PipelineOperation` so the Director can add, remove or reorder stages and
//! every change persists (wind_agent_v1.md section 29).

macro_rules! stub {
    ($name:ident) => {
        #[tauri::command]
        pub fn $name() -> Result<serde_json::Value, String> {
            Err(super::not_implemented(stringify!($name)))
        }
    };
    ($name:ident, query) => {
        #[tauri::command]
        pub fn $name(query: Option<serde_json::Value>) -> Result<serde_json::Value, String> {
            let _ = query;
            Err(super::not_implemented(stringify!($name)))
        }
    };
}

stub!(film_projects_list);
stub!(film_project_create, query);
stub!(film_project_get, query);
stub!(film_pipeline_get, query);
stub!(film_pipeline_update, query);
stub!(film_stage_get, query);
stub!(film_story_get, query);
stub!(film_story_save, query);
stub!(film_script_get, query);
stub!(film_script_save, query);
stub!(film_storyboard_list, query);
stub!(film_characters_list, query);
stub!(film_scenes_list, query);
stub!(film_shots_list, query);
stub!(film_shooting_get, query);
stub!(film_edit_get, query);
stub!(film_review_get, query);
stub!(film_artifacts_list, query);
