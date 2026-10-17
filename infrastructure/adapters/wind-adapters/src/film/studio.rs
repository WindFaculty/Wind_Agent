//! `FilmStudio`: the persistent Film Studio domain core (`wind_agent_v1.md`
//! má»¥c 12/29).
//!
//! The pipeline is a list of stages, not an enum. Every one of the seven
//! Director operations (add, remove, reorder, assign, retry, request a
//! revision, advance) is a row write inside one storage transaction, and
//! `update_pipeline` reads the list back from the database before returning â€”
//! the response is persisted state, not the in-memory intent.
//!
//! Reads derive instead of duplicating: `currentStage`, `progressPct`, scene
//! shot counts and the review view are computed from the tables, never stored
//! a second time. `shooting` reflects the injected engine probe and durable
//! render records; `edit` remains unavailable until the DaVinci integration.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use wind_kernel::{Clock, Timestamp};
use wind_platform::database::Storage;

use super::error::FilmError;
use super::pipeline::{apply_operation, PipelineOperation};
use super::render::{
    spec_from_shot, RenderEngineProbe, RenderEngineStatus, RenderOutcome, ShotRenderSpec,
    UnwiredRenderEngine,
};
use super::render_repository::{RenderJobRow, RenderTakeRow};
use super::repository::{
    ArtifactRow, CharacterRow, DocumentRow, FilmRepository, FilmRow, SceneRow, ShotRow, StageRow,
};
use super::views::{
    json, parse_json, project_summary, CharacterView, EditView, FilmProjectSummaryView,
    FilmProjectView, PipelineStageView, RenderQueueItemView, ReviewItemView, ReviewView,
    ReviewerView, SceneView, ScriptDocView, ShootingView, ShotView, StageAgentView,
    StageArtifactView, StageDetailView, StoryDocView, StoryboardPanelView, TakeView,
};

/// The default 14-stage pipeline seeded with every new film (`wind_agent_v1.md`
/// má»¥c 12). Labels match the frontend canon in `features/film/mocks/core.ts`;
/// the keys are the `StageKey` union in `shared/types/film.ts`.
pub const DEFAULT_STAGES: [(&str, &str); 14] = [
    ("idea", "Idea"),
    ("story", "Story"),
    ("script", "Script"),
    ("storyboard", "Storyboard"),
    ("assets", "Assets"),
    ("scene_setup", "Scene setup"),
    ("character_acting", "Character acting"),
    ("lighting", "Lighting"),
    ("camera", "Camera"),
    ("shooting", "Shooting"),
    ("audio", "Audio"),
    ("edit", "Edit"),
    ("review", "Review"),
    ("final", "Final"),
];

pub const STORY_DOC: &str = "story";
pub const SCRIPT_DOC: &str = "script";

const DAVINCI_MESSAGE: &str = "DaVinci Resolve editing is not wired yet: desktop/12-film-davinci \
                               owns the edit backend. There is no timeline or render job until \
                               that branch lands.";
/// The Director operation has no agent identity on the wire (`PipelineOperation`
/// only carries the note), so every revision is attributed to the product's
/// orchestrator until desktop/08-film-director persists a real actor.
pub(crate) const DIRECTOR_ACTOR: &str = "Film Director";

/// One create request, after the control layer decoded the wire payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateFilmRequest {
    pub title: String,
    pub episode: Option<String>,
    pub duration_target_sec: Option<u32>,
    pub description: Option<String>,
}

/// One artifact to attach to a stage (`film_artifact_attach`).
///
/// The kinds mirror the `stage_artifacts.kind` CHECK in
/// `migrations/sqlite/0018_film_core.sql:93-95`; declaring them here means a
/// bad kind is a typed domain error rather than a raw SQLite constraint
/// failure.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachArtifactRequest {
    pub kind: String,
    pub label: String,
    pub location: String,
    #[serde(default)]
    pub version: Option<u32>,
    #[serde(default)]
    pub size_bytes: Option<i64>,
}

pub struct FilmStudio {
    pub(crate) storage: Arc<Storage>,
    pub(crate) clock: Arc<dyn Clock>,
    counter: AtomicU64,
    /// Engine availability for the Shooting surface. The composition root
    /// injects the real Unreal discovery; a bare `FilmStudio::new` keeps the
    /// honest "not wired" answer.
    render_engine: Arc<dyn RenderEngineProbe>,
}

