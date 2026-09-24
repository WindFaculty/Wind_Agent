//! Authorized execution and receipt persistence: the only place the executor
//! side effect happens, plus the terminal result bookkeeping.

use crate::persistence::{
    ToolAttemptRepository, ToolAttemptRow, ToolOperationRepository, ToolResultRepository,
    ToolResultRow,
};
use crate::tools::error::ToolError;
use crate::tools::pipeline::events::append_tool_event;
use crate::tools::pipeline::ToolPipeline;
use crate::tools::registry::{Tool, ToolRunContext};
use serde_json::{json, Value};
use wind_kernel::{ErrorCode, OperationId, RuntimeError};
use wind_model::domain::CancelToken;
use wind_security::{
    Capability, CapabilityDecision, CapabilityRequest, PolicyDecision, SandboxPlan,
};
use wind_tooling::domain::ToolOutcome;
use wind_tooling::domain::{
    EffectStatus, ExecutionOutcome, SideEffectClass, ToolEvidence, ToolOperation, ToolOutput,
    ToolResult,
};
use wind_tooling::execution::{bound_output, collect_artifact_refs, effect_tag, execution_tag};
use wind_tooling::lifecycle::{attempt_state_for, TransitionResult};
use wind_tooling::ToolOperationState;
use wind_workspace::ResolvedWorkspaceContext;

/// One broker observation of a dispatch: the typed request, the decision
/// recorded to the audit chain, and whether a non-ALLOW decision blocks the
/// dispatch.
struct BrokerGate {
    request: CapabilityRequest,
    decision: CapabilityDecision,
    enforce: bool,
}

fn clean_broker_path(path: &str) -> String {
    path.strip_prefix("\\\\?\\")
        .filter(|rest| {
            let bytes = rest.as_bytes();
            bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
        })
        .unwrap_or(path)
        .to_string()
}

