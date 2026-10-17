//! Command handler for chat turns (G03).
//!
//! Extends the G02 session handler with `turn.submit` and `turn.cancel`.
//! Model execution itself happens *after* the command transaction (the command
//! only creates the durable turn + user message), so no SQLite transaction is
//! ever held during a model stream.

use crate::composition::session_commands::SessionCommandHandler;
use serde_json::{json, Value};
use std::sync::Arc;
use wind_adapters::agent::caller_tx::StorageTurnTx;
use wind_adapters::agent::events::to_event_pointer;
use wind_adapters::messaging::{CommandHandler, CommandOutcome, CommandScope, EventStore};
use wind_adapters::persistence::{
    ControlExecutionInsert, ControlExecutionRepository, SessionRepository, TurnRepository,
};
use wind_agent::{AgentError, AgentRuntime, TurnInput, TurnState};
use wind_kernel::{ErrorCode, RuntimeError, SessionId, TurnId};
use wind_platform::database::{Storage, WriteTx};
use wind_protocol::{CommandEnvelope, CommandKind, EventCursor};
use wind_session::domain::rows::SessionRow;

pub struct ChatCommandHandler {
    sessions: SessionCommandHandler,
    agent: Arc<AgentRuntime>,
    events: EventStore,
    storage: Arc<Storage>,
}

impl ChatCommandHandler {
    pub fn new(
        sessions: SessionCommandHandler,
        agent: Arc<AgentRuntime>,
        events: EventStore,
        storage: Arc<Storage>,
    ) -> Self {
        Self {
            sessions,
            agent,
            events,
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
    ) -> Result<SessionRow, RuntimeError> {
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
        let message = error.to_string();
        match error {
            AgentError::Runtime(runtime) => runtime,
            AgentError::Domain(domain) => domain.to_runtime(correlation),
            AgentError::TurnNotRunnable { .. } => {
                RuntimeError::new(ErrorCode::InvalidTransition, message, correlation)
            }
            // P01: a turn already owned by another runner is a state conflict,
            // not a failure of this request: the caller may retry once that
            // runner finishes or its turn is resumed.
            AgentError::TurnLeased { .. } => {
                RuntimeError::new(ErrorCode::InvalidTransition, message, correlation)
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
                if row.state != wind_session::SessionState::Active {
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
        tx: &WriteTx<'_>,
        envelope: &CommandEnvelope,
    ) -> Result<CommandOutcome, RuntimeError> {
        match envelope.kind {
            CommandKind::TurnSubmit => {
                let session_id = Self::payload_session_id(envelope)?;
                let input = Self::payload_turn_input(envelope)?;
                let mut port = StorageTurnTx::new(tx, self.events.clone());
                let creation = self
                    .agent
                    .create_turn(&mut port, &session_id, &input, &envelope.correlation_id)
                    .map_err(|error| Self::map_agent_error(error, envelope))?;
                // FX01 durable acceptance: a control coding submission embeds
                // its queue record in turn.submit.  Both rows therefore commit
                // with command idempotency in one SQLite transaction, before a
                // worker is allowed to execute any model/tool effect.
                let execution_operation_id = if let Some(execution) = envelope
                    .payload
                    .get("control_execution")
                    .and_then(Value::as_object)
                {
                    let operation_id = execution
                        .get("operation_id")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            Self::error(
                                ErrorCode::InvalidCommand,
                                "control_execution.operation_id must be a string",
                                envelope,
                            )
                        })?;
                    let payload_hash = execution
                        .get("payload_hash")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            Self::error(
                                ErrorCode::InvalidCommand,
                                "control_execution.payload_hash must be a string",
                                envelope,
                            )
                        })?;
                    let workspace_root = execution
                        .get("workspace_root")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            Self::error(
                                ErrorCode::InvalidCommand,
                                "control_execution.workspace_root must be a string",
                                envelope,
                            )
                        })?;
                    let verify_json = execution.get("verify").map(Value::to_string);
                    ControlExecutionRepository
                        .insert(
                            tx,
                            &ControlExecutionInsert {
                                operation_id: operation_id.to_string(),
                                scope: envelope.principal.principal_id.as_str().to_string(),
                                idempotency_key: envelope.idempotency_key.as_str().to_string(),
                                payload_hash: payload_hash.to_string(),
                                session_id: session_id.as_str().to_string(),
                                turn_id: creation.turn_id.as_str().to_string(),
                                workspace_root: workspace_root.to_string(),
                                goal: input.text.clone(),
                                verify_json,
                            },
                        )
                        .map_err(|error| {
                            Self::error(
                                ErrorCode::Internal,
                                format!("durable execution acceptance failed: {error}"),
                                envelope,
                            )
                        })?;
                    Some(operation_id.to_string())
                } else {
                    None
                };
                let event = to_event_pointer(&creation.event);
                let mut result = json!({
                    "session_id": session_id.as_str(),
                    "turn_id": creation.turn_id.as_str(),
                    "ordinal": creation.ordinal,
                    "message_id": creation.message_id,
                    "state": TurnState::Created.as_str(),
                });
                if let Some(operation_id) = execution_operation_id {
                    result["operation_id"] = json!(operation_id);
                    result["execution_state"] = json!("QUEUED");
                }
                Ok(CommandOutcome {
                    result,
                    committed_version: 0,
                    event_cursor: Some(EventCursor {
                        session_id: session_id.clone(),
                        sequence: event.sequence,
                    }),
                    events: vec![event],
                })
            }
            CommandKind::TurnCancel => {
                let turn_id = Self::payload_turn_id(envelope)?;
                let reason = envelope
                    .payload
                    .get("reason")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let mut port = StorageTurnTx::new(tx, self.events.clone());
                let cancellation = self
                    .agent
                    .cancel_turn_in_tx(
                        &mut port,
                        &turn_id,
                        reason.as_deref(),
                        &envelope.correlation_id,
                    )
                    .map_err(|error| Self::map_agent_error(error, envelope))?;
                let events: Vec<_> = cancellation.events.iter().map(to_event_pointer).collect();
                let cursor = events.last().map(|pointer| EventCursor {
                    session_id: pointer.session_id.clone(),
                    sequence: pointer.sequence,
                });
                let result = json!({
                    "turn_id": cancellation.turn_id.as_str(),
                    // P2.1a: the command records a *request*. The turn keeps
                    // its own non-terminal state and its own runner writes the
                    // terminal state, so reporting `CANCELLED` here would
                    // claim a decision this command did not make.
                    "cancel_requested": true,
                    "cancelled_requests": cancellation.cancelled_requests,
                });
                Ok(CommandOutcome {
                    result,
                    committed_version: 0,
                    event_cursor: cursor,
                    events,
                })
            }
            _ => self.sessions.handle(tx, envelope),
        }
    }
}