impl FilmStudio {
    pub fn new(storage: Arc<Storage>, clock: Arc<dyn Clock>) -> Self {
        Self::with_render_engine(storage, clock, Arc::new(UnwiredRenderEngine))
    }

    pub fn with_render_engine(
        storage: Arc<Storage>,
        clock: Arc<dyn Clock>,
        render_engine: Arc<dyn RenderEngineProbe>,
    ) -> Self {
        Self {
            storage,
            clock,
            counter: AtomicU64::new(0),
            render_engine,
        }
    }

    /// The engine answer the Shooting view reports; never cached here, the
    /// probe owns its own discovery cache.
    pub fn render_engine(&self) -> RenderEngineStatus {
        self.render_engine.probe()
    }

    /* ------------------------------------------------------------ project -- */

    pub fn create_project(&self, request: CreateFilmRequest) -> Result<FilmProjectView, FilmError> {
        let title = request.title.trim().to_string();
        if title.is_empty() {
            return Err(FilmError::Invalid("title must not be blank".to_string()));
        }
        let duration = request.duration_target_sec.unwrap_or(900);
        if duration == 0 {
            return Err(FilmError::Invalid(
                "durationTargetSec must be greater than zero".to_string(),
            ));
        }
        let now = self.clock.now();
        let film_id = self.next_id("film");
        let film = FilmRow {
            film_id: film_id.clone(),
            title,
            episode: request
                .episode
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()),
            description: request.description.unwrap_or_default().trim().to_string(),
            duration_target_sec: duration,
            director_agent: None,
            render_status: "idle".to_string(),
            edit_status: "idle".to_string(),
            created_at: now,
            updated_at: now,
        };
        let stages = seed_stages(&film_id, now);
        let id = film_id.clone();
        self.storage.commit(move |tx| {
            FilmRepository.insert_film(tx, &film)?;
            for stage in &stages {
                FilmRepository.insert_stage(tx, stage)?;
            }
            Ok(())
        })?;
        self.project(&id)
    }

    pub fn list_projects(&self) -> Result<Vec<FilmProjectSummaryView>, FilmError> {
        let (films, stages, scenes, shots, characters) = self.storage.read(|conn| {
            Ok((
                FilmRepository.list_films(conn)?,
                FilmRepository.list_all_stages(conn)?,
                FilmRepository.list_all_scenes(conn)?,
                FilmRepository.list_all_shots(conn)?,
                FilmRepository.list_all_characters(conn)?,
            ))
        })?;
        let mut out = Vec::with_capacity(films.len());
        for film in &films {
            let id = film.film_id.as_str();
            out.push(summary_for(
                film,
                stages.iter().filter(|row| row.film_id == id),
                scenes.iter().filter(|row| row.film_id == id),
                shots.iter().filter(|row| row.film_id == id),
                characters.iter().filter(|row| row.film_id == id),
            ));
        }
        Ok(out)
    }

    pub fn project(&self, film_id: &str) -> Result<FilmProjectView, FilmError> {
        let id = film_id.to_string();
        let (film, stages, scenes, shots, characters) = self.storage.read(move |conn| {
            let film = FilmRepository.get_film(conn, &id)?;
            let stages = FilmRepository.list_stages(conn, &id)?;
            let scenes = FilmRepository.list_scenes(conn, &id)?;
            let shots = FilmRepository.list_shots(conn, &id, None)?;
            let characters = FilmRepository.list_characters(conn, &id)?;
            Ok((film, stages, scenes, shots, characters))
        })?;
        let Some(film) = film else {
            return Err(FilmError::NotFound(film_id.to_string()));
        };
        let summary = summary_for(
            &film,
            stages.iter(),
            scenes.iter(),
            shots.iter(),
            characters.iter(),
        );
        let done = stages.iter().filter(|stage| stage.state == "DONE").count() as u32;
        Ok(FilmProjectView::from_summary(
            summary,
            film.created_at.unix_millis(),
            film.description.clone(),
            stages.len() as u32,
            done,
        ))
    }

    /* ----------------------------------------------------------- pipeline -- */

    pub fn pipeline(&self, film_id: &str) -> Result<Vec<PipelineStageView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let (stages, artifacts) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_stages(conn, &id)?,
                FilmRepository.list_artifacts(conn, &id)?,
            ))
        })?;
        self.project_stage_views(&stages, &artifacts)
    }

    /// Apply one Director operation and return the persisted list.
    pub fn update_pipeline(
        &self,
        film_id: &str,
        operation: PipelineOperation,
    ) -> Result<Vec<PipelineStageView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let (stages, artifacts) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_stages(conn, &id)?,
                FilmRepository.list_artifacts(conn, &id)?,
            ))
        })?;
        let now = self.clock.now();
        let mutation = apply_operation(self, film_id, &stages, &artifacts, operation, now)?;
        let id = film_id.to_string();
        self.storage.commit(move |tx| {
            for stage_id in &mutation.removed {
                FilmRepository.delete_stage_artifacts(tx, stage_id)?;
                FilmRepository.delete_stage(tx, stage_id)?;
            }
            for stage in &mutation.added {
                FilmRepository.insert_stage(tx, stage)?;
            }
            for stage in &mutation.ordered {
                FilmRepository.update_stage(tx, stage)?;
            }
            for artifact in &mutation.artifacts {
                FilmRepository.insert_artifact(tx, artifact)?;
            }
            Ok(())
        })?;
        self.pipeline(&id)
    }

    pub fn stage(&self, film_id: &str, stage_id: &str) -> Result<StageDetailView, FilmError> {
        self.require_film(film_id)?;
        let film = film_id.to_string();
        let (stages, artifacts) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_stages(conn, &film)?,
                FilmRepository.list_artifacts(conn, &film)?,
            ))
        })?;
        if !stages.iter().any(|row| row.stage_id == stage_id) {
            return Err(FilmError::StageNotFound {
                film_id: film_id.to_string(),
                stage_id: stage_id.to_string(),
            });
        }
        let views = self.project_stage_views(&stages, &artifacts)?;
        let stage_view = views
            .into_iter()
            .find(|view| view.id == stage_id)
            .expect("the stage was just found by id");
        let agent = stage_view.agent_id.as_ref().map(|agent_id| StageAgentView {
            id: agent_id.clone(),
            name: stage_view
                .agent_name
                .clone()
                .unwrap_or_else(|| agent_id.clone()),
            // The Director registry names the product role; a caller-supplied
            // agent this core cannot name keeps its stage key.
            role: super::roles::role_of_agent(agent_id)
                .map(str::to_string)
                .unwrap_or_else(|| stage_view.key.clone()),
            state: stage_view.state.clone(),
        });
        Ok(StageDetailView {
            stage: stage_view,
            // No stage-log producer exists in core; never synthetic lines.
            logs: Vec::new(),
            agent,
        })
    }

    /* ---------------------------------------------------------- documents -- */

    pub fn story(&self, film_id: &str) -> Result<StoryDocView, FilmError> {
        let film = self.require_film(film_id)?;
        let id = film_id.to_string();
        let row = self
            .storage
            .read(move |conn| FilmRepository.get_document(conn, &id, STORY_DOC))?;
        match row {
            Some(row) => {
                let mut doc: StoryDocView = parse_json(&row.doc_json, "story doc_json")?;
                // The column is the authority; the embedded copy is a client
                // write and is overwritten on save.
                doc.updated_at = row.updated_at.unix_millis();
                Ok(doc)
            }
            None => Ok(empty_story(film.created_at.unix_millis())),
        }
    }

    pub fn save_story(
        &self,
        film_id: &str,
        mut doc: StoryDocView,
    ) -> Result<StoryDocView, FilmError> {
        self.require_film(film_id)?;
        for beat in &doc.beats {
            if beat.id.trim().is_empty() {
                return Err(FilmError::Invalid(
                    "story beat id must not be blank".to_string(),
                ));
            }
            if beat.state != "draft" && beat.state != "approved" {
                return Err(FilmError::Invalid(format!(
                    "story beat state must be draft or approved (got {:?})",
                    beat.state
                )));
            }
        }
        let now = self.clock.now();
        doc.updated_at = now.unix_millis();
        let encoded = serde_json::to_string(&doc)
            .map_err(|error| FilmError::Invalid(format!("story doc is not encodable: {error}")))?;
        let id = film_id.to_string();
        let row = DocumentRow {
            film_id: id.clone(),
            doc_kind: STORY_DOC.to_string(),
            doc_json: encoded,
            updated_at: now,
        };
        self.storage
            .commit(move |tx| FilmRepository.upsert_document(tx, &row))?;
        Ok(doc)
    }

    pub fn script(&self, film_id: &str) -> Result<ScriptDocView, FilmError> {
        let film = self.require_film(film_id)?;
        let id = film_id.to_string();
        let row = self
            .storage
            .read(move |conn| FilmRepository.get_document(conn, &id, SCRIPT_DOC))?;
        match row {
            Some(row) => {
                let mut doc: ScriptDocView = parse_json(&row.doc_json, "script doc_json")?;
                doc.updated_at = row.updated_at.unix_millis();
                Ok(doc)
            }
            None => Ok(ScriptDocView {
                scenes: Vec::new(),
                updated_at: film.created_at.unix_millis(),
            }),
        }
    }

    pub fn save_script(
        &self,
        film_id: &str,
        mut doc: ScriptDocView,
    ) -> Result<ScriptDocView, FilmError> {
        self.require_film(film_id)?;
        for scene in &doc.scenes {
            if scene.id.trim().is_empty() {
                return Err(FilmError::Invalid(
                    "script scene id must not be blank".to_string(),
                ));
            }
            for line in &scene.lines {
                if line.id.trim().is_empty() {
                    return Err(FilmError::Invalid(
                        "script line id must not be blank".to_string(),
                    ));
                }
            }
        }
        let now = self.clock.now();
        doc.updated_at = now.unix_millis();
        let encoded = serde_json::to_string(&doc)
            .map_err(|error| FilmError::Invalid(format!("script doc is not encodable: {error}")))?;
        let id = film_id.to_string();
        let row = DocumentRow {
            film_id: id.clone(),
            doc_kind: SCRIPT_DOC.to_string(),
            doc_json: encoded,
            updated_at: now,
        };
        self.storage
            .commit(move |tx| FilmRepository.upsert_document(tx, &row))?;
        Ok(doc)
    }

    /* ------------------------------------------------------------ content -- */

    pub fn scenes(&self, film_id: &str) -> Result<Vec<SceneView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let (scenes, shots) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_scenes(conn, &id)?,
                FilmRepository.list_shots(conn, &id, None)?,
            ))
        })?;
        let mut shot_counts: BTreeMap<&str, u32> = BTreeMap::new();
        for shot in &shots {
            *shot_counts.entry(shot.scene_id.as_str()).or_default() += 1;
        }
        let mut out = Vec::with_capacity(scenes.len());
        for scene in &scenes {
            out.push(SceneView {
                id: scene.scene_id.clone(),
                index: scene.position,
                slug: scene.slug.clone(),
                title: scene.title.clone(),
                description: scene.description.clone(),
                location: scene.location.clone(),
                time_of_day: scene.time_of_day.clone(),
                shots: shot_counts
                    .get(scene.scene_id.as_str())
                    .copied()
                    .unwrap_or(0),
                status: scene.status.clone(),
                asset_ids: parse_json(&scene.asset_ids_json, "asset_ids_json")?,
                thumbnail_url: scene.thumbnail_url.clone(),
            });
        }
        Ok(out)
    }

    pub fn shots(&self, film_id: &str, scene_id: Option<&str>) -> Result<Vec<ShotView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let scene = scene_id.map(str::to_string);
        let rows = self
            .storage
            .read(move |conn| FilmRepository.list_shots(conn, &id, scene.as_deref()))?;
        rows.iter().map(ShotView::from_row).collect()
    }

    pub fn characters(&self, film_id: &str) -> Result<Vec<CharacterView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let rows = self
            .storage
            .read(move |conn| FilmRepository.list_characters(conn, &id))?;
        rows.iter().map(CharacterView::from_row).collect()
    }

    pub fn storyboard(&self, film_id: &str) -> Result<Vec<StoryboardPanelView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let rows = self
            .storage
            .read(move |conn| FilmRepository.list_panels(conn, &id))?;
        Ok(rows.iter().map(StoryboardPanelView::from).collect())
    }

    pub fn artifacts(
        &self,
        film_id: &str,
        stage_id: Option<&str>,
    ) -> Result<Vec<StageArtifactView>, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let stage = stage_id.map(str::to_string);
        let rows = self.storage.read(move |conn| {
            FilmRepository.list_artifacts(conn, &id).map(|rows| {
                rows.into_iter()
                    .filter(|row| stage.as_deref().map_or(true, |stage| row.stage_id == stage))
                    .collect::<Vec<_>>()
            })
        })?;
        Ok(rows.iter().map(StageArtifactView::from).collect())
    }

    /* ------------------------------- production surfaces (honest partial) -- */

    /// The real Shooting surface: engine status from the injected probe, the
    /// durable render queue and the take log from SQLite. A job whose shot row
    /// is gone still lists (label falls back to the shot id); a take always has
    /// a shot row because the render path requires one.
    pub fn shooting(&self, film_id: &str) -> Result<ShootingView, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let (jobs, takes, shots) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_render_jobs(conn, &id)?,
                FilmRepository.list_render_takes(conn, &id)?,
                FilmRepository.list_shots(conn, &id, None)?,
            ))
        })?;
        let labels: BTreeMap<&str, &str> = shots
            .iter()
            .map(|shot| (shot.shot_id.as_str(), shot.label.as_str()))
            .collect();
        let engine = self.render_engine();
        Ok(ShootingView {
            render_engine: "unreal".to_string(),
            engine_status: engine.status,
            engine_message: engine.message,
            render_queue: jobs
                .iter()
                .map(|job| RenderQueueItemView {
                    shot_id: job.shot_id.clone(),
                    label: labels
                        .get(job.shot_id.as_str())
                        .map(|label| (*label).to_string())
                        .unwrap_or_else(|| job.shot_id.clone()),
                    progress_pct: job.progress_pct,
                    state: job.state.clone(),
                    started_at: job.created_at.unix_millis(),
                })
                .collect(),
            takes: takes
                .iter()
                .map(|take| TakeView {
                    shot_id: take.shot_id.clone(),
                    take: take.take_number,
                    at: take.created_at.unix_millis(),
                    ok: take.ok,
                    note: take.note.clone(),
                })
                .collect(),
        })
    }

    /// Validate the film/shot pair and derive the render plan (reads only).
    /// The revision is the take number this render will become.
    pub fn render_spec(&self, film_id: &str, shot_id: &str) -> Result<ShotRenderSpec, FilmError> {
        self.require_film(film_id)?;
        let id = film_id.to_string();
        let shot = self.storage.read(move |conn| {
            FilmRepository
                .list_shots(conn, &id, None)
                .map(|shots| shots.into_iter().find(|shot| shot.shot_id == shot_id))
        })?;
        let shot = shot.ok_or_else(|| {
            FilmError::NotFound(format!("shot {shot_id} was not found in film {film_id}"))
        })?;
        let film = film_id.to_string();
        let shot_key = shot_id.to_string();
        let revision = self
            .storage
            .read(move |conn| FilmRepository.next_take_number(conn, &film, &shot_key))?;
        spec_from_shot(film_id, &shot, revision)
    }

    /// Persist the enqueue record before dispatch. The job is the durable
    /// evidence that a render was requested even when the plugin then fails.
    pub fn enqueue_render(
        &self,
        spec: &ShotRenderSpec,
        operation_id: Option<&str>,
    ) -> Result<String, FilmError> {
        let now = self.clock.now();
        let job_id = self.next_id("rjob");
        let row = RenderJobRow {
            job_id: job_id.clone(),
            film_id: spec.film_id.clone(),
            shot_id: spec.shot_id.clone(),
            state: "queued".to_string(),
            progress_pct: 0,
            operation_id: operation_id.map(str::to_string),
            error: None,
            created_at: now,
            updated_at: now,
        };
        self.storage
            .commit(move |tx| FilmRepository.insert_render_job(tx, &row))?;
        Ok(job_id)
    }

    /// A successful render: terminal job, take row, `stage_artifacts` row (kind
    /// `render`, location = the real frame directory) when the pipeline still
    /// has a `shooting` stage, and shot bookkeeping â€” one transaction.
    ///
    /// `revision` is the take number the dispatch rendered; it is the unique
    /// key `(film, shot, take)`, so a concurrent double-complete fails closed
    /// instead of writing two takes with one set of frames.
    pub fn complete_render(
        &self,
        job_id: &str,
        revision: u32,
        outcome: RenderOutcome,
    ) -> Result<ShootingView, FilmError> {
        let job = self.render_job(job_id)?;
        let film_id = job.film_id.clone();
        let shot_id = job.shot_id.clone();
        let stages = {
            let id = film_id.clone();
            self.storage
                .read(move |conn| FilmRepository.list_stages(conn, &id))?
        };
        let stage_id = stages
            .into_iter()
            .find(|stage| stage.key == "shooting")
            .map(|stage| stage.stage_id);
        let now = self.clock.now();
        let take_id = self.next_id("rtake");
        let artifact_id = self.next_id("art");
        let location = outcome.location.clone();
        // The take note always says how many frames landed; a caller that has a
        // richer note keeps it.
        let note = outcome
            .note
            .clone()
            .or_else(|| Some(format!("rendered {} frames", outcome.frames)));
        let size_bytes = outcome.size_bytes;
        let job_key = job_id.to_string();
        let film_key = film_id.clone();
        self.storage.commit(move |tx| {
            if let Some(stage_id) = &stage_id {
                FilmRepository.insert_artifact(
                    tx,
                    &ArtifactRow {
                        artifact_id: artifact_id.clone(),
                        film_id: film_key.clone(),
                        stage_id: stage_id.clone(),
                        kind: "render".to_string(),
                        label: format!("Shot {shot_id} take {revision}"),
                        location: location.clone(),
                        version: revision,
                        size_bytes,
                        created_at: now,
                    },
                )?;
            }
            FilmRepository.insert_render_take(
                tx,
                &RenderTakeRow {
                    take_id: take_id.clone(),
                    film_id: film_key.clone(),
                    shot_id: shot_id.clone(),
                    take_number: revision,
                    ok: true,
                    note,
                    artifact_id: stage_id.as_ref().map(|_| artifact_id.clone()),
                    created_at: now,
                },
            )?;
            FilmRepository.update_shot_render(
                tx,
                &shot_id,
                revision,
                "rendered",
                Some(&location),
                now,
            )?;
            FilmRepository.finish_render_job(tx, &job_key, "done", 100, None, now)?;
            Ok(())
        })?;
        self.shooting(&film_id)
    }

    /// A failed dispatch: terminal job with the bounded error, no take and no
    /// artifact â€” a failure is visible in the queue, never as a captured take.
    pub fn fail_render(&self, job_id: &str, error: &str) -> Result<(), FilmError> {
        let now = self.clock.now();
        let bounded: String = error.chars().take(512).collect();
        let id = job_id.to_string();
        self.storage.commit(move |tx| {
            FilmRepository.finish_render_job(tx, &id, "failed", 0, Some(&bounded), now)
        })?;
        Ok(())
    }

    fn render_job(&self, job_id: &str) -> Result<RenderJobRow, FilmError> {
        let id = job_id.to_string();
        let row = self
            .storage
            .read(move |conn| FilmRepository.get_render_job(conn, &id))?;
        row.ok_or_else(|| FilmError::NotFound(format!("render job {job_id} was not found")))
    }

    pub fn edit(&self, film_id: &str) -> Result<EditView, FilmError> {
        self.require_film(film_id)?;
        Ok(EditView {
            tool: "davinci".to_string(),
            tool_status: "unavailable".to_string(),
            tool_message: Some(DAVINCI_MESSAGE.to_string()),
            timeline: Vec::new(),
            transitions: Vec::new(),
            color_status: "not_started".to_string(),
            subtitles: Vec::new(),
            render_job: None,
        })
    }

    pub fn review(&self, film_id: &str) -> Result<ReviewView, FilmError> {
        let film = self.require_film(film_id)?;
        let id = film_id.to_string();
        let stages = self
            .storage
            .read(move |conn| FilmRepository.list_stages(conn, &id))?;
        let reviewed: Vec<&StageRow> = stages
            .iter()
            .filter(|stage| stage.review_status != "none")
            .collect();

        let mut items = Vec::with_capacity(reviewed.len());
        // name -> (highest review rank seen, last non-null note). A reviewer
        // can own several stages; the aggregated state is the strictest one
        // (revision_requested > requested > approved).
        let mut reviewers: BTreeMap<String, (u8, Option<String>)> = BTreeMap::new();
        let mut updated_at = film.updated_at.unix_millis();
        for stage in &reviewed {
            items.push(ReviewItemView {
                id: stage.stage_id.clone(),
                label: stage.label.clone(),
                stage_key: stage.key.clone(),
                state: match stage.review_status.as_str() {
                    "revision_requested" => "changes_requested".to_string(),
                    "requested" => "open".to_string(),
                    _ => "resolved".to_string(),
                },
                note: stage.review_note.clone(),
            });
            if let Some(at) = stage.review_at {
                updated_at = updated_at.max(at.unix_millis());
            }
            if let Some(reviewer) = &stage.reviewer {
                let rank = match stage.review_status.as_str() {
                    "revision_requested" => 2u8,
                    "requested" => 1,
                    _ => 0,
                };
                let entry = reviewers.entry(reviewer.clone()).or_insert((0, None));
                entry.0 = entry.0.max(rank);
                if stage.review_note.is_some() {
                    entry.1 = stage.review_note.clone();
                }
            }
        }

        let status = if reviewed.is_empty() {
            "not_started"
        } else if reviewed
            .iter()
            .any(|stage| stage.review_status == "revision_requested")
        {
            "changes_requested"
        } else if reviewed
            .iter()
            .any(|stage| stage.review_status == "requested")
        {
            "in_review"
        } else {
            "approved"
        };
        Ok(ReviewView {
            status: status.to_string(),
            reviewers: reviewers
                .into_iter()
                .map(|(name, (rank, note))| ReviewerView {
                    name,
                    // The schema records who, not their product role.
                    role: "reviewer".to_string(),
                    state: match rank {
                        2 => "changes_requested",
                        1 => "pending",
                        _ => "approved",
                    }
                    .to_string(),
                    note,
                })
                .collect(),
            items,
            updated_at,
        })
    }

    /* ------------------------------------------------------------ helpers -- */

    pub(super) fn require_film(&self, film_id: &str) -> Result<FilmRow, FilmError> {
        let id = film_id.to_string();
        let row = self
            .storage
            .read(move |conn| FilmRepository.get_film(conn, &id))?;
        row.ok_or_else(|| FilmError::NotFound(film_id.to_string()))
    }

    /// Project stage rows plus the artifact rows of the film into the view.
    /// `inputs` are the outputs of the stages named in `dependencies`, an exact
    /// link the pipeline declared â€” never a positional guess.
    fn project_stage_views(
        &self,
        stages: &[StageRow],
        artifacts: &[ArtifactRow],
    ) -> Result<Vec<PipelineStageView>, FilmError> {
        let mut outputs: BTreeMap<&str, Vec<StageArtifactView>> = BTreeMap::new();
        for artifact in artifacts {
            outputs
                .entry(artifact.stage_id.as_str())
                .or_default()
                .push(StageArtifactView::from(artifact));
        }
        for stage_outputs in outputs.values_mut() {
            stage_outputs.sort_by(|a, b| {
                a.version
                    .cmp(&b.version)
                    .then(a.created_at.cmp(&b.created_at))
                    .then(a.id.cmp(&b.id))
            });
        }
        let by_key: BTreeMap<&str, &StageRow> = stages
            .iter()
            .map(|stage| (stage.key.as_str(), stage))
            .collect();
        let empty: Vec<StageArtifactView> = Vec::new();
        let mut out = Vec::with_capacity(stages.len());
        for stage in stages {
            let dependencies =
                parse_json::<Vec<String>>(&stage.dependencies_json, "dependencies_json")?;
            let mut inputs = Vec::new();
            for dependency in &dependencies {
                if let Some(source) = by_key.get(dependency.as_str()) {
                    inputs.extend(
                        outputs
                            .get(source.stage_id.as_str())
                            .unwrap_or(&empty)
                            .iter()
                            .cloned(),
                    );
                }
            }
            let stage_outputs = outputs
                .get(stage.stage_id.as_str())
                .unwrap_or(&empty)
                .clone();
            out.push(PipelineStageView::from_parts(stage, inputs, stage_outputs)?);
        }
        Ok(out)
    }

    pub(crate) fn next_id(&self, prefix: &str) -> String {
        let sequence = self.counter.fetch_add(1, Ordering::Relaxed);
        let seed = format!(
            "{prefix}\u{0}{}\u{0}{}\u{0}{sequence}",
            std::process::id(),
            self.clock.now().unix_millis()
        );
        let digest = wind_platform::database::sha256_hex(seed.as_bytes());
        format!("{prefix}-{}", &digest[..16])
    }
}

