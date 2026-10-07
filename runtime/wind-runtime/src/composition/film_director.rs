//! `FilmDirector`: the production orchestrator over the persisted pipeline
//! (desktop/08-film-director, desktop/09-film-subagents).
//!
//! The Director owns the *work*, not the rows: `desktop/03-film-core` already
//! persists the mutable stage list and every one of the seven pipeline
//! operations. This service decides when a stage's work runs, runs it through
//! the existing agent runtime (`AgentFacade::chat`) and writes the result back:
//!
//! ```text
//! film_pipeline_update ──▶ FilmDirector::apply ──▶ FilmStudio::update_pipeline
//!                                        │
//!                          stage has no worker ──▶ registry role assign_worker
//!                                        │
//!                          role can produce ──▶ AgentFacade::chat (worker session)
//!                                        │
//!                    success ──▶ append draft to film_documents
//!                    failure ──▶ stage FAILED + retry_count += 1
//! ```
//!
//! Only text roles with a document sink produce today (Writer: story/script);
//! every other stage stays a pure state-machine transition (no fabricated
//! output). The Director never renders: `shooting`/`edit` keep saying
//! "unavailable" and the registry names the branch that owns each engine.
//!
//! # Workers are real sessions, not bookkeeping
//!
//! Each role runs in its own runtime session (`film-worker:<film>:<role>`), so
//! the agent runtime's own session/turn records are where a film worker is
//! visible. There is no parallel worker table: `production_stages` persists who
//! owns a stage, and the runtime persists what the worker did.
//!
//! The WA04 delegation scheduler is deliberately not engaged for a stage turn:
//! its worker tree is fixed at `open` and it runs workers on background threads,
//! while `film_pipeline_update` is a synchronous control operation whose
//! response already carries the persisted result. A stage turn is one chat
//! turn; the agent runtime is the production path, and no second scheduler is
//! written.

use std::path::PathBuf;
use std::sync::Arc;

