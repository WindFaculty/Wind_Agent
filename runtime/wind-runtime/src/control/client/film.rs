//! Film Studio methods on the shared control client (desktop/03-film-core).
//!
//! Kept in a child module so `client.rs` stays under the file-size gate; child
//! modules can extend the same `impl` block and reach the parent's privates.

use serde_json::{Map, Value};
use wind_protocol::control::ControlMethod;

use super::{ControlClient, ControlClientError, ControlTransport};

impl<T: ControlTransport> ControlClient<T> {
    pub fn film_projects_list(&mut self) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmProjectsList, Map::new(), None)
    }

    pub fn film_project_create(
        &mut self,
        title: &str,
        episode: Option<&str>,
        duration_target_sec: Option<u32>,
        description: Option<&str>,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = Map::new();
        payload.insert("title".to_string(), Value::String(title.to_string()));
        if let Some(episode) = episode {
            payload.insert("episode".to_string(), Value::String(episode.to_string()));
        }
        if let Some(duration) = duration_target_sec {
            payload.insert("duration_target_sec".to_string(), Value::from(duration));
        }
        if let Some(description) = description {
            payload.insert(
                "description".to_string(),
                Value::String(description.to_string()),
            );
        }
        self.request(
            ControlMethod::FilmProjectCreate,
            payload,
            Some(idempotency_key),
        )
    }

    pub fn film_project_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmProjectGet, film_payload(film_id), None)
    }

    pub fn film_pipeline_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmPipelineGet, film_payload(film_id), None)
    }

    /// Apply one Director operation. The operation is forwarded as the frozen
    /// wire object (`kind` snake_case, fields camelCase).
    pub fn film_pipeline_update(
        &mut self,
        film_id: &str,
        operation: &Value,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        payload.insert("operation".to_string(), operation.clone());
        self.request(
            ControlMethod::FilmPipelineUpdate,
            payload,
            Some(idempotency_key),
        )
    }

    pub fn film_stage_get(
        &mut self,
        film_id: &str,
        stage_id: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        payload.insert("stage_id".to_string(), Value::String(stage_id.to_string()));
        self.request(ControlMethod::FilmStageGet, payload, None)
    }

    pub fn film_story_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmStoryGet, film_payload(film_id), None)
    }

    pub fn film_story_save(
        &mut self,
        film_id: &str,
        doc: &Value,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        payload.insert("doc".to_string(), doc.clone());
        self.request(ControlMethod::FilmStorySave, payload, Some(idempotency_key))
    }

    pub fn film_script_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmScriptGet, film_payload(film_id), None)
    }

    pub fn film_script_save(
        &mut self,
        film_id: &str,
        doc: &Value,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        payload.insert("doc".to_string(), doc.clone());
        self.request(
            ControlMethod::FilmScriptSave,
            payload,
            Some(idempotency_key),
        )
    }

    pub fn film_storyboard_list(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::FilmStoryboardList,
            film_payload(film_id),
            None,
        )
    }

    pub fn film_characters_list(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::FilmCharactersList,
            film_payload(film_id),
            None,
        )
    }

    pub fn film_scenes_list(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmScenesList, film_payload(film_id), None)
    }

    /// `scene_id = None` reads every shot of the film.
    pub fn film_shots_list(
        &mut self,
        film_id: &str,
        scene_id: Option<&str>,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        if let Some(scene_id) = scene_id {
            payload.insert("scene_id".to_string(), Value::String(scene_id.to_string()));
        }
        self.request(ControlMethod::FilmShotsList, payload, None)
    }

    pub fn film_shooting_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmShootingGet, film_payload(film_id), None)
    }

    /// Enqueue and dispatch one shot render. Mutating, so the key is required
    /// and a replay returns the recorded outcome.
    pub fn film_shooting_render(
        &mut self,
        film_id: &str,
        shot_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        payload.insert("shot_id".to_string(), Value::String(shot_id.to_string()));
        self.request(
            ControlMethod::FilmShootingRender,
            payload,
            Some(idempotency_key),
        )
    }

    pub fn film_edit_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmEditGet, film_payload(film_id), None)
    }

    /// Submit the film's cut through the selected Resolve lane. Mutating: the
    /// job is persisted, so the request carries an idempotency key.
    pub fn film_edit_submit(
        &mut self,
        film_id: &str,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        self.request(
            ControlMethod::FilmEditSubmit,
            film_payload(film_id),
            Some(idempotency_key),
        )
    }

    pub fn film_review_get(&mut self, film_id: &str) -> Result<Value, ControlClientError> {
        self.request(ControlMethod::FilmReviewGet, film_payload(film_id), None)
    }

    /// Attach recorded segment(s) as artifacts of one stage
    /// (desktop/10-film-recording). `artifacts` is the frozen list shape
    /// (`kind`, `label`, `location`, optional `version`/`size_bytes`).
    pub fn film_artifact_attach(
        &mut self,
        film_id: &str,
        stage_id: &str,
        artifacts: &Value,
        idempotency_key: &str,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        payload.insert("stage_id".to_string(), Value::String(stage_id.to_string()));
        payload.insert("artifacts".to_string(), artifacts.clone());
        self.request(
            ControlMethod::FilmArtifactAttach,
            payload,
            Some(idempotency_key),
        )
    }

    /// `stage_id = None` reads every declared artifact of the film.
    pub fn film_artifacts_list(
        &mut self,
        film_id: &str,
        stage_id: Option<&str>,
    ) -> Result<Value, ControlClientError> {
        let mut payload = film_payload(film_id);
        if let Some(stage_id) = stage_id {
            payload.insert("stage_id".to_string(), Value::String(stage_id.to_string()));
        }
        self.request(ControlMethod::FilmArtifactsList, payload, None)
    }
}

fn film_payload(film_id: &str) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("film_id".to_string(), Value::String(film_id.to_string()));
    payload
}
