//! Direct-strategy agent runtime (G03-07).
//!
//! One turn executes exactly one logical model request:
//!
//! ```text
//! CREATED/WAITING_MODEL -> RUNNING/WAITING_MODEL -> COMPLETED | FAILED | CANCELLED
//! ```
//!
//! Persistence rules (G03 §49): short transactions only. TX1 persists the
//! request, a second short transaction marks it dispatched, the network call
//! happens outside any transaction, and TX2 persists the final result/usage.
//! A turn is `COMPLETED` only after the response is validated *and* persisted.

use crate::error::AgentError;
use crate::types::{
    AgentConfig, CompletionOutput, InterruptReport, TurnCancellation, TurnCreation, TurnInput,
    TurnOutcome, TurnRunReport, MAX_TURN_INPUT_BYTES,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use wind_context_core::{build_context, ContextBuildRequest, ContextLimits, HistoryMessage};
use wind_contracts::dto::{ChatRole, ContentBlock};
use wind_contracts::model::{
    CancelToken, GenerationOptions, ModelCapability, ModelRequest, ModelResponse, ModelStreamEvent,
    ProviderError, ProviderErrorKind, TokenBudget, Usage,
};
use wind_contracts::{Clock, IdKind, IdSource};
use wind_domain::{CorrelationId, SessionId, SessionState, TurnId, TurnPhase, TurnState};
use wind_event_runtime::{EventBus, EventStore};
use wind_instruction_runtime::{InstructionScope, InstructionSet};
use wind_model_catalog::StaticModelCatalog;
use wind_model_gateway::{ConsumeOutcome, GatewayConsumer, GatewayError, ModelGatewayService};
use wind_storage::{
    ModelRequestRepository, ModelRequestRow, ModelToolCallRepository, ModelToolCallRow,
    ModelUsageRepository, ModelUsageRow, SessionRepository, Storage, StorageError,
    TurnMessageRepository, TurnMessageRow, TurnRepository,
};

macro_rules! draft_event {
    ($events:expr, $kind:expr, $session:expr, $correlation:expr, $payload:expr $(,)?) => {
        $events
            .draft($kind, $session, $correlation, $payload)
            .map_err(event_err)
    };
}

macro_rules! append_event {
    ($events:expr, $tx:expr, $draft:expr $(,)?) => {
        $events.append($tx, $draft).map_err(event_err)
    };
}

fn event_err(error: wind_event_runtime::EventRuntimeError) -> StorageError {
    StorageError::Invariant(error.to_string())
}

struct ActiveTurn {
    token: CancelToken,
}

/// Marker guard that removes a cancellation token when a run ends.
struct CancelRegistration<'a> {
    runtime: &'a AgentRuntime,
    key: String,
}

impl Drop for CancelRegistration<'_> {
    fn drop(&mut self) {
        if let Ok(mut registry) = self.runtime.cancellations.lock() {
            registry.remove(&self.key);
        }
    }
}

/// The direct-strategy agent runtime.
pub struct AgentRuntime {
    storage: Arc<Storage>,
    events: EventStore,
    bus: Arc<EventBus>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    gateway: Arc<ModelGatewayService>,
    catalog: Arc<StaticModelCatalog>,
    config: AgentConfig,
    cancellations: Mutex<BTreeMap<String, ActiveTurn>>,
    request_counter: AtomicU64,
}

