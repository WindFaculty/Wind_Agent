//! The tool step: execute one batch of validated tool calls produced by a
//! coding model response. Every call, including a denied or failed one, counts
//! against the budget.
//!
//! P21.2: a workspace mutation first passes the anti-hallucination gate. A
//! blocked mutation never reaches the tool runtime, is reported to the model
//! as a structured error and is never silently suppressed.

use crate::domain::budget::{budget_verdict, CodingBudget, Limit, Verdict};
use crate::error::AgentError;
use crate::execution::duplicate_calls::{DuplicatePolicy, DuplicateVerdict, ToolCallFingerprint};
use crate::execution::working_set_tracker::WorkingSetTracker;
use crate::facade::AgentRuntime;
use crate::ports::context_port::ContextAgentState;
use crate::ports::mutation_gate::{
    GateRequirement, MutationGatePort, MutationGateRequest, MutationVerdict,
};
use crate::ports::tool_port::{ToolDispatch, ToolDispatchOutcome, WorkspaceContext};
use crate::ports::turn_repository::ModelToolCall;
use serde_json::{json, Value};
use wind_kernel::{ErrorCode, OperationId, RuntimeError, SessionId, ToolCallId, TurnId};
use wind_model::domain::CancelToken;
use wind_tooling::domain::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, SideEffectClass, ToolCallScope, ToolResult,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod latency_probe;

/// Everything a batch needs from the current loop iteration.
pub(crate) struct ToolBatchRequest<'a> {
    pub(crate) turn_id: &'a TurnId,
    pub(crate) session_id: &'a SessionId,
    pub(crate) workspace: &'a dyn WorkspaceContext,
    pub(crate) cancel: &'a CancelToken,
    pub(crate) calls: &'a [ModelToolCall],
    pub(crate) budget: &'a CodingBudget,
    /// P21.2: task text and phase driving the anti-hallucination gate.
    pub(crate) task: &'a str,
    pub(crate) phase: ContextAgentState,
    pub(crate) failure: bool,
    /// P21.2 gate. `None` keeps the pre-P21 behavior (no gate configured).
    pub(crate) mutation_gate: Option<&'a dyn MutationGatePort>,
}

