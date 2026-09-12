//! Coding agent loop: model -> tool -> model (G04-10..G04-12).
//!
//! The loop owns budget, cancellation and completion semantics. It never
//! decides completion from model text: a turn becomes `COMPLETED` only after
//! the deterministic verification criteria pass.

use crate::error::AgentError;
use crate::service::AgentRuntime;
use crate::verification::VerificationRunner;
use serde_json::json;
use std::sync::Arc;
use std::time::Instant;
use wind_contracts::dto::{
    CanonicalToolCall, ExecutionOutcome, ToolCallScope, ToolResult, ToolSchema,
};
use wind_contracts::model::CancelToken;
use wind_contracts::tool::VerificationResult;
use wind_domain::{OperationId, RuntimeError, SessionId, ToolCallId, TurnId, TurnState};
use wind_workspace::ResolvedWorkspaceContext;

/// Port implemented by the composition root: dispatch through the single tool
/// pipeline. The agent runtime cannot call a tool any other way.
pub trait ToolDispatch: Send + Sync {
    fn tool_schemas(&self) -> Vec<ToolSchema>;

    /// Side-effect classification of a tool, used for completion semantics.
    /// Returns `(side_effect_class, spawns_process)`. `None` means the
    /// dispatcher cannot classify the tool; the loop then treats any dispatch
    /// as effectful and requires deterministic verification.
    fn tool_effect_class(
        &self,
        _tool_name: &str,
    ) -> Option<(wind_contracts::tool::SideEffectClass, bool)> {
        None
    }

    fn dispatch_call(
        &self,
        call: &CanonicalToolCall,
        session_id: &SessionId,
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError>;

    /// Resume an operation that was waiting for approval.
    fn resume_operation(
        &self,
        operation_id: &OperationId,
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError>;
}

#[derive(Debug, Clone)]
pub enum ToolDispatchOutcome {
    Completed(ToolResult),
    WaitingApproval {
        operation_id: OperationId,
        approval_id: String,
    },
}

/// Hard limits of one coding turn (G04 §10).
#[derive(Debug, Clone)]
pub struct CodingBudget {
    pub max_model_calls: u32,
    pub max_tool_calls: u32,
    pub max_repair_rounds: u32,
    pub max_wall_ms: u64,
}

impl Default for CodingBudget {
    fn default() -> Self {
        Self {
            max_model_calls: 12,
            max_tool_calls: 20,
            max_repair_rounds: 2,
            max_wall_ms: 15 * 60 * 1000,
        }
    }
}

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
    verifier: Option<Arc<VerificationRunner>>,
    budget: CodingBudget,
}

impl CodingLoop {
    pub fn new(
        runtime: Arc<AgentRuntime>,
        dispatch: Arc<dyn ToolDispatch>,
        verifier: Option<Arc<VerificationRunner>>,
        budget: CodingBudget,
    ) -> Self {
        Self {
            runtime,
            dispatch,
            verifier,
            budget,
        }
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
        workspace: &ResolvedWorkspaceContext,
        correlation_id: &wind_domain::CorrelationId,
        consumer: &mut dyn wind_model_gateway::GatewayConsumer,
        cancel: &CancelToken,
        verification: Option<&wind_contracts::tool::VerificationRequest>,
    ) -> Result<CodingReport, AgentError> {
        let started = Instant::now();
        let schemas = self.dispatch.tool_schemas();
        let mut model_calls = 0u32;
        let mut tool_calls_used = 0u32;
        let mut repairs = 0u32;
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
            if started.elapsed().as_millis() as u64 >= self.budget.max_wall_ms {
                let reason = "wall-clock budget exhausted".to_string();
                self.finalize(turn_id, TurnState::Failed, Some(&reason), correlation_id)?;
                return Ok(self.report(
                    turn_id,
                    CodingOutcome::Failed { reason },
                    tool_calls_used,
                    model_calls,
                    started,
                ));
            }
            if model_calls >= self.budget.max_model_calls {
                let reason = "model call budget exhausted".to_string();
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
                crate::types::TurnOutcome::Completed { request_id, .. } => {
                    let calls = self.runtime.tool_calls_for_request(&request_id)?;
                    if calls.is_empty() {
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
                    for row in &calls {
                        let effectful = match self.dispatch.tool_effect_class(&row.tool_name) {
                            Some((class, spawns_process)) => class.mutates() || spawns_process,
                            None => true,
                        };
                        if effectful {
                            effects_observed = true;
                        }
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
                        tool_calls_used += 1;
                        if tool_calls_used > self.budget.max_tool_calls {
                            let reason = "tool call budget exhausted".to_string();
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
                        let call = canonical_call(turn_id, workspace, row)?;
                        let provider_call_id = row
                            .provider_call_id
                            .clone()
                            .unwrap_or_else(|| format!("call_{}", row.tool_name));
                        match self
                            .dispatch
                            .dispatch_call(&call, session_id, workspace, cancel)
                        {
                            Ok(ToolDispatchOutcome::Completed(result)) => {
                                self.runtime.append_tool_result_message(
                                    turn_id,
                                    &provider_call_id,
                                    json!({
                                        "tool_call_id": row.call_id,
                                        "tool_name": row.tool_name,
                                        "result": serde_json::to_value(&result)
                                            .unwrap_or(serde_json::Value::Null),
                                    }),
                                )?;
                            }
                            Ok(ToolDispatchOutcome::WaitingApproval {
                                operation_id,
                                approval_id,
                            }) => {
                                self.runtime.set_turn_phase(
                                    turn_id,
                                    wind_domain::TurnPhase::WaitingApproval,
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
                            Err(error) => {
                                // Tool errors are data for the model, not a
                                // task completion.
                                self.runtime.append_tool_result_message(
                                    turn_id,
                                    &provider_call_id,
                                    json!({
                                        "tool_call_id": row.call_id,
                                        "tool_name": row.tool_name,
                                        "error": {
                                            "code": error.code.as_str(),
                                            "message": error.message_safe,
                                        },
                                    }),
                                )?;
                            }
                        }
                    }
                }
                crate::types::TurnOutcome::Cancelled { .. } => {
                    return Ok(self.report(
                        turn_id,
                        CodingOutcome::Cancelled,
                        tool_calls_used,
                        model_calls,
                        started,
                    ));
                }
                crate::types::TurnOutcome::Failed { message_safe, .. } => {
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
        correlation_id: &wind_domain::CorrelationId,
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

fn canonical_call(
    turn_id: &TurnId,
    workspace: &ResolvedWorkspaceContext,
    row: &wind_storage::ModelToolCallRow,
) -> Result<CanonicalToolCall, AgentError> {
    let arguments: serde_json::Value = serde_json::from_str(&row.arguments_json)
        .map_err(|error| wind_storage::StorageError::Corrupt(format!("tool arguments: {error}")))?;
    Ok(CanonicalToolCall {
        tool_call_id: ToolCallId::new(row.call_id.clone())
            .map_err(|error| wind_storage::StorageError::Corrupt(error.to_string()))?,
        model_request_id: row.request_id.clone(),
        model_response_index: 0,
        tool_name: row.tool_name.clone(),
        normalized_arguments: arguments,
        scope: ToolCallScope {
            workspace_id: workspace.workspace_id.clone(),
            turn_id: turn_id.clone(),
        },
    })
}

/// True when a tool result should stop automatic continuation (unresolved
/// side effect requires review).
pub fn result_requires_review(result: &ToolResult) -> bool {
    result.execution_outcome == ExecutionOutcome::Failed
        || result.effect_status == wind_contracts::dto::EffectStatus::Unknown
}