use wind_adapters::film::{
    roles, FilmAgentRole, FilmError, FilmProjectView, FilmRoleRegistry, FilmStudio,
    PipelineOperation, PipelineStageView, StageProduction, StageWork,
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
    /// The production role registry the Director instantiates workers from.
    roles: FilmRoleRegistry,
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
            roles: FilmRoleRegistry::canon(),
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
    /// ordering, artifacts) stay in `FilmStudio`; this method adds the worker
    /// work and persists its outcome.
    pub fn apply(
        &self,
        film_id: &str,
        operation: PipelineOperation,
        key: Option<&str>,
    ) -> Result<Vec<PipelineStageView>, FilmError> {
        let before = self.studio.pipeline(film_id)?;
        let (stage_id, revision_note, runs) = match &operation {
            PipelineOperation::Advance { stage_id } => {
                let previous = state_of(&before, film_id, stage_id)?;
                (
                    Some(stage_id.clone()),
                    None,
                    previous == "READY" || previous == "FAILED",
                )
            }
            PipelineOperation::Retry { stage_id } => (Some(stage_id.clone()), None, true),
            PipelineOperation::RequestRevision { stage_id, note } => {
                (Some(stage_id.clone()), Some(note.clone()), true)
            }
            _ => (None, None, false),
        };

        // On-demand worker instantiation (desktop/09): the Director touches a
        // stage only when an operation names it, so this is where an unassigned
        // stage gains the registry role that owns its key. Persisted before the
        // operation so the response already names the worker. Assigning a role
        // that cannot produce here is deliberate: the pipeline shows its owner
        // and its advance path stays honestly unavailable.
        if let Some(stage_id) = &stage_id {
            let stage = stage_of(&before, film_id, stage_id)?;
            if stage.agent_id.is_none() {
                if let Some(role) = self.roles.for_stage(&stage.key) {
                    self.studio
                        .assign_worker(film_id, stage_id, role.worker_id, role.label)?;
                }
            }
        }

        let after = self.studio.update_pipeline(film_id, operation)?;

        let Some(stage_id) = stage_id else {
            return Ok(after);
        };
        let stage = stage_of(&after, film_id, &stage_id)?;
        let production = self
            .roles
            .production_for(&stage.key, stage.agent_id.as_deref());
        let work = match production {
            StageProduction::Producible(work) if runs => work,
            // `Unavailable`: the role is assigned, the stage still walks 03's
            // state machine, and no agent turn runs (no fabricated output).
            // `Unassigned`: no registered role owns this stage.
            _ => return Ok(after),
        };
        let role = self.roles.role_for(&stage.key, stage.agent_id.as_deref());

        // `request_revision` re-opens the stage so the next run is a real
        // revision attempt, not a REVIEW -> DONE approval of stale work.
        if revision_note.is_some() {
            self.studio.reopen_stage(film_id, &stage.id)?;
        }

        let text = match self.run_agent_turn(film_id, stage, role, revision_note.as_deref(), key) {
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
    /// The session is per (film, role): a worker is a real runtime session, so
    /// the runtime's own session/turn records are its visibility surface and a
    /// second stage of the same role reuses it. The session create is
    /// idempotent on `film-worker:<film>:<role>`. A provider/agent failure is
    /// returned as a short reason and never retried here.
    fn run_agent_turn(
        &self,
        film_id: &str,
        stage: &PipelineStageView,
        role: Option<&FilmAgentRole>,
        revision_note: Option<&str>,
        key: Option<&str>,
    ) -> Result<String, String> {
        let role_key = role.map(|role| role.key).unwrap_or(stage.key.as_str());
        let session_key = format!("film-worker:{film_id}:{role_key}");
        let receipt = self
            .runtime
            .sessions
            .create_for_workspace(&self.workspace_root, "new", Some(&session_key))
            .map_err(|error| format!("worker session could not be created: {error}"))?;
        let raw = receipt
            .result
            .as_ref()
            .and_then(|value| value.get("session_id"))
            .and_then(|value| value.as_str())
            .ok_or_else(|| "worker session receipt has no session_id".to_string())?;
        let session_id = SessionId::new(raw).map_err(|error| error.to_string())?;
        let view = self
            .runtime
            .sessions
            .show(&session_id)
            .map_err(|error| format!("worker session could not be read: {error}"))?;
        if view.state == SessionState::Created {
            let start_key = key.map(|key| format!("{key}#session-start"));
            self.runtime
                .sessions
                .start(&session_id, start_key.as_deref())
                .map_err(|error| format!("worker session could not start: {error}"))?;
        }

        let film = self
            .studio
            .project(film_id)
            .map_err(|error| format!("film could not be read for the prompt: {error}"))?;
        let prompt = stage_prompt(&film, stage, role, revision_note);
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
    role: Option<&FilmAgentRole>,
    revision_note: Option<&str>,
) -> String {
    let role_label = role
        .map(|role| role.label)
        .or(stage.agent_name.as_deref())
        .unwrap_or("production agent");
    let mut prompt = format!(
        "You are the {role_label} on the film production \"{}\".",
        film.summary.title
    );
    if let Some(episode) = &film.summary.episode {
        prompt.push_str(&format!(" Episode: {episode}."));
    }
    prompt.push_str(&format!(
        "\nProduction stage: {} ({}).\n",
        stage.label, stage.key
    ));
    match role {
        Some(role) if !role.prompt.trim().is_empty() => prompt.push_str(role.prompt),
        // An operator-supplied agent this core cannot name still gets the sink's
        // shape instruction.
        _ => prompt.push_str(match roles::stage_work(&stage.key) {
            Some(StageWork::Story) => {
                "Write the story draft: a logline, a synopsis and the key beats in production order."
            }
            Some(StageWork::Script) => {
                "Write the script draft: scenes with headings, action and dialogue in production order."
            }
            None => "Produce the stage draft.",
        }),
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
