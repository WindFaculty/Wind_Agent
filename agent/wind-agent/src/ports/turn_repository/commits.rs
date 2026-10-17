//! Atomic units of work: one request struct per "apply all of it or none of
//! it" operation, plus the result the port reports back.
//!
//! Every struct here is consumed by exactly one method of
//! [`super::port::TurnRepository`]. The pairing is mechanical: `FooRequest` goes
//! in, `FooResult` comes out. The request structs never decide validity — the
//! agent decides that first (see [`crate::domain::turn_state`]) and the port
//! applies it under a compare-and-set.

use crate::domain::state::{TurnPhase, TurnState};
use crate::domain::turn_state::{TransitionIntent, TransitionResult};
use crate::events::{EventPointer, EventSpec};
use wind_kernel::{CorrelationId, SessionId, Timestamp, TurnId};

use super::records::{ModelToolCall, NewModelRequest, RequestRoute, TurnMessage, UsageRecord};

/// Atomic start of one model step: guarded transition to RUNNING plus the
/// REQUESTED request row and its event.
#[derive(Debug, Clone)]
pub struct StartModelStepRequest {
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub request: NewModelRequest,
    pub event: EventSpec,
    /// Identity of the run asking to start this step (P01). The durable turn
    /// lease is held by this value, so the second runner of the same turn is
    /// refused instead of starting a duplicate model call.
    pub lease_owner: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StartModelStepResult {
    pub started: bool,
    /// Set when `started == false` because another runner holds the turn's
    /// lease. `None` means the turn was already terminal.
    pub leased_by: Option<String>,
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
    /// When the request first streamed visible output, observed in memory
    /// because the stream runs outside every transaction. `None` when the
    /// request produced no user-facing token.
    pub first_token_at: Option<Timestamp>,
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
    /// When the request first streamed visible output before it failed.
    /// `None` is the informative case: a request that died with no visible
    /// token is exactly what a first-token deadline is supposed to catch.
    pub first_token_at: Option<Timestamp>,
    /// Whatever usage the stream had accumulated when it died. The provider
    /// billed those tokens, so dropping them made a request that burned its
    /// whole deadline look free. `None` when the failure carried no usage at
    /// all (a connection error, a cancellation); a usage whose fields are all
    /// `None` is the different case of "the provider reported nothing".
    pub partial_usage: Option<UsageRecord>,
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
