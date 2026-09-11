//! Command handler for chat turns (G03).
//!
//! Extends the G02 session handler with `turn.submit` and `turn.cancel`.
//! Model execution itself happens *after* the command transaction (the command
//! only creates the durable turn + user message), so no SQLite transaction is
//! ever held during a model stream.

use crate::command_handler::SessionCommandHandler;
use serde_json::{json, Value};
use std::sync::Arc;
use wind_agent_runtime::{AgentError, AgentRuntime, TurnInput};
use wind_command_runtime::{CommandHandler, CommandOutcome, CommandScope};
use wind_contracts::{CommandEnvelope, CommandKind, EventCursor};
use wind_domain::{ErrorCode, RuntimeError, SessionId, TurnId, TurnState};
use wind_storage::{SessionRepository, Storage, TurnRepository};

pub struct ChatCommandHandler {
    sessions: SessionCommandHandler,
    agent: Arc<AgentRuntime>,
    storage: Arc<Storage>,
}

impl ChatCommandHandler {
    pub fn new(
        sessions: SessionCommandHandler,
        agent: Arc<AgentRuntime>,
        storage: Arc<Storage>,
    ) -> Self {
        Self {
            sessions,
            agent,
            storage,
        }
    }

    fn error(
        code: ErrorCode,
        message: impl Into<String>,
        envelope: &CommandEnvelope,
    ) -> RuntimeError {
        RuntimeError::new(code, message, envelope.correlation_id.as_str())
    }

    fn payload_str<'a>(
        envelope: &'a CommandEnvelope,
        field: &str,
    ) -> Result<&'a str, RuntimeError> {
        envelope
            .payload
            .get(field)
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                Self::error(
                    ErrorCode::InvalidCommand,
                    format!("payload field {field} must be a string"),
                    envelope,
                )
            })
    }

    fn payload_turn_id(envelope: &CommandEnvelope) -> Result<TurnId, RuntimeError> {
        let raw = Self::payload_str(envelope, "turn_id")?;
        TurnId::new(raw).map_err(|error| {
            Self::error(
                ErrorCode::InvalidCommand,
                format!("invalid turn_id: {error}"),
                envelope,
            )
        })
    }

    fn payload_session_id(envelope: &CommandEnvelope) -> Result<SessionId, RuntimeError> {
        let raw = Self::payload_str(envelope, "session_id")?;
        SessionId::new(raw).map_err(|error| {
            Self::error(
                ErrorCode::InvalidCommand,
                format!("invalid session_id: {error}"),
                envelope,
            )
        })
    }

    fn payload_turn_input(envelope: &CommandEnvelope) -> Result<TurnInput, RuntimeError> {
        let input = envelope
            .payload
            .get("input")
            .and_then(|value| value.as_object())
            .ok_or_else(|| {
                Self::error(
                    ErrorCode::InvalidCommand,
                    "payload field input must be an object",
                    envelope,
                )
            })?;
        if let Some(kind) = input.get("kind").and_then(|value| value.as_str()) {
            if kind != "text" {
                return Err(Self::error(
                    ErrorCode::InvalidCommand,
                    format!("turn input kind {kind:?} is not supported at G03"),
                    envelope,
                ));
            }
        }
        let text = input
            .get("text")
            .and_then(|value| value.as_str())
            .ok_or_else(|| {
                Self::error(
                    ErrorCode::InvalidCommand,
                    "turn input must contain a text field",
                    envelope,
                )
            })?;
        Ok(TurnInput {
            text: text.to_string(),
        })
    }

    fn load_session(
        &self,
        envelope: &CommandEnvelope,
        session_id: &SessionId,
    ) -> Result<wind_storage::SessionRow, RuntimeError> {
        let session = session_id.clone();
        let row = self
            .storage
            .read(move |conn| SessionRepository.get(conn, &session))
            .map_err(|error| error.to_runtime(envelope.correlation_id.as_str()))?;
        let row = row.ok_or_else(|| {
            Self::error(
                ErrorCode::NotFound,
                format!("session {session_id} was not found"),
                envelope,
            )
        })?;
        if row.principal_id != envelope.principal.principal_id {
            return Err(Self::error(
                ErrorCode::NotFound,
                format!("session {session_id} was not found for this principal"),
                envelope,
            ));
        }
        Ok(row)
    }

    fn map_agent_error(error: AgentError, envelope: &CommandEnvelope) -> RuntimeError {
        let correlation = envelope.correlation_id.as_str();
        match error {
            AgentError::Runtime(runtime) => runtime,
            AgentError::Storage(storage) => storage.to_runtime(correlation),
            AgentError::Event(event) => {
                RuntimeError::new(ErrorCode::StorageError, event.to_string(), correlation)
            }
            AgentError::Context(context) => {
                RuntimeError::new(ErrorCode::InvalidCommand, context.to_string(), correlation)
            }
            AgentError::Instruction(instruction) => RuntimeError::new(
                ErrorCode::InvalidCommand,
                instruction.to_string(),
                correlation,
            ),
            AgentError::Gateway(gateway) => gateway.to_runtime_error(correlation),
            AgentError::Domain(domain) => domain.to_runtime(correlation),
            AgentError::TurnNotRunnable { .. } => {
                RuntimeError::new(ErrorCode::InvalidTransition, error.to_string(), correlation)
            }
        }
    }
}

