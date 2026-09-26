//! Turn persistence port.
//!
//! The agent decides *what* transition is valid (see
//! [`crate::domain::turn_state`]); this port guarantees the atomic
//! compare-and-set and durable recording. Every method that mutates state
//! takes the fully-composed request the agent built and either applies all of
//! it or none of it.
//!
//! Two shapes exist:
//!
//! * [`TurnTransaction`] — operations inside a caller-owned transaction
//!   (`turn.submit`, `turn.cancel`): the caller owns the unit of work and the
//!   agent drives it step by step.
//! * [`TurnRepository`] — agent-owned units of work (model steps, commits,
//!   finalization, reconciliation, verification runs): the port opens and
//!   commits the transaction itself.

use crate::domain::state::{TurnPhase, TurnState, VerificationState};
use crate::domain::turn_state::{TransitionIntent, TransitionResult, TurnSnapshot};
use crate::events::{EventPointer, EventSpec};
use crate::ports::session_reader::SessionSnapshot;
use wind_kernel::{CorrelationId, RuntimeError, SessionId, TaskId, Timestamp, TurnId};

/// One durable transcript message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnMessage {
    pub message_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub ordinal: u64,
    pub role: String,
    pub blocks_json: String,
    pub partial: bool,
    pub created_at: Timestamp,
}

/// One normalized model tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelToolCall {
    pub call_id: String,
    pub request_id: String,
    pub turn_id: TurnId,
    pub provider_call_id: Option<String>,
    pub tool_name: String,
    pub arguments_json: String,
    pub status: String,
    pub created_at: Timestamp,
}

/// A model request row's reconciliation-relevant view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelRequestInfo {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub state: String,
}

/// Durable usage for one request. `None` means UNKNOWN, never zero.
#[derive(Debug, Clone, PartialEq)]
pub struct UsageRecord {
    pub request_id: String,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub cost_usd: Option<f64>,
    pub cost_source: Option<String>,
    pub pricing_source: Option<String>,
    pub pricing_version: Option<String>,
    pub recorded_at: Timestamp,
}

/// One durable verification run.
#[derive(Debug, Clone, PartialEq)]
pub struct VerificationRun {
    pub verification_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub task_id: Option<TaskId>,
    pub plan_version: u32,
    pub state: VerificationState,
    pub criteria_json: String,
    pub result_json: Option<String>,
    pub started_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// A new turn row (inside a caller transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewTurn {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub ordinal: u64,
    pub state: TurnState,
    pub execution_phase: Option<TurnPhase>,
    pub revision: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A new model request row; the adapter records the fixed initial fields
/// (REQUESTED, attempt 1, uncommitted, no timestamps but `requested_at`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewModelRequest {
    pub request_id: String,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub provider_instance: String,
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
    pub strategy: String,
    pub correlation_id: CorrelationId,
    pub requested_at: Timestamp,
}

/// The route that actually served a request (a fallback candidate may differ
/// from the one persisted before dispatch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestRoute {
    pub instance_id: String,
    pub provider: String,
    pub model_id: String,
    pub provider_model_id: String,
}

/// Atomic start of one model step: guarded transition to RUNNING plus the
/// REQUESTED request row and its event.
#[derive(Debug, Clone)]
pub struct StartModelStepRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub request: NewModelRequest,
    pub event: EventSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StartModelStepResult {
    pub started: bool,
    pub events: Vec<EventPointer>,
}

/// Atomic dispatch marker (REQUESTED -> DISPATCHED) plus its event.
#[derive(Debug, Clone)]
pub struct DispatchModelStepRequest {
    pub request_id: String,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub event: EventSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DispatchModelStepResult {
    pub dispatched: bool,
    pub event: Option<EventPointer>,
}

/// Atomic success commit: the transition decided by the agent, request
/// completion, usage, assistant transcript, normalized tool calls and the
/// response/terminal events.
#[derive(Debug, Clone)]
pub struct CompleteResponseRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub transition: TransitionIntent,
    pub request_id: String,
    pub committed: bool,
    pub route: RequestRoute,
    pub finish_reason: String,
    pub response_json: String,
    pub usage: UsageRecord,
    pub assistant_message: TurnMessage,
    pub tool_calls: Vec<ModelToolCall>,
    pub tool_call_events: Vec<EventSpec>,
    pub response_event: EventSpec,
    /// Present for COMPLETED / FAILED direct turns; absent for
    /// WAITING_TOOL / VERIFYING phase-only commits.
    pub terminal_event: Option<EventSpec>,
}

/// What a failed model request does to its turn. It mirrors
/// [`TransitionIntent`]'s vocabulary: a request either finalizes the turn or it
/// does not.
///
/// Before Phase A there was no way to say "the request died, the turn lives":
/// every provider error went straight to `turn.failed`, which is why one request
/// timeout killed a turn that had already done 27 model calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FailOutcome {
    /// Record `request FAILED` and the request event, leave the turn RUNNING.
    /// No terminal turn event is emitted and the turn is not finalized.
    KeepRunning,
    /// Finalize the turn to this terminal state (and emit the turn event).
    Finish(TurnState),
}

/// Atomic failure commit: request failure/cancellation, the turn transition the
/// agent decided ([`FailOutcome`]) and the matching events.
#[derive(Debug, Clone)]
pub struct FailResponseRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub outcome: FailOutcome,
    pub request_id: String,
    pub committed: bool,
    pub error_kind: String,
    pub error_code: String,
    pub message_safe: String,
    pub request_event: EventSpec,
    /// Absent when the turn survives (`FailOutcome::KeepRunning`).
    pub turn_event: Option<EventSpec>,
}

