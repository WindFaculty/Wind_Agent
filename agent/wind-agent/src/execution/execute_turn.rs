//! Public turn entry points: one direct turn executes exactly one logical
//! model request.
//!
//! ```text
//! CREATED/WAITING_MODEL -> RUNNING/WAITING_MODEL -> COMPLETED | FAILED | CANCELLED
//! ```
//!
//! The corpus of the step lives in the sibling modules (`execution_context`,
//! `model_step`, `response_commit`, `failure_commit`); this file is only the
//! sequence and the public report types.

use crate::completion::CompletionOutput;
use crate::domain::state::TurnState;
use crate::error::AgentError;
use crate::events::EventPointer;
use crate::facade::AgentRuntime;
use crate::ports::context_port::ContextStepState;
use crate::ports::model_port::{AttemptSummary, ModelStreamConsumer};
use std::time::{Duration, Instant};
use wind_kernel::{CorrelationId, Timestamp, TurnId};
use wind_model::domain::{CancelToken, RequestTimeouts, ToolSchema, Usage};

/// What the stream observed before the turn committed its terminal outcome.
///
/// Grouped because these three travel together from `stream_model_step` to
/// exactly one of the two commit paths and are never mixed or defaulted
/// independently. The failed path drops `time_to_first_token` (a dead request
/// reports no latency) but still needs the partial text and the first-token
/// stamp it did reach.
pub(crate) struct StreamObservation {
    pub(crate) partial_text: String,
    pub(crate) first_token_at: Option<Timestamp>,
    pub(crate) time_to_first_token: Option<Duration>,
}

/// Terminal outcome of one direct turn.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnOutcome {
    Completed {
        request_id: String,
        message_id: String,
        finish_reason: String,
        committed: bool,
        output: CompletionOutput,
    },
    Cancelled {
        request_id: String,
        partial_text: String,
        committed: bool,
    },
    Failed {
        request_id: String,
        error_kind: String,
        error_code: String,
        message_safe: String,
        partial_text: String,
        committed: bool,
        /// How long this request held the turn before it failed.
        ///
        /// G3: this is the figure the turn's dead-time budget is charged and the
        /// figure the next attempt's deadline decays from. It travels with the
        /// outcome because the loop has no other clock for the request it just
        /// lost — the request record it would have to query is written after
        /// this is built.
        elapsed_ms: u64,
    },
    /// P2.4: the turn reached a terminal state — by somebody else, while this
    /// request was still in flight — and the answer arrived for a turn that no
    /// longer exists.
    ///
    /// This is deliberately **not** `Failed`. `Failed` means "the request died,
    /// the turn is alive, and the recovery machinery may retry it"; the coding
    /// loop reads it that way — the `TurnOutcome::Failed` arm of
    /// `run_model_step` in `execution_loop/step.rs` charges dead time, nudges
    /// the model and re-issues the request. None of that is available here:
    /// the turn is gone, so a retry has nothing to write to and a nudge appends
    /// a message to a transcript nobody will read.
    ///
    /// `terminal_state` is the state the turn actually holds, so the caller can
    /// name it instead of guessing — a turn cancelled out from under the stream
    /// and a turn another writer already completed are both aborts, but they
    /// are not the same story and they do not deserve the same exit code.
    Aborted {
        request_id: String,
        terminal_state: TurnState,
        partial_text: String,
        committed: bool,
        elapsed_ms: u64,
    },
}

/// Full execution report.
#[derive(Debug, Clone)]
pub struct TurnRunReport {
    pub turn_id: TurnId,
    pub outcome: TurnOutcome,
    pub usage: Usage,
    pub model_id: String,
    pub provider: String,
    pub instance_id: String,
    pub attempts: Vec<AttemptSummary>,
    pub events: Vec<EventPointer>,
    pub estimated_input_tokens: u64,
    pub dropped_history: u64,
    pub duration_ms: u64,
}

