//! Legacy public API wrappers (P04 compatibility bridge).
//!
//! Same type and method names as the pre-P04 `wind-agent-runtime`; every type
//! delegates to the `wind-agent` capability through the concrete adapters.
//! This surface disappears at P12/P13.

use crate::adapters::caller_tx::StorageTurnTx;
use crate::adapters::context::ContextCorePort;
use crate::adapters::events::{to_event_pointer, EventBusPublisher};
use crate::adapters::model::GatewayModelPort;
use crate::adapters::repository::StorageTurnRepository;
use crate::adapters::sessions::StorageSessionReader;
use std::sync::Arc;
use wind_agent as core;
use wind_contracts::model::CancelToken;
use wind_contracts::{Clock, IdSource};
use wind_domain::{CorrelationId, RuntimeError, SessionId, TurnId, TurnPhase, TurnState};
use wind_event_runtime::{EventBus, EventPointer as RuntimeEventPointer, EventStore};
use wind_model::application::{GatewayError, ModelGatewayService};
use wind_model::catalog::StaticModelCatalog;
use wind_storage::{ModelToolCallRow, Storage, TurnMessageRow, WriteTx};

/// Turn + user message created inside the caller's transaction (legacy shape:
/// event pointers use the runtime event type).
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCreation {
    pub turn_id: TurnId,
    pub message_id: String,
    pub ordinal: u64,
    pub event: RuntimeEventPointer,
}

/// Turn cancellation performed inside a transaction (legacy shape).
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCancellation {
    pub turn_id: TurnId,
    pub cancelled_requests: Vec<String>,
    pub events: Vec<RuntimeEventPointer>,
}