/// Result of a commit that includes a turn transition: the port applies the
/// agent's intent atomically and reports what actually happened.
#[derive(Debug, Clone, PartialEq)]
pub struct CommitResult {
    pub transition: TransitionResult,
    pub events: Vec<EventPointer>,
}

/// Finalize a turn the coding loop/session controlled.
#[derive(Debug, Clone)]
pub struct FinalizeTurnRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub state: TurnState,
    pub event: EventSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FinalizeTurnResult {
    pub changed: bool,
    pub event: Option<EventPointer>,
}

/// Move a turn's execution phase without finalizing it.
#[derive(Debug, Clone)]
pub struct SetPhaseRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub phase: TurnPhase,
    pub event: EventSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SetPhaseResult {
    pub changed: bool,
    pub event: Option<EventPointer>,
}

/// Clear the recovery hold on a held turn so the same logical turn can be
/// continued by a non-interactive caller.
#[derive(Debug, Clone)]
pub struct ClearHoldRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub event: EventSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ClearHoldResult {
    pub cleared: bool,
    pub event: Option<EventPointer>,
}

/// Interrupt one non-terminal model request during startup reconciliation.
#[derive(Debug, Clone)]
pub struct InterruptRequestRequest {
    pub request_id: String,
    pub session_id: SessionId,
    pub correlation_id: CorrelationId,
    pub event: EventSpec,
}

#[derive(Debug, Clone, PartialEq)]
pub struct InterruptRequestResult {
    pub changed: bool,
    pub event: Option<EventPointer>,
}

/// Operations inside a caller-owned transaction. The agent drives the steps;
/// the implementation owns the concrete transaction handle.
pub trait TurnTransaction {
    fn session(&mut self, session_id: &SessionId) -> Result<Option<SessionSnapshot>, RuntimeError>;

    fn turn(&mut self, turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError>;

    fn max_turn_ordinal(&mut self, session_id: &SessionId) -> Result<u64, RuntimeError>;

    fn insert_turn(&mut self, turn: NewTurn) -> Result<(), RuntimeError>;

    fn insert_message(&mut self, message: TurnMessage) -> Result<(), RuntimeError>;

    /// Storage-specific crash boundary between the state mutation and the
    /// event append (fault-injection suites rely on the exact position).
    fn after_mutation_checkpoint(&mut self);

    fn requests_for_turn(
        &mut self,
        turn_id: &TurnId,
    ) -> Result<Vec<ModelRequestInfo>, RuntimeError>;

    fn finish_turn(
        &mut self,
        turn_id: &TurnId,
        state: TurnState,
        at: Timestamp,
    ) -> Result<bool, RuntimeError>;

    fn cancel_request(&mut self, request_id: &str, at: Timestamp) -> Result<bool, RuntimeError>;

    fn append_event(
        &mut self,
        session_id: &SessionId,
        correlation_id: &CorrelationId,
        spec: EventSpec,
    ) -> Result<EventPointer, RuntimeError>;
}

/// Agent-owned persistence: reads plus atomic units of work. Implementations
/// guarantee the compare-and-set; the agent already decided validity.
pub trait TurnRepository: Send + Sync {
    fn turn(&self, turn_id: &TurnId) -> Result<Option<TurnSnapshot>, RuntimeError>;

    fn max_turn_ordinal(&self, session_id: &SessionId) -> Result<u64, RuntimeError>;

    fn turn_messages(&self, turn_id: &TurnId) -> Result<Vec<TurnMessage>, RuntimeError>;

    fn session_messages(
        &self,
        session_id: &SessionId,
        limit: u64,
    ) -> Result<Vec<TurnMessage>, RuntimeError>;

    fn max_message_ordinal(&self, turn_id: &TurnId) -> Result<Option<u64>, RuntimeError>;

    fn tool_calls_for_turn(&self, turn_id: &TurnId) -> Result<Vec<ModelToolCall>, RuntimeError>;

    fn tool_calls_for_request(&self, request_id: &str) -> Result<Vec<ModelToolCall>, RuntimeError>;

    fn nonterminal_requests(&self) -> Result<Vec<ModelRequestInfo>, RuntimeError>;

    fn verification_run_count(&self, turn_id: &TurnId) -> Result<u32, RuntimeError>;

    fn insert_message(&self, message: TurnMessage) -> Result<(), RuntimeError>;

    fn start_model_step(
        &self,
        request: StartModelStepRequest,
    ) -> Result<StartModelStepResult, RuntimeError>;

    fn dispatch_model_step(
        &self,
        request: DispatchModelStepRequest,
    ) -> Result<DispatchModelStepResult, RuntimeError>;

    fn complete_response(
        &self,
        request: CompleteResponseRequest,
    ) -> Result<CommitResult, RuntimeError>;

    fn fail_response(&self, request: FailResponseRequest) -> Result<CommitResult, RuntimeError>;

    fn finalize_turn(
        &self,
        request: FinalizeTurnRequest,
    ) -> Result<FinalizeTurnResult, RuntimeError>;

    fn set_turn_phase(&self, request: SetPhaseRequest) -> Result<SetPhaseResult, RuntimeError>;

    fn clear_turn_hold(&self, request: ClearHoldRequest) -> Result<ClearHoldResult, RuntimeError>;

    fn interrupt_request(
        &self,
        request: InterruptRequestRequest,
    ) -> Result<InterruptRequestResult, RuntimeError>;

    fn start_verification_run(&self, run: VerificationRun) -> Result<(), RuntimeError>;

    fn finish_verification_run(
        &self,
        verification_id: &str,
        state: VerificationState,
        result_json: &str,
        finished_at: Timestamp,
    ) -> Result<(), RuntimeError>;
}
