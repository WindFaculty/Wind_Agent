//! The agent facade: the `AgentRuntime` handle, its construction and the
//! durable turn/transcript operations the composition root calls.
//!
//! Execution, cancellation, termination, recovery and verification extend
//! this type with their own `impl` blocks. All persistence, model transport,
//! context assembly and event publication cross the crate through [`crate::ports`].
//!
//! ## This is HALF the contract with the composition root
//!
//! [`AgentRuntime`] holds five of the ten ports: `turn_repository`,
//! `session_reader`, the `EventPublisher` half of `dispatch`, `model_port` and
//! `context_port`. The other five — `ToolDispatch`, `VerifierPort`,
//! `WorkingSetStore`, `VerificationTargetPort` and `MutationGatePort` — are held
//! by [`crate::execution::execution_loop::CodingLoop`], not here. Nothing in
//! this file mentions them, and a reader who stops here will miss them.
//! [`crate::ports`] has the full two-column map.

use crate::cancellation::registry::ActiveTurn;
use crate::domain::agent::{AgentConfig, MAX_TURN_INPUT_BYTES};
use crate::domain::state::{TurnPhase, TurnState};
use crate::domain::turn::{message_id, TurnCreation, TurnInput};
use crate::error::AgentError;
use crate::events::{payload, EventSpec};
use crate::ports::context_port::ContextPort;
use crate::ports::event_publisher::EventPublisher;
use crate::ports::model_port::{ConsumeOutcome, ModelPort, ModelStreamConsumer};
use crate::ports::session_reader::{SessionReader, SessionRunState};
use crate::ports::turn_repository::{NewTurn, TurnMessage, TurnRepository, TurnTransaction};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use wind_kernel::{Clock, IdKind, IdSource};
use wind_kernel::{CorrelationId, ErrorCode, RuntimeError, SessionId, TurnId};
use wind_model::domain::{ContentBlock, ModelStreamEvent, ProviderError};

/// The direct-strategy agent runtime.
pub struct AgentRuntime {
    pub(crate) repository: Arc<dyn TurnRepository>,
    pub(crate) sessions: Arc<dyn SessionReader>,
    pub(crate) events: Arc<dyn EventPublisher>,
    pub(crate) model: Arc<dyn ModelPort>,
    pub(crate) context: Arc<dyn ContextPort>,
    pub(crate) ids: Arc<dyn IdSource>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) config: AgentConfig,
    pub(crate) cancellations: Mutex<BTreeMap<String, ActiveTurn>>,
}

/// Per-process runner sequence for [`AgentRuntime::new_runner_id`].
///
/// The pid alone is not enough: two runs of the same turn inside one process
/// (a control worker and a delegation worker, or two threads of one host) share
/// it, and a refused claim must be able to name a *different* owner.
static RUNNER_SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

impl AgentRuntime {
    /// Identity of one run of a turn, for the durable turn lease (P01).
    ///
    /// Opaque to storage: only equality matters. Two runs — in one process or
    /// in two — must never mint the same value, so the id carries the pid and a
    /// process-local sequence. A pid reused after a restart is harmless: the
    /// stale lease it collides with belongs to a dead runner, and taking the
    /// turn over is exactly what the new process is for.
    pub fn new_runner_id(&self) -> String {
        format!(
            "runner-{}-{}",
            std::process::id(),
            RUNNER_SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        )
    }
}

