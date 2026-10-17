//! Film Studio: typed queries and `AppCore` wrappers.
//!
//! Every method is a thin pass-through to the host control plane — projects,
//! the pipeline, documents and content rows live in the host process, reached
//! over the named pipe exactly like assets and missions. Nothing here reads the
//! database or touches film files.
//!
//! Query structs use camelCase because the renderer sends the frozen feature
//! contract (`shared/types/film.ts`); responses come back as `Value` and are
//! already camelCase from the host. The operation/document payloads stay
//! `serde_json::Value` end to end: their shape is the frozen TS union and is
//! validated (fail-closed) in `wind-adapters::film`.

use serde::Deserialize;

use super::*;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmIdQuery {
    pub film_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StageQuery {
    pub film_id: String,
    pub stage_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotsQuery {
    pub film_id: String,
    pub scene_id: Option<String>,
}

/// One shot render request (desktop/11-film-unreal). The project path is
/// resolved by the host's engine probe, never by the renderer.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderShotQuery {
    pub film_id: String,
    pub shot_id: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtifactsQuery {
    pub film_id: String,
    pub stage_id: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateFilmRequest {
    pub title: String,
    pub episode: Option<String>,
    pub duration_target_sec: Option<u32>,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineUpdateQuery {
    pub film_id: String,
    pub operation: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StorySaveQuery {
    pub film_id: String,
    pub doc: serde_json::Value,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSaveQuery {
    pub film_id: String,
    pub doc: serde_json::Value,
}

/// One artifact to attach (`film_artifact_attach`, desktop/10-film-recording).
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachArtifactQuery {
    pub kind: String,
    pub label: String,
    pub location: String,
    pub version: Option<u32>,
    pub size_bytes: Option<i64>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmArtifactAttachQuery {
    pub film_id: String,
    pub stage_id: String,
    pub artifacts: Vec<AttachArtifactQuery>,
}

impl AppCore {
    /// Run one control call against the host, spawning it if needed.
    fn film_call<T>(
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

    pub fn film_projects_list(&mut self) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_projects_list())
    }

    pub fn film_project_create(
        &mut self,
        query: CreateFilmRequest,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-create");
        self.film_call(|client| {
            client.film_project_create(
                &query.title,
                query.episode.as_deref(),
                query.duration_target_sec,
                query.description.as_deref(),
                &key,
            )
        })
    }

    pub fn film_project_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_project_get(&query.film_id))
    }

    pub fn film_pipeline_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_pipeline_get(&query.film_id))
    }

    pub fn film_pipeline_update(
        &mut self,
        query: PipelineUpdateQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-pipeline");
        self.film_call(|client| client.film_pipeline_update(&query.film_id, &query.operation, &key))
    }

    pub fn film_stage_get(&mut self, query: StageQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_stage_get(&query.film_id, &query.stage_id))
    }

    pub fn film_story_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_story_get(&query.film_id))
    }

    pub fn film_story_save(
        &mut self,
        query: StorySaveQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-story");
        self.film_call(|client| client.film_story_save(&query.film_id, &query.doc, &key))
    }

    pub fn film_script_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_script_get(&query.film_id))
    }

    pub fn film_script_save(
        &mut self,
        query: ScriptSaveQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-script");
        self.film_call(|client| client.film_script_save(&query.film_id, &query.doc, &key))
    }

    pub fn film_storyboard_list(
        &mut self,
        query: FilmIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_storyboard_list(&query.film_id))
    }

    pub fn film_characters_list(
        &mut self,
        query: FilmIdQuery,
    ) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_characters_list(&query.film_id))
    }

    pub fn film_scenes_list(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_scenes_list(&query.film_id))
    }

    pub fn film_shots_list(&mut self, query: ShotsQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_shots_list(&query.film_id, query.scene_id.as_deref()))
    }

    pub fn film_shooting_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_shooting_get(&query.film_id))
    }

    /// Enqueue and dispatch one shot render through the host integration
    /// runtime. The idempotency key makes a replayed click return the recorded
    /// outcome instead of rendering a second take.
    pub fn film_shooting_render(
        &mut self,
        query: RenderShotQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-shooting-render");
        self.film_call(|client| client.film_shooting_render(&query.film_id, &query.shot_id, &key))
    }

    pub fn film_edit_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_edit_get(&query.film_id))
    }

    /// Submit the film's cut through the selected Resolve lane. Persists a job,
    /// so it carries an idempotency key like every other film mutation.
    pub fn film_edit_submit(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-edit");
        self.film_call(|client| client.film_edit_submit(&query.film_id, &key))
    }

    pub fn film_review_get(&mut self, query: FilmIdQuery) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| client.film_review_get(&query.film_id))
    }

    pub fn film_artifacts_list(
        &mut self,
        query: ArtifactsQuery,
    ) -> Result<serde_json::Value, AppError> {
        self.film_call(|client| {
            client.film_artifacts_list(&query.film_id, query.stage_id.as_deref())
        })
    }

    /// Attach recorded segment(s) to a stage of the film
    /// (desktop/10-film-recording). The control-plane payload is snake_case;
    /// the Tauri query is camelCase, so the array is reshaped here rather than
    /// relying on serde to rename it twice.
    pub fn film_artifact_attach(
        &mut self,
        query: FilmArtifactAttachQuery,
    ) -> Result<serde_json::Value, AppError> {
        let key = self.next_key("film-attach");
        let artifacts: Vec<serde_json::Value> = query
            .artifacts
            .iter()
            .map(|artifact| {
                let mut object = serde_json::Map::new();
                object.insert(
                    "kind".to_string(),
                    serde_json::Value::String(artifact.kind.clone()),
                );
                object.insert(
                    "label".to_string(),
                    serde_json::Value::String(artifact.label.clone()),
                );
                object.insert(
                    "location".to_string(),
                    serde_json::Value::String(artifact.location.clone()),
                );
                if let Some(version) = artifact.version {
                    object.insert("version".to_string(), serde_json::Value::from(version));
                }
                if let Some(size_bytes) = artifact.size_bytes {
                    object.insert(
                        "size_bytes".to_string(),
                        serde_json::Value::from(size_bytes),
                    );
                }
                serde_json::Value::Object(object)
            })
            .collect();
        let artifacts = serde_json::Value::Array(artifacts);
        self.film_call(|client| {
            client.film_artifact_attach(&query.film_id, &query.stage_id, &artifacts, &key)
        })
    }
}