impl AgentRuntime {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        storage: Arc<Storage>,
        events: EventStore,
        bus: Arc<EventBus>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        gateway: Arc<ModelGatewayService>,
        catalog: Arc<StaticModelCatalog>,
        config: AgentConfig,
    ) -> Self {
        Self {
            storage,
            events,
            bus,
            ids,
            clock,
            gateway,
            catalog,
            config,
            cancellations: Mutex::new(BTreeMap::new()),
            request_counter: AtomicU64::new(0),
        }
    }

    pub fn config(&self) -> &AgentConfig {
        &self.config
    }

    pub fn gateway(&self) -> &Arc<ModelGatewayService> {
        &self.gateway
    }

    /// Create a turn plus the user message inside the caller's transaction.
    pub fn create_turn(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        session_id: &SessionId,
        input: &TurnInput,
        correlation_id: &CorrelationId,
    ) -> Result<TurnCreation, AgentError> {
        if input.text.trim().is_empty() {
            return Err(AgentError::Runtime(wind_domain::RuntimeError::new(
                wind_domain::ErrorCode::InvalidCommand,
                "turn input must not be empty",
                correlation_id.as_str(),
            )));
        }
        if input.text.len() > MAX_TURN_INPUT_BYTES {
            return Err(AgentError::Runtime(wind_domain::RuntimeError::new(
                wind_domain::ErrorCode::InvalidCommand,
                format!("turn input exceeds {MAX_TURN_INPUT_BYTES} bytes"),
                correlation_id.as_str(),
            )));
        }
        let session = SessionRepository
            .get(&tx.as_read(), session_id)?
            .ok_or_else(|| StorageError::NotFound {
                kind: "session",
                id: session_id.to_string(),
            })?;
        if session.state != SessionState::Active {
            return Err(AgentError::Runtime(wind_domain::RuntimeError::new(
                wind_domain::ErrorCode::TurnAlreadyActive,
                format!(
                    "session {session_id} is {}; turns require ACTIVE",
                    session.state
                ),
                correlation_id.as_str(),
            )));
        }
        let ordinal = TurnRepository.max_ordinal(&tx.as_read(), session_id)? + 1;
        let now = self.clock.now();
        let turn_id = TurnId::new(self.ids.next_id(IdKind::Turn))
            .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let message_id = format!(
            "msg_{}_0",
            turn_id.as_str().trim_start_matches(TurnId::PREFIX)
        );
        TurnRepository.insert(
            tx,
            &wind_storage::TurnRow {
                turn_id: turn_id.clone(),
                session_id: session_id.clone(),
                ordinal,
                state: TurnState::Created,
                execution_phase: Some(TurnPhase::WaitingModel),
                revision: 0,
                created_at: now,
                updated_at: now,
            },
        )?;
        TurnMessageRepository.insert(
            tx,
            &TurnMessageRow {
                message_id: message_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                ordinal: 0,
                role: "user".to_string(),
                blocks_json: serde_json::to_string(&vec![ContentBlock::Text {
                    text: input.text.clone(),
                }])
                .map_err(|error| StorageError::Invariant(error.to_string()))?,
                partial: false,
                created_at: now,
            },
        )?;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterMutation);
        let event = append_event!(
            self.events,
            tx,
            draft_event!(
                self.events,
                "turn.created",
                session_id,
                correlation_id,
                payload([
                    ("turn_id", json!(turn_id.as_str())),
                    ("ordinal", json!(ordinal)),
                    ("message_id", json!(message_id)),
                    ("strategy", json!(self.config.strategy.as_str())),
                    ("input_text", json!(input.text)),
                ]),
            )?,
        )?;
        Ok(TurnCreation {
            turn_id,
            message_id,
            ordinal,
            event,
        })
    }

    /// Durable cancellation used by the `turn.cancel` command path (no active
    /// runner in this process).
    pub fn cancel_turn_in_tx(
        &self,
        tx: &wind_storage::WriteTx<'_>,
        turn_id: &TurnId,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<TurnCancellation, AgentError> {
        let Some(turn) = TurnRepository.get(&tx.as_read(), turn_id)? else {
            return Err(StorageError::NotFound {
                kind: "turn",
                id: turn_id.to_string(),
            }
            .into());
        };
        if turn.state.is_terminal() {
            return Err(wind_domain::DomainError::Conflict {
                reason: format!("turn {turn_id} is already {}", turn.state),
            }
            .into());
        }
        let now = self.clock.now();
        let finished = TurnRepository.finish_state(tx, turn_id, TurnState::Cancelled, now)?;
        if !finished {
            return Err(wind_domain::DomainError::Conflict {
                reason: format!("turn {turn_id} reached a terminal state concurrently"),
            }
            .into());
        }
        let mut events = Vec::new();
        let mut cancelled_requests = Vec::new();
        for request in ModelRequestRepository.list_by_turn(&tx.as_read(), turn_id)? {
            if !is_request_terminal(&request.state)
                && ModelRequestRepository.cancel(tx, &request.request_id, now)?
            {
                cancelled_requests.push(request.request_id.clone());
                events.push(append_event!(
                    self.events,
                    tx,
                    draft_event!(
                        self.events,
                        "model.request.cancelled",
                        &request.session_id,
                        correlation_id,
                        payload([
                            ("request_id", json!(request.request_id)),
                            ("reason", json!("turn_cancelled")),
                        ]),
                    )?,
                )?);
            }
        }
        let mut event_payload = Map::new();
        event_payload.insert("turn_id".to_string(), json!(turn_id.as_str()));
        if let Some(reason) = reason {
            event_payload.insert("reason".to_string(), json!(reason));
        }
        events.push(append_event!(
            self.events,
            tx,
            self.events
                .draft(
                    "turn.cancelled",
                    &turn.session_id,
                    correlation_id,
                    event_payload
                )
                .map_err(AgentError::from)?,
        )?);
        Ok(TurnCancellation {
            turn_id: turn_id.clone(),
            cancelled_requests,
            events,
        })
    }

    /// Request cancellation of an in-flight turn. Returns `false` when no
    /// runner owns the turn in this process (use the durable command path).
    pub fn signal_cancel(&self, turn_id: &TurnId) -> bool {
        if let Ok(registry) = self.cancellations.lock() {
            if let Some(active) = registry.get(turn_id.as_str()) {
                active.token.cancel();
                return true;
            }
        }
        false
    }

    pub fn is_running(&self, turn_id: &TurnId) -> bool {
        self.cancellations
            .lock()
            .map(|registry| registry.contains_key(turn_id.as_str()))
            .unwrap_or(false)
    }

    /// Durable messages for a session (history replay).
    pub fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>, AgentError> {
        let session = session_id.clone();
        Ok(self
            .storage
            .read(move |conn| TurnMessageRepository.list_by_session(conn, &session, limit))?)
    }

    pub fn tool_calls_for_turn(
        &self,
        turn_id: &TurnId,
    ) -> Result<Vec<ModelToolCallRow>, AgentError> {
        let turn = turn_id.clone();
        Ok(self
            .storage
            .read(move |conn| ModelToolCallRepository.list_by_turn(conn, &turn))?)
    }

    /// Run one direct turn. The consumer receives canonical stream events.
    pub fn run_turn(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
    ) -> Result<TurnRunReport, AgentError> {
        let schemas = self.config.tool_schemas.clone();
        self.run_turn_step(turn_id, correlation_id, consumer, cancel, &schemas, false)
    }

    /// One model request inside a turn. In `coding_step` mode a response that
    /// contains tool calls leaves the turn non-terminal (WAITING_TOOL) so the
    /// coding loop can execute them and call the model again.
    #[allow(clippy::too_many_arguments)]
    pub fn run_turn_step(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn GatewayConsumer,
        cancel: &CancelToken,
        tool_schemas: &[wind_contracts::dto::ToolSchema],
        coding_step: bool,
    ) -> Result<TurnRunReport, AgentError> {
        let started = Instant::now();
        let turn = self.load_turn(turn_id)?;
        if turn.state.is_terminal() {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: turn.state.as_str().to_string(),
            });
        }
        if turn.execution_phase == Some(TurnPhase::RecoveryHold) {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: "RECOVERY_HOLD".to_string(),
            });
        }
        let session = self.load_session(&turn.session_id)?;
        if session.state != SessionState::Active {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: format!("session {}", session.state),
            });
        }
        let correlation = correlation_id.clone();

        // Context: product/workspace instructions, prior history, input.
        let messages = self.messages_for_turn(turn_id)?;
        let current_text = messages
            .iter()
            .find(|message| message.role == "user")
            .and_then(first_text_block)
            .ok_or_else(|| {
                AgentError::Runtime(wind_domain::RuntimeError::new(
                    wind_domain::ErrorCode::NotFound,
                    "turn is missing its user message",
                    correlation.as_str(),
                ))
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
                let blocks: Vec<ContentBlock> =
                    serde_json::from_str(&row.blocks_json).map_err(|error| {
                        StorageError::Corrupt(format!("turn message blocks: {error}"))
                    })?;
                let role = match row.role.as_str() {
                    "user" => ChatRole::User,
                    "assistant" => ChatRole::Assistant,
                    "tool" => ChatRole::Tool,
                    other => {
                        return Err(StorageError::Corrupt(format!(
                            "unknown turn message role {other:?}"
                        ))
                        .into())
                    }
                };
                history.push(HistoryMessage { role, blocks });
            }
        }
        let resolved = self
            .catalog
            .resolve(&self.config.model_id)
            .map_err(|error| {
                AgentError::Runtime(wind_domain::RuntimeError::new(
                    wind_domain::ErrorCode::CapabilityUnsupported,
                    error.to_string(),
                    "corr_agent",
                ))
            })?;
        let mut instructions = InstructionSet::new();
        instructions.push(
            InstructionScope::Product,
            &self.config.product_instruction,
            None,
        )?;
        if let Some(workspace) = &self.config.workspace_instruction {
            instructions.push(InstructionScope::Workspace, workspace, None)?;
        }
        let built = build_context(ContextBuildRequest {
            instructions,
            history,
            current_input: current_text,
            limits: ContextLimits {
                context_limit: resolved.model.context_limit,
                reserved_output_tokens: self.config.reserved_output_tokens,
                safety_reserve_tokens: self.config.safety_reserve_tokens,
                max_input_tokens: self.config.max_input_tokens,
            },
            strategy: self.config.context_strategy,
        })?;

        let request_id = self.next_request_id();
        let mut capabilities = vec![ModelCapability::Text, ModelCapability::Streaming];
        if !tool_schemas.is_empty() {
            capabilities.push(ModelCapability::Tools);
        }
        let model_request = ModelRequest {
            request_id: request_id.clone(),
            session_id: turn.session_id.clone(),
            turn_id: turn_id.clone(),
            model: self.config.model_id.clone(),
            required_capabilities: capabilities,
            messages: built.messages.clone(),
            tools: tool_schemas.to_vec(),
            structured_output: None,
            generation: GenerationOptions {
                max_output_tokens: if self.config.reserved_output_tokens > 0 {
                    Some(self.config.reserved_output_tokens as u32)
                } else {
                    None
                },
                ..GenerationOptions::default()
            },
            provider_options: None,
            timeouts: self.config.timeouts,
            token_budget: TokenBudget {
                max_input_tokens: Some(built.estimated_input_tokens),
                max_output_tokens: None,
                max_total_tokens: None,
            },
            correlation_id: correlation.as_str().to_string(),
        };

        // TX1: request persisted (REQUESTED) + turn RUNNING/WAITING_MODEL.
        let (request_id_clone, session_id_clone, turn_id_clone) =
            (request_id.clone(), turn.session_id.clone(), turn_id.clone());
        let assigned_ordinal = self.next_message_ordinal(turn_id)?;
        let strategy = self.config.strategy.as_str().to_string();
        let model_id = resolved.model.model_id.clone();
        let provider = resolved.provider.provider_id.clone();
        let provider_model_id = resolved.model.provider_model_id.clone();
        let instance_id = self
            .gateway
            .instances()
            .find(|instance| {
                self.catalog
                    .resolve(&instance.model_id)
                    .map(|candidate| candidate.model.model_id == model_id)
                    .unwrap_or(false)
            })
            .map(|instance| instance.instance_id.clone())
            .unwrap_or_else(|| "unconfigured".to_string());
        let estimated_input_tokens = built.estimated_input_tokens;
        let started_turn = Arc::new(AtomicBool::new(false));
        let started_turn_flag = Arc::clone(&started_turn);
        let events = self.storage.commit({
            let request_id = request_id_clone.clone();
            let session_id = session_id_clone.clone();
            let turn_id = turn_id_clone.clone();
            let events = self.events.clone();
            let clock = Arc::clone(&self.clock);
            let instance_id = instance_id.clone();
            let model_id = model_id.clone();
            let provider = provider.clone();
            let provider_model_id = provider_model_id.clone();
            let correlation = correlation.clone();
            let strategy = strategy.clone();
            move |tx| {
                // Guarded start: a concurrent cancellation (or any terminal
                // transition) must win instead of being resurrected to
                // RUNNING (G04 invariants I08/I09).
                let started = TurnRepository.start_running_if_nonterminal(
                    tx,
                    &turn_id,
                    Some(TurnPhase::WaitingModel),
                    clock.now(),
                )?;
                if !started {
                    return Ok(Vec::new());
                }
                started_turn_flag.store(true, Ordering::SeqCst);
                ModelRequestRepository.insert(
                    tx,
                    &ModelRequestRow {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        provider_instance: instance_id.clone(),
                        provider: provider.clone(),
                        model_id: model_id.clone(),
                        provider_model_id: provider_model_id.clone(),
                        strategy: strategy.clone(),
                        state: "REQUESTED".to_string(),
                        attempt: 1,
                        correlation_id: correlation.clone(),
                        committed: false,
                        committed_at: None,
                        requested_at: clock.now(),
                        dispatched_at: None,
                        first_token_at: None,
                        finished_at: None,
                        finish_reason: None,
                        error_kind: None,
                        error_code: None,
                        error_message_safe: None,
                        response_json: None,
                    },
                )?;
                let pointer = append_event!(
                    events,
                    tx,
                    draft_event!(
                        events,
                        "model.request.started",
                        &session_id,
                        &correlation,
                        payload([
                            ("request_id", json!(request_id.as_str())),
                            ("model_id", json!(model_id)),
                            ("provider", json!(provider)),
                            ("provider_instance", json!(instance_id)),
                            ("strategy", json!(strategy)),
                            ("estimated_input_tokens", json!(estimated_input_tokens)),
                        ]),
                    )?,
                )?;
                Ok(vec![pointer])
            }
        })?;
        if !started_turn.load(Ordering::SeqCst) {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: "TERMINAL".to_string(),
            });
        }
        let mut report_events = events;
        wind_storage::crash_if(wind_storage::FaultPoint::AfterModelRequest);

        // TX2: mark dispatched before transport. A false result means the
        // request reached a terminal state (for example a durable cancel)
        // between TX1 and TX2; the provider must not be called.
        let dispatched_turn;
        {
            let request_id = request_id.clone();
            let session_id = turn.session_id.clone();
            let correlation = correlation.clone();
            let events = self.events.clone();
            let clock = Arc::clone(&self.clock);
            let dispatched_flag = Arc::new(AtomicBool::new(false));
            let dispatched_flag_tx = Arc::clone(&dispatched_flag);
            let pointer = self.storage.commit(move |tx| {
                let marked =
                    ModelRequestRepository.mark_dispatched(tx, &request_id, clock.now())?;
                if !marked {
                    return Ok(None);
                }
                dispatched_flag_tx.store(true, Ordering::SeqCst);
                let pointer = append_event!(
                    events,
                    tx,
                    draft_event!(
                        events,
                        "model.request.dispatched",
                        &session_id,
                        &correlation,
                        payload([("request_id", json!(request_id))]),
                    )?,
                )?;
                Ok(Some(pointer))
            })?;
            if let Some(pointer) = pointer {
                report_events.push(pointer);
            }
            dispatched_turn = dispatched_flag.load(Ordering::SeqCst);
        }
        if !dispatched_turn {
            return Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: "TERMINAL".to_string(),
            });
        }

        // Execute the gateway outside any transaction.
        let key = turn_id.as_str().to_string();
        let token = cancel.clone();
        if let Ok(mut registry) = self.cancellations.lock() {
            registry.insert(
                key.clone(),
                ActiveTurn {
                    token: token.clone(),
                },
            );
        }
        let _registration = CancelRegistration {
            runtime: self,
            key: key.clone(),
        };
        let mut run_consumer = RunConsumer {
            sink: consumer,
            text: String::new(),
            committed: false,
            first_token_armed: false,
        };
        let result = self
            .gateway
            .stream(&model_request, &mut run_consumer, &token);
        if result.is_ok() {
            // Crash C: provider completed, before the final result commit.
            wind_storage::crash_if(wind_storage::FaultPoint::AfterProviderCompleted);
        }
        let partial_text = run_consumer.text.clone();

        match result {
            Ok(outcome) => {
                let response = outcome.response;
                let committed = response.commitment.is_committed();
                let finish_reason = response.finish_reason.as_str().to_string();
                let output = completion_output(&response);
                let direct_unusable = !coding_step && !output.is_usable();
                let (failure_kind, failure_code, failure_message) =
                    unusable_completion_error(output, &finish_reason);
                let failure_message_for_event = failure_message.clone();
                let usage = response.usage.clone().reconciled();
                let message_id = format!(
                    "msg_{}_{assigned_ordinal}",
                    turn_id.as_str().trim_start_matches(TurnId::PREFIX)
                );
                let blocks_json = response_blocks_json(&response)?;
                let response_json = serde_json::to_string(&response)
                    .map_err(|error| StorageError::Invariant(error.to_string()))?;
                let pricing_source = self
                    .catalog
                    .model(&resolved.model.model_id)
                    .and_then(|model| model.pricing.as_ref())
                    .map(|pricing| pricing.source.clone());
                let pricing_version = self
                    .catalog
                    .model(&resolved.model.model_id)
                    .and_then(|model| model.pricing.as_ref())
                    .and_then(|pricing| pricing.version.clone());
                let tool_calls = response.tool_calls.clone();
                let usage_row = ModelUsageRow {
                    request_id: request_id.clone(),
                    input_tokens: usage.input_tokens,
                    output_tokens: usage.output_tokens,
                    cache_read_tokens: usage.cache_read_tokens,
                    cache_write_tokens: usage.cache_write_tokens,
                    reasoning_tokens: usage.reasoning_tokens,
                    total_tokens: usage.total_tokens,
                    cost_usd: usage.cost_usd,
                    cost_source: usage.cost_source.clone(),
                    pricing_source,
                    pricing_version,
                    recorded_at: self.clock.now(),
                };
                let outcome_instance = outcome.instance_id.clone();
                let attempt_records = outcome.attempts.clone();
                let response_provider = response.provider.clone();
                let final_events = self.storage.commit({
                    let request_id = request_id.clone();
                    let session_id = turn.session_id.clone();
                    let turn_id = turn_id.clone();
                    let message_id = message_id.clone();
                    let correlation = correlation.clone();
                    let events = self.events.clone();
                    let clock = Arc::clone(&self.clock);
                    let blocks_json = blocks_json.clone();
                    let response_json = response_json.clone();
                    let finish_reason = finish_reason.clone();
                    let usage_row = usage_row.clone();
                    let tool_calls = tool_calls.clone();
                    let failure_message_for_event = failure_message_for_event.clone();
                    move |tx| {
                        let now = clock.now();
                        // A coding step that produced tool calls stays
                        // non-terminal: the loop executes the calls and asks
                        // the model again inside the same turn.
                        let waits_for_tools = coding_step && !tool_calls.is_empty();
                        if waits_for_tools {
                            // Phase-only update guarded by `state = RUNNING`:
                            // a concurrent cancellation must win and a terminal
                            // state must never be resurrected (G04 invariants
                            // I08/I09).
                            let still_running = TurnRepository.update_phase_if_running(
                                tx,
                                &turn_id,
                                TurnPhase::WaitingTool,
                                now,
                            )?;
                            if !still_running {
                                return Ok(Vec::new());
                            }
                        } else if coding_step {
                            // The coding loop owns completion semantics: a
                            // final model answer is not evidence. The turn
                            // stays RUNNING/VERIFYING until deterministic
                            // verification decides COMPLETED/FAILED (G04-12).
                            // A concurrent cancellation wins; the terminal
                            // state is never resurrected.
                            let still_running = TurnRepository.update_phase_if_running(
                                tx,
                                &turn_id,
                                TurnPhase::Verifying,
                                now,
                            )?;
                            if !still_running {
                                return Ok(Vec::new());
                            }
                        } else if direct_unusable {
                            // I15: an empty / reasoning-only / truncated model
                            // response is not a successful answer. The request
                            // completed at the provider, but the turn fails
                            // with a specific classification instead of being
                            // silently persisted as COMPLETED.
                            let finished = TurnRepository.finish_state(
                                tx,
                                &turn_id,
                                TurnState::Failed,
                                now,
                            )?;
                            if !finished {
                                return Ok(Vec::new());
                            }
                        } else {
                            let finished = TurnRepository.finish_state(
                                tx,
                                &turn_id,
                                TurnState::Completed,
                                now,
                            )?;
                            if !finished {
                                // Another terminal transition won the race
                                // (cancellation). Do not emit a second terminal
                                // event and do not claim COMPLETED.
                                return Ok(Vec::new());
                            }
                        }
                        if committed {
                            ModelRequestRepository.mark_committed(tx, &request_id, now)?;
                        }
                        ModelRequestRepository.update_route(
                            tx,
                            &request_id,
                            &outcome_instance,
                            &response_provider.provider,
                            &response_provider.model_id,
                            &response_provider.provider_model_id,
                        )?;
                        ModelRequestRepository.complete(
                            tx,
                            &request_id,
                            &finish_reason,
                            &response_json,
                            now,
                        )?;
                        // Usage is durable even when the provider returned no
                        // usage block: missing values stay NULL (UNKNOWN).
                        ModelUsageRepository.upsert(tx, &usage_row)?;
                        TurnMessageRepository.insert(
                            tx,
                            &TurnMessageRow {
                                message_id: message_id.clone(),
                                session_id: session_id.clone(),
                                turn_id: turn_id.clone(),
                                ordinal: assigned_ordinal,
                                role: "assistant".to_string(),
                                blocks_json: blocks_json.clone(),
                                partial: false,
                                created_at: now,
                            },
                        )?;
                        let mut pointers = Vec::new();
                        for call in &tool_calls {
                            ModelToolCallRepository.insert(
                                tx,
                                &ModelToolCallRow {
                                    call_id: call.call_id.as_str().to_string(),
                                    request_id: request_id.clone(),
                                    turn_id: turn_id.clone(),
                                    provider_call_id: call.provider_call_id.clone(),
                                    tool_name: call.tool_name.clone(),
                                    arguments_json: serde_json::to_string(&call.arguments)
                                        .map_err(|error| {
                                            StorageError::Invariant(error.to_string())
                                        })?,
                                    status: serde_json::to_value(call.status)
                                        .ok()
                                        .and_then(|value| value.as_str().map(str::to_string))
                                        .unwrap_or_else(|| "invalid".to_string()),
                                    created_at: now,
                                },
                            )?;
                            pointers.push(append_event!(
                                events,
                                tx,
                                draft_event!(
                                    events,
                                    "tool.call.normalized",
                                    &session_id,
                                    &correlation,
                                    payload([
                                        ("call_id", json!(call.call_id.as_str())),
                                        ("tool_name", json!(call.tool_name)),
                                        ("request_id", json!(request_id.as_str())),
                                        (
                                            "status",
                                            json!(serde_json::to_value(call.status)
                                                .ok()
                                                .and_then(|value| value
                                                    .as_str()
                                                    .map(str::to_string))
                                                .unwrap_or_else(|| "invalid".to_string())),
                                        ),
                                    ]),
                                )?,
                            )?);
                        }
                        pointers.push(append_event!(
                            events,
                            tx,
                            draft_event!(
                                events,
                                "model.response.completed",
                                &session_id,
                                &correlation,
                                payload([
                                    ("request_id", json!(request_id.as_str())),
                                    ("finish_reason", json!(finish_reason)),
                                    ("committed", json!(committed)),
                                    ("usage_complete", json!(usage_row.total_tokens.is_some())),
                                ]),
                            )?,
                        )?);
                        if !waits_for_tools && !coding_step {
                            // A durable `turn.completed` is only emitted for a
                            // direct turn with a usable answer. Coding turns
                            // emit theirs from the verification finalizer, and
                            // an unusable direct answer emits `turn.failed`
                            // instead.
                            if direct_unusable {
                                pointers.push(append_event!(
                                    events,
                                    tx,
                                    draft_event!(
                                        events,
                                        "turn.failed",
                                        &session_id,
                                        &correlation,
                                        payload([
                                            ("turn_id", json!(turn_id.as_str())),
                                            ("request_id", json!(request_id.as_str())),
                                            ("error_kind", json!(failure_kind)),
                                            ("error_code", json!(failure_code)),
                                            ("message", json!(failure_message_for_event)),
                                        ]),
                                    )?,
                                )?);
                            } else {
                                pointers.push(append_event!(
                                    events,
                                    tx,
                                    draft_event!(
                                        events,
                                        "turn.completed",
                                        &session_id,
                                        &correlation,
                                        payload([
                                            ("turn_id", json!(turn_id.as_str())),
                                            ("request_id", json!(request_id.as_str())),
                                            ("finish_reason", json!(finish_reason)),
                                        ]),
                                    )?,
                                )?);
                            }
                        }
                        Ok(pointers)
                    }
                })?;
                report_events.extend(final_events);
                self.bus.publish(&report_events);
                let outcome = if direct_unusable {
                    TurnOutcome::Failed {
                        request_id: request_id.clone(),
                        error_kind: failure_kind.to_string(),
                        error_code: failure_code.to_string(),
                        message_safe: failure_message.to_string(),
                        partial_text: partial_text.clone(),
                        committed,
                    }
                } else {
                    TurnOutcome::Completed {
                        request_id,
                        message_id,
                        finish_reason,
                        committed,
                        output,
                    }
                };
                Ok(TurnRunReport {
                    turn_id: turn_id.clone(),
                    outcome,
                    usage,
                    model_id,
                    provider,
                    instance_id,
                    attempts: attempt_records,
                    events: report_events,
                    estimated_input_tokens: built.estimated_input_tokens,
                    dropped_history: built.dropped_history,
                    duration_ms: started.elapsed().as_millis() as u64,
                })
            }
            Err(error) => {
                let (outcome, terminal_state) = if error.error.kind == ProviderErrorKind::Cancelled
                {
                    (
                        TurnOutcome::Cancelled {
                            request_id: request_id.clone(),
                            partial_text: partial_text.clone(),
                            committed: error.committed,
                        },
                        TurnState::Cancelled,
                    )
                } else {
                    let runtime = error.to_runtime_error(correlation.as_str());
                    (
                        TurnOutcome::Failed {
                            request_id: request_id.clone(),
                            error_kind: error.error.kind.as_str().to_string(),
                            error_code: runtime.code.as_str().to_string(),
                            message_safe: runtime.message_safe.clone(),
                            partial_text: partial_text.clone(),
                            committed: error.committed,
                        },
                        TurnState::Failed,
                    )
                };
                let error_kind = error.error.kind.as_str().to_string();
                let error_code = error.error.kind.public_code().as_str().to_string();
                let message_safe = error.error.message_safe.clone();
                let committed = error.committed;
                let attempt_records = error.attempts.clone();
                let final_events = self.storage.commit({
                    let request_id = request_id.clone();
                    let session_id = turn.session_id.clone();
                    let turn_id = turn_id.clone();
                    let correlation = correlation.clone();
                    let events = self.events.clone();
                    let clock = Arc::clone(&self.clock);
                    move |tx| {
                        let now = clock.now();
                        let finished =
                            TurnRepository.finish_state(tx, &turn_id, terminal_state, now)?;
                        if !finished {
                            return Ok(Vec::new());
                        }
                        let cancelled = terminal_state == TurnState::Cancelled;
                        if cancelled {
                            ModelRequestRepository.cancel(tx, &request_id, now)?;
                        } else {
                            ModelRequestRepository.fail(
                                tx,
                                &request_id,
                                &error_kind,
                                &error_code,
                                &message_safe,
                                now,
                            )?;
                        }
                        let mut pointers = Vec::new();
                        pointers.push(append_event!(
                            events,
                            tx,
                            draft_event!(
                                events,
                                if cancelled {
                                    "model.request.cancelled"
                                } else {
                                    "model.request.failed"
                                },
                                &session_id,
                                &correlation,
                                payload([
                                    ("request_id", json!(request_id.as_str())),
                                    ("committed", json!(committed)),
                                    ("error_kind", json!(error_kind)),
                                    ("error_code", json!(error_code)),
                                ]),
                            )?,
                        )?);
                        pointers.push(append_event!(
                            events,
                            tx,
                            draft_event!(
                                events,
                                if cancelled {
                                    "turn.cancelled"
                                } else {
                                    "turn.failed"
                                },
                                &session_id,
                                &correlation,
                                payload([
                                    ("turn_id", json!(turn_id.as_str())),
                                    ("request_id", json!(request_id.as_str())),
                                    ("committed", json!(committed)),
                                    ("partial_text", json!(partial_text)),
                                ]),
                            )?,
                        )?);
                        Ok(pointers)
                    }
                })?;
                report_events.extend(final_events);
                self.bus.publish(&report_events);
                Ok(TurnRunReport {
                    turn_id: turn_id.clone(),
                    outcome,
                    usage: Usage::default(),
                    model_id,
                    provider,
                    instance_id,
                    attempts: attempt_records,
                    events: report_events,
                    estimated_input_tokens: built.estimated_input_tokens,
                    dropped_history: built.dropped_history,
                    duration_ms: started.elapsed().as_millis() as u64,
                })
            }
        }
    }

    /// Canonical tool calls persisted for one model request.
    pub fn tool_calls_for_request(
        &self,
        request_id: &str,
    ) -> Result<Vec<ModelToolCallRow>, AgentError> {
        let request = request_id.to_string();
        Ok(self
            .storage
            .read(move |conn| ModelToolCallRepository.list_by_request(conn, &request))?)
    }

    /// Effective provider call id for a canonical call id in a turn, using the
    /// same fallback the provider wire format uses when the provider sent no id.
    pub fn provider_call_id_for(
        &self,
        turn_id: &TurnId,
        call_id: &str,
    ) -> Result<Option<String>, AgentError> {
        let turn = turn_id.clone();
        let rows = self
            .storage
            .read(move |conn| ModelToolCallRepository.list_by_turn(conn, &turn))?;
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
        let session_id = turn.session_id.clone();
        let ordinal = self.next_message_ordinal(turn_id)?;
        let message_id = format!(
            "msg_{}_{ordinal}",
            turn_id.as_str().trim_start_matches(TurnId::PREFIX)
        );
        let blocks_json = serde_json::to_string(&vec![ContentBlock::ToolResult {
            tool_call_id: tool_call_id.to_string(),
            content: payload.to_string(),
        }])
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let message_for_tx = message_id.clone();
        let session_for_tx = session_id.clone();
        let turn_for_tx = turn_id.clone();
        let now = self.clock.now();
        self.storage.commit(move |tx| {
            TurnMessageRepository.insert(
                tx,
                &TurnMessageRow {
                    message_id: message_for_tx,
                    session_id: session_for_tx,
                    turn_id: turn_for_tx,
                    ordinal,
                    role: "tool".to_string(),
                    blocks_json,
                    partial: false,
                    created_at: now,
                },
            )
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
        for row in self.messages_for_turn(turn_id)? {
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
        let session_id = turn.session_id.clone();
        let ordinal = self.next_message_ordinal(turn_id)?;
        let message_id = format!(
            "msg_{}_{ordinal}",
            turn_id.as_str().trim_start_matches(TurnId::PREFIX)
        );
        let blocks_json = serde_json::to_string(&vec![ContentBlock::Text {
            text: text.to_string(),
        }])
        .map_err(|error| StorageError::Invariant(error.to_string()))?;
        let role = role.to_string();
        let message_for_tx = message_id.clone();
        let turn_for_tx = turn_id.clone();
        let now = self.clock.now();
        self.storage.commit(move |tx| {
            TurnMessageRepository.insert(
                tx,
                &TurnMessageRow {
                    message_id: message_for_tx,
                    session_id,
                    turn_id: turn_for_tx,
                    ordinal,
                    role,
                    blocks_json,
                    partial: false,
                    created_at: now,
                },
            )
        })?;
        Ok(message_id)
    }

    /// Move a turn's execution phase without finalizing it.
    pub fn set_turn_phase(
        &self,
        turn_id: &TurnId,
        phase: TurnPhase,
        correlation_id: &CorrelationId,
    ) -> Result<(), AgentError> {
        let turn = self.load_turn(turn_id)?;
        let turn_for_tx = turn_id.clone();
        let now = self.clock.now();
        let events = self.events.clone();
        let session = turn.session_id.clone();
        let correlation = correlation_id.clone();
        let pointer = self.storage.commit(move |tx| {
            let still_running =
                TurnRepository.update_phase_if_running(tx, &turn_for_tx, phase, now)?;
            if !still_running {
                // The turn reached a terminal state concurrently; never
                // resurrect it to RUNNING.
                return Ok(None);
            }
            let pointer = append_event!(
                events,
                tx,
                draft_event!(
                    events,
                    "turn.phase.changed",
                    &session,
                    &correlation,
                    payload([
                        ("turn_id", json!(turn_for_tx.as_str())),
                        ("phase", json!(phase.as_str())),
                    ]),
                )?,
            )?;
            Ok(Some(pointer))
        })?;
        match pointer {
            Some(pointer) => {
                self.bus.publish(&[pointer]);
                Ok(())
            }
            None => Err(AgentError::TurnNotRunnable {
                turn_id: turn_id.to_string(),
                state: "TERMINAL".to_string(),
            }),
        }
    }

    /// Finalize a turn that the coding loop controlled.
    pub fn finalize_turn(
        &self,
        turn_id: &TurnId,
        state: TurnState,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<bool, AgentError> {
        let turn = self.load_turn(turn_id)?;
        let session = turn.session_id.clone();
        let now = self.clock.now();
        let events = self.events.clone();
        let correlation = correlation_id.clone();
        let reason = reason.map(str::to_string);
        let turn_for_tx = turn_id.clone();
        let pointer = self.storage.commit(move |tx| {
            let finished = TurnRepository.finish_state(tx, &turn_for_tx, state, now)?;
            if !finished {
                return Ok(None);
            }
            let mut event_payload = Map::new();
            event_payload.insert("turn_id".to_string(), json!(turn_for_tx.as_str()));
            event_payload.insert("state".to_string(), json!(state.as_str()));
            if let Some(reason) = &reason {
                event_payload.insert("reason".to_string(), json!(reason));
            }
            let kind = match state {
                TurnState::Completed => "turn.completed",
                TurnState::Cancelled => "turn.cancelled",
                _ => "turn.failed",
            };
            let pointer = append_event!(
                events,
                tx,
                draft_event!(events, kind, &session, &correlation, event_payload)?,
            )?;
            Ok(Some(pointer))
        })?;
        if let Some(pointer) = &pointer {
            self.bus.publish(std::slice::from_ref(pointer));
        }
        Ok(pointer.is_some())
    }

    /// Startup reconciliation: non-terminal model requests are interrupted;
    /// the runtime never assumes a provider is still executing.
    pub fn reconcile_interrupted(
        &self,
        correlation_id: &CorrelationId,
    ) -> Result<InterruptReport, AgentError> {
        let requests = self
            .storage
            .read(|conn| ModelRequestRepository.list_nonterminal(conn))?;
        let mut report = InterruptReport::default();
        for request in requests {
            let request_id = request.request_id.clone();
            let session_id = request.session_id.clone();
            let turn_id = request.turn_id.clone();
            let previous = request.state.clone();
            let correlation = correlation_id.clone();
            let events = self.events.clone();
            let clock = Arc::clone(&self.clock);
            let pointer = self.storage.commit(move |tx| {
                let changed = ModelRequestRepository.interrupt(tx, &request_id, clock.now())?;
                if !changed {
                    return Ok(None);
                }
                let pointer = append_event!(
                    events,
                    tx,
                    draft_event!(
                        events,
                        "model.request.interrupted",
                        &session_id,
                        &correlation,
                        payload([
                            ("request_id", json!(request_id)),
                            ("turn_id", json!(turn_id.as_str())),
                            ("previous_state", json!(previous)),
                            ("completion_receipt", json!(false)),
                        ]),
                    )?,
                )?;
                Ok(Some(pointer))
            })?;
            if let Some(pointer) = pointer {
                report.interrupted_requests += 1;
                self.bus.publish(&[pointer]);
            }
        }
        Ok(report)
    }

    fn messages_for_turn(&self, turn_id: &TurnId) -> Result<Vec<TurnMessageRow>, AgentError> {
        let turn = turn_id.clone();
        Ok(self
            .storage
            .read(move |conn| TurnMessageRepository.list_by_turn(conn, &turn))?)
    }

    fn history_excluding(
        &self,
        session_id: &SessionId,
        current_turn: &TurnId,
    ) -> Result<Vec<HistoryMessage>, AgentError> {
        let session = session_id.clone();
        let rows = self
            .storage
            .read(move |conn| TurnMessageRepository.list_by_session(conn, &session, 500))?;
        let mut history = Vec::new();
        for row in rows {
            if &row.turn_id == current_turn {
                continue;
            }
            if row.role == "system" {
                continue;
            }
            let blocks: Vec<ContentBlock> = serde_json::from_str(&row.blocks_json)
                .map_err(|error| StorageError::Corrupt(format!("turn message blocks: {error}")))?;
            let role = match row.role.as_str() {
                "user" => ChatRole::User,
                "assistant" => ChatRole::Assistant,
                "tool" => ChatRole::Tool,
                other => {
                    return Err(StorageError::Corrupt(format!(
                        "unknown turn message role {other:?}"
                    ))
                    .into())
                }
            };
            history.push(HistoryMessage { role, blocks });
        }
        Ok(history)
    }

    fn next_message_ordinal(&self, turn_id: &TurnId) -> Result<u64, AgentError> {
        let turn = turn_id.clone();
        let max = self
            .storage
            .read(move |conn| TurnMessageRepository.max_ordinal(conn, &turn))?;
        Ok(max.map(|value| value + 1).unwrap_or(1))
    }

    fn load_turn(&self, turn_id: &TurnId) -> Result<TurnRecord, AgentError> {
        let turn = turn_id.clone();
        let row = self
            .storage
            .read(move |conn| TurnRepository.get(conn, &turn))?;
        let row = row.ok_or_else(|| StorageError::NotFound {
            kind: "turn",
            id: turn_id.to_string(),
        })?;
        Ok(TurnRecord {
            session_id: row.session_id,
            state: row.state,
            execution_phase: row.execution_phase,
        })
    }

    fn load_session(&self, session_id: &SessionId) -> Result<wind_storage::SessionRow, AgentError> {
        let session = session_id.clone();
        let row = self
            .storage
            .read(move |conn| SessionRepository.get(conn, &session))?;
        row.ok_or_else(|| {
            StorageError::NotFound {
                kind: "session",
                id: session_id.to_string(),
            }
            .into()
        })
    }

    fn next_request_id(&self) -> String {
        let counter = self.request_counter.fetch_add(1, Ordering::Relaxed);
        format!("mreq_{}_{:x}", self.clock.now().unix_seconds(), counter)
    }
}

struct TurnRecord {
    session_id: SessionId,
    state: TurnState,
    execution_phase: Option<TurnPhase>,
}

/// Wraps the caller's consumer to accumulate partial text, track commitment and
/// inject G03 crash points.
struct RunConsumer<'a> {
    sink: &'a mut dyn GatewayConsumer,
    text: String,
    committed: bool,
    first_token_armed: bool,
}

impl GatewayConsumer for RunConsumer<'_> {
    fn on_event(&mut self, event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        match event {
            ModelStreamEvent::TextDelta { text } => {
                self.text.push_str(text);
                if !self.first_token_armed {
                    self.first_token_armed = true;
                    wind_storage::crash_if(wind_storage::FaultPoint::AfterFirstModelToken);
                }
            }
            ModelStreamEvent::Committed { .. } => {
                self.committed = true;
            }
            _ => {}
        }
        self.sink.on_event(event)
    }
}

fn response_blocks_json(response: &ModelResponse) -> Result<String, AgentError> {
    let mut blocks = Vec::new();
    if !response.reasoning.is_empty() {
        blocks.push(ContentBlock::Reasoning {
            text: response.reasoning.clone(),
        });
    }
    if !response.text.is_empty() {
        blocks.push(ContentBlock::Text {
            text: response.text.clone(),
        });
    }
    for call in &response.tool_calls {
        blocks.push(ContentBlock::ToolCall {
            provider_call_id: call.provider_call_id.clone(),
            tool_name: call.tool_name.clone(),
            arguments: call.arguments.clone(),
        });
    }
    serde_json::to_string(&blocks)
        .map_err(|error| StorageError::Invariant(error.to_string()).into())
}

/// Classify what a completed response actually carries. `finish_reason` and
/// the content channels decide together; a provider that says `stop` with no
/// output is an empty completion, never a final answer.
pub fn completion_output(response: &ModelResponse) -> CompletionOutput {
    use wind_contracts::model::FinishReason;
    if !response.tool_calls.is_empty() {
        return CompletionOutput::ToolCalls;
    }
    let has_text = !response.text.trim().is_empty();
    let has_reasoning = !response.reasoning.trim().is_empty();
    if has_text {
        return CompletionOutput::Text;
    }
    match response.finish_reason {
        FinishReason::Length => CompletionOutput::Truncated,
        FinishReason::ContentFilter => CompletionOutput::Filtered,
        _ if has_reasoning => CompletionOutput::ReasoningOnly,
        _ => CompletionOutput::Empty,
    }
}

/// Error classification for a direct turn whose response is not usable.
fn unusable_completion_error(
    output: CompletionOutput,
    finish_reason: &str,
) -> (&'static str, &'static str, String) {
    let code = wind_domain::ErrorCode::ProviderMalformedStream.as_str();
    let (kind, message) = match output {
        CompletionOutput::Empty => (
            "empty_completion",
            "provider completed with an empty response (no text, no reasoning, no tool call)"
                .to_string(),
        ),
        CompletionOutput::ReasoningOnly => (
            "reasoning_only_completion",
            "provider completed with reasoning only; hidden reasoning is not a final answer"
                .to_string(),
        ),
        CompletionOutput::Truncated => (
            "truncated_completion",
            format!(
                "provider response was cut off by the output limit (finish_reason={finish_reason})"
            ),
        ),
        CompletionOutput::Filtered => (
            "content_filtered",
            "provider blocked the response with a content filter".to_string(),
        ),
        CompletionOutput::Text | CompletionOutput::ToolCalls => (
            "usable_output",
            "response carried usable output".to_string(),
        ),
    };
    (kind, code, message)
}

fn first_text_block(message: &TurnMessageRow) -> Option<String> {
    let blocks: Vec<ContentBlock> = serde_json::from_str(&message.blocks_json).ok()?;
    blocks.into_iter().find_map(|block| match block {
        ContentBlock::Text { text } => Some(text),
        _ => None,
    })
}

fn is_request_terminal(state: &str) -> bool {
    matches!(state, "COMPLETED" | "FAILED" | "CANCELLED" | "INTERRUPTED")
}

fn payload<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_string(), value);
    }
    map
}

/// Re-export for tests and callers that need a no-op consumer.
pub struct NullConsumer;

impl GatewayConsumer for NullConsumer {
    fn on_event(&mut self, _event: &ModelStreamEvent) -> Result<ConsumeOutcome, ProviderError> {
        Ok(ConsumeOutcome::Continue)
    }
}

/// Convenience: map a gateway failure into the turn report error shape.
pub fn gateway_error_summary(error: &GatewayError) -> (String, String, String) {
    (
        error.error.kind.as_str().to_string(),
        error.error.kind.public_code().as_str().to_string(),
        error.error.message_safe.clone(),
    )
}
