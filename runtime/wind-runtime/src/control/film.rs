//! Film Studio control handlers (`film_*`, desktop/03-film-core).
//!
//! The 18 methods map onto `FilmStudio`; this module owns only wire decoding
//! and typed error mapping. Persistence and pipeline semantics live in
//! `wind_adapters::film`.

use serde_json::Value;
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::control::{ControlMethod, ControlRequest};

use crate::composition::film_director::FilmDirector;
use crate::control::contract::{error, malformed};
use crate::control::handler::request_support::to_value;
use wind_adapters::film::{
    AttachArtifactRequest, CreateFilmRequest, FilmError, FilmStudio, PipelineOperation,
    ScriptDocView, StoryDocView,
};

/// Route one `film_*` request. The caller guarantees the method belongs to this
/// namespace.
pub(crate) fn dispatch(
    studio: &FilmStudio,
    director: &FilmDirector,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    match request.method {
        ControlMethod::FilmProjectsList => projects_list(studio, request),
        ControlMethod::FilmProjectCreate => project_create(studio, director, request),
        ControlMethod::FilmProjectGet => project_get(studio, request),
        ControlMethod::FilmPipelineGet => pipeline_get(studio, request),
        ControlMethod::FilmPipelineUpdate => pipeline_update(director, request),
        ControlMethod::FilmStageGet => stage_get(studio, request),
        ControlMethod::FilmStoryGet => story_get(studio, request),
        ControlMethod::FilmStorySave => story_save(studio, request),
        ControlMethod::FilmScriptGet => script_get(studio, request),
        ControlMethod::FilmScriptSave => script_save(studio, request),
        ControlMethod::FilmStoryboardList => storyboard_list(studio, request),
        ControlMethod::FilmCharactersList => characters_list(studio, request),
        ControlMethod::FilmScenesList => scenes_list(studio, request),
        ControlMethod::FilmShotsList => shots_list(studio, request),
        ControlMethod::FilmShootingGet => shooting_get(studio, request),
        ControlMethod::FilmEditGet => edit_get(studio, request),
        ControlMethod::FilmReviewGet => review_get(studio, request),
        ControlMethod::FilmArtifactsList => artifacts_list(studio, request),
        _ => Err(malformed(
            request,
            "film::dispatch only serves film_* methods",
        )),
    }
}

fn projects_list(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let items = studio
        .list_projects()
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &items)
}

fn project_create(
    studio: &FilmStudio,
    director: &FilmDirector,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let duration = match request.payload.get("duration_target_sec") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let raw = value.as_u64().ok_or_else(|| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "duration_target_sec must be a non-negative integer",
                )
            })?;
            Some(u32::try_from(raw).map_err(|_| {
                error(
                    request,
                    ErrorCode::InvalidCommand,
                    "duration_target_sec does not fit in 32 bits",
                )
            })?)
        }
    };
    let film = studio
        .create_project(CreateFilmRequest {
            title: required_string(request, "title")?,
            episode: optional_string(request, "episode")?,
            duration_target_sec: duration,
            description: optional_string(request, "description")?,
        })
        .map_err(|failure| map_film(request, failure))?;
    // The Director builds the production plan before the project is returned:
    // the seeded pipeline is ready for assignment, with the canon crew
    // persisted on the stages that have one.
    director
        .plan_project(&film.summary.id)
        .map_err(|failure| map_film(request, failure))?;
    let film = studio
        .project(&film.summary.id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &film)
}

fn project_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let film = studio
        .project(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &film)
}

fn pipeline_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let stages = studio
        .pipeline(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &stages)
}

fn pipeline_update(
    director: &FilmDirector,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let raw = request.payload.get("operation").ok_or_else(|| {
        error(
            request,
            ErrorCode::InvalidCommand,
            "operation must be a pipeline operation object",
        )
    })?;
    let operation: PipelineOperation = serde_json::from_value(raw.clone()).map_err(|failure| {
        error(
            request,
            ErrorCode::InvalidCommand,
            format!("operation is not a valid pipeline operation: {failure}"),
        )
    })?;
    let key = request.idempotency_key.as_ref().map(|key| key.as_str());
    let stages = director
        .apply(&film_id, operation, key)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &stages)
}

