//! Director persistence on `FilmStudio` (desktop/08-film-director).
//!
//! The transaction boundaries and the seven pipeline operations live in
//! `studio.rs`; this module adds the writes only the Director performs:
//! assigning the default crew, appending an agent draft to a story/script
//! document, marking a failed run and re-opening a stage after a revision
//! request. Nothing here fabricates an output: a draft exists only because an
//! agent turn produced it.

use super::error::FilmError;
use super::repository::FilmRepository;
use super::roles;
use super::studio::FilmStudio;
use super::views::{ScriptDocView, ScriptSceneView, StoryBeatView, StoryDocView};

impl FilmStudio {
    /// Assign the canon default agent to every stage that has none. One
    /// transaction; stages already assigned (by seed or by the operator) are
    /// never touched. Returns how many stages were assigned.
    pub fn assign_default_agents(&self, film_id: &str) -> Result<usize, FilmError> {
        // Validate the film up front so a missing project is NotFound, not an
        // empty read.
        self.project(film_id)?;
        let id = film_id.to_string();
        let stages = self
            .storage
            .read(move |conn| FilmRepository.list_stages(conn, &id))?;
        let now = self.clock.now();
        let mut assigned = Vec::new();
        for mut stage in stages {
            if stage.agent_id.is_some() {
                continue;
            }
            let Some(agent) = roles::default_agent(&stage.key) else {
                continue;
            };
            stage.agent_id = Some(agent.id.to_string());
            stage.agent_name = Some(agent.name.to_string());
            stage.updated_at = now;
            assigned.push(stage);
        }
        let count = assigned.len();
        self.storage.commit(move |tx| {
            for stage in &assigned {
                FilmRepository.update_stage(tx, stage)?;
            }
            Ok(())
        })?;
        Ok(count)
    }

    /// Append one agent draft to the story document. Existing beats (the
    /// operator's own writing) are preserved; the draft gets a deterministic
    /// id/version per stage key so a retry appends rather than overwrites.
    pub fn append_story_draft(
        &self,
        film_id: &str,
        stage_key: &str,
        text: &str,
    ) -> Result<StoryDocView, FilmError> {
        let mut doc = self.story(film_id)?;
        let prefix = format!("beat-{stage_key}-");
        let version = doc
            .beats
            .iter()
            .filter(|beat| beat.id.starts_with(&prefix))
            .count() as u32
            + 1;
        doc.beats.push(StoryBeatView {
            id: format!("{prefix}{version}"),
            at: self.clock.now().unix_millis(),
            title: format!("[{stage_key}] agent draft v{version}"),
            text: text.to_string(),
            state: "draft".to_string(),
        });
        self.save_story(film_id, doc)
    }

    /// Append one agent draft to the script document. Existing scenes are
    /// preserved; the draft scene carries the agent text as its description
    /// and no fabricated lines.
    pub fn append_script_draft(
        &self,
        film_id: &str,
        stage_key: &str,
        text: &str,
    ) -> Result<ScriptDocView, FilmError> {
        let mut doc = self.script(film_id)?;
        let prefix = format!("scene-{stage_key}-");
        let version = doc
            .scenes
            .iter()
            .filter(|scene| scene.id.starts_with(&prefix))
            .count() as u32
            + 1;
        let now = self.clock.now().unix_millis();
        doc.scenes.push(ScriptSceneView {
            id: format!("{prefix}{version}"),
            heading: format!("[{stage_key}] agent draft v{version}"),
            description: text.to_string(),
            lines: Vec::new(),
            updated_at: now,
        });
        self.save_script(film_id, doc)
    }

    /// Persist a Director-instantiated worker on a stage (desktop/09). The
    /// on-demand assignment path: the Director resolves the stage's role from
    /// its registry and records the worker identity before advancing the stage,
    /// so the pipeline the operator reads back names the owner. A stage the
    /// plan (or the operator) already assigned is never passed here.
    pub fn assign_worker(
        &self,
        film_id: &str,
        stage_id: &str,
        worker_id: &str,
        label: &str,
    ) -> Result<(), FilmError> {
        self.mutate_stage(film_id, stage_id, |stage| {
            stage.agent_id = Some(worker_id.to_string());
            stage.agent_name = Some(label.to_string());
        })
    }

    /// Persist a failed Director run: the stage is `FAILED` and the error is
    /// booked as one more retry. The failure stays on the stage (never a wire
    /// error), so the operator sees exactly what the agent left behind.
    pub fn mark_stage_failed(&self, film_id: &str, stage_id: &str) -> Result<(), FilmError> {
        self.mutate_stage(film_id, stage_id, |stage| {
            stage.state = "FAILED".to_string();
            stage.retry_count += 1;
        })
    }

    /// Re-open a stage for another run (after `request_revision`): the state
    /// machine is back at `RUNNING` and the next successful run appends a new
    /// document version.
    pub fn reopen_stage(&self, film_id: &str, stage_id: &str) -> Result<(), FilmError> {
        self.mutate_stage(film_id, stage_id, |stage| {
            stage.state = "RUNNING".to_string();
        })
    }

    fn mutate_stage(
        &self,
        film_id: &str,
        stage_id: &str,
        mutate: impl FnOnce(&mut super::repository::StageRow),
    ) -> Result<(), FilmError> {
        let film = film_id.to_string();
        let mut stages = self
            .storage
            .read(move |conn| FilmRepository.list_stages(conn, &film))?;
        let Some(stage) = stages.iter_mut().find(|stage| stage.stage_id == stage_id) else {
            return Err(FilmError::StageNotFound {
                film_id: film_id.to_string(),
                stage_id: stage_id.to_string(),
            });
        };
        mutate(stage);
        stage.updated_at = self.clock.now();
        let stage = stage.clone();
        self.storage
            .commit(move |tx| FilmRepository.update_stage(tx, &stage))?;
        Ok(())
    }
}
