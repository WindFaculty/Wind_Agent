//! `FilmDirector`: the production orchestrator over the persisted pipeline
//! (desktop/08-film-director).
//!
//! The Director owns the *work*, not the rows: `desktop/03-film-core` already
//! persists the mutable stage list and every one of the seven pipeline
//! operations. This service decides when a stage's work runs, runs it through
//! the existing agent runtime (`AgentFacade::chat`) and writes the result back:
//!
//! ```text
//! film_pipeline_update ──▶ FilmDirector::apply ──▶ FilmStudio::update_pipeline
//!                                        │
//!                          story/script stage enters RUNNING
//!                                        ▼
//!                          AgentFacade::chat (one turn, real session)
//!                                        │
//!                    success ──▶ append draft to film_documents
//!                    failure ──▶ stage FAILED + retry_count += 1
//! ```
//!
//! Only story and script have a real producer today; every other stage stays a
//! pure state-machine transition (no fabricated output). The Director never
//! renders: `shooting`/`edit` keep saying "unavailable".

use std::path::PathBuf;
use std::sync::Arc;

use wind_adapters::film::{
    roles, FilmError, FilmProjectView, FilmStudio, PipelineOperation, PipelineStageView, StageWork,
};
use wind_agent::{ConsumeOutcome, ModelStreamConsumer, TurnOutcome};
use wind_kernel::SessionId;
use wind_model::domain::{CancelToken, ModelStreamEvent, ProviderError};
use wind_session::SessionState;

use crate::WindRuntime;

/// The Director service: one per live runtime, sharing the runtime's agent
/// facade and the film studio's storage.
pub struct FilmDirector {
    runtime: Arc<WindRuntime>,
    studio: Arc<FilmStudio>,
    workspace_root: PathBuf,
}

impl FilmDirector {
    pub fn new(
        runtime: Arc<WindRuntime>,
        studio: Arc<FilmStudio>,
        workspace_root: PathBuf,
    ) -> Self {
        Self {
            runtime,
            studio,
            workspace_root,
        }
    }

    /// Build the production plan: persist the canon default crew on every
    /// stage that has none. Called when a project is created; stages the
    /// operator has already assigned are never touched.
    pub fn plan_project(&self, film_id: &str) -> Result<(), FilmError> {
        self.studio.assign_default_agents(film_id)?;
        Ok(())
    }

    /// Apply one Director operation. Pipeline semantics (state machine,
    /// ordering, artifacts) stay in `FilmStudio`; this method adds the agent
    /// work and persists its outcome.
    pub fn apply(
        &self,
        film_id: &str,
        operation: PipelineOperation,
        key: Option<&str>,
    ) -> Result<Vec<PipelineStageView>, FilmError> {
        let before = self.studio.pipeline(film_id)?;
        let (stage_id, revision_note) = match &operation {
            PipelineOperation::Advance { stage_id } => {
                let previous = state_of(&before, film_id, stage_id)?;
                if previous == "READY" || previous == "FAILED" {
                    (Some(stage_id.clone()), None)
                } else {
                    (None, None)
                }
            }
            PipelineOperation::Retry { stage_id } => (Some(stage_id.clone()), None),
            PipelineOperation::RequestRevision { stage_id, note } => {
                (Some(stage_id.clone()), Some(note.clone()))
            }
            _ => (None, None),
        };
        let stage = match &stage_id {
            Some(stage_id) => Some(stage_of(&before, film_id, stage_id)?),
            None => None,
        };
        let work = stage
            .as_ref()
            .filter(|stage| stage.agent_id.is_some())
            .and_then(|stage| roles::stage_work(&stage.key));

        let after = self.studio.update_pipeline(film_id, operation)?;

        let Some(work) = work else {
            return Ok(after);
        };
        let stage = stage_of(&after, film_id, &stage_id.expect("work requires a stage"))?;

        // `request_revision` re-opens the stage so the next run is a real
        // revision attempt, not a REVIEW -> DONE approval of stale work.
        if revision_note.is_some() {
            self.studio.reopen_stage(film_id, &stage.id)?;
        }

        let text = match self.run_agent_turn(film_id, &stage, revision_note.as_deref(), key) {
            Ok(text) => text,
            Err(_reason) => {
                // The failure is persisted on the stage, never swallowed: the
                // renderer sees FAILED + the next retryCount.
                self.studio.mark_stage_failed(film_id, &stage.id)?;
                return self.studio.pipeline(film_id);
            }
        };
        let persisted = match work {
            StageWork::Story => self
                .studio
                .append_story_draft(film_id, &stage.key, &text)
                .map(|_| ()),
            StageWork::Script => self
                .studio
                .append_script_draft(film_id, &stage.key, &text)
                .map(|_| ()),
        };
        // A storage failure while persisting the draft is a real storage error,
        // not an agent failure: it propagates instead of being booked FAILED.
        persisted?;
        self.studio.pipeline(film_id)
    }

