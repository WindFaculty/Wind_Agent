//! Turn context assembly: load the turn and session, replay prior history and
//! build the model-facing context for one model step.

use crate::domain::turn_state::TurnSnapshot;
use crate::error::AgentError;
use crate::facade::AgentRuntime;
use crate::ports::context_port::{
    BuiltContextView, ContextAgentState, ContextHistoryMessage, ContextLimitsView, ContextRequest,
    ContextStepState, ContextTask, ContextWorkingSet,
};
use crate::ports::model_port::ResolvedModelInfo;
use crate::ports::session_reader::{SessionRunState, SessionSnapshot};
use crate::ports::turn_repository::TurnMessage;
use wind_kernel::{CorrelationId, ErrorCode, RuntimeError, SessionId, TurnId};
use wind_model::domain::{ChatRole, ContentBlock};

/// A runnable turn plus the context built for its next model step.
pub(crate) struct TurnStepContext {
    pub(crate) turn: TurnSnapshot,
    pub(crate) built: BuiltContextView,
    pub(crate) resolved: ResolvedModelInfo,
}

impl AgentRuntime {
    pub(crate) fn prepare_turn_step(
        &self,
        turn_id: &TurnId,
        coding_step: bool,
        correlation_id: &CorrelationId,
        step: &ContextStepState,
    ) -> Result<TurnStepContext, AgentError> {
        let turn = self.load_turn(turn_id)?;
        turn.ensure_runnable(turn_id)?;
        let session = self.load_session(&turn.session_id)?;
        if session.state != SessionRunState::Active {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: format!("session {}", session.state),
            });
        }

        // Context: product/workspace instructions, prior history, input.
        let messages = self.repository.turn_messages(turn_id)?;
        let current_text = messages
            .iter()
            .find(|message| message.role == "user")
            .and_then(first_text_block)
            .ok_or_else(|| {
                RuntimeError::new(
                    ErrorCode::NotFound,
                    "turn is missing its user message",
                    correlation_id.as_str(),
                )
            })?;
        let mut history = self.history_excluding(&turn.session_id, turn_id)?;
        if coding_step {
            // Within a coding turn the assistant tool-call message and the
            // tool results produced by earlier iterations are part of the
            // conversation the model must see.
            for row in &messages {
                if row.ordinal == 0 || row.role == "system" {
                    continue;
                }
                let blocks: Vec<ContentBlock> = parse_blocks(&row.blocks_json)?;
                let role = parse_role(&row.role)?;
                history.push(ContextHistoryMessage { role, blocks });
            }
        }
        // P16.5: the turn is the task scope of a coding step. The task is
        // runtime-owned: a caller-supplied working set is re-scoped to it so a
        // working set can never cross tasks (P16.4).
        let task = coding_step.then(|| ContextTask {
            id: turn_id.as_str().to_string(),
            description: current_text.clone(),
        });
        let (working_set, agent_state) = match &task {
            Some(task) => {
                let mut working_set = step.working_set.clone();
                working_set.task = Some(task.clone());
                // P21.1: the loop owns the dynamic phase (P18.7); a caller
                // that does not supply one keeps the pre-P21 behavior.
                (
                    working_set,
                    step.phase.unwrap_or(ContextAgentState::Implement),
                )
            }
            // A task-less direct turn carries no working set.
            None => (ContextWorkingSet::default(), ContextAgentState::Understand),
        };
        let resolved = self.model.resolve(&self.config.model_id)?;
        let built = self.context.build(ContextRequest {
            task,
            agent_state,
            product_instruction: self.config.product_instruction.clone(),
            workspace_instruction: self.config.workspace_instruction.clone(),
            history,
            working_set,
            evidence: step.evidence.clone(),
            current_input: current_text,
            limits: ContextLimitsView {
                context_limit: resolved.context_limit,
                reserved_output_tokens: self.config.reserved_output_tokens,
                safety_reserve_tokens: self.config.safety_reserve_tokens,
                max_input_tokens: self.config.max_input_tokens,
            },
            strategy: self.config.context_strategy,
        })?;
        Ok(TurnStepContext {
            turn,
            built,
            resolved,
        })
    }

    pub(crate) fn load_turn(&self, turn_id: &TurnId) -> Result<TurnSnapshot, AgentError> {
        let row = self.repository.turn(turn_id)?;
        row.ok_or_else(|| {
            RuntimeError::new(
                ErrorCode::NotFound,
                format!("entity not found: turn {turn_id}"),
                "corr_agent",
            )
            .into()
        })
    }

    /// P21.2: the task text of a turn (its first user message). The mutation
    /// gate plans against exactly the task the turn was opened with.
    pub(crate) fn turn_task_text(&self, turn_id: &TurnId) -> Result<String, AgentError> {
        let messages = self.repository.turn_messages(turn_id)?;
        messages
            .iter()
            .find(|message| message.role == "user")
            .and_then(first_text_block)
            .ok_or_else(|| {
                RuntimeError::new(
                    ErrorCode::NotFound,
                    "turn is missing its user message",
                    "corr_agent",
                )
                .into()
            })
    }

    pub(crate) fn load_session(
        &self,
        session_id: &SessionId,
    ) -> Result<SessionSnapshot, AgentError> {
        let row = self.sessions.session(session_id)?;
        row.ok_or_else(|| {
            RuntimeError::new(
                ErrorCode::NotFound,
                format!("entity not found: session {session_id}"),
                "corr_agent",
            )
            .into()
        })
    }

    pub(crate) fn history_excluding(
        &self,
        session_id: &SessionId,
        current_turn: &TurnId,
    ) -> Result<Vec<ContextHistoryMessage>, AgentError> {
        let rows = self.repository.session_messages(session_id, 500)?;
        let mut history = Vec::new();
        for row in rows {
            if &row.turn_id == current_turn {
                continue;
            }
            if row.role == "system" {
                continue;
            }
            let blocks = parse_blocks(&row.blocks_json)?;
            let role = parse_role(&row.role)?;
            history.push(ContextHistoryMessage { role, blocks });
        }
        Ok(history)
    }
}

fn parse_blocks(blocks_json: &str) -> Result<Vec<ContentBlock>, AgentError> {
    serde_json::from_str(blocks_json).map_err(|error| {
        RuntimeError::new(
            ErrorCode::StorageError,
            format!("database integrity check failed: turn message blocks: {error}"),
            "corr_agent",
        )
        .into()
    })
}

fn parse_role(role: &str) -> Result<ChatRole, AgentError> {
    match role {
        "user" => Ok(ChatRole::User),
        "assistant" => Ok(ChatRole::Assistant),
        "tool" => Ok(ChatRole::Tool),
        other => Err(RuntimeError::new(
            ErrorCode::StorageError,
            format!("database integrity check failed: unknown turn message role {other:?}"),
            "corr_agent",
        )
        .into()),
    }
}

fn first_text_block(message: &TurnMessage) -> Option<String> {
    let blocks: Vec<ContentBlock> = serde_json::from_str(&message.blocks_json).ok()?;
    blocks.into_iter().find_map(|block| match block {
        ContentBlock::Text { text } => Some(text),
        _ => None,
    })
}
