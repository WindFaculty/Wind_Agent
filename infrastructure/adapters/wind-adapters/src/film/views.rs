//! Renderer-facing Film Studio views.
//!
//! These types are the API the Tauri commands return, so their JSON field names
//! are the frozen frontend contract in `shared/types/film.ts` — all camelCase,
//! and timestamps are Unix milliseconds. The rest of the control plane is
//! snake_case; this domain follows the feature contract, exactly like assets.
//!
//! The pipeline views carry `inputs`/`outputs` as typed artifact lists and the
//! review state inline, because `PipelineStage` in the TS contract does. The
//! derivation happens here and in `studio.rs`, never in the renderer.

use serde::{Deserialize, Serialize};
use wind_platform::database::StorageError;

use super::error::FilmError;
use super::repository::{
    ArtifactRow, CharacterRow, FilmRow, PanelRow, ShotRow, StageRow,
};

/* --------------------------------------------------------------- projects -- */

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmProjectSummaryView {
    pub id: String,
    pub title: String,
    pub episode: Option<String>,
    /// No poster producer exists yet; `null` is "not available", never a
    /// placeholder image the backend invented.
    pub poster_url: Option<String>,
    pub duration_target_sec: u32,
    pub current_stage: String,
    pub progress_pct: u32,
    pub director_agent: Option<String>,
    pub agent_count: u32,
    pub scene_count: u32,
    pub shot_count: u32,
    /// Distinct asset ids referenced by this film's scenes, shots and
    /// characters. This branch does not write `asset_refs` pins (that table is
    /// desktop/02-assets and is not in this branch's base).
    pub asset_ref_count: u32,
    pub render_status: String,
    pub edit_status: String,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilmProjectView {
    #[serde(flatten)]
    pub summary: FilmProjectSummaryView,
    pub created_at: i64,
    pub description: String,
    pub stage_count: u32,
    pub done_stage_count: u32,
}

impl FilmProjectView {
    pub fn from_summary(
        summary: FilmProjectSummaryView,
        created_at: i64,
        description: String,
        stage_count: u32,
        done_stage_count: u32,
    ) -> Self {
        Self {
            summary,
            created_at,
            description,
            stage_count,
            done_stage_count,
        }
    }
}

/* --------------------------------------------------------------- pipeline -- */

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageArtifactView {
    pub id: String,
    pub kind: String,
    pub label: String,
    /// Logical URI (`film://<film_id>/<stage_key>/v<n>`) until a byte producer
    /// (desktop/11 or desktop/12) writes a real render/audio/timeline output.
    pub location: String,
    pub version: u32,
    pub created_at: i64,
    pub size_bytes: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewStateView {
    pub status: String,
    pub reviewer: Option<String>,
    pub note: Option<String>,
    pub at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PipelineStageView {
    pub id: String,
    pub key: String,
    pub label: String,
    pub state: String,
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub dependencies: Vec<String>,
    pub inputs: Vec<StageArtifactView>,
    pub outputs: Vec<StageArtifactView>,
    pub retry_count: u32,
    pub review: ReviewStateView,
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageLogView {
    pub seq: u32,
    pub at: i64,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageAgentView {
    pub id: String,
    pub name: String,
    pub role: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageDetailView {
    pub stage: PipelineStageView,
    /// No stage-log producer exists in core (a sub-agent/director branch owns
    /// it); an empty list is the honest answer, never synthetic lines.
    pub logs: Vec<StageLogView>,
    pub agent: Option<StageAgentView>,
}

/* -------------------------------------------------------------- documents -- */

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryBeatView {
    pub id: String,
    pub at: i64,
    pub title: String,
    pub text: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryDocView {
    pub logline: String,
    pub synopsis: String,
    pub themes: Vec<String>,
    pub beats: Vec<StoryBeatView>,
    /// Server clock, always overwritten on save; the client value is ignored.
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptLineView {
    pub id: String,
    pub speaker: String,
    pub parenthetical: Option<String>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSceneView {
    pub id: String,
    pub heading: String,
    pub description: String,
    pub lines: Vec<ScriptLineView>,
    #[serde(default)]
    pub updated_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptDocView {
    pub scenes: Vec<ScriptSceneView>,
    #[serde(default)]
    pub updated_at: i64,
}

/* ---------------------------------------------------------------- content -- */

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SceneView {
    pub id: String,
    /// 1-based production order (`PipelineStageView` has no exposed index; TS
    /// `Scene.index` and `Shot.index` do).
    pub index: u32,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub time_of_day: String,
    /// Derived from the shots table, never stored twice.
    pub shots: u32,
    pub status: String,
    pub asset_ids: Vec<String>,
    pub thumbnail_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotCameraView {
    #[serde(rename = "move")]
    pub movement: String,
    pub lens_mm: u32,
    pub frame_rate: u32,
    pub resolution: String,
    pub angle: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotView {
    pub id: String,
    pub scene_id: String,
    pub index: u32,
    pub label: String,
    pub description: String,
    pub camera: ShotCameraView,
    pub duration_sec: f64,
    pub take_count: u32,
    pub selected_take: Option<u32>,
    pub status: String,
    pub render_url: Option<String>,
    pub preview_url: Option<String>,
    pub character_ids: Vec<String>,
    pub environment_asset_id: Option<String>,
    pub lighting_preset: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterView {
    pub id: String,
    pub name: String,
    pub role: String,
    pub description: String,
    pub asset_id: Option<String>,
    pub thumbnail_url: Option<String>,
    pub voice: Option<String>,
    pub scenes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryboardPanelView {
    pub id: String,
    pub scene_id: String,
    pub shot_id: Option<String>,
    pub index: u32,
    pub caption: String,
    pub camera: String,
    pub notes: String,
    pub image_url: Option<String>,
    pub state: String,
}

/* ---------------------------------------------------- production surfaces -- */

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderQueueItemView {
    pub shot_id: String,
    pub label: String,
    pub progress_pct: u32,
    pub state: String,
    pub started_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TakeView {
    pub shot_id: String,
    pub take: u32,
    pub at: i64,
    pub ok: bool,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShootingView {
    pub render_engine: String,
    pub engine_status: String,
    pub engine_message: Option<String>,
    pub render_queue: Vec<RenderQueueItemView>,
    pub takes: Vec<TakeView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineClipView {
    pub id: String,
    pub label: String,
    pub start_sec: f64,
    pub duration_sec: f64,
    pub shot_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineTrackView {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub clips: Vec<TimelineClipView>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransitionView {
    pub id: String,
    pub label: String,
    pub at_sec: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubtitleTrackView {
    pub id: String,
    pub language: String,
    pub lines: u32,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderJobView {
    pub state: String,
    pub progress_pct: u32,
    pub output_location: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditView {
    pub tool: String,
    pub tool_status: String,
    pub tool_message: Option<String>,
    pub timeline: Vec<TimelineTrackView>,
    pub transitions: Vec<TransitionView>,
    pub color_status: String,
    pub subtitles: Vec<SubtitleTrackView>,
    pub render_job: Option<RenderJobView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewerView {
    pub name: String,
    pub role: String,
    pub state: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewItemView {
    pub id: String,
    pub label: String,
    pub stage_key: String,
    pub state: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewView {
    pub status: String,
    pub reviewers: Vec<ReviewerView>,
    pub items: Vec<ReviewItemView>,
    pub updated_at: i64,
}

/* ------------------------------------------------------------- conversions -- */

impl From<&ArtifactRow> for StageArtifactView {
    fn from(row: &ArtifactRow) -> Self {
        Self {
            id: row.artifact_id.clone(),
            kind: row.kind.clone(),
            label: row.label.clone(),
            location: row.location.clone(),
            version: row.version,
            created_at: row.created_at.unix_millis(),
            size_bytes: row.size_bytes,
        }
    }
}

impl PipelineStageView {
    /// Build a stage view. Inputs are the outputs of the stages listed in
    /// `dependencies_json`, resolved by the caller from the artifact rows; the
    /// view never invents a dependency link the pipeline did not declare.
    pub fn from_parts(
        row: &StageRow,
        inputs: Vec<StageArtifactView>,
        outputs: Vec<StageArtifactView>,
    ) -> Result<Self, FilmError> {
        Ok(Self {
            id: row.stage_id.clone(),
            key: row.key.clone(),
            label: row.label.clone(),
            state: row.state.clone(),
            agent_id: row.agent_id.clone(),
            agent_name: row.agent_name.clone(),
            dependencies: parse_json::<Vec<String>>(&row.dependencies_json, "dependencies_json")?,
            inputs,
            outputs,
            retry_count: row.retry_count,
            review: ReviewStateView {
                status: row.review_status.clone(),
                reviewer: row.reviewer.clone(),
                note: row.review_note.clone(),
                at: row.review_at.map(|at| at.unix_millis()),
            },
            updated_at: row.updated_at.unix_millis(),
        })
    }
}

impl ShotView {
    /// Fallible because the two JSON columns must not decode to an empty list
    /// on corruption (the UI would show "no characters" for a database fault).
    pub fn from_row(row: &ShotRow) -> Result<Self, FilmError> {
        Ok(Self {
            id: row.shot_id.clone(),
            scene_id: row.scene_id.clone(),
            index: row.position,
            label: row.label.clone(),
            description: row.description.clone(),
            camera: ShotCameraView {
                movement: row.camera_move.clone(),
                lens_mm: row.lens_mm,
                frame_rate: row.frame_rate,
                resolution: row.resolution.clone(),
                angle: row.angle.clone(),
            },
            duration_sec: row.duration_sec,
            take_count: row.take_count,
            selected_take: row.selected_take,
            status: row.status.clone(),
            render_url: row.render_url.clone(),
            preview_url: row.preview_url.clone(),
            character_ids: parse_json(&row.character_ids_json, "character_ids_json")?,
            environment_asset_id: row.environment_asset_id.clone(),
            lighting_preset: row.lighting_preset.clone(),
        })
    }
}

impl CharacterView {
    pub fn from_row(row: &CharacterRow) -> Result<Self, FilmError> {
        Ok(Self {
            id: row.character_id.clone(),
            name: row.name.clone(),
            role: row.role.clone(),
            description: row.description.clone(),
            asset_id: row.asset_id.clone(),
            thumbnail_url: row.thumbnail_url.clone(),
            voice: row.voice.clone(),
            scenes: parse_json(&row.scenes_json, "scenes_json")?,
        })
    }
}

impl From<&PanelRow> for StoryboardPanelView {
    fn from(row: &PanelRow) -> Self {
        Self {
            id: row.panel_id.clone(),
            scene_id: row.scene_id.clone(),
            shot_id: row.shot_id.clone(),
            index: row.position,
            caption: row.caption.clone(),
            camera: row.camera.clone(),
            notes: row.notes.clone(),
            image_url: row.image_url.clone(),
            state: row.state.clone(),
        }
    }
}

/* ------------------------------------------------------------------ guards -- */

/// `FilmProjectSummaryView` needs a row plus derived counts; a standalone
/// `From` impl would hide the derivation, so construction is explicit in
/// `studio.rs`.
pub fn project_summary(
    row: &FilmRow,
    current_stage: String,
    progress_pct: u32,
    agent_count: u32,
    scene_count: u32,
    shot_count: u32,
    asset_ref_count: u32,
) -> FilmProjectSummaryView {
    FilmProjectSummaryView {
        id: row.film_id.clone(),
        title: row.title.clone(),
        episode: row.episode.clone(),
        poster_url: None,
        duration_target_sec: row.duration_target_sec,
        current_stage,
        progress_pct,
        director_agent: row.director_agent.clone(),
        agent_count,
        scene_count,
        shot_count,
        asset_ref_count,
        render_status: row.render_status.clone(),
        edit_status: row.edit_status.clone(),
        updated_at: row.updated_at.unix_millis(),
    }
}

/// Decode a JSON text column. A malformed column is a corrupt row, never a
/// silently empty list: the UI would render "no dependencies" for a database
/// fault.
pub(crate) fn parse_json<T: for<'de> Deserialize<'de>>(
    raw: &str,
    field: &str,
) -> Result<T, FilmError> {
    serde_json::from_str(raw).map_err(|error| {
        FilmError::Storage(StorageError::Corrupt(format!(
            "invalid {field} value in database: {error}"
        )))
    })
}

/// Encode a value this module owns (dependencies, document payloads). The
/// expect is unreachable: every input is a plain serializable struct.
pub(crate) fn json<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_string(value).expect("film metadata serialization cannot fail")
}