impl AgentRuntime {
    /// Run one direct turn. The consumer receives canonical stream events.
    pub fn run_turn(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
    ) -> Result<TurnRunReport, AgentError> {
        let schemas = self.config.tool_schemas.clone();
        // A direct chat turn is one model step: it mints its own lease owner
        // (P01). The coding loop mints one per run and reuses it for every
        // step, so a second runner is refused at the first step instead of
        // after it has spent a model call.
        let lease_owner = self.new_runner_id();
        self.run_turn_step(
            turn_id,
            correlation_id,
            consumer,
            cancel,
            &schemas,
            false,
            &lease_owner,
        )
    }

    /// One model request inside a turn. In `coding_step` mode a response that
    /// contains tool calls leaves the turn non-terminal (WAITING_TOOL) so the
    /// coding loop can execute them and call the model again.
    #[allow(clippy::too_many_arguments)]
    pub fn run_turn_step(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
        tool_schemas: &[ToolSchema],
        coding_step: bool,
        lease_owner: &str,
    ) -> Result<TurnRunReport, AgentError> {
        self.run_turn_step_with_context(
            turn_id,
            correlation_id,
            consumer,
            cancel,
            tool_schemas,
            coding_step,
            &ContextStepState::default(),
            None,
            lease_owner,
        )
    }

    /// One model request with the P16 task-scoped step state (working set
    /// observations and curated evidence) forwarded to the context port.
    ///
    /// `timeouts` is the Phase C per-request deadline override the coding loop
    /// derives from the turn's remaining budget. `None` keeps the timeouts the
    /// agent was configured with.
    ///
    /// `lease_owner` is the identity of the run asking to start this step
    /// (P01). The durable turn lease is claimed here, in TX1, so a second
    /// runner of the same turn is refused before any model call.
    #[allow(clippy::too_many_arguments)]
    pub fn run_turn_step_with_context(
        &self,
        turn_id: &TurnId,
        correlation_id: &CorrelationId,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
        tool_schemas: &[ToolSchema],
        coding_step: bool,
        step: &ContextStepState,
        timeouts: Option<RequestTimeouts>,
        lease_owner: &str,
    ) -> Result<TurnRunReport, AgentError> {
        let started = Instant::now();
        let context = self.prepare_turn_step(turn_id, coding_step, correlation_id, step)?;
        // P2.1a: honour a durable cancel request before spending anything.
        //
        // `prepare_turn_step` already loaded the turn, so this costs no extra
        // query, and it fires on both paths: a direct chat turn and every
        // iteration of the coding loop. Setting the token is the whole fix —
        // from here the request is dispatched, the provider sees a cancelled
        // token, and `fail_response` writes the terminal state and the
        // `turn.cancelled` event through the same path an in-process Ctrl-C
        // takes. There is deliberately no second cancellation path to keep
        // correct.
        //
        // The request row is still written. That is accurate rather than
        // wasteful: a request was planned, and it was cancelled.
        if context.turn.cancel_requested {
            cancel.cancel();
        }
        let plan = self.plan_model_step(
            &context,
            turn_id,
            tool_schemas,
            correlation_id,
            coding_step,
            timeouts,
            lease_owner,
        )?;

        // TX1: request persisted (REQUESTED) + turn RUNNING/WAITING_MODEL.
        let mut report_events = self.start_model_step(&plan)?;

        // TX2: mark dispatched before transport. A false result means the
        // request reached a terminal state (for example a durable cancel)
        // between TX1 and TX2; the provider must not be called.
        self.dispatch_model_step(&plan, &mut report_events)?;

        // Execute the model port outside any transaction.
        let stream = self.stream_model_step(&plan, consumer, cancel);
        let observation = StreamObservation {
            partial_text: stream.partial_text,
            first_token_at: stream.first_token_at,
            time_to_first_token: stream.time_to_first_token,
        };
        match stream.result {
            Ok(outcome) => self.commit_successful_response(
                &plan,
                &context,
                outcome,
                observation,
                report_events,
                started,
            ),
            Err(error) => self.commit_failed_response(
                &plan,
                &context,
                error,
                observation,
                report_events,
                started,
            ),
        }
    }
}
