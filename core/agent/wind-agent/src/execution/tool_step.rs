//! The tool step: execute one batch of validated tool calls produced by a
//! coding model response. Every call, including a denied or failed one, counts
//! against the budget.

use crate::domain::budget::CodingBudget;
use crate::error::AgentError;
use crate::execution::duplicate_calls::{DuplicatePolicy, DuplicateVerdict, ToolCallFingerprint};
use crate::execution::working_set_tracker::WorkingSetTracker;
use crate::facade::AgentRuntime;
use crate::ports::tool_port::{ToolDispatch, ToolDispatchOutcome, WorkspaceContext};
use crate::ports::turn_repository::ModelToolCall;
use crate::termination::stop_condition;
use serde_json::{json, Value};
use wind_kernel::{ErrorCode, OperationId, RuntimeError, SessionId, ToolCallId, TurnId};
use wind_model::domain::CancelToken;
use wind_tooling::domain::{CanonicalToolCall, ExecutionOutcome, ToolCallScope, ToolResult};

/// Everything a batch needs from the current loop iteration.
pub(crate) struct ToolBatchRequest<'a> {
    pub(crate) turn_id: &'a TurnId,
    pub(crate) session_id: &'a SessionId,
    pub(crate) workspace: &'a dyn WorkspaceContext,
    pub(crate) cancel: &'a CancelToken,
    pub(crate) calls: &'a [ModelToolCall],
    pub(crate) budget: &'a CodingBudget,
}

/// Loop counters the batch mutates.
pub(crate) struct ToolBatchState {
    pub(crate) tool_calls_used: u32,
    pub(crate) effects_observed: bool,
    /// Read-only calls suppressed as duplicates (P15.1).
    pub(crate) duplicate_calls: u32,
    /// Effectful calls attempted; gates verification reuse (P15.3).
    pub(crate) effect_revision: u64,
}

/// Why a batch stopped before finishing all calls.
pub(crate) enum ToolBatchExit {
    WaitingApproval {
        operation_id: OperationId,
        approval_id: String,
    },
    Cancelled,
    BudgetExhausted {
        reason: String,
    },
}