fn stage_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let stage_id = required_string(request, "stage_id")?;
    let detail = studio
        .stage(&film_id, &stage_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &detail)
}

fn story_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let doc = studio
        .story(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &doc)
}

fn story_save(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let doc = decode_doc::<StoryDocView>(request, "story")?;
    let saved = studio
        .save_story(&film_id, doc)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &saved)
}

fn script_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let doc = studio
        .script(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &doc)
}

fn script_save(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let doc = decode_doc::<ScriptDocView>(request, "script")?;
    let saved = studio
        .save_script(&film_id, doc)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &saved)
}

fn storyboard_list(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let panels = studio
        .storyboard(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &panels)
}

fn characters_list(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let characters = studio
        .characters(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &characters)
}

fn scenes_list(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let scenes = studio
        .scenes(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &scenes)
}

fn shots_list(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let scene_id = optional_string(request, "scene_id")?;
    let shots = studio
        .shots(&film_id, scene_id.as_deref())
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &shots)
}

fn shooting_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let view = studio
        .shooting(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &view)
}

fn edit_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let view = studio
        .edit(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &view)
}

fn review_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let view = studio
        .review(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &view)
}

fn artifacts_list(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let stage_id = optional_string(request, "stage_id")?;
    let artifacts = studio
        .artifacts(&film_id, stage_id.as_deref())
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &artifacts)
}

/// `film_artifact_attach` (desktop/10-film-recording): persist recorded
/// segment(s) as artifacts of a stage. The request array is typed and
/// validated by `FilmStudio::attach_artifacts`, so nothing is written unless
/// every row is admissible.
pub(crate) fn attach(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let stage_id = required_string(request, "stage_id")?;
    let raw = request.payload.get("artifacts").ok_or_else(|| {
        error(
            request,
            ErrorCode::InvalidCommand,
            "artifacts must be an array of artifact objects",
        )
    })?;
    let artifacts: Vec<AttachArtifactRequest> =
        serde_json::from_value(raw.clone()).map_err(|failure| {
            error(
                request,
                ErrorCode::InvalidCommand,
                format!("artifacts is not a valid artifact list: {failure}"),
            )
        })?;
    let attached = studio
        .attach_artifacts(&film_id, &stage_id, artifacts)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &attached)
}

fn decode_doc<T: serde::de::DeserializeOwned>(
    request: &ControlRequest,
    label: &str,
) -> Result<T, RuntimeError> {
    let raw = request.payload.get("doc").ok_or_else(|| {
        error(
            request,
            ErrorCode::InvalidCommand,
            format!("{label} requires a document object in `doc`"),
        )
    })?;
    serde_json::from_value(raw.clone()).map_err(|failure| {
        error(
            request,
            ErrorCode::InvalidCommand,
            format!("doc is not a valid {label} document: {failure}"),
        )
    })
}

fn required_string(request: &ControlRequest, field: &str) -> Result<String, RuntimeError> {
    optional_string(request, field)?.ok_or_else(|| {
        error(
            request,
            ErrorCode::InvalidCommand,
            format!("{field} must be a non-empty string"),
        )
    })
}

fn optional_string(request: &ControlRequest, field: &str) -> Result<Option<String>, RuntimeError> {
    match request.payload.get(field) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Err(error(
                    request,
                    ErrorCode::InvalidCommand,
                    format!("{field} must be a non-empty string"),
                ));
            }
            Ok(Some(trimmed.to_string()))
        }
        Some(_) => Err(error(
            request,
            ErrorCode::InvalidCommand,
            format!("{field} must be a string"),
        )),
    }
}

/// Map a studio failure onto the wire error taxonomy. Not-found and invalid
/// input stay distinct so the renderer shows the right panel.
fn map_film(request: &ControlRequest, failure: FilmError) -> RuntimeError {
    match failure {
        FilmError::NotFound(_) | FilmError::StageNotFound { .. } => {
            error(request, ErrorCode::NotFound, failure.to_string())
        }
        FilmError::Invalid(_) => error(request, ErrorCode::InvalidCommand, failure.to_string()),
        FilmError::Storage(storage) => RuntimeError::new(
            storage.code(),
            storage.to_string(),
            request.request_id.as_str(),
        ),
    }
}