/// Loop counters the batch mutates.
pub(crate) struct ToolBatchState {
    pub(crate) tool_calls_used: u32,
    pub(crate) last_progress_tool_call: u32,
    /// Progress consumed at the start of the previous model's tool batch.
    pub(crate) tool_budget_progress_mark: u32,
    pub(crate) effects_observed: bool,
    /// Read-only calls suppressed as duplicates (P15.1).
    pub(crate) duplicate_calls: u32,
    /// Effectful calls attempted; gates verification reuse (P15.3).
    pub(crate) effect_revision: u64,
    /// P21.2: workspace mutations dispatched.
    pub(crate) mutations: u32,
    /// P21.2: mutations blocked by the anti-hallucination gate.
    pub(crate) blocked_mutations: u32,
    /// P21.2: blocked because the target hash was stale or unknown.
    pub(crate) stale_evidence_blocks: u32,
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

/// Execute one batch of validated tool calls.
///
/// ## Why this loop is sequential, and what would have to change first
///
/// A batch costs `N x per-call latency`: `latency_probe` measures 40.9/80.8/
/// 162.8/324.3 ms for N = 1/2/4/8 against a 40 ms dispatch, i.e. a flat
/// ~40.5 ms per call with no overlap. Dispatching the batch concurrently is
/// therefore the obvious optimization, and it is blocked by four properties of
/// this loop, each of which is a decision a call makes about the calls before
/// it:
///
/// 1. **The duplicate window is invalidated by the first effectful call**
///    (`duplicates.invalidate()` below). A read that ran before a write is not
///    equivalent to the same read after it, so a concurrent read could be
///    answered from a cache the write already invalidated — a stale result
///    reported as current.
/// 2. **The P21.2 mutation gate reads the working set** (`tracker.observed_file`
///    in `evaluate_mutation_gate`). A `read_file` and the `edit_file` that
///    depends on its hash routinely arrive in the *same* batch. The gate allows
///    the edit only because the read already published the hash; concurrently,
///    the edit can be adjudicated against a target nobody has read, and the
///    model is told to go read a file it already asked for and that already ran.
///    `reversing_the_read_and_the_mutation_changes_the_gate_verdict` shows the
///    verdict really does hinge on this order.
/// 3. **The budget verdict is recomputed per call** against a revision counter
///    that only advances in call order, so "did this batch do work" is itself a
///    function of the order the calls ran in.
/// 4. **A `WaitingApproval` exit abandons the rest of the batch.** Calls after
///    an approval-gated one must not have run; concurrent dispatch would already
///    have executed them.
///
/// Grouping *consecutive read-only calls* and keeping effectful calls as
/// barriers is the safe subset, and it is what the duplicate-suppression
/// invariant already implies. It is not implemented here: `ToolDispatch` is a
/// sync trait, so it would need threads, and the read path is already the cheap
/// side of the batch — the tools that dominate latency are the process-spawning
/// ones (`exec`, `verify`, `git_*`), which are effectful and stay serial
/// regardless. The measurement apparatus is in `tool_step/latency_probe.rs` so
/// the next person to consider this has numbers instead of an assumption.
pub(crate) fn execute_tool_batch(
    runtime: &AgentRuntime,
    dispatch: &dyn ToolDispatch,
    request: &ToolBatchRequest<'_>,
    state: &mut ToolBatchState,
    duplicates: &mut DuplicatePolicy,
    tracker: &mut WorkingSetTracker,
) -> Result<Option<ToolBatchExit>, AgentError> {
    // Give one batch credit for the previous batch's real work. Within a
    // productive batch, one failed or duplicate call must not erase all its
    // successful reads before the model can receive their results. A batch
    // with no successful dispatch cannot renew this credit; the hard ceiling
    // applies to every call, including errors and suppressed duplicates.
    let inherited_progress = state.last_progress_tool_call > state.tool_budget_progress_mark;
    state.tool_budget_progress_mark = state.last_progress_tool_call;
    for row in request.calls {
        if request.cancel.is_cancelled() {
            return Ok(Some(ToolBatchExit::Cancelled));
        }
        state.tool_calls_used += 1;
        if let Verdict::Stop(reason) = budget_verdict(
            Limit::ToolCalls,
            request.budget,
            state.tool_calls_used,
            inherited_progress || state.last_progress_tool_call > state.tool_budget_progress_mark,
        ) {
            return Ok(Some(ToolBatchExit::BudgetExhausted {
                reason: reason.to_string(),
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
        let effect_class = dispatch.tool_effect_class(&row.tool_name);
        let effectful = match effect_class {
            Some((class, spawns_process)) => class.mutates() || spawns_process,
            // An unregistered tool cannot execute (the pipeline rejects it
            // before any effect), so it is not evidence of a side effect.
            None => false,
        };
        let mut gate_impact: Vec<String> = Vec::new();
        if effectful {
            // P21.2: a workspace mutation passes the anti-hallucination gate
            // before the runtime sees it. The gate needs an identified target
            // with a known, fresh hash, authoritative L1 evidence and a risk
            // classification; high-risk targets also need an L2 impact
            // analysis. A block is data for the model, never a silent
            // suppression, and it never changes state.
            if let Some((SideEffectClass::WorkspaceMutation, _)) = effect_class {
                match evaluate_mutation_gate(request, row, &arguments, tracker)? {
                    MutationVerdict::Block { reason, missing } => {
                        state.blocked_mutations += 1;
                        // A stale-evidence block is one where the target *was*
                        // identified but its hash/freshness was not known or no
                        // longer current. A never-identified target is a
                        // target-gate block, not stale evidence.
                        if missing.contains(&GateRequirement::FreshHash)
                            && !missing.contains(&GateRequirement::TargetIdentified)
                        {
                            state.stale_evidence_blocks += 1;
                        }
                        runtime.append_tool_result_message(
                            request.turn_id,
                            &provider_call_id,
                            json!({
                                "tool_call_id": row.call_id,
                                "tool_name": row.tool_name,
                                "error": {
                                    "code": "MUTATION_GATE_BLOCKED",
                                    "message": reason,
                                    "missing": missing
                                        .iter()
                                        .map(|requirement| requirement.as_str())
                                        .collect::<Vec<_>>(),
                                    "guidance": "read the target first (the runtime then knows \
                                                 its content hash) or work inside the analyzed \
                                                 targets, then retry the mutation",
                                },
                            }),
                        )?;
                        continue;
                    }
                    MutationVerdict::Allow { impact } => {
                        state.mutations += 1;
                        gate_impact = impact;
                    }
                }
            }
            // An attempted effectful action keeps completion fail-closed,
            // including a denied operation the task still required.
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
                if succeeded && (!effectful || result.effect_status != EffectStatus::NotApplied) {
                    state.last_progress_tool_call = state.tool_calls_used;
                }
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
                let mut payload = tool_result_payload(row, &result);
                if !gate_impact.is_empty() {
                    // P21.2: the planner's L2 impact analysis travels with the
                    // mutation it authorized.
                    payload["l2_impact"] = json!(gate_impact);
                }
                runtime.append_tool_result_message(request.turn_id, &provider_call_id, payload)?;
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
        // The arguments were written by the model, so unparseable JSON here is
        // a provider problem. Reporting it as `StorageError` under "database
        // integrity check failed" sends an operator to investigate storage for
        // a fault in the prompt or the provider's decoder.
        RuntimeError::new(
            ErrorCode::ProviderMalformedStream,
            format!(
                "provider emitted unparseable tool arguments for tool {:?}: {error}",
                row.tool_name
            ),
            "corr_agent",
        )
        .into()
    })
}

/// P21.2: adjudicate every mutation path of one call. The call is allowed only
/// when every path passes; the L2 impact lines of the allowed paths travel with
/// the mutation.
fn evaluate_mutation_gate(
    request: &ToolBatchRequest<'_>,
    row: &ModelToolCall,
    arguments: &Value,
    tracker: &WorkingSetTracker,
) -> Result<MutationVerdict, AgentError> {
    let Some(gate) = request.mutation_gate else {
        return Ok(MutationVerdict::Allow { impact: Vec::new() });
    };
    let paths = mutation_paths(arguments);
    if paths.is_empty() {
        // The call names no path. A workspace mutation always does; a call
        // that does not is rejected by the tool schema itself.
        return Ok(MutationVerdict::Allow { impact: Vec::new() });
    }
    let symbol = arguments
        .get("symbol")
        .and_then(Value::as_str)
        .filter(|symbol| !symbol.trim().is_empty())
        .map(str::to_string);
    let mut impact = Vec::new();
    for path in paths {
        let observed = tracker.observed_file(&path);
        let gate_request = MutationGateRequest {
            task: request.task.to_string(),
            tool_name: row.tool_name.clone(),
            path,
            symbol: symbol.clone(),
            phase: request.phase,
            failure: request.failure,
            observed: observed.is_some(),
            observed_hash: observed.and_then(|(_, hash)| hash),
        };
        match gate.gate(&gate_request)? {
            MutationVerdict::Allow { impact: lines } => impact.extend(lines),
            MutationVerdict::Block { reason, missing } => {
                return Ok(MutationVerdict::Block { reason, missing });
            }
        }
    }
    Ok(MutationVerdict::Allow { impact })
}

/// The workspace-relative paths a mutation call touches. `write_file` and
/// `edit_file` carry `path`; `apply_patch` carries `edits[].path`. The first
/// occurrence order is preserved and duplicates collapse.
fn mutation_paths(arguments: &Value) -> Vec<String> {
    let mut paths: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let normalized = raw.replace('\\', "/");
        let trimmed = normalized.trim().trim_start_matches("./");
        if !trimmed.is_empty() && !paths.iter().any(|known| known == trimmed) {
            paths.push(trimmed.to_string());
        }
    };
    if let Some(path) = arguments.get("path").and_then(Value::as_str) {
        push(path);
    }
    if let Some(edits) = arguments.get("edits").and_then(Value::as_array) {
        for edit in edits {
            if let Some(path) = edit.get("path").and_then(Value::as_str) {
                push(path);
            }
        }
    }
    paths
}

fn canonical_call(
    turn_id: &TurnId,
    workspace: &dyn WorkspaceContext,
    row: &ModelToolCall,
    arguments: Value,
) -> Result<CanonicalToolCall, AgentError> {
    Ok(CanonicalToolCall {
        tool_call_id: ToolCallId::new(row.call_id.clone()).map_err(|error| {
            // The call id came from the provider's response. A row that does
            // not parse as a `ToolCallId` is malformed output, not a corrupt
            // record — see `parse_arguments` for the same reasoning.
            RuntimeError::new(
                ErrorCode::ProviderMalformedStream,
                format!(
                    "provider emitted a malformed tool call id {:?}: {error}",
                    row.call_id
                ),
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