pub(crate) fn execute_tool_batch(
    runtime: &AgentRuntime,
    dispatch: &dyn ToolDispatch,
    request: &ToolBatchRequest<'_>,
    state: &mut ToolBatchState,
    duplicates: &mut DuplicatePolicy,
    tracker: &mut WorkingSetTracker,
) -> Result<Option<ToolBatchExit>, AgentError> {
    for row in request.calls {
        if request.cancel.is_cancelled() {
            return Ok(Some(ToolBatchExit::Cancelled));
        }
        state.tool_calls_used += 1;
        if stop_condition::tool_call_budget_exhausted(
            state.tool_calls_used,
            request.budget.max_tool_calls,
        ) {
            return Ok(Some(ToolBatchExit::BudgetExhausted {
                reason: stop_condition::TOOL_BUDGET_REASON.to_string(),
            }));
        }
        let provider_call_id = row
            .provider_call_id
            .clone()
            .unwrap_or_else(|| format!("call_{}", row.tool_name));
        // I06: a tool call the normalizer marked invalid is never dispatched.
        // The model receives a structured error it can act on instead.
        if row.status != "validated" {
            runtime.append_tool_result_message(
                request.turn_id,
                &provider_call_id,
                json!({
                    "tool_call_id": row.call_id,
                    "tool_name": row.tool_name,
                    "error": {
                        "code": "INVALID_TOOL_ARGUMENTS",
                        "message": "tool call was rejected before execution: \
                                    arguments were not valid JSON for this tool",
                    },
                }),
            )?;
            continue;
        }
        let arguments: Value = parse_arguments(row)?;
        let effectful = match dispatch.tool_effect_class(&row.tool_name) {
            Some((class, spawns_process)) => class.mutates() || spawns_process,
            // An unregistered tool cannot execute (the pipeline rejects it
            // before any effect), so it is not evidence of a side effect.
            None => false,
        };
        if effectful {
            state.effects_observed = true;
            state.effect_revision += 1;
            // The read cache is only valid until the next effectful action.
            duplicates.invalidate();
        } else {
            let fingerprint = ToolCallFingerprint::from_json(&row.tool_name, &row.arguments_json);
            if let DuplicateVerdict::Suppressed {
                previous_call_id,
                previous_summary,
            } = duplicates.check(&fingerprint)
            {
                // P15.1: the exact read-only call already ran and the context
                // did not change; dispatch is skipped and the model is told
                // which result still applies.
                state.duplicate_calls += 1;
                runtime.append_tool_result_message(
                    request.turn_id,
                    &provider_call_id,
                    json!({
                        "tool_call_id": row.call_id,
                        "tool_name": row.tool_name,
                        "ok": true,
                        "duplicate": true,
                        "previous_call_id": previous_call_id,
                        "summary": "duplicate call suppressed: the previous result still applies",
                        "previous_summary": previous_summary,
                    }),
                )?;
                continue;
            }
        }
        let call = canonical_call(request.turn_id, request.workspace, row, arguments.clone())?;
        match dispatch.dispatch_call(&call, request.session_id, request.workspace, request.cancel) {
            Ok(ToolDispatchOutcome::Completed(result)) => {
                let fingerprint =
                    ToolCallFingerprint::from_json(&row.tool_name, &row.arguments_json);
                let succeeded = result.execution_outcome == ExecutionOutcome::Succeeded;
                if !effectful {
                    duplicates.record_executed(
                        fingerprint,
                        &row.call_id,
                        &result.output.summary,
                        succeeded,
                    );
                }
                tracker.observe_tool_call(
                    &row.tool_name,
                    &arguments,
                    succeeded,
                    captured_hash(&result),
                );
                runtime.append_tool_result_message(
                    request.turn_id,
                    &provider_call_id,
                    tool_result_payload(row, &result),
                )?;
            }
            Ok(ToolDispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }) => {
                return Ok(Some(ToolBatchExit::WaitingApproval {
                    operation_id,
                    approval_id,
                }));
            }
            Err(error) => {
                // Tool errors are data for the model, not a task completion.
                let fingerprint =
                    ToolCallFingerprint::from_json(&row.tool_name, &row.arguments_json);
                if !effectful {
                    duplicates.record_executed(
                        fingerprint,
                        &row.call_id,
                        &error.message_safe,
                        false,
                    );
                }
                tracker.observe_tool_call(&row.tool_name, &arguments, false, None);
                runtime.append_tool_result_message(
                    request.turn_id,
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
    Ok(None)
}

fn parse_arguments(row: &ModelToolCall) -> Result<Value, AgentError> {
    serde_json::from_str(&row.arguments_json).map_err(|error| {
        RuntimeError::new(
            ErrorCode::StorageError,
            format!("database integrity check failed: tool arguments: {error}"),
            "corr_agent",
        )
        .into()
    })
}

fn canonical_call(
    turn_id: &TurnId,
    workspace: &dyn WorkspaceContext,
    row: &ModelToolCall,
    arguments: Value,
) -> Result<CanonicalToolCall, AgentError> {
    Ok(CanonicalToolCall {
        tool_call_id: ToolCallId::new(row.call_id.clone()).map_err(|error| {
            RuntimeError::new(
                ErrorCode::StorageError,
                format!("database integrity check failed: {error}"),
                "corr_agent",
            )
        })?,
        model_request_id: row.request_id.clone(),
        model_response_index: 0,
        tool_name: row.tool_name.clone(),
        normalized_arguments: arguments,
        scope: ToolCallScope {
            workspace_id: workspace.workspace_id().clone(),
            turn_id: turn_id.clone(),
        },
    })
}

/// The content hash a tool captured for the file it touched, when it
/// published one: `read_file` reports `content_hash`, `write_file`/`edit_file`
/// report `after_hash`. The hash is what makes the working-set entry
/// revalidatable after a restart (P19.3).
fn captured_hash(result: &ToolResult) -> Option<String> {
    result
        .output
        .data
        .as_ref()
        .and_then(|data| data.get("content_hash").or_else(|| data.get("after_hash")))
        .and_then(Value::as_str)
        .filter(|hash| !hash.trim().is_empty())
        .map(str::to_string)
}

/// Model-facing tool result payload. Compact and structured: the durable
/// ledger keeps the full [`ToolResult`] (attempt id, evidence), while the
/// model only needs the outcome, summary, output data and error. Duplicated
/// evidence is not re-sent; artifacts stay addressable.
fn tool_result_payload(row: &ModelToolCall, result: &ToolResult) -> serde_json::Value {
    let ok = result.execution_outcome == ExecutionOutcome::Succeeded;
    let mut payload = json!({
        "tool_call_id": row.call_id,
        "tool_name": row.tool_name,
        "ok": ok,
        "summary": result.output.summary,
        "output": result.output.data.clone().unwrap_or(serde_json::Value::Null),
    });
    if !result.output.artifact_refs.is_empty() {
        payload["artifacts"] = json!(result
            .output
            .artifact_refs
            .iter()
            .map(|artifact| artifact.as_str())
            .collect::<Vec<_>>());
    }
    if let Some(error) = &result.error {
        payload["error"] = json!({
            "code": error.code.as_str(),
            "message": error.message_safe,
        });
    }
    payload
}

/// True when a tool result should stop automatic continuation (unresolved
/// side effect requires review).
pub fn result_requires_review(result: &ToolResult) -> bool {
    result.execution_outcome == ExecutionOutcome::Failed
        || result.effect_status == wind_tooling::domain::EffectStatus::Unknown
}
