//! `FilmStudio`: the persistent Film Studio domain core (`wind_agent_v1.md`
//! mục 12/29).
//!
//! The pipeline is a list of stages, not an enum. Every one of the seven
//! Director operations (add, remove, reorder, assign, retry, request a
//! revision, advance) is a row write inside one storage transaction, and
//! `update_pipeline` reads the list back from the database before returning —
//! the response is persisted state, not the in-memory intent.
//!
//! Reads derive instead of duplicating: `currentStage`, `progressPct`, scene
//! shot counts and the review view are computed from the tables, never stored
//! a second time. Nothing here fabricates a render: `shooting` stays an honest
//! "unavailable" view until desktop/11-film-unreal, and `edit` serves durable
//! Edit-stage state plus the measured DaVinci Resolve lane probe
//! (desktop/12-film-davinci).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use wind_kernel::{Clock, Timestamp};
use wind_platform::database::Storage;

use super::edit::{
    build_edit_submission, EditBackend, EditLane, EditProbe, ResolveBackend,
};
use super::edit_store::{EditJobRow, EditRepository};
use super::error::FilmError;
use super::pipeline::{apply_operation, PipelineOperation};
use super::repository::{
    ArtifactRow, CharacterRow, DocumentRow, FilmRepository, FilmRow, SceneRow, ShotRow, StageRow,
};
use super::views::{
    json, parse_json, project_summary, CharacterView, EditView, FilmProjectSummaryView,
    FilmProjectView, PipelineStageView, RenderJobView, ReviewItemView, ReviewView, ReviewerView,
    SceneView, ScriptDocView, ShootingView, ShotView, StageAgentView, StageArtifactView,
    StageDetailView, StoryboardPanelView, StoryDocView, SubtitleTrackView, TimelineTrackView,
    TransitionView,
};

/// The default 14-stage pipeline seeded with every new film (`wind_agent_v1.md`
/// mục 12). Labels match the frontend canon in `features/film/mocks/core.ts`;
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

const UNREAL_MESSAGE: &str = "Unreal render engine is not wired yet: desktop/11-film-unreal owns the \
                              shooting backend. Shot and camera data below are persisted project \
                              rows; no render has been produced.";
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

pub struct FilmStudio {
    storage: Arc<Storage>,
    clock: Arc<dyn Clock>,
    counter: AtomicU64,
    /// The Edit-stage lane runner (desktop/12-film-davinci). Production uses the
    /// real Resolve probe/lanes; tests inject a deterministic fixture.
    editor: Arc<dyn EditBackend>,
}

impl FilmStudio {
    pub fn new(storage: Arc<Storage>, clock: Arc<dyn Clock>) -> Self {
        Self {
            storage,
            clock,
            counter: AtomicU64::new(0),
            editor: Arc::new(ResolveBackend::default()),
        }
    }