    /// Run one agent turn for a stage and return its text.
    ///
    /// The session is shared per film (`director-session:<film_id>`, an
    /// idempotent create), so every stage turn belongs to the production
    /// session the operator sees. A provider/agent failure is returned as a
    /// short reason and never retried here.
    fn run_agent_turn(
        &self,
        film_id: &str,
        stage: &PipelineStageView,
        revision_note: Option<&str>,
        key: Option<&str>,
    ) -> Result<String, String> {
        let session_key = format!("director-session:{film_id}");
        let receipt = self
            .runtime
            .sessions
            .create_for_workspace(&self.workspace_root, "new", Some(&session_key))
            .map_err(|error| format!("director session could not be created: {error}"))?;
        let raw = receipt
            .result
            .as_ref()
            .and_then(|value| value.get("session_id"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| "director session receipt has no session_id".to_string())?;
        let session_id = SessionId::new(raw).map_err(|error| error.to_string())?;
        let view = self
            .runtime
            .sessions
            .show(&session_id)
            .map_err(|error| format!("director session could not be read: {error}"))?;
        if view.state == SessionState::Created {
            let start_key = key.map(|key| format!("{key}#session-start"));
            self.runtime
                .sessions
                .start(&session_id, start_key.as_deref())
                .map_err(|error| format!("director session could not start: {error}"))?;
        }

        let film = self
            .studio
            .project(film_id)
            .map_err(|error| format!("film could not be read for the prompt: {error}"))?;
        let prompt = stage_prompt(&film, stage, revision_note);
        let turn_key = key.map(|key| format!("{key}#turn"));
        let mut consumer = AgentText::default();
        let outcome = self
            .runtime
            .agents
            .chat(
                &session_id,
                &prompt,
                turn_key.as_deref(),
                &mut consumer,
                &CancelToken::new(),
            )
            .map_err(|error| format!("agent turn failed: {error}"))?;
        match &outcome.report.outcome {
            TurnOutcome::Completed { .. } => {
                let text = consumer.text.trim().to_string();
                if text.is_empty() {
                    Err("agent turn completed without producing any text".to_string())
                } else {
                    Ok(text)
                }
            }
            other => Err(format!(
                "agent turn did not complete: {}",
                turn_outcome_label(other)
            )),
        }
    }
}

/// A stage-specific instruction for the assigned agent.
fn stage_prompt(
    film: &FilmProjectView,
    stage: &PipelineStageView,
    revision_note: Option<&str>,
) -> String {
    let role = stage.agent_name.as_deref().unwrap_or("production agent");
    let mut prompt = format!(
        "You are the {role} on the film production \"{}\".",
        film.summary.title
    );
    if let Some(episode) = &film.summary.episode {
        prompt.push_str(&format!(" Episode: {episode}."));
    }
    prompt.push_str(&format!(
        "\nProduction stage: {} ({}).\n",
        stage.label, stage.key
    ));
    match roles::stage_work(&stage.key) {
        Some(StageWork::Story) => prompt.push_str(
            "Write the story draft: a logline, a synopsis and the key beats in production order.",
        ),
        Some(StageWork::Script) => prompt.push_str(
            "Write the script draft: scenes with headings, action and dialogue in production order.",
        ),
        None => prompt.push_str("Produce the stage draft."),
    }
    if let Some(note) = revision_note {
        prompt.push_str(&format!(
            "\nThe Director reviewed the previous draft and requested a revision: {note}"
        ));
    }
    prompt.push_str("\nReply with the draft text only, no preamble.");
    prompt
}

fn stage_of<'a>(
    stages: &'a [PipelineStageView],
    film_id: &str,
    stage_id: &str,
) -> Result<&'a PipelineStageView, FilmError> {
    stages
        .iter()
        .find(|stage| stage.id == stage_id)
        .ok_or_else(|| FilmError::StageNotFound {
            film_id: film_id.to_string(),
            stage_id: stage_id.to_string(),
        })
}

fn state_of(
    stages: &[PipelineStageView],
    film_id: &str,
    stage_id: &str,
) -> Result<String, FilmError> {
    Ok(stage_of(stages, film_id, stage_id)?.state.clone())
}

fn turn_outcome_label(outcome: &TurnOutcome) -> String {
    match outcome {
        TurnOutcome::Completed { .. } => "COMPLETED".to_string(),
        TurnOutcome::Cancelled { .. } => "CANCELLED".to_string(),
        TurnOutcome::Failed { error_code, .. } => error_code.clone(),
        TurnOutcome::Aborted { .. } => "ABORTED".to_string(),
    }
}

/// Collector for the turn's text deltas; the draft is exactly what the model
/// streamed, never a summary the Director invented.
#[derive(Default)]
struct AgentText {
    text: String,
}

impl ModelStreamConsumer for AgentText {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        if let ModelStreamEvent::TextDelta { text } = event {
            self.text.push_str(text);
        }
        Ok(ConsumeOutcome::Continue)
    }
}