/// The legacy direct-strategy agent runtime. Delegates to
/// [`wind_agent::AgentRuntime`].
pub struct AgentRuntime {
    inner: Arc<core::AgentRuntime>,
    events: EventStore,
    gateway: Arc<ModelGatewayService>,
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
        config: core::AgentConfig,
    ) -> Self {
        let repository = Arc::new(StorageTurnRepository::new(
            Arc::clone(&storage),
            events.clone(),
            Arc::clone(&clock),
        ));
        let sessions = Arc::new(StorageSessionReader::new(Arc::clone(&storage)));
        let publisher = Arc::new(EventBusPublisher::new(bus));
        let model = Arc::new(GatewayModelPort::new(Arc::clone(&gateway), catalog));
        let context = Arc::new(ContextCorePort);
        let inner = core::AgentRuntime::new(
            repository, sessions, publisher, model, context, ids, clock, config,
        );
        Self {
            inner: Arc::new(inner),
            events,
            gateway,
        }
    }

    pub(crate) fn inner(&self) -> &Arc<core::AgentRuntime> {
        &self.inner
    }

    pub fn config(&self) -> &core::AgentConfig {
        self.inner.config()
    }

    pub fn gateway(&self) -> &Arc<ModelGatewayService> {
        &self.gateway
    }

    /// Create a turn plus the user message inside the caller's transaction.
    pub fn create_turn(
        &self,
        tx: &WriteTx<'_>,
        session_id: &SessionId,
        input: &core::TurnInput,
        correlation_id: &CorrelationId,
    ) -> Result<TurnCreation, core::AgentError> {
        let mut port = StorageTurnTx::new(tx, self.events.clone());
        let creation = self
            .inner
            .create_turn(&mut port, session_id, input, correlation_id)?;
        Ok(TurnCreation {
            turn_id: creation.turn_id,
            message_id: creation.message_id,
            ordinal: creation.ordinal,
            event: to_event_pointer(&creation.event),
        })
    }

    /// Durable cancellation used by the `turn.cancel` command path.
    pub fn cancel_turn_in_tx(
        &self,
        tx: &WriteTx<'_>,
        turn_id: &TurnId,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<TurnCancellation, core::AgentError> {
        let mut port = StorageTurnTx::new(tx, self.events.clone());
        let cancellation =
            self.inner
                .cancel_turn_in_tx(&mut port, turn_id, reason, correlation_id)?;
        Ok(TurnCancellation {
            turn_id: cancellation.turn_id,
            cancelled_requests: cancellation.cancelled_requests,
            events: cancellation.events.iter().map(to_event_pointer).collect(),
        })
    }

    /// Durable messages for a session (history replay).
    pub fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessageRow>, core::AgentError> {
        Ok(self
            .inner
            .session_messages(session_id, limit)?
            .into_iter()
            .map(|message| TurnMessageRow {
                message_id: message.message_id,
                session_id: message.session_id,
                turn_id: message.turn_id,
                ordinal: message.ordinal,
                role: message.role,
                blocks_json: message.blocks_json,
                partial: message.partial,
                created_at: message.created_at,
            })
            .collect())
    }

    pub fn tool_calls_for_turn(
        &self,
        turn_id: &TurnId,
    ) -> Result<Vec<ModelToolCallRow>, core::AgentError> {
        Ok(self
            .inner
            .tool_calls_for_turn(turn_id)?
            .into_iter()
            .map(tool_call_row)
            .collect())
    }

    /// Canonical tool calls persisted for one model request.
    pub fn tool_calls_for_request(
        &self,
        request_id: &str,
    ) -> Result<Vec<ModelToolCallRow>, core::AgentError> {
        Ok(self
            .inner
            .tool_calls_for_request(request_id)?
            .into_iter()
            .map(tool_call_row)
            .collect())
    }

    /// Effective provider call id for a canonical call id in a turn.
    pub fn provider_call_id_for(
        &self,
        turn_id: &TurnId,
        call_id: &str,
    ) -> Result<Option<String>, core::AgentError> {
        self.inner.provider_call_id_for(turn_id, call_id)
    }

    /// Append a tool result message to the turn transcript.
    pub fn append_tool_result_message(
        &self,
        turn_id: &TurnId,
        tool_call_id: &str,
        payload: serde_json::Value,
    ) -> Result<String, core::AgentError> {
        self.inner
            .append_tool_result_message(turn_id, tool_call_id, payload)
    }

    /// Append an instruction message exactly once per turn.
    pub fn ensure_instruction_message(
        &self,
        turn_id: &TurnId,
        role: &str,
        text: &str,
    ) -> Result<String, core::AgentError> {
        self.inner.ensure_instruction_message(turn_id, role, text)
    }

    /// Append a non-user instruction message (repair prompt) to the turn.
    pub fn append_instruction_message(
        &self,
        turn_id: &TurnId,
        role: &str,
        text: &str,
    ) -> Result<String, core::AgentError> {
        self.inner.append_instruction_message(turn_id, role, text)
    }

    /// Run one direct turn. The consumer receives canonical stream events.
    pub fn run_turn(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn core::ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<core::TurnRunReport, core::AgentError> {
        self.inner
            .run_turn(turn_id, correlation_id, consumer, cancel)
    }

    /// One model request inside a turn (coding step when `coding_step`).
    #[allow(clippy::too_many_arguments)]
    pub fn run_turn_step(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn core::ModelStreamConsumer,
        cancel: &CancelToken,
        tool_schemas: &[wind_contracts::dto::ToolSchema],
        coding_step: bool,
    ) -> Result<core::TurnRunReport, core::AgentError> {
        self.inner.run_turn_step(
            turn_id,
            correlation_id,
            consumer,
            cancel,
            tool_schemas,
            coding_step,
        )
    }

    /// Move a turn's execution phase without finalizing it.
    pub fn set_turn_phase(
        &self,
        turn_id: &TurnId,
        phase: TurnPhase,
        correlation_id: &CorrelationId,
    ) -> Result<(), core::AgentError> {
        self.inner.set_turn_phase(turn_id, phase, correlation_id)
    }

    /// Finalize a turn that the coding loop controlled.
    pub fn finalize_turn(
        &self,
        turn_id: &TurnId,
        state: TurnState,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<bool, core::AgentError> {
        self.inner
            .finalize_turn(turn_id, state, reason, correlation_id)
    }

    /// Request cancellation of an in-flight turn.
    pub fn signal_cancel(&self, turn_id: &TurnId) -> bool {
        self.inner.signal_cancel(turn_id)
    }

    pub fn is_running(&self, turn_id: &TurnId) -> bool {
        self.inner.is_running(turn_id)
    }

    /// Startup reconciliation of interrupted model requests.
    pub fn reconcile_interrupted(
        &self,
        correlation_id: &CorrelationId,
    ) -> Result<core::InterruptReport, core::AgentError> {
        self.inner.reconcile_interrupted(correlation_id)
    }
}

/// Legacy no-op consumer.
pub use wind_agent::NullConsumer;

/// Legacy wrapper around the coding loop.
pub struct CodingLoop {
    inner: core::CodingLoop,
}

impl CodingLoop {
    pub fn new(
        runtime: Arc<AgentRuntime>,
        dispatch: Arc<dyn core::ToolDispatch>,
        verifier: Option<Arc<VerificationRunner>>,
        budget: core::CodingBudget,
    ) -> Self {
        let verifier: Option<Arc<dyn core::VerifierPort>> =
            verifier.map(|verifier| verifier as Arc<dyn core::VerifierPort>);
        Self {
            inner: core::CodingLoop::new(Arc::clone(runtime.inner()), dispatch, verifier, budget),
        }
    }

    /// Attach the coding instruction (from `config/agents.toml` or default).
    pub fn with_instruction(mut self, instruction: Option<String>) -> Self {
        self.inner = self.inner.with_instruction(instruction);
        self
    }

    pub fn budget(&self) -> &core::CodingBudget {
        self.inner.budget()
    }

    /// Run one coding turn to completion, suspension or failure.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        turn_id: &TurnId,
        session_id: &SessionId,
        workspace: &dyn core::WorkspaceContext,
        correlation_id: &CorrelationId,
        consumer: &mut dyn core::ModelStreamConsumer,
        cancel: &CancelToken,
        verification: Option<&wind_contracts::tool::VerificationRequest>,
    ) -> Result<core::CodingReport, core::AgentError> {
        self.inner.run(
            turn_id,
            session_id,
            workspace,
            correlation_id,
            consumer,
            cancel,
            verification,
        )
    }
}

/// Legacy wrapper around the deterministic verification runner.
pub struct VerificationRunner {
    inner: core::VerificationRunner,
}

impl VerificationRunner {
    pub fn new(
        storage: Arc<Storage>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        dispatch: Arc<dyn core::ToolDispatch>,
    ) -> Self {
        let events = EventStore::new(Arc::clone(&storage), Arc::clone(&ids), Arc::clone(&clock));
        let repository = Arc::new(StorageTurnRepository::new(
            storage,
            events,
            Arc::clone(&clock),
        ));
        Self {
            inner: core::VerificationRunner::new(repository, ids, clock, dispatch),
        }
    }

    /// Run every criterion and persist the verdict.
    pub fn run(
        &self,
        request: &wind_contracts::tool::VerificationRequest,
        workspace: &dyn core::WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<wind_contracts::tool::VerificationResult, RuntimeError> {
        self.inner.run(request, workspace, cancel)
    }
}

impl core::VerifierPort for VerificationRunner {
    fn run(
        &self,
        request: &wind_contracts::tool::VerificationRequest,
        workspace: &dyn core::WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<wind_contracts::tool::VerificationResult, RuntimeError> {
        VerificationRunner::run(self, request, workspace, cancel)
    }
}

fn tool_call_row(call: core::ModelToolCall) -> ModelToolCallRow {
    ModelToolCallRow {
        call_id: call.call_id,
        request_id: call.request_id,
        turn_id: call.turn_id,
        provider_call_id: call.provider_call_id,
        tool_name: call.tool_name,
        arguments_json: call.arguments_json,
        status: call.status,
        created_at: call.created_at,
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