    /// Compose with a different edit backend. This is the one part of the film
    /// surface whose real implementation probes the machine (Resolve install,
    /// edition gate), so tests inject a fixture instead of depending on what is
    /// installed.
    pub fn with_edit_backend(mut self, editor: Arc<dyn EditBackend>) -> Self {
        self.editor = editor;
        self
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
            // Core has no agent registry (desktop/09 owns it); the stage key is
            // the only honest role this row can name.
            role: stage_view.key.clone(),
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
                return Err(FilmError::Invalid("story beat id must not be blank".to_string()));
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
                return Err(FilmError::Invalid("script scene id must not be blank".to_string()));
            }
            for line in &scene.lines {
                if line.id.trim().is_empty() {
                    return Err(FilmError::Invalid("script line id must not be blank".to_string()));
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
                shots: shot_counts.get(scene.scene_id.as_str()).copied().unwrap_or(0),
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

    pub fn shooting(&self, film_id: &str) -> Result<ShootingView, FilmError> {
        self.require_film(film_id)?;
        Ok(ShootingView {
            render_engine: "unreal".to_string(),
            engine_status: "unavailable".to_string(),
            engine_message: Some(UNREAL_MESSAGE.to_string()),
            render_queue: Vec::new(),
            takes: Vec::new(),
        })
    }

    /// The Edit surface: durable jobs/transitions/subtitles/color plus the
    /// live tool probe. Nothing is fabricated: an empty timeline means no job
    /// was submitted, and `tool_status`/`tool_message` come from the measured
    /// lane probe (desktop/12-film-davinci owns the lane selection; the old
    /// hardcoded "unavailable until 12 lands" message is gone).
    pub fn edit(&self, film_id: &str) -> Result<EditView, FilmError> {
        self.require_film(film_id)?;
        let probe = self.editor.probe();
        self.edit_view(film_id, &probe)
    }

    /// Submit the film's cut through the selected Resolve lane.
    ///
    /// The timeline is built from the film's own rows (every shot with a
    /// rendered take, scene-then-shot order). The probed lane runs first; a
    /// non-handoff lane that fails falls back to the EDL handoff, which needs
    /// no API and always takes the work. The job — lane, state, submitted
    /// timeline, output — is persisted before returning. A machine without
    /// Resolve is refused with `Unavailable` and no job is written.
    pub fn submit(&self, film_id: &str) -> Result<EditView, FilmError> {
        let film = self.require_film(film_id)?;
        let probe = self.editor.probe();
        let Some(preferred) = probe.lane else {
            return Err(FilmError::Unavailable(probe.message.clone().unwrap_or_else(
                || "no usable DaVinci Resolve lane on this machine".to_string(),
            )));
        };

        let id = film_id.to_string();
        let (scenes, shots) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_scenes(conn, &id)?,
                FilmRepository.list_shots(conn, &id, None)?,
            ))
        })?;
        let job_id = self.next_id("edit");
        let submission =
            build_edit_submission(film_id, &film.title, &job_id, &scenes, &shots)?;
        let now = self.clock.now();
        let timeline_json = json(&submission.timeline);

        let mut attempts = vec![preferred];
        if preferred != EditLane::Handoff {
            attempts.push(EditLane::Handoff);
        }
        let mut last_error: Option<FilmError> = None;
        for lane in attempts {
            match self.editor.run(lane, &submission) {
                Ok(outcome) => {
                    let row = EditJobRow {
                        job_id: job_id.clone(),
                        film_id: film_id.to_string(),
                        lane: lane.as_str().to_string(),
                        state: "done".to_string(),
                        timeline_json: timeline_json.clone(),
                        output_location: outcome.output_location,
                        message: outcome.message,
                        created_at: now,
                    };
                    self.storage.commit(move |tx| EditRepository.insert_job(tx, &row))?;
                    return self.edit_view(film_id, &probe);
                }
                Err(error) => last_error = Some(error),
            }
        }

        let error = last_error.unwrap_or_else(|| {
            FilmError::Unavailable("no edit lane could take the submission".to_string())
        });
        let row = EditJobRow {
            job_id,
            film_id: film_id.to_string(),
            lane: preferred.as_str().to_string(),
            state: "failed".to_string(),
            timeline_json,
            output_location: None,
            message: Some(error.to_string()),
            created_at: now,
        };
        self.storage.commit(move |tx| EditRepository.insert_job(tx, &row))?;
        Err(error)
    }

    /// Read the durable edit rows and project them against a probe verdict.
    fn edit_view(&self, film_id: &str, probe: &EditProbe) -> Result<EditView, FilmError> {
        let id = film_id.to_string();
        let (jobs, transitions, subtitles, color) = self.storage.read(move |conn| {
            Ok((
                EditRepository.list_jobs(conn, &id)?,
                EditRepository.list_transitions(conn, &id)?,
                EditRepository.list_subtitles(conn, &id)?,
                EditRepository.get_color(conn, &id)?,
            ))
        })?;
        let latest = jobs.last();
        let timeline: Vec<TimelineTrackView> = match latest {
            Some(job) => parse_json(&job.timeline_json, "film_edit_jobs.timeline_json")?,
            None => Vec::new(),
        };
        Ok(EditView {
            tool: "davinci".to_string(),
            tool_status: probe.status.to_string(),
            tool_message: probe.message.clone(),
            timeline,
            transitions: transitions
                .iter()
                .map(|row| TransitionView {
                    id: row.transition_id.clone(),
                    label: row.label.clone(),
                    at_sec: row.at_sec,
                })
                .collect(),
            color_status: color
                .as_ref()
                .map(|row| row.status.clone())
                .unwrap_or_else(|| "not_started".to_string()),
            subtitles: subtitles
                .iter()
                .map(|row| SubtitleTrackView {
                    id: row.track_id.clone(),
                    language: row.language.clone(),
                    lines: row.lines,
                    done: row.done,
                })
                .collect(),
            render_job: latest.map(|job| RenderJobView {
                state: job.state.clone(),
                // A completed lane is the whole job V1 has; a failed one has no
                // measured progress to report, and reporting 0 is honest there.
                progress_pct: if job.state == "done" { 100 } else { 0 },
                output_location: job.output_location.clone(),
            }),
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
        } else if reviewed.iter().any(|stage| stage.review_status == "revision_requested") {
            "changes_requested"
        } else if reviewed.iter().any(|stage| stage.review_status == "requested") {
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

    fn require_film(&self, film_id: &str) -> Result<FilmRow, FilmError> {
        let id = film_id.to_string();
        let row = self
            .storage
            .read(move |conn| FilmRepository.get_film(conn, &id))?;
        row.ok_or_else(|| FilmError::NotFound(film_id.to_string()))
    }

    /// Project stage rows plus the artifact rows of the film into the view.
    /// `inputs` are the outputs of the stages named in `dependencies`, an exact
    /// link the pipeline declared — never a positional guess.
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
        let by_key: BTreeMap<&str, &StageRow> =
            stages.iter().map(|stage| (stage.key.as_str(), stage)).collect();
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
            let stage_outputs = outputs.get(stage.stage_id.as_str()).unwrap_or(&empty).clone();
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
