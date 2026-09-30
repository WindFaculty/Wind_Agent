//! The two repository traits — the whole contract with the composition root.
//!
//! * [`TurnTransaction`] — operations inside a *caller-owned* transaction
//!   (`turn.submit`, `turn.cancel`): the caller owns the unit of work and the
//!   agent drives it step by step.
//! * [`TurnRepository`] — *agent-owned* units of work (model steps, commits,
//!   finalization, reconciliation, verification runs): the port opens and
//!   commits the transaction itself.

use crate::domain::state::{TurnState, VerificationState};
use crate::domain::turn_state::TurnSnapshot;
use crate::ports::session_reader::SessionSnapshot;
use wind_kernel::{CorrelationId, RuntimeError, SessionId, Timestamp, TurnId};

use super::commits::{
    ClearHoldRequest, ClearHoldResult, CommitResult, CompleteResponseRequest,
    DispatchModelStepRequest, DispatchModelStepResult, FailResponseRequest, FinalizeTurnRequest,
    FinalizeTurnResult, InterruptRequestRequest, InterruptRequestResult, SetPhaseRequest,
    SetPhaseResult, StartModelStepRequest, StartModelStepResult,
};
use super::records::{ModelRequestInfo, ModelToolCall, NewTurn, TurnMessage, VerificationRun};
use crate::events::{EventPointer, EventSpec};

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

    /// P2.1a: record a request to cancel a non-terminal turn, leaving its state
    /// untouched. `false` when the turn is already terminal or a request was
    /// already recorded (the first ask wins). Only the turn's own runner may
    /// write the terminal state, so a cancel raised from another process is a
    /// request rather than a decision.
    fn request_turn_cancel(
        &mut self,
        turn_id: &TurnId,
        reason: Option<&str>,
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

    /// The newest `limit` messages of a session, ordered oldest-first.
    ///
    /// P1.2: "newest", not "oldest". The ordering is ascending so the result
    /// is directly replayable, but the window covers the *tail* of the session.
    /// A window may open mid tool-exchange, so callers must pair it with a
    /// window-aware pass rather than assuming every result has its call.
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