impl ToolPipeline {
    /// P03: map a tool operation to a typed capability request and ask the
    /// broker to decide it. `None` when no broker is attached or the operation
    /// has no capability the broker models.
    ///
    /// Every capability decided by the broker (file read/write and process
    /// execution) is enforced fail-closed: if the broker returns DENY or
    /// REQUIRE_APPROVAL, the tool is blocked and the denial audited.
    fn broker_gate(
        &self,
        operation: &ToolOperation,
        tool: &dyn Tool,
        workspace: &ResolvedWorkspaceContext,
        broker: &wind_security::CapabilityBroker,
    ) -> Option<BrokerGate> {
        let definition = tool.definition();
        let cwd_str = workspace.canonical_root.display().to_string();
        let cwd_clean = cwd_str.strip_prefix(r"\\?\").unwrap_or(&cwd_str);
        let mut arguments = json!({
            "args": operation.arguments.get("args").cloned().unwrap_or(json!([])),
            "cwd": cwd_clean,
        });
        if !arguments["args"].is_array() {
            arguments["args"] = json!([]);
        }
        arguments["operation"] = operation.arguments.clone();

        let (capability, resource) = if definition.spawns_process {
            return None;
        } else {
            let cap = match operation.side_effect_class {
                SideEffectClass::ReadOnly => Capability::FileRead,
                SideEffectClass::WorkspaceMutation => Capability::FileWrite,
                _ => {
                    let request = CapabilityRequest::new(
                        format!("tool:{}", definition.tool_id),
                        Capability::ProcessRunTyped,
                        definition.tool_id.clone(),
                        arguments,
                    )
                    .with_session(operation.session_id.as_str())
                    .with_task(definition.tool_id.clone());
                    return Some(BrokerGate {
                        request,
                        decision: CapabilityDecision::deny(
                            Capability::ProcessRunTyped,
                            definition.tool_id.clone(),
                            "deny.tool.unmapped_side_effect",
                            "tool side-effect class is not mapped to an allowed capability",
                            wind_security::RiskLevel::High,
                        ),
                        enforce: true,
                    });
                }
            };
            let paths = tool.resource_paths(&operation.arguments);
            for path in &paths {
                let path = clean_broker_path(path);
                let req = CapabilityRequest::new(
                    format!("tool:{}", definition.tool_id),
                    cap,
                    path,
                    operation.arguments.clone(),
                )
                .with_session(operation.session_id.as_str())
                .with_task(definition.tool_id.clone());
                let dec = broker.evaluate(&req);
                if !dec.is_allow() {
                    return Some(BrokerGate {
                        request: req,
                        decision: dec,
                        enforce: true,
                    });
                }
            }
            let res = paths
                .into_iter()
                .next()
                .map(|path| clean_broker_path(&path))
                .unwrap_or_else(|| {
                    clean_broker_path(&workspace.canonical_root.display().to_string())
                });
            (cap, res)
        };

        let request = CapabilityRequest::new(
            format!("tool:{}", definition.tool_id),
            capability,
            resource,
            arguments,
        )
        .with_session(operation.session_id.as_str())
        .with_task(definition.tool_id.clone());
        let decision = broker.evaluate(&request);
        Some(BrokerGate {
            request,
            decision,
            enforce: true,
        })
    }

    pub(crate) fn execute_authorized(
        &self,
        operation: &ToolOperation,
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
        sandbox_plan: &SandboxPlan,
    ) -> Result<super::DispatchOutcome, ToolError> {
        if cancel.is_cancelled() {
            self.transition(
                operation,
                ToolOperationState::Authorized,
                ToolOperationState::Cancelled,
            )?;
            return Err(ToolError::Cancelled);
        }
        let tool = self
            .registry
            .resolve(&operation.tool_id)
            .ok_or_else(|| ToolError::UnknownTool(operation.tool_id.clone()))?;

        let attempt_id = self.next_attempt_id(operation)?;
        let attempt_number = self.next_attempt_number(operation)?;
        let now = self.clock.now();

        // Persist PREPARED + DISPATCHING + dispatch marker *before* the side
        // effect. Approval redemption commits in the same transaction.
        let operation_for_tx = operation.clone();
        let approval = self.approval.clone();
        let attempt_id_for_tx = attempt_id.clone();
        let sandbox_profile = sandbox_plan.profile.as_str().to_string();
        self.storage.commit({
            let session_id = operation.session_id.clone();
            let turn_id = operation.turn_id.clone();
            let events = self.events.clone();
            move |tx| {
                ToolAttemptRepository.insert(
                    tx,
                    &ToolAttemptRow {
                        attempt_id: attempt_id_for_tx.clone(),
                        operation_id: operation_for_tx.operation_id.clone(),
                        attempt_number,
                        state: wind_tooling::ToolAttemptState::Prepared,
                        runtime_generation: sandbox_profile.clone(),
                        dispatch_marker_at: None,
                        process_id: None,
                        os_pid: None,
                        started_at: None,
                        finished_at: None,
                        execution_outcome: None,
                        effect_status: None,
                        exit_code: None,
                        output_json: None,
                        error_json: None,
                    },
                )?;
                if operation_for_tx.state == ToolOperationState::WaitingApproval {
                    approval
                        .vet_in_tx(tx, &operation_for_tx, now)
                        .map_err(|error| {
                            wind_platform::database::StorageError::Invariant(error.to_string())
                        })?;
                    ToolOperationRepository.transition(
                        tx,
                        &operation_for_tx.operation_id,
                        ToolOperationState::WaitingApproval,
                        ToolOperationState::Authorized,
                        now,
                    )?;
                }
                let authorization = TransitionResult::new(
                    ToolOperationState::Authorized,
                    ToolOperationState::Dispatching,
                    ToolOperationRepository.transition(
                        tx,
                        &operation_for_tx.operation_id,
                        ToolOperationState::Authorized,
                        ToolOperationState::Dispatching,
                        now,
                    )?,
                );
                if !authorization.changed {
                    return Err(wind_platform::database::StorageError::Constraint(format!(
                        "operation {} is not AUTHORIZED",
                        operation_for_tx.operation_id
                    )));
                }
                let marked = ToolAttemptRepository.mark_dispatching(
                    tx,
                    &attempt_id_for_tx,
                    wind_tooling::ToolAttemptState::Prepared,
                    now,
                )?;
                if !marked {
                    return Err(wind_platform::database::StorageError::Constraint(
                        "attempt was not PREPARED".to_string(),
                    ));
                }
                append_tool_event(
                    &events,
                    tx,
                    "tool.operation.dispatching",
                    &session_id,
                    turn_id.as_ref(),
                    json!({
                        "operation_id": operation_for_tx.operation_id.as_str(),
                        "attempt_id": attempt_id_for_tx,
                        "tool_id": operation_for_tx.tool_id,
                        "sandbox_profile": sandbox_profile,
                    }),
                )
                .map_err(|error| {
                    wind_platform::database::StorageError::Invariant(error.to_string())
                })?;
                Ok(())
            }
        })?;

        // Crash after this point may have produced a side effect; recovery
        // will resolve it to OUTCOME_UNKNOWN unless a receipt is persisted.

        // P03: every authorized dispatch is decided by the capability broker.
        // A non-ALLOW decision on a file or process effect is fail-closed: the tool never
        // runs and the denial is audited.
        let scoped_broker = self
            .broker
            .as_ref()
            .map(|broker| broker.scoped_for_workspace(&workspace.canonical_root));
        let Some(broker) = scoped_broker.as_ref() else {
            let error = ToolError::PolicyDenied(
                "operation strictly requires an authoritative capability broker".to_string(),
            );
            self.finish_failed_effect(operation, &attempt_id, &error, EffectStatus::NotApplied)?;
            return Err(error);
        };
        let broker_gate = self.broker_gate(operation, tool.as_ref(), workspace, broker);
        if let Some(gate) = &broker_gate {
            if gate.enforce && !gate.decision.is_allow() {
                broker
                    .record_external(&gate.request, "tool.dispatch", "DENIED", &gate.decision)
                    .map_err(|error| {
                        ToolError::Io(format!("broker audit record failed on DENY: {error}"))
                    })?;
                let error = ToolError::PolicyDenied(gate.decision.reason.clone());
                self.finish_failed_effect(
                    operation,
                    &attempt_id,
                    &error,
                    EffectStatus::NotApplied,
                )?;
                return Err(error);
            }
        }

        // Revalidate path targets and cancellation immediately before the
        // side effect (TOCTOU window minimized).
        if let Err(error) =
            revalidate_paths(workspace, &operation.arguments, operation.side_effect_class)
        {
            self.finish_failed(operation, &attempt_id, &error, EffectStatus::NotApplied)?;
            return Err(error);
        }
        if cancel.is_cancelled() {
            self.finish_cancelled(operation, &attempt_id)?;
            return Err(ToolError::Cancelled);
        }

        // Execute outside any transaction. The start observer records process
        // ownership the moment a child starts.
        self.metrics
            .executor_invocations
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let process_capture = self.process_capture(operation, &attempt_id);
        self.processes
            .set_start_observer(Some(std::sync::Arc::new(move |process_id, pid| {
                process_capture.record(process_id, pid);
            })));
        let mut context = ToolRunContext {
            operation,
            workspace,
            attempt_id: &attempt_id,
            cancel,
            spill: self.spill.as_deref(),
            sandbox: sandbox_plan,
            intelligence: self.intelligence.as_deref(),
            broker,
        };
        let outcome = tool.execute(&mut context);
        self.processes.set_start_observer(None);

        // P03: append the effect result to the broker's audit chain (fail-closed if audit fails).
        if let Some(gate) = &broker_gate {
            let result = match &outcome {
                Ok(_) => "SUCCEEDED",
                Err(error) if error.is_cancelled() => "CANCELLED",
                Err(_) => "FAILED",
            };
            broker
                .record_external(&gate.request, "tool.dispatch", result, &gate.decision)
                .map_err(|error| ToolError::Io(format!("broker audit append failed: {error}")))?;
        }

        match outcome {
            Ok(outcome) => {
                if operation.side_effect_class == SideEffectClass::WorkspaceMutation {
                    wind_platform::database::crash_if(
                        wind_platform::database::FaultPoint::AfterToolEffect,
                    );
                }
                // P20.1: a workspace mutation invalidates indexed facts. The
                // refresh is incremental (content hash), so only the touched
                // files are re-parsed before the next symbol query.
                if operation.side_effect_class == SideEffectClass::WorkspaceMutation {
                    let paths = if tool.definition().spawns_process {
                        Vec::new()
                    } else {
                        tool.resource_paths(&operation.arguments)
                    };
                    self.refresh_intelligence(&paths);
                }
                self.finish_succeeded(operation, &attempt_id, outcome)
            }
            Err(error) if error.is_cancelled() => {
                self.finish_cancelled(operation, &attempt_id)?;
                Err(error)
            }
            Err(error) => {
                let effect = match error {
                    ToolError::PreconditionChanged(_) | ToolError::Conflict(_) => {
                        EffectStatus::NotApplied
                    }
                    _ => EffectStatus::Unknown,
                };
                self.finish_failed_effect(operation, &attempt_id, &error, effect)?;
                Err(error)
            }
        }
    }

    fn finish_succeeded(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        outcome: ToolOutcome,
    ) -> Result<super::DispatchOutcome, ToolError> {
        let ok = outcome
            .output
            .get("ok")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let execution = if ok {
            ExecutionOutcome::Succeeded
        } else {
            ExecutionOutcome::Failed
        };
        let effect = outcome.effect_status;
        let final_state = if ok {
            ToolOperationState::Succeeded
        } else {
            ToolOperationState::Failed
        };
        self.persist_receipt(
            operation,
            attempt_id,
            final_state,
            execution,
            effect,
            &outcome,
            None,
        )
    }

    fn finish_failed(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        error: &ToolError,
        effect: EffectStatus,
    ) -> Result<(), ToolError> {
        self.finish_failed_effect(operation, attempt_id, error, effect)
    }

    fn finish_failed_effect(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        error: &ToolError,
        effect: EffectStatus,
    ) -> Result<(), ToolError> {
        let outcome = ToolOutcome::new(
            json!({"ok": false, "error": error.message_safe()}),
            error.message_safe(),
            effect,
        );
        let execution = match error {
            ToolError::Cancelled => ExecutionOutcome::Cancelled,
            _ => ExecutionOutcome::Failed,
        };
        let final_state = match error {
            ToolError::Cancelled => ToolOperationState::Cancelled,
            _ => ToolOperationState::Failed,
        };
        let runtime = error.to_runtime_error("corr_tool_pipeline");
        self.persist_receipt(
            operation,
            attempt_id,
            final_state,
            execution,
            effect,
            &outcome,
            Some(runtime),
        )?;
        Ok(())
    }

    fn finish_cancelled(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
    ) -> Result<(), ToolError> {
        let runtime = RuntimeError::new(
            ErrorCode::Cancelled,
            "operation cancelled",
            "corr_tool_pipeline",
        );
        let outcome = ToolOutcome::new(
            json!({"ok": false, "error": "cancelled"}),
            "operation cancelled",
            EffectStatus::Unknown,
        );
        self.persist_receipt(
            operation,
            attempt_id,
            ToolOperationState::Cancelled,
            ExecutionOutcome::Cancelled,
            EffectStatus::Unknown,
            &outcome,
            Some(runtime),
        )?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_receipt(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        final_state: ToolOperationState,
        execution: ExecutionOutcome,
        effect: EffectStatus,
        outcome: &ToolOutcome,
        error: Option<RuntimeError>,
    ) -> Result<super::DispatchOutcome, ToolError> {
        let now = self.clock.now();
        let result_id = format!(
            "res_{}",
            operation
                .operation_id
                .as_str()
                .trim_start_matches(OperationId::PREFIX)
        );
        let tool_result = ToolResult {
            tool_call_id: operation.tool_call_id.clone(),
            attempt_id: attempt_id.to_string(),
            execution_outcome: execution,
            effect_status: effect,
            output: ToolOutput {
                summary: outcome.summary.clone(),
                artifact_refs: collect_artifact_refs(&outcome.output),
                data: Some(bound_output(&outcome.output)),
            },
            evidence: outcome.evidence.clone(),
            error: error.clone(),
        };
        let output_json = serde_json::to_string(&outcome.output)
            .map_err(|e| ToolError::Invariant(e.to_string()))?;
        let evidence_json = serde_json::to_string(&outcome.evidence)
            .map_err(|e| ToolError::Invariant(e.to_string()))?;
        let operation_id = operation.operation_id.clone();
        let session_id = operation.session_id.clone();
        let turn_id = operation.turn_id.clone();
        let attempt = attempt_id.to_string();
        let execution_tag = execution_tag(execution).to_string();
        let effect_tag = effect_tag(effect).to_string();
        let events = self.events.clone();
        let tool_result_for_tx = tool_result.clone();
        let error_kind = error.as_ref().map(|e| e.code.as_str().to_string());
        let error_code = error.as_ref().map(|e| e.code.as_str().to_string());
        let error_message = error.as_ref().map(|e| e.message_safe.clone());
        let pointer = self.storage.commit(move |tx| {
            ToolAttemptRepository.finish(
                tx,
                &attempt,
                attempt_state_for(final_state),
                Some(&execution_tag),
                Some(&effect_tag),
                None,
                Some(&output_json),
                error_message.as_deref(),
                now,
            )?;
            let transition = TransitionResult::new(
                ToolOperationState::Dispatching,
                final_state,
                ToolOperationRepository.transition(
                    tx,
                    &operation_id,
                    ToolOperationState::Dispatching,
                    final_state,
                    now,
                )?,
            );
            if !transition.changed {
                // The operation was not DISPATCHING (a concurrent actor or a
                // recovery pass already resolved it). Do not emit a terminal
                // event that the durable row does not support.
                return Err(wind_platform::database::StorageError::Invariant(format!(
                    "tool operation {} was not DISPATCHING when finishing as {}",
                    operation_id.as_str(),
                    final_state.as_str()
                )));
            }
            if let (Some(kind), Some(code), Some(message)) =
                (&error_kind, &error_code, &error_message)
            {
                ToolOperationRepository.set_error(tx, &operation_id, kind, code, message, now)?;
            }
            ToolResultRepository.insert(
                tx,
                &ToolResultRow {
                    result_id,
                    tool_call_id: tool_result_for_tx.tool_call_id.as_str().to_string(),
                    operation_id: operation_id.clone(),
                    attempt_id: Some(attempt.to_string()),
                    execution_outcome: execution_tag.clone(),
                    effect_status: effect_tag.clone(),
                    output_json: output_json.clone(),
                    evidence_json,
                    final_result: true,
                    created_at: now,
                },
            )?;
            append_tool_event(
                &events,
                tx,
                "tool.operation.finished",
                &session_id,
                turn_id.as_ref(),
                json!({
                    "operation_id": operation_id.as_str(),
                    "state": final_state.as_str(),
                    "execution_outcome": execution_tag,
                    "effect_status": effect_tag,
                }),
            )
            .map_err(|error| wind_platform::database::StorageError::Invariant(error.to_string()))
        })?;
        self.bus.publish(&[pointer]);
        if final_state == ToolOperationState::OutcomeUnknown {
            self.metrics
                .unknown_outcomes
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(super::DispatchOutcome::Completed(tool_result))
    }

    pub(crate) fn result_from_policy_denial(
        &self,
        operation: &ToolOperation,
        decision: &PolicyDecision,
    ) -> ToolResult {
        ToolResult {
            tool_call_id: operation.tool_call_id.clone(),
            attempt_id: "attempt-denied".to_string(),
            execution_outcome: ExecutionOutcome::Failed,
            effect_status: EffectStatus::NotApplied,
            output: ToolOutput {
                summary: format!("policy denied: {}", decision.reason),
                artifact_refs: Vec::new(),
                data: None,
            },
            evidence: vec![ToolEvidence {
                kind: "policy_decision".to_string(),
                value: serde_json::to_value(decision).unwrap_or(Value::Null),
            }],
            error: Some(RuntimeError::new(
                ErrorCode::PolicyDenied,
                decision.reason.clone(),
                "corr_tool_pipeline",
            )),
        }
    }
}

/// Re-resolve every mutation target just before dispatch.
fn revalidate_paths(
    workspace: &ResolvedWorkspaceContext,
    arguments: &Value,
    side_effect: SideEffectClass,
) -> Result<(), ToolError> {
    if side_effect != SideEffectClass::WorkspaceMutation {
        return Ok(());
    }
    for path in path_candidates(arguments) {
        let resolver = workspace.path_resolver();
        match resolver.resolve_write(&path) {
            Ok(resolved) => {
                resolver.revalidate(&resolved)?;
            }
            Err(wind_workspace::PathError::Protected(reason)) => {
                return Err(ToolError::Path(wind_workspace::PathError::Protected(
                    reason,
                )))
            }
            Err(error) => return Err(ToolError::Path(error)),
        }
    }
    Ok(())
}

fn path_candidates(value: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    if let Value::Object(map) = value {
        for (key, child) in map {
            // `path` (single-file tools), `edits` (apply_patch) and `paths`
            // (P20 checker tools such as format_changed) are all mutation
            // targets that must be revalidated immediately before dispatch.
            if matches!(key.as_str(), "path" | "edits" | "paths") {
                collect_path_values(child, &mut paths);
            }
        }
    }
    paths
}

fn collect_path_values(value: &Value, paths: &mut Vec<String>) {
    match value {
        Value::String(path) => paths.push(path.clone()),
        Value::Array(items) => {
            for item in items {
                match item {
                    Value::String(path) => paths.push(path.clone()),
                    _ => {
                        if let Some(path) = item.get("path").and_then(Value::as_str) {
                            paths.push(path.to_string());
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn path_candidates_cover_single_batch_and_path_list_arguments() {
        assert_eq!(
            path_candidates(&json!({"path": "a.rs", "content": "x"})),
            vec!["a.rs"]
        );
        assert_eq!(
            path_candidates(&json!({"edits": [{"path": "a.rs"}, {"path": "b.rs"}]})),
            vec!["a.rs", "b.rs"]
        );
        assert_eq!(
            path_candidates(&json!({"paths": ["a.rs", "b.rs"]})),
            vec!["a.rs", "b.rs"]
        );
        assert_eq!(
            path_candidates(&json!({"files": [{"path": "a.rs"}]})),
            Vec::<String>::new(),
            "read-only batch arguments are not mutation targets"
        );
    }
}
