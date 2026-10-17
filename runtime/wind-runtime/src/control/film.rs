//! Film Studio control handlers (`film_*`, desktop/03-film-core +
//! desktop/11-film-unreal).
//!
//! The methods map onto `FilmStudio`; this module owns only wire decoding and
//! typed error mapping. Persistence and pipeline semantics live in
//! `wind_adapters::film`.
//!
//! `film_shooting_render` is the one method that leaves the studio: it checks
//! the engine probe, persists the enqueue record, and then runs
//! `unreal.render_shot` through the same `dispatch_tool` machinery
//! `integration_dispatch` uses — never a second side channel.

use serde_json::{json, Value};
use wind_kernel::{ErrorCode, RuntimeError};
use wind_protocol::control::{ControlMethod, ControlRequest};

use crate::composition::film_director::FilmDirector;
use crate::control::contract::{error, malformed};
use crate::control::handler::request_support::to_value;
use crate::control::integration::dispatch_tool;
use crate::WindRuntime;
use wind_adapters::film::{
    AttachArtifactRequest, CreateFilmRequest, FilmError, FilmStudio, PipelineOperation,
    RenderOutcome, ScriptDocView, StoryDocView,
};
use wind_integration_unreal::UNREAL_RENDER_TOOL_NAME;

/// Route one `film_*` request. The caller guarantees the method belongs to this
/// namespace.
pub(crate) fn dispatch(
    runtime: &WindRuntime,
    studio: &FilmStudio,
    director: &FilmDirector,
    workspace_root: &std::path::Path,
    generation: u64,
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
        ControlMethod::FilmShootingGet => shooting_get(runtime, studio, request),
        ControlMethod::FilmShootingRender => {
            shooting_render(runtime, studio, workspace_root, generation, request)
        }
        ControlMethod::FilmEditGet => edit_get(studio, request),
        ControlMethod::FilmEditSubmit => edit_submit(studio, request),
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

/// `film_shooting_get`: the studio's durable queue/takes plus the engine probe.
/// When the probe says `available` but no launchable `unreal` plugin is
/// configured, the view must not advertise a renderer the host cannot dispatch
/// to — the capability's own detail becomes the message.
fn shooting_get(
    runtime: &WindRuntime,
    studio: &FilmStudio,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let mut view = studio
        .shooting(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    if view.engine_status == "available" {
        match runtime
            .integrations
            .capabilities()
            .iter()
            .find(|capability| capability.capability == "unreal")
        {
            Some(capability) if capability.state != "UNAVAILABLE" => {}
            Some(capability) => {
                view.engine_status = "unavailable".to_string();
                view.engine_message = Some(format!(
                    "the Unreal engine was found, but its integration plugin is unavailable: {}",
                    capability.detail
                ));
            }
            None => {
                view.engine_status = "unavailable".to_string();
                view.engine_message = Some(
                    "the Unreal engine was found, but no `unreal` plugin is configured: add an \
                     entry to config/integrations.toml and build `wind-unreal-plugin`"
                        .to_string(),
                );
            }
        }
    }
    to_value(request, &view)
}

/// `film_shooting_render`: engine check (typed refusal before anything
/// durable), durable enqueue, dispatch through the production gate, then a
/// take + `stage_artifacts` row from the receipt. A dispatch failure marks the
/// job failed and leaves the take log untouched.
fn shooting_render(
    runtime: &WindRuntime,
    studio: &FilmStudio,
    workspace_root: &std::path::Path,
    generation: u64,
    request: &ControlRequest,
) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let shot_id = required_string(request, "shot_id")?;

    // The engine is the first gate: an unavailable engine must refuse before a
    // job row is written, so a request on a machine without Unreal leaves no
    // durable trace of a render that could never run.
    let engine = studio.render_engine();
    if !engine.is_available() {
        return Err(error(
            request,
            ErrorCode::CapabilityUnsupported,
            engine.message.unwrap_or_else(|| {
                "the Unreal render engine is unavailable on this machine".to_string()
            }),
        ));
    }
    let project_path = engine.project_path.ok_or_else(|| {
        error(
            request,
            ErrorCode::CapabilityUnsupported,
            "the Unreal engine is available but no .uproject was resolved for this workspace",
        )
    })?;

    let spec = studio
        .render_spec(&film_id, &shot_id)
        .map_err(|failure| map_film(request, failure))?;
    let output_dir = render_output_dir(workspace_root, &film_id, &shot_id);
    let token = idempotency_token(request);
    let operation_id = format!("iop_{token}");
    let attempt_id = format!("att_{token}");
    let job_id = studio
        .enqueue_render(&spec, Some(&operation_id))
        .map_err(|failure| map_film(request, failure))?;

    let arguments = json!({
        "film_id": film_id,
        "shot_id": shot_id,
        "project_path": project_path,
        "output_dir": output_dir,
        "frame_start": spec.frame_start,
        "frame_end": spec.frame_end,
        "width": spec.width,
        "height": spec.height,
        "fps": spec.fps,
        "format": spec.format,
        "revision": spec.revision,
    });
    let view = dispatch_tool(
        runtime,
        request,
        UNREAL_RENDER_TOOL_NAME.to_string(),
        1,
        arguments,
        generation,
        Some(film_id.clone()),
        Some(operation_id),
        Some(attempt_id),
    );
    match view {
        Ok(receipt) => {
            let outcome = match render_outcome(&receipt, &shot_id) {
                Ok(outcome) => outcome,
                Err(reason) => {
                    let _ = studio.fail_render(&job_id, &reason);
                    return Err(error(request, ErrorCode::Internal, reason));
                }
            };
            let updated = studio
                .complete_render(&job_id, spec.revision, outcome)
                .map_err(|failure| map_film(request, failure))?;
            to_value(request, &updated)
        }
        Err(failure) => {
            // The job row stays as the durable record of the refused/failed
            // attempt; the typed dispatch error travels back unchanged.
            let _ = studio.fail_render(&job_id, &failure.to_string());
            Err(failure)
        }
    }
}

/// The receipt of a completed `unreal.render_shot`: artifact location, frame
/// count and byte size. A receipt without an artifact is a broken observation
/// and must not be recorded as a take.
fn render_outcome(receipt: &Value, shot_id: &str) -> Result<RenderOutcome, String> {
    let location = receipt
        .get("artifacts")
        .and_then(Value::as_array)
        .and_then(|artifacts| artifacts.first())
        .and_then(|artifact| artifact.get("artifact_id"))
        .and_then(Value::as_str)
        .or_else(|| {
            receipt
                .pointer("/output/output_dir")
                .and_then(Value::as_str)
        })
        .map(str::to_string)
        .ok_or_else(|| format!("the render receipt for {shot_id} reported no artifact location"))?;
    let frames = receipt
        .pointer("/output/frames")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let size_bytes = receipt
        .pointer("/output/bytes")
        .and_then(Value::as_u64)
        .map(|bytes| bytes as i64);
    Ok(RenderOutcome {
        frames: frames as u32,
        location,
        size_bytes,
        note: Some(format!(
            "rendered {frames} frames through Movie Render Queue"
        )),
    })
}

/// Where a shot's frames are written: a real, workspace-owned directory. It is
/// deliberately NOT under `.wind` — the security policy marks that root
/// sensitive and never writable (`wind-security/src/broker/file.rs:73`), so a
/// render there would be denied before the plugin ran. The id components are
/// reduced to `[A-Za-z0-9._-]` so a hostile id can never escape the root.
fn render_output_dir(workspace_root: &std::path::Path, film_id: &str, shot_id: &str) -> String {
    workspace_root
        .join("renders")
        .join("film")
        .join(path_token(film_id))
        .join(path_token(shot_id))
        .display()
        .to_string()
}

fn path_token(raw: &str) -> String {
    let mut token = String::with_capacity(raw.len().min(64));
    for ch in raw.chars().take(64) {
        token.push(
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '_'
            },
        );
    }
    if token.is_empty() {
        "unknown".to_string()
    } else {
        token
    }
}

/// The idempotency key reduced to a readable token for the operation/attempt
/// ids the durable receipt carries. The handler already refuses a mutating
/// request without a key; the request id is a defensive fallback only.
fn idempotency_token(request: &ControlRequest) -> String {
    let raw = match request.idempotency_key.as_ref() {
        Some(key) => key.as_str().to_string(),
        None => request.request_id.as_str().to_string(),
    };
    path_token(&raw)
}

fn edit_get(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let view = studio
        .edit(&film_id)
        .map_err(|failure| map_film(request, failure))?;
    to_value(request, &view)
}

fn edit_submit(studio: &FilmStudio, request: &ControlRequest) -> Result<Value, RuntimeError> {
    let film_id = required_string(request, "film_id")?;
    let view = studio
        .submit(&film_id)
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
        FilmError::Unavailable(_) => error(
            request,
            ErrorCode::CapabilityUnsupported,
            failure.to_string(),
        ),
        FilmError::Edit(_) => error(request, ErrorCode::Internal, failure.to_string()),
        FilmError::Storage(storage) => RuntimeError::new(
            storage.code(),
            storage.to_string(),
            request.request_id.as_str(),
        ),
    }
}
