//! Coding agent loop: model -> tool -> model (G04-10..G04-12).
//!
//! The loop owns budget, cancellation and completion semantics. It never
//! decides completion from model text: a turn becomes `COMPLETED` only after
//! the deterministic verification criteria pass.

use crate::completion::completion_output::CompletionOutput;
use crate::completion::recovery_nudge::{unusable_output_feedback, MAX_UNUSABLE_ROUNDS};
use crate::domain::budget::CodingBudget;
use crate::domain::state::{TurnPhase, TurnState};
use crate::error::AgentError;
use crate::execution::execute_turn::TurnOutcome;
use crate::execution::tool_step::{
    execute_tool_batch, ToolBatchExit, ToolBatchRequest, ToolBatchState,
};
use crate::facade::AgentRuntime;
use crate::ports::model_port::ModelStreamConsumer;
use crate::ports::tool_port::{ToolDispatch, WorkspaceContext};
use crate::ports::verifier_port::VerifierPort;
use crate::termination::{stop_condition, timeout};
use crate::verification::{VerificationRequest, VerificationResult};
use std::sync::Arc;
use std::time::Instant;
use wind_kernel::{CorrelationId, OperationId, SessionId, TurnId};
use wind_model::domain::CancelToken;

/// Terminal (or suspended) state of one coding run.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub enum CodingOutcome {
    Completed {
        verification: Option<VerificationResult>,
        tool_calls: u32,
        model_calls: u32,
    },
    WaitingApproval {
        operation_id: OperationId,
        approval_id: String,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CodingReport {
    pub turn_id: TurnId,
    pub outcome: CodingOutcome,
    pub tool_calls: u32,
    pub model_calls: u32,
    pub duration_ms: u64,
}

/// The coding loop.
pub struct CodingLoop {
    runtime: Arc<AgentRuntime>,
    dispatch: Arc<dyn ToolDispatch>,
    verifier: Option<Arc<dyn VerifierPort>>,
    budget: CodingBudget,
    /// Trusted coding instruction prepended to the turn once (idempotent
    /// across resume). `None` disables it.
    coding_instruction: Option<String>,
}

impl CodingLoop {
    pub fn new(
        runtime: Arc<AgentRuntime>,
        dispatch: Arc<dyn ToolDispatch>,
        verifier: Option<Arc<dyn VerifierPort>>,
        budget: CodingBudget,
    ) -> Self {
        Self {
            runtime,
            dispatch,
            verifier,
            budget,
            coding_instruction: None,
        }
    }

    /// Attach the coding instruction (from `config/agents.toml` or the
    /// default). The instruction is a trusted TaskTurn channel message.
    pub fn with_instruction(mut self, instruction: Option<String>) -> Self {
        self.coding_instruction = instruction;
        self
    }

    pub fn budget(&self) -> &CodingBudget {
        &self.budget
    }

    /// Run one coding turn to completion, suspension or failure.
    #[allow(clippy::too_many_arguments)]
    pub fn run(
        &self,
        turn_id: &TurnId,
        session_id: &SessionId,
        workspace: &dyn WorkspaceContext,
        correlation_id: &CorrelationId,
        consumer: &mut dyn ModelStreamConsumer,
        cancel: &CancelToken,
        verification: Option<&VerificationRequest>,
    ) -> Result<CodingReport, AgentError> {
        let started = Instant::now();
        let schemas = self.dispatch.tool_schemas();
        // The coding instruction is part of the conversation the model sees,
        // but it is runtime-owned: insert it once per turn (a resume must not
        // duplicate it).
        if let Some(instruction) = &self.coding_instruction {
            if !instruction.trim().is_empty() {
                self.runtime
                    .ensure_instruction_message(turn_id, "user", instruction.trim())?;
            }
        }
        let mut model_calls = 0u32;
        let mut tool_calls_used = 0u32;
        let mut repairs = 0u32;
        // Consecutive model responses that carried no usable output. Bounded so
        // an empty/truncated provider loop cannot spin until the budget dies
        // without a specific reason (G04 invariant I15).
        let mut unusable_rounds = 0u32;
        // True once the model proposed an operation that can mutate state or
        // spawn a process. A turn with effects can never complete without a
        // deterministic verification plan (G04-12).
        let mut effects_observed = false;

        loop {
            if cancel.is_cancelled() {
                self.finalize(
                    turn_id,
                    TurnState::Cancelled,
                    Some("cancelled"),
                    correlation_id,
                )?;
                return Ok(self.report(
                    turn_id,
                    CodingOutcome::Cancelled,
                    tool_calls_used,
                    model_calls,
                    started,
                ));
            }
            if timeout::wall_clock_exhausted(started, self.budget.max_wall_ms) {
                let reason = stop_condition::WALL_CLOCK_REASON.to_string();
                self.finalize(turn_id, TurnState::Failed, Some(&reason), correlation_id)?;
                return Ok(self.report(
                    turn_id,
                    CodingOutcome::Failed { reason },
                    tool_calls_used,
                    model_calls,
                    started,
                ));
            }
            if stop_condition::model_call_budget_exhausted(model_calls, self.budget.max_model_calls)
            {
                let reason = stop_condition::MODEL_BUDGET_REASON.to_string();
                self.finalize(turn_id, TurnState::Failed, Some(&reason), correlation_id)?;
                return Ok(self.report(
                    turn_id,
                    CodingOutcome::Failed { reason },
                    tool_calls_used,
                    model_calls,
                    started,
                ));
            }

            let step = self.runtime.run_turn_step(
                turn_id,
                correlation_id,
                consumer,
                cancel,
                &schemas,
                true,
            )?;
            model_calls += 1;

            match step.outcome {
                TurnOutcome::Completed {
                    request_id, output, ..
                } => {
                    let calls = self.runtime.tool_calls_for_request(&request_id)?;
                    if calls.is_empty() {
                        // No tool call: decide whether the response is even
                        // usable as a final answer. Empty, reasoning-only and
                        // truncated responses are not answers (I15); the model
                        // gets bounded, specific feedback instead of a
                        // premature verification attempt.
                        match output {
                            CompletionOutput::Empty
                            | CompletionOutput::ReasoningOnly
                            | CompletionOutput::Truncated => {
                                unusable_rounds += 1;
                                if unusable_rounds > MAX_UNUSABLE_ROUNDS {
                                    let reason = format!(
                                        "model produced no usable output after {unusable_rounds} \
                                         attempts (last: {})",
                                        output.as_str()
                                    );
                                    self.finalize(
                                        turn_id,
                                        TurnState::Failed,
                                        Some(&reason),
                                        correlation_id,
                                    )?;
                                    return Ok(self.report(
                                        turn_id,
                                        CodingOutcome::Failed { reason },
                                        tool_calls_used,
                                        model_calls,
                                        started,
                                    ));
                                }
                                self.runtime.append_instruction_message(
                                    turn_id,
                                    "user",
                                    &unusable_output_feedback(output, unusable_rounds),
                                )?;
                                continue;
                            }
                            CompletionOutput::Filtered => {
                                let reason =
                                    "provider blocked the model response with a content filter"
                                        .to_string();
                                self.finalize(
                                    turn_id,
                                    TurnState::Failed,
                                    Some(&reason),
                                    correlation_id,
                                )?;
                                return Ok(self.report(
                                    turn_id,
                                    CodingOutcome::Failed { reason },
                                    tool_calls_used,
                                    model_calls,
                                    started,
                                ));
                            }
                            CompletionOutput::Text | CompletionOutput::ToolCalls => {}
                        }
                        unusable_rounds = 0;
                        // Model produced a final answer: deterministic
                        // verification decides whether the turn completes.
                        if let (Some(verifier), Some(request)) =
                            (self.verifier.as_ref(), verification)
                        {
                            match verifier.run(request, workspace, cancel) {
                                Ok(result) => {
                                    let passed = result.is_pass();
                                    if passed {
                                        self.finalize(
                                            turn_id,
                                            TurnState::Completed,
                                            None,
                                            correlation_id,
                                        )?;
                                        return Ok(self.report(
                                            turn_id,
                                            CodingOutcome::Completed {
                                                verification: Some(result),
                                                tool_calls: tool_calls_used,
                                                model_calls,
                                            },
                                            tool_calls_used,
                                            model_calls,
                                            started,
                                        ));
                                    }
                                    if repairs >= self.budget.max_repair_rounds {
                                        let reason =
                                            "verification failed and repair budget exhausted"
                                                .to_string();
                                        self.finalize(
                                            turn_id,
                                            TurnState::Failed,
                                            Some(&reason),
                                            correlation_id,
                                        )?;
                                        return Ok(self.report(
                                            turn_id,
                                            CodingOutcome::Failed { reason },
                                            tool_calls_used,
                                            model_calls,
                                            started,
                                        ));
                                    }
                                    repairs += 1;
                                    self.runtime.append_instruction_message(
                                        turn_id,
                                        "user",
                                        &format!(
                                            "Verification failed (repair round {repairs}). Evidence: {}",
                                            serde_json::to_string(&result.results)
                                                .unwrap_or_default()
                                        ),
                                    )?;
                                    continue;
                                }
                                Err(error) => {
                                    if repairs >= self.budget.max_repair_rounds {
                                        let reason = format!("verification could not run: {error}");
                                        self.finalize(
                                            turn_id,
                                            TurnState::Failed,
                                            Some(&reason),
                                            correlation_id,
                                        )?;
                                        return Ok(self.report(
                                            turn_id,
                                            CodingOutcome::Failed { reason },
                                            tool_calls_used,
                                            model_calls,
                                            started,
                                        ));
                                    }
                                    repairs += 1;
                                    // The model must see why the verification
                                    // could not run; otherwise the repair
                                    // round is blind and burns budget.
                                    self.runtime.append_instruction_message(
                                        turn_id,
                                        "user",
                                        &format!(
                                            "Verification could not run (repair round {repairs}). \
                                             Error: {}. Fix the environment or command, then \
                                             continue.",
                                            error.message_safe
                                        ),
                                    )?;
                                    continue;
                                }
                            }
                        }
                        if verification.is_some() && self.verifier.is_none() {
                            let reason = "verification plan provided but no verifier is configured"
                                .to_string();
                            self.finalize(
                                turn_id,
                                TurnState::Failed,
                                Some(&reason),
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::Failed { reason },
                                tool_calls_used,
                                model_calls,
                                started,
                            ));
                        }
                        if effects_observed {
                            // G04-12: COMPLETED requires execution finished +
                            // verification passed + evidence persisted. A task
                            // that touched files or processes without a
                            // verification plan is FAILED, never COMPLETED.
                            let reason = "task performed side-effecting operations but no \
                                          verification plan was provided; a coding task cannot \
                                          be COMPLETED without deterministic verification"
                                .to_string();
                            self.finalize(
                                turn_id,
                                TurnState::Failed,
                                Some(&reason),
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::Failed { reason },
                                tool_calls_used,
                                model_calls,
                                started,
                            ));
                        }
                        self.finalize(turn_id, TurnState::Completed, None, correlation_id)?;
                        return Ok(self.report(
                            turn_id,
                            CodingOutcome::Completed {
                                verification: None,
                                tool_calls: tool_calls_used,
                                model_calls,
                            },
                            tool_calls_used,
                            model_calls,
                            started,
                        ));
                    }

                    // Execute the batch sequentially. Every call, including a
                    // denied or failed one, counts against the budget.
                    let mut state = ToolBatchState {
                        tool_calls_used,
                        effects_observed,
                    };
                    let exit = execute_tool_batch(
                        self.runtime.as_ref(),
                        self.dispatch.as_ref(),
                        &ToolBatchRequest {
                            turn_id,
                            session_id,
                            workspace,
                            cancel,
                            calls: &calls,
                            budget: &self.budget,
                        },
                        &mut state,
                    )?;
                    tool_calls_used = state.tool_calls_used;
                    effects_observed = state.effects_observed;
                    match exit {
                        None => {}
                        Some(ToolBatchExit::WaitingApproval {
                            operation_id,
                            approval_id,
                        }) => {
                            self.runtime.set_turn_phase(
                                turn_id,
                                TurnPhase::WaitingApproval,
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::WaitingApproval {
                                    operation_id,
                                    approval_id,
                                },
                                tool_calls_used,
                                model_calls,
                                started,
                            ));
                        }
                        Some(ToolBatchExit::Cancelled) => {
                            self.finalize(
                                turn_id,
                                TurnState::Cancelled,
                                Some("cancelled"),
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::Cancelled,
                                tool_calls_used,
                                model_calls,
                                started,
                            ));
                        }
                        Some(ToolBatchExit::BudgetExhausted { reason }) => {
                            self.finalize(
                                turn_id,
                                TurnState::Failed,
                                Some(&reason),
                                correlation_id,
                            )?;
                            return Ok(self.report(
                                turn_id,
                                CodingOutcome::Failed { reason },
                                tool_calls_used,
                                model_calls,
                                started,
                            ));
                        }
                    }
                }
                TurnOutcome::Cancelled { .. } => {
                    return Ok(self.report(
                        turn_id,
                        CodingOutcome::Cancelled,
                        tool_calls_used,
                        model_calls,
                        started,
                    ));
                }
                TurnOutcome::Failed { message_safe, .. } => {
                    return Ok(self.report(
                        turn_id,
                        CodingOutcome::Failed {
                            reason: message_safe,
                        },
                        tool_calls_used,
                        model_calls,
                        started,
                    ));
                }
            }
        }
    }

    fn finalize(
        &self,
        turn_id: &TurnId,
        state: TurnState,
        reason: Option<&str>,
        correlation_id: &CorrelationId,
    ) -> Result<(), AgentError> {
        self.runtime
            .finalize_turn(turn_id, state, reason, correlation_id)?;
        Ok(())
    }

    fn report(
        &self,
        turn_id: &TurnId,
        outcome: CodingOutcome,
        tool_calls: u32,
        model_calls: u32,
        started: Instant,
    ) -> CodingReport {
        CodingReport {
            turn_id: turn_id.clone(),
            outcome,
            tool_calls,
            model_calls,
            duration_ms: started.elapsed().as_millis() as u64,
        }
    }
}