impl AgentRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        repository: Arc<dyn TurnRepository>,
        sessions: Arc<dyn SessionReader>,
        events: Arc<dyn EventPublisher>,
        model: Arc<dyn ModelPort>,
        context: Arc<dyn ContextPort>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        config: AgentConfig,
    ) -> Self {
        Self {
            repository,
            sessions,
            events,
            model,
            context,
            ids,
            clock,
            config,
            cancellations: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    /// Create a turn plus the user message inside the caller's transaction.
    pub fn create_turn(
        &self,
        tx: &mut dyn TurnTransaction,
        session_id: &SessionId,
        input: &TurnInput,
        correlation_id: &CorrelationId,
    ) -> Result<TurnCreation, AgentError> {
        if input.text.trim().is_empty() {
            return Err(RuntimeError::new(
                ErrorCode::InvalidCommand,
                "turn input must not be empty",
                correlation_id.as_str(),
            )
            .into());
        }
        if input.text.len() > MAX_TURN_INPUT_BYTES {
            return Err(RuntimeError::new(
                ErrorCode::InvalidCommand,
                format!("turn input exceeds {MAX_TURN_INPUT_BYTES} bytes"),
                correlation_id.as_str(),
            )
            .into());
        }
        let Some(session) = tx.session(session_id)? else {
            return Err(RuntimeError::new(
                ErrorCode::NotFound,
                format!("entity not found: session {session_id}"),
                correlation_id.as_str(),
            )
            .into());
        };
        if session.state != SessionRunState::Active {
            return Err(RuntimeError::new(
                ErrorCode::TurnAlreadyActive,
                format!(
                    "session {session_id} is {}; turns require ACTIVE",
                    session.state
                ),
                correlation_id.as_str(),
            )
            .into());
        }
        let ordinal = tx.max_turn_ordinal(session_id)? + 1;
        let now = self.clock.now();
        let turn_id = TurnId::new(self.ids.next_id(IdKind::Turn)).map_err(|error| {
            RuntimeError::new(
                ErrorCode::Internal,
                error.to_string(),
                correlation_id.as_str(),
            )
        })?;
        let message_id = message_id(&turn_id, 0);
        tx.insert_turn(NewTurn {
            turn_id: turn_id.clone(),
            session_id: session_id.clone(),
            ordinal,
            state: TurnState::Created,
            execution_phase: Some(TurnPhase::WaitingModel),
            revision: 0,
            created_at: now,
            updated_at: now,
        })?;
        tx.insert_message(TurnMessage {
            message_id: message_id.clone(),
            session_id: session_id.clone(),
            turn_id: turn_id.clone(),
            ordinal: 0,
            role: "user".to_string(),
            blocks_json: serde_json::to_string(&vec![ContentBlock::Text {
                text: input.text.clone(),
            }])
            .map_err(|error| {
                RuntimeError::new(
                    ErrorCode::Internal,
                    error.to_string(),
                    correlation_id.as_str(),
                )
            })?,
            partial: false,
            created_at: now,
        })?;
        tx.after_mutation_checkpoint();
        let event = tx.append_event(
            session_id,
            correlation_id,
            EventSpec::new(
                "turn.created",
                payload([
                    ("turn_id", json!(turn_id.as_str())),
                    ("ordinal", json!(ordinal)),
                    ("message_id", json!(message_id)),
                    ("strategy", json!(self.config.strategy.as_str())),
                    ("input_text", json!(input.text)),
                ]),
            ),
        )?;
        Ok(TurnCreation {
            turn_id,
            message_id,
            ordinal,
            event,
        })
    }

    /// Durable messages for a session (history replay).
    pub fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessage>, AgentError> {
        Ok(self.repository.session_messages(session_id, limit)?)
    }

    /// Read-only turn snapshot (state + execution phase) for callers that must
    /// decide whether a held turn can be resumed.
    pub fn turn_snapshot(
        &self,
        turn_id: &TurnId,
    ) -> Result<Option<crate::domain::turn_state::TurnSnapshot>, AgentError> {
        Ok(self.repository.turn(turn_id)?)
    }

    pub fn tool_calls_for_turn(
        &self,
        turn_id: &TurnId,
    ) -> Result<Vec<crate::ports::turn_repository::ModelToolCall>, AgentError> {
        Ok(self.repository.tool_calls_for_turn(turn_id)?)
    }

    /// Canonical tool calls persisted for one model request.
    pub fn tool_calls_for_request(
        &self,
        request_id: &str,
    ) -> Result<Vec<crate::ports::turn_repository::ModelToolCall>, AgentError> {
        Ok(self.repository.tool_calls_for_request(request_id)?)
    }

    /// Effective provider call id for a canonical call id in a turn, using the
    /// same fallback the provider wire format uses when the provider sent no id.
    pub fn provider_call_id_for(
        &self,
        turn_id: &TurnId,
        call_id: &str,
    ) -> Result<Option<String>, AgentError> {
        let rows = self.repository.tool_calls_for_turn(turn_id)?;
        Ok(rows
            .into_iter()
            .find(|row| row.call_id == call_id)
            .map(|row| {
                row.provider_call_id
                    .unwrap_or_else(|| format!("call_{}", row.tool_name))
            }))
    }

    /// Append a tool result message to the turn transcript. The model sees it
    /// on the next iteration; `tool_call_id` is the provider call id of the
    /// assistant tool call this result answers.
    pub fn append_tool_result_message(
        &self,
        turn_id: &TurnId,
        tool_call_id: &str,
        payload: serde_json::Value,
    ) -> Result<String, AgentError> {
        let turn = self.load_turn(turn_id)?;
        let ordinal = self.next_message_ordinal(turn_id)?;
        let message_id = self.message_id(turn_id, ordinal);
        let blocks_json = serde_json::to_string(&vec![ContentBlock::ToolResult {
            tool_call_id: tool_call_id.to_string(),
            content: payload.to_string(),
        }])
        .map_err(|error| RuntimeError::new(ErrorCode::Internal, error.to_string(), "corr_agent"))?;
        self.repository.insert_message(TurnMessage {
            message_id: message_id.clone(),
            session_id: turn.session_id,
            turn_id: turn_id.clone(),
            ordinal,
            role: "tool".to_string(),
            blocks_json,
            partial: false,
            created_at: self.clock.now(),
        })?;
        Ok(message_id)
    }

    /// Append an instruction message exactly once per turn. Used for trusted,
    /// runtime-owned instructions (for example the coding instruction) that
    /// must survive resume without being duplicated.
    pub fn ensure_instruction_message(
        &self,
        turn_id: &TurnId,
        role: &str,
        text: &str,
    ) -> Result<String, AgentError> {
        for row in self.repository.turn_messages(turn_id)? {
            if row.role != role {
                continue;
            }
            if let Ok(blocks) = serde_json::from_str::<Vec<ContentBlock>>(&row.blocks_json) {
                let present = blocks.iter().any(|block| {
                    matches!(block, ContentBlock::Text { text: existing } if existing == text)
                });
                if present {
                    return Ok(row.message_id);
                }
            }
        }
        self.append_instruction_message(turn_id, role, text)
    }

    /// Append a non-user instruction message (repair prompt) to the turn.
    pub fn append_instruction_message(
        &self,
        turn_id: &TurnId,
        role: &str,
        text: &str,
    ) -> Result<String, AgentError> {
        let turn = self.load_turn(turn_id)?;
        let ordinal = self.next_message_ordinal(turn_id)?;
        let message_id = self.message_id(turn_id, ordinal);
        let blocks_json = serde_json::to_string(&vec![ContentBlock::Text {
            text: text.to_string(),
        }])
        .map_err(|error| RuntimeError::new(ErrorCode::Internal, error.to_string(), "corr_agent"))?;
        self.repository.insert_message(TurnMessage {
            message_id: message_id.clone(),
            session_id: turn.session_id,
            turn_id: turn_id.clone(),
            ordinal,
            role: role.to_string(),
            blocks_json,
            partial: false,
            created_at: self.clock.now(),
        })?;
        Ok(message_id)
    }

    pub(crate) fn next_message_ordinal(&self, turn_id: &TurnId) -> Result<u64, AgentError> {
        let max = self.repository.max_message_ordinal(turn_id)?;
        Ok(max.map(|value| value + 1).unwrap_or(1))
    }

    fn message_id(&self, turn_id: &TurnId, ordinal: u64) -> String {
        message_id(turn_id, ordinal)
    }
}

/// A stream consumer that ignores every event and always wants the request to
/// continue.
///
/// Not test-only: `wind-runtime` constructs this in production where a caller
/// needs a `ModelStreamConsumer` but renders nothing. It lives here rather than
/// in its own module because it implements no part of the agent's behaviour —
/// only the port-side half of a stream — and putting it above the agent handle
/// keeps it from looking like a trailing detail of `AgentRuntime`.
pub struct NullConsumer;

impl ModelStreamConsumer for NullConsumer {
    fn on_event(&mut self, _event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        Ok(ConsumeOutcome::Continue)
    }
}