/* ------------------------------------------------------------- projections -- */

fn seed_stages(film_id: &str, now: Timestamp) -> Vec<StageRow> {
    DEFAULT_STAGES
        .iter()
        .enumerate()
        .map(|(index, (key, label))| StageRow {
            stage_id: format!(
                "stage-{}",
                &wind_platform::database::sha256_hex(
                    format!("{film_id}\u{0}{key}\u{0}{index}").as_bytes()
                )[..16]
            ),
            film_id: film_id.to_string(),
            position: index as u32 + 1,
            key: (*key).to_string(),
            label: (*label).to_string(),
            state: "PENDING".to_string(),
            agent_id: None,
            agent_name: None,
            dependencies_json: if index == 0 {
                "[]".to_string()
            } else {
                json(&[DEFAULT_STAGES[index - 1].0])
            },
            retry_count: 0,
            review_status: "none".to_string(),
            reviewer: None,
            review_note: None,
            review_at: None,
            updated_at: now,
        })
        .collect()
}

fn summary_for<'a>(
    film: &FilmRow,
    stages: impl Iterator<Item = &'a StageRow>,
    scenes: impl Iterator<Item = &'a SceneRow>,
    shots: impl Iterator<Item = &'a ShotRow>,
    characters: impl Iterator<Item = &'a CharacterRow>,
) -> FilmProjectSummaryView {
    let stages: Vec<&StageRow> = stages.collect();
    let done = stages.iter().filter(|stage| stage.state == "DONE").count();
    let progress = if stages.is_empty() {
        0
    } else {
        ((done * 100) / stages.len()) as u32
    };
    let current = stages
        .iter()
        .find(|stage| stage.state == "RUNNING" || stage.state == "REVIEW")
        .or_else(|| stages.iter().find(|stage| stage.state == "READY"))
        .or_else(|| stages.iter().rev().find(|stage| stage.state == "DONE"))
        .or_else(|| stages.first())
        .map(|stage| stage.key.clone())
        .unwrap_or_else(|| "idea".to_string());
    let agents: BTreeSet<&str> = stages
        .iter()
        .filter_map(|stage| stage.agent_id.as_deref())
        .collect();
    let mut assets: BTreeSet<String> = BTreeSet::new();
    let mut scene_count = 0u32;
    for scene in scenes {
        scene_count += 1;
        if let Ok(ids) = parse_json::<Vec<String>>(&scene.asset_ids_json, "asset_ids_json") {
            assets.extend(ids);
        }
    }
    let mut shot_count = 0u32;
    for shot in shots {
        shot_count += 1;
        if let Some(asset) = &shot.environment_asset_id {
            assets.insert(asset.clone());
        }
    }
    for character in characters {
        if let Some(asset) = &character.asset_id {
            assets.insert(asset.clone());
        }
    }
    project_summary(
        film,
        current,
        progress,
        agents.len() as u32,
        scene_count,
        shot_count,
        assets.len() as u32,
    )
}

fn empty_story(updated_at: i64) -> StoryDocView {
    StoryDocView {
        logline: String::new(),
        synopsis: String::new(),
        themes: Vec::new(),
        beats: Vec::new(),
        updated_at,
    }
}
