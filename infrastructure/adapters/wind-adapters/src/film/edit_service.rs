//! DaVinci Edit-stage projection and submission lifecycle.

use std::sync::Arc;

use super::edit::{build_edit_submission, EditBackend, EditLane, EditProbe};
use super::edit_store::{EditJobRow, EditRepository};
use super::error::FilmError;
use super::render::RenderEngineProbe;
use super::repository::FilmRepository;
use super::studio::FilmStudio;
use super::views::{
    json, parse_json, EditView, RenderJobView, SubtitleTrackView, TimelineTrackView, TransitionView,
};

impl FilmStudio {
    /// Compose with a deterministic Edit backend for tests and alternate hosts.
    pub fn with_edit_backend(mut self, editor: Arc<dyn EditBackend>) -> Self {
        self.editor = editor;
        self
    }

    /// Clone the injected render probe so a composition can rebuild the facade
    /// while replacing its Edit backend.
    pub fn render_engine_probe(&self) -> Arc<dyn RenderEngineProbe> {
        Arc::clone(&self.render_engine)
    }

    /// Clone the injected Edit backend so a composition can rebuild the facade
    /// while replacing its render probe.
    pub fn edit_backend(&self) -> Arc<dyn EditBackend> {
        Arc::clone(&self.editor)
    }

    /// The Edit surface: durable rows plus the live lane probe.
    pub fn edit(&self, film_id: &str) -> Result<EditView, FilmError> {
        self.require_film(film_id)?;
        let probe = self.editor.probe();
        self.edit_view(film_id, &probe)
    }

    /// Submit the cut through the selected Resolve lane. A failed preferred
    /// lane falls back to the EDL handoff; no usable Resolve lane writes no job.
    pub fn submit(&self, film_id: &str) -> Result<EditView, FilmError> {
        let film = self.require_film(film_id)?;
        let probe = self.editor.probe();
        let Some(preferred) = probe.lane else {
            return Err(FilmError::Unavailable(
                probe.message.clone().unwrap_or_else(|| {
                    "no usable DaVinci Resolve lane on this machine".to_string()
                }),
            ));
        };

        let id = film_id.to_string();
        let (scenes, shots) = self.storage.read(move |conn| {
            Ok((
                FilmRepository.list_scenes(conn, &id)?,
                FilmRepository.list_shots(conn, &id, None)?,
            ))
        })?;
        let job_id = self.next_id("edit");
        let submission = build_edit_submission(film_id, &film.title, &job_id, &scenes, &shots)?;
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
                    self.storage
                        .commit(move |tx| EditRepository.insert_job(tx, &row))?;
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
        self.storage
            .commit(move |tx| EditRepository.insert_job(tx, &row))?;
        Err(error)
    }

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
                progress_pct: if job.state == "done" { 100 } else { 0 },
                output_location: job.output_location.clone(),
            }),
        })
    }
}