impl CommandHandler for ChatCommandHandler {
    fn authorize(&self, envelope: &CommandEnvelope) -> Result<CommandScope, RuntimeError> {
        match envelope.kind {
            CommandKind::TurnSubmit => {
                let session_id = Self::payload_session_id(envelope)?;
                let row = self.load_session(envelope, &session_id)?;
                if row.state != wind_domain::SessionState::Active {
                    return Err(Self::error(
                        ErrorCode::InvalidTransition,
                        format!(
                            "session {session_id} is {}; turns require ACTIVE",
                            row.state
                        ),
                        envelope,
                    ));
                }
                Ok(CommandScope {
                    principal_id: envelope.principal.principal_id.clone(),
                    workspace_id: row.workspace_id,
                    command_kind: envelope.kind,
                })
            }
            CommandKind::TurnCancel => {
                let turn_id = Self::payload_turn_id(envelope)?;
                let turn = turn_id.clone();
                let row = self
                    .storage
                    .read(move |conn| TurnRepository.get(conn, &turn))
                    .map_err(|error| error.to_runtime(envelope.correlation_id.as_str()))?
                    .ok_or_else(|| {
                        Self::error(
                            ErrorCode::NotFound,
                            format!("turn {turn_id} was not found"),
                            envelope,
                        )
                    })?;
                let session = self.load_session(envelope, &row.session_id)?;
                Ok(CommandScope {
                    principal_id: envelope.principal.principal_id.clone(),
                    workspace_id: session.workspace_id,
                    command_kind: envelope.kind,
                })
            }
            _ => self.sessions.authorize(envelope),
        }
    }

    fn handle(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        envelope: &CommandEnvelope,
    ) -> Result<CommandOutcome, RuntimeError> {
        match envelope.kind {
            CommandKind::TurnSubmit => {
                let session_id = Self::payload_session_id(envelope)?;
                let input = Self::payload_turn_input(envelope)?;
                let creation = self
                    .agent
                    .create_turn(tx, &session_id, &input, &envelope.correlation_id)
                    .map_err(|error| Self::map_agent_error(error, envelope))?;
                let result = json!({
                    "session_id": session_id.as_str(),
                    "turn_id": creation.turn_id.as_str(),
                    "ordinal": creation.ordinal,
                    "message_id": creation.message_id,
                    "state": TurnState::Created.as_str(),
                });
                Ok(CommandOutcome {
                    result,
                    committed_version: 0,
                    event_cursor: Some(EventCursor {
                        session_id: session_id.clone(),
                        sequence: creation.event.sequence,
                    }),
                    events: vec![creation.event],
                })
            }
            CommandKind::TurnCancel => {
                let turn_id = Self::payload_turn_id(envelope)?;
                let reason = envelope
                    .payload
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let cancellation = self
                    .agent
                    .cancel_turn_in_tx(tx, &turn_id, reason.as_deref(), &envelope.correlation_id)
                    .map_err(|error| Self::map_agent_error(error, envelope))?;
                let cursor = cancellation.events.last().map(|pointer| EventCursor {
                    session_id: pointer.session_id.clone(),
                    sequence: pointer.sequence,
                });
                let result = json!({
                    "turn_id": cancellation.turn_id.as_str(),
                    "state": TurnState::Cancelled.as_str(),
                    "cancelled_requests": cancellation.cancelled_requests,
                });
                Ok(CommandOutcome {
                    result,
                    committed_version: 0,
                    event_cursor: cursor,
                    events: cancellation.events,
                })
            }
            _ => self.sessions.handle(tx, envelope),
        }
    }
}
