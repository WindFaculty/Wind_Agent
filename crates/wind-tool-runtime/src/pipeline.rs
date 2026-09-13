//! The single tool execution pipeline (G04-04, G04-09).
//!
//! ```text
//! canonical call -> schema -> operation -> workspace authority -> policy
//!   -> approval -> sandbox -> revalidate -> persist DISPATCHING -> execute
//!   -> persist receipt -> audit
//! ```
//!
//! There is no second path: only this module calls `Tool::execute`, and it
//! only does so after every authority step succeeded. `DISPATCHING` is
//! persisted *before* the side effect, so a crash can only resolve to
//! `OUTCOME_UNKNOWN`, never a blind replay.

use crate::error::ToolError;
use crate::process::ProcessManager;
use crate::registry::{OutputSpill, ToolOutcome, ToolRegistry, ToolRunContext};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use wind_approval::ApprovalService;
use wind_contracts::dto::{
    CanonicalToolCall, EffectStatus, ExecutionOutcome, ToolEvidence, ToolOutput, ToolResult,
};
use wind_contracts::model::CancelToken;
use wind_contracts::policy::{PolicyDecision, PolicyInput, PolicyOutcome};
use wind_contracts::tool::{arguments_hash, SideEffectClass, ToolDefinition, ToolOperation};
use wind_contracts::{Clock, IdKind, IdSource};
use wind_domain::{
    CorrelationId, ErrorCode, OperationId, RuntimeError, SessionId, ToolAttemptState,
    ToolOperationState,
};
use wind_event_runtime::{EventBus, EventStore};
use wind_policy::PolicyEngine;
use wind_sandbox::{SandboxPlan, SandboxProfile, SandboxService};
use wind_storage::{
    ProcessRegistryRepository, ProcessRegistryRow, Storage, ToolAttemptRepository, ToolAttemptRow,
    ToolOperationRepository, ToolOperationRow, ToolResultRepository, ToolResultRow, WriteTx,
};
use wind_workspace::ResolvedWorkspaceContext;

/// Runtime configuration of the pipeline.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    pub default_sandbox_profile: SandboxProfile,
    pub process_sandbox_profile: SandboxProfile,
    pub approval_ttl_seconds: i64,
    pub max_attempts_per_operation: u32,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            default_sandbox_profile: SandboxProfile::WorkspaceWrite,
            process_sandbox_profile: SandboxProfile::WorkspaceWrite,
            approval_ttl_seconds: 1_800,
            max_attempts_per_operation: 2,
        }
    }
}

/// One dispatch request. The workspace context is the resolved authority; the
/// canonical call only describes *what* is proposed.
#[derive(Debug, Clone)]
pub struct DispatchRequest {
    pub tool_call: CanonicalToolCall,
    pub session_id: SessionId,
    pub workspace: ResolvedWorkspaceContext,
}

/// Result of the authority pipeline.
#[derive(Debug, Clone)]
pub enum DispatchOutcome {
    /// Executor ran (or failed) and a receipt was persisted.
    Completed(ToolResult),
    /// Policy requires a user decision; nothing was executed.
    WaitingApproval {
        operation_id: OperationId,
        approval_id: String,
    },
}

/// Audit counters exposed for tests and diagnostics.
#[derive(Debug, Default)]
pub struct PipelineMetrics {
    pub executor_invocations: AtomicU64,
    pub denied_operations: AtomicU64,
    pub waiting_approval: AtomicU64,
    pub unknown_outcomes: AtomicU64,
}

/// The one and only execution pipeline.
pub struct ToolPipeline {
    storage: Arc<Storage>,
    events: EventStore,
    bus: Arc<EventBus>,
    registry: Arc<ToolRegistry>,
    policy: Arc<PolicyEngine>,
    approval: ApprovalService,
    sandbox: SandboxService,
    processes: Arc<ProcessManager>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    spill: Option<Arc<dyn OutputSpill>>,
    config: PipelineConfig,
    metrics: Arc<PipelineMetrics>,
}

#[allow(clippy::too_many_arguments)]
impl ToolPipeline {
    pub fn new(
        storage: Arc<Storage>,
        events: EventStore,
        bus: Arc<EventBus>,
        registry: Arc<ToolRegistry>,
        policy: Arc<PolicyEngine>,
        approval: ApprovalService,
        sandbox: SandboxService,
        processes: Arc<ProcessManager>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        spill: Option<Arc<dyn OutputSpill>>,
        config: PipelineConfig,
    ) -> Self {
        Self {
            storage,
            events,
            bus,
            registry,
            policy,
            approval,
            sandbox,
            processes,
            ids,
            clock,
            spill,
            config,
            metrics: Arc::new(PipelineMetrics::default()),
        }
    }

    pub fn metrics(&self) -> Arc<PipelineMetrics> {
        Arc::clone(&self.metrics)
    }

    pub fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    pub fn storage(&self) -> &Arc<Storage> {
        &self.storage
    }

    /// Model-facing schemas for tools that pass registry+capability filtering.
    pub fn tool_schemas(&self) -> Vec<wind_contracts::dto::ToolSchema> {
        self.registry
            .model_schemas(|definition| self.profile_for(definition).is_some())
    }

    fn profile_for(&self, definition: &ToolDefinition) -> Option<SandboxProfile> {
        if definition.spawns_process
            || matches!(
                definition.side_effect_class,
                SideEffectClass::Process | SideEffectClass::Network
            )
        {
            Some(self.config.process_sandbox_profile)
        } else {
            Some(self.config.default_sandbox_profile)
        }
    }

    /// Full pipeline for one canonical call.
    pub fn dispatch(
        &self,
        request: &DispatchRequest,
        cancel: &CancelToken,
    ) -> Result<DispatchOutcome, ToolError> {
        if cancel.is_cancelled() {
            return Err(ToolError::Cancelled);
        }
        let call = &request.tool_call;
        let (tool, canonical_arguments) = match self
            .registry
            .validate(&call.tool_name, &call.normalized_arguments)
        {
            Ok(resolved) => resolved,
            Err(error) => {
                // Rejected before any operation exists: audit only.
                let _ = self.audit_rejected(call, &request.session_id, &error);
                return Err(error);
            }
        };
        let definition = tool.definition().clone();
        let hash = arguments_hash(&canonical_arguments)?;
        let now = self.clock.now();
        let operation = ToolOperation {
            operation_id: OperationId::new(self.ids.next_id(IdKind::Operation))
                .map_err(|error| ToolError::Invariant(error.to_string()))?,
            tool_call_id: call.tool_call_id.clone(),
            session_id: request.session_id.clone(),
            turn_id: Some(call.scope.turn_id.clone()),
            task_id: None,
            tool_id: definition.tool_id.clone(),
            tool_version: definition.version,
            principal_id: request.workspace.principal_id.clone(),
            workspace_id: request.workspace.workspace_id.clone(),
            arguments: canonical_arguments.clone(),
            arguments_hash: hash.clone(),
            side_effect_class: definition.side_effect_class,
            state: ToolOperationState::Created,
            created_at: now,
        };

        // Persist the logical operation before any authority evaluation.
        self.persist_operation_created(&operation)?;

        // Workspace authority: every described resource must resolve in scope.
        let resource_paths = tool.resource_paths(&canonical_arguments);
        let paths_in_scope = self.paths_in_scope(&request.workspace, &resource_paths);
        let profile = self
            .profile_for(&definition)
            .unwrap_or(self.config.default_sandbox_profile);
        let sandbox_available = self.sandbox.available_for_operation(
            profile,
            definition.side_effect_class,
            definition.spawns_process,
        );

        let policy_input = PolicyInput {
            principal_id: operation.principal_id.clone(),
            workspace_id: operation.workspace_id.clone(),
            session_id: Some(operation.session_id.as_str().to_string()),
            turn_id: operation
                .turn_id
                .as_ref()
                .map(|turn| turn.as_str().to_string()),
            tool_id: definition.tool_id.clone(),
            tool_version: definition.version,
            side_effect_class: definition.side_effect_class,
            default_policy_class: definition.default_policy_class,
            arguments_hash: hash.clone(),
            resource_paths: resource_paths.clone(),
            paths_in_scope,
            sandbox_profile: profile.as_str().to_string(),
            sandbox_available,
        };
        let decision = self.policy.evaluate(&policy_input, now);
        self.persist_policy(&operation, &decision)?;

        match decision.outcome {
            PolicyOutcome::Deny => {
                self.metrics
                    .denied_operations
                    .fetch_add(1, Ordering::Relaxed);
                self.finish_denied(&operation, &decision)?;
                return Ok(DispatchOutcome::Completed(
                    self.result_from_policy_denial(&operation, &decision),
                ));
            }
            PolicyOutcome::Ask => {
                if !sandbox_available {
                    self.metrics
                        .denied_operations
                        .fetch_add(1, Ordering::Relaxed);
                    self.finish_denied(&operation, &decision)?;
                    return Ok(DispatchOutcome::Completed(
                        self.result_from_policy_denial(&operation, &decision),
                    ));
                }
                let approval = self.approval.create_request(
                    &operation,
                    &format!(
                        "{} on {} (arguments {})",
                        definition.tool_id,
                        request.workspace.workspace_id,
                        &hash[..12.min(hash.len())]
                    ),
                    self.config.approval_ttl_seconds,
                )?;
                self.transition(
                    &operation,
                    ToolOperationState::Validated,
                    ToolOperationState::WaitingApproval,
                )?;
                self.metrics
                    .waiting_approval
                    .fetch_add(1, Ordering::Relaxed);
                return Ok(DispatchOutcome::WaitingApproval {
                    operation_id: operation.operation_id.clone(),
                    approval_id: approval.approval_id,
                });
            }
            PolicyOutcome::Allow => {
                let authorized = self.transition(
                    &operation,
                    ToolOperationState::Validated,
                    ToolOperationState::Authorized,
                )?;
                if !authorized {
                    return Err(ToolError::Conflict(format!(
                        "operation {} lost a concurrent state transition",
                        operation.operation_id
                    )));
                }
            }
        }

        if !sandbox_available {
            return Err(ToolError::SandboxUnsupported(profile.as_str().to_string()));
        }
        let sandbox_plan = self.sandbox.preflight_operation(
            profile,
            definition.side_effect_class,
            definition.spawns_process,
        )?;
        self.execute_authorized(&operation, &request.workspace, cancel, &sandbox_plan)
    }

    /// Resume an operation that was waiting for approval. The approval is
    /// revalidated (identity, hash, expiry, one-shot) inside the dispatch
    /// transaction; a tampered operation goes back through policy.
    pub fn resume_after_approval(
        &self,
        operation_id: &OperationId,
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<DispatchOutcome, ToolError> {
        let operation = {
            let row = self
                .storage
                .read({
                    let id = operation_id.clone();
                    move |conn| ToolOperationRepository.get(conn, &id)
                })?
                .ok_or_else(|| {
                    ToolError::Invariant(format!("operation {operation_id} not found"))
                })?;
            operation_from_row(&row)?
        };
        if operation.state == ToolOperationState::WaitingApproval {
            let decision = self
                .approval
                .latest_for_operation(operation_id)?
                .filter(|request| request.state == wind_domain::ApprovalState::Approved);
            if decision.is_none() {
                return Ok(DispatchOutcome::WaitingApproval {
                    operation_id: operation_id.clone(),
                    approval_id: self
                        .approval
                        .latest_for_operation(operation_id)?
                        .map(|request| request.approval_id)
                        .unwrap_or_default(),
                });
            }
            self.transition(
                &operation,
                ToolOperationState::WaitingApproval,
                ToolOperationState::Authorized,
            )?;
        } else if operation.state != ToolOperationState::Authorized {
            return Err(ToolError::Conflict(format!(
                "operation {operation_id} is {} and cannot resume",
                operation.state
            )));
        }
        let definition = self
            .registry
            .resolve(&operation.tool_id)
            .ok_or_else(|| ToolError::UnknownTool(operation.tool_id.clone()))?
            .definition()
            .clone();
        let profile = self
            .profile_for(&definition)
            .unwrap_or(self.config.default_sandbox_profile);
        let sandbox_plan = self.sandbox.preflight_operation(
            profile,
            definition.side_effect_class,
            definition.spawns_process,
        )?;
        self.execute_authorized(&operation, workspace, cancel, &sandbox_plan)
    }

    fn execute_authorized(
        &self,
        operation: &ToolOperation,
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
        sandbox_plan: &SandboxPlan,
    ) -> Result<DispatchOutcome, ToolError> {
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
                        state: ToolAttemptState::Prepared,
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
                            wind_storage::StorageError::Invariant(error.to_string())
                        })?;
                    ToolOperationRepository.transition(
                        tx,
                        &operation_for_tx.operation_id,
                        ToolOperationState::WaitingApproval,
                        ToolOperationState::Authorized,
                        now,
                    )?;
                }
                let authorized = ToolOperationRepository.transition(
                    tx,
                    &operation_for_tx.operation_id,
                    ToolOperationState::Authorized,
                    ToolOperationState::Dispatching,
                    now,
                )?;
                if !authorized {
                    return Err(wind_storage::StorageError::Constraint(format!(
                        "operation {} is not AUTHORIZED",
                        operation_for_tx.operation_id
                    )));
                }
                let marked = ToolAttemptRepository.mark_dispatching(
                    tx,
                    &attempt_id_for_tx,
                    ToolAttemptState::Prepared,
                    now,
                )?;
                if !marked {
                    return Err(wind_storage::StorageError::Constraint(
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
                .map_err(|error| wind_storage::StorageError::Invariant(error.to_string()))?;
                Ok(())
            }
        })?;

        // Crash after this point may have produced a side effect; recovery
        // will resolve it to OUTCOME_UNKNOWN unless a receipt is persisted.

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
            .fetch_add(1, Ordering::Relaxed);
        let process_capture = ProcessCapture::new(
            Arc::clone(&self.storage),
            operation.clone(),
            attempt_id.clone(),
            self.clock.clone(),
        );
        self.processes
            .set_start_observer(Some(Arc::new(move |process_id, pid| {
                process_capture.record(process_id, pid);
            })));
        let mut context = ToolRunContext {
            operation,
            workspace,
            attempt_id: &attempt_id,
            cancel,
            process: &self.processes,
            spill: self.spill.as_deref(),
            sandbox: sandbox_plan,
        };
        let outcome = tool.execute(&mut context);
        self.processes.set_start_observer(None);

        match outcome {
            Ok(outcome) => self.finish_succeeded(operation, &attempt_id, outcome),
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

    fn persist_operation_created(&self, operation: &ToolOperation) -> Result<(), ToolError> {
        let now = self.clock.now();
        let operation = operation.clone();
        self.storage.commit(move |tx| {
            ToolOperationRepository.insert(
                tx,
                &ToolOperationRow {
                    operation_id: operation.operation_id.clone(),
                    tool_call_id: operation.tool_call_id.clone(),
                    session_id: operation.session_id.clone(),
                    turn_id: operation.turn_id.clone(),
                    task_id: operation.task_id.clone(),
                    tool_id: operation.tool_id.clone(),
                    tool_version: operation.tool_version,
                    principal_id: operation.principal_id.clone(),
                    workspace_id: operation.workspace_id.clone(),
                    arguments_json: wind_storage::canonical_json(&operation.arguments),
                    arguments_hash: operation.arguments_hash.clone(),
                    side_effect_class: operation.side_effect_class.as_str().to_string(),
                    state: ToolOperationState::Created,
                    policy_outcome: None,
                    policy_reason: None,
                    policy_version: None,
                    created_at: now,
                    updated_at: now,
                    authorized_at: None,
                    dispatched_at: None,
                    finished_at: None,
                    error_kind: None,
                    error_code: None,
                    error_message_safe: None,
                },
            )?;
            ToolOperationRepository.transition(
                tx,
                &operation.operation_id,
                ToolOperationState::Created,
                ToolOperationState::Validated,
                now,
            )?;
            Ok(())
        })?;
        Ok(())
    }

    fn persist_policy(
        &self,
        operation: &ToolOperation,
        decision: &PolicyDecision,
    ) -> Result<(), ToolError> {
        let operation_id = operation.operation_id.clone();
        let outcome = decision.outcome.as_str().to_string();
        let reason = decision.reason.clone();
        let version = decision.policy_version;
        let now = self.clock.now();
        self.storage.commit(move |tx| {
            ToolOperationRepository.set_policy(tx, &operation_id, &outcome, &reason, version, now)
        })?;
        Ok(())
    }

    fn transition(
        &self,
        operation: &ToolOperation,
        from: ToolOperationState,
        to: ToolOperationState,
    ) -> Result<bool, ToolError> {
        let id = operation.operation_id.clone();
        let now = self.clock.now();
        let changed = self
            .storage
            .commit(move |tx| ToolOperationRepository.transition(tx, &id, from, to, now))?;
        Ok(changed)
    }

    fn finish_denied(
        &self,
        operation: &ToolOperation,
        decision: &PolicyDecision,
    ) -> Result<(), ToolError> {
        let id = operation.operation_id.clone();
        let reason = decision.reason.clone();
        let now = self.clock.now();
        let session_id = operation.session_id.clone();
        let turn_id = operation.turn_id.clone();
        let events = self.events.clone();
        let pointer = self.storage.commit(move |tx| {
            let changed = ToolOperationRepository.transition(
                tx,
                &id,
                ToolOperationState::Validated,
                ToolOperationState::Denied,
                now,
            )?;
            if !changed {
                // Another actor changed the operation state; the event must
                // not claim a denial that did not persist.
                return Err(wind_storage::StorageError::Invariant(format!(
                    "tool operation {} was not VALIDATED when denying",
                    id.as_str()
                )));
            }
            append_tool_event(
                &events,
                tx,
                "tool.operation.denied",
                &session_id,
                turn_id.as_ref(),
                json!({"operation_id": id.as_str(), "reason": reason}),
            )
            .map_err(|error| wind_storage::StorageError::Invariant(error.to_string()))
        })?;
        self.bus.publish(&[pointer]);
        Ok(())
    }

    fn finish_succeeded(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        outcome: ToolOutcome,
    ) -> Result<DispatchOutcome, ToolError> {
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
    ) -> Result<DispatchOutcome, ToolError> {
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
                attempt_state(final_state),
                Some(&execution_tag),
                Some(&effect_tag),
                None,
                Some(&output_json),
                error_message.as_deref(),
                now,
            )?;
            let changed = ToolOperationRepository.transition(
                tx,
                &operation_id,
                ToolOperationState::Dispatching,
                final_state,
                now,
            )?;
            if !changed {
                // The operation was not DISPATCHING (a concurrent actor or a
                // recovery pass already resolved it). Do not emit a terminal
                // event that the durable row does not support.
                return Err(wind_storage::StorageError::Invariant(format!(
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
            .map_err(|error| wind_storage::StorageError::Invariant(error.to_string()))
        })?;
        self.bus.publish(&[pointer]);
        if final_state == ToolOperationState::OutcomeUnknown {
            self.metrics
                .unknown_outcomes
                .fetch_add(1, Ordering::Relaxed);
        }
        Ok(DispatchOutcome::Completed(tool_result))
    }

    fn result_from_policy_denial(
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

    fn paths_in_scope(
        &self,
        workspace: &ResolvedWorkspaceContext,
        resource_paths: &[String],
    ) -> bool {
        for path in resource_paths {
            let resolver = workspace.path_resolver();
            let resolved = resolver
                .resolve_read(path)
                .or_else(|_| resolver.resolve_write(path));
            if resolved.is_err() {
                return false;
            }
        }
        true
    }

    fn next_attempt_id(&self, operation: &ToolOperation) -> Result<String, ToolError> {
        let number = self.next_attempt_number(operation)?;
        Ok(format!(
            "att_{}_{}",
            operation
                .operation_id
                .as_str()
                .trim_start_matches(OperationId::PREFIX),
            number
        ))
    }

    fn next_attempt_number(&self, operation: &ToolOperation) -> Result<u32, ToolError> {
        let id = operation.operation_id.clone();
        let count = self
            .storage
            .read(move |conn| ToolAttemptRepository.list_by_operation(conn, &id))?
            .len() as u32;
        if count >= self.config.max_attempts_per_operation {
            return Err(ToolError::Conflict(format!(
                "operation {} exhausted its attempt budget",
                operation.operation_id
            )));
        }
        Ok(count + 1)
    }

    fn audit_rejected(
        &self,
        call: &CanonicalToolCall,
        session_id: &SessionId,
        error: &ToolError,
    ) -> Result<(), ToolError> {
        let events = self.events.clone();
        let session = session_id.clone();
        let call_id = call.tool_call_id.as_str().to_string();
        let tool_name = call.tool_name.clone();
        let reason = error.message_safe();
        let correlation = CorrelationId::new("corr_tool_pipeline")
            .map_err(|e| ToolError::Invariant(e.to_string()))?;
        let pointer = self.storage.commit(move |tx| {
            let payload = json!({"call_id": call_id, "tool_name": tool_name, "reason": reason})
                .as_object()
                .cloned()
                .unwrap_or_default();
            let draft = events
                .draft("tool.call.rejected", &session, &correlation, payload)
                .map_err(|e| wind_storage::StorageError::Invariant(e.to_string()))?;
            events
                .append(tx, draft)
                .map_err(|e| wind_storage::StorageError::Invariant(e.to_string()))
        })?;
        self.bus.publish(&[pointer]);
        Ok(())
    }

    /// Crash recovery: operations that may have dispatched become
    /// `OUTCOME_UNKNOWN`; nothing is replayed automatically.
    pub fn reconcile(&self) -> Result<ReconcileReport, ToolError> {
        let operations = self
            .storage
            .read(|conn| ToolOperationRepository.list_may_have_side_effects(conn))?;
        let mut report = ReconcileReport::default();
        for operation in operations {
            if operation.state == ToolOperationState::OutcomeUnknown {
                continue;
            }
            let now = self.clock.now();
            let id = operation.operation_id.clone();
            let attempt_id = self
                .storage
                .read({
                    let id = id.clone();
                    move |conn| ToolAttemptRepository.latest_for_operation(conn, &id)
                })?
                .map(|attempt| attempt.attempt_id);
            let session_id = operation.session_id.clone();
            let turn_id = operation.turn_id.clone();
            let events = self.events.clone();
            let pointer = self.storage.commit(move |tx| {
                let from_dispatching = ToolOperationRepository.transition(
                    tx,
                    &id,
                    ToolOperationState::Dispatching,
                    ToolOperationState::OutcomeUnknown,
                    now,
                )?;
                let from_dispatched = ToolOperationRepository.transition(
                    tx,
                    &id,
                    ToolOperationState::Dispatched,
                    ToolOperationState::OutcomeUnknown,
                    now,
                )?;
                if !from_dispatching && !from_dispatched {
                    // The operation moved on (or was resolved) between the
                    // read and the commit; never emit a stale event.
                    return Err(wind_storage::StorageError::Invariant(format!(
                        "tool operation {} was not in flight during recovery",
                        id.as_str()
                    )));
                }
                if let Some(attempt_id) = &attempt_id {
                    ToolAttemptRepository.finish(
                        tx,
                        attempt_id,
                        ToolAttemptState::OutcomeUnknown,
                        None,
                        None,
                        None,
                        None,
                        Some("\"outcome unknown after restart\""),
                        now,
                    )?;
                }
                append_tool_event(
                    &events,
                    tx,
                    "tool.operation.outcome_unknown",
                    &session_id,
                    turn_id.as_ref(),
                    json!({"operation_id": id.as_str(), "reason": "runtime restarted mid-dispatch"}),
                )
                .map_err(|error| wind_storage::StorageError::Invariant(error.to_string()))
            })?;
            self.bus.publish(&[pointer]);
            report.unknown_operations += 1;
        }
        let live_processes = self
            .storage
            .read(|conn| ProcessRegistryRepository.list_live(conn))?;
        for process in live_processes {
            let now = self.clock.now();
            let process_id = process.process_id.clone();
            let changed = self.storage.commit(move |tx| {
                ProcessRegistryRepository.mark_ended(tx, &process_id, "ORPHANED", None, now)
            })?;
            if changed {
                report.orphaned_processes += 1;
            }
        }
        Ok(report)
    }
}

/// Counters produced by crash reconciliation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub unknown_operations: u64,
    pub orphaned_processes: u64,
}

fn attempt_state(state: ToolOperationState) -> ToolAttemptState {
    match state {
        ToolOperationState::Succeeded => ToolAttemptState::Exited,
        ToolOperationState::Cancelled => ToolAttemptState::Killed,
        ToolOperationState::OutcomeUnknown => ToolAttemptState::OutcomeUnknown,
        _ => ToolAttemptState::Failed,
    }
}

fn execution_tag(outcome: ExecutionOutcome) -> &'static str {
    match outcome {
        ExecutionOutcome::Succeeded => "SUCCEEDED",
        ExecutionOutcome::Failed => "FAILED",
        ExecutionOutcome::Timeout => "TIMEOUT",
        ExecutionOutcome::Cancelled => "CANCELLED",
    }
}

fn effect_tag(effect: EffectStatus) -> &'static str {
    match effect {
        EffectStatus::Committed => "COMMITTED",
        EffectStatus::NotApplied => "NOT_APPLIED",
        EffectStatus::Unknown => "UNKNOWN",
    }
}

/// Result data is bounded: anything larger stays behind the artifact/summary.
const MAX_RESULT_DATA_BYTES: usize = 32 * 1024;

fn bound_output(output: &Value) -> Value {
    let serialized = serde_json::to_string(output).unwrap_or_default();
    if serialized.len() <= MAX_RESULT_DATA_BYTES {
        output.clone()
    } else {
        json!({
            "truncated": true,
            "bytes": serialized.len(),
            "note": "normalized output exceeded the inline result size; see summary and artifact refs",
        })
    }
}

fn collect_artifact_refs(output: &Value) -> Vec<wind_domain::ArtifactId> {
    let mut refs = Vec::new();
    collect_refs(output, &mut refs);
    refs
}

fn collect_refs(value: &Value, refs: &mut Vec<wind_domain::ArtifactId>) {
    match value {
        Value::Object(map) => {
            for (key, child) in map {
                if (key.ends_with("artifact_id") || key.ends_with("_artifact")) && child.is_string()
                {
                    if let Ok(id) =
                        wind_domain::ArtifactId::new(child.as_str().unwrap_or_default().to_string())
                    {
                        refs.push(id);
                        continue;
                    }
                }
                collect_refs(child, refs);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_refs(item, refs);
            }
        }
        _ => {}
    }
}

fn append_tool_event(
    events: &EventStore,
    tx: &WriteTx<'_>,
    kind: &str,
    session_id: &SessionId,
    _turn_id: Option<&wind_domain::TurnId>,
    payload: Value,
) -> Result<wind_event_runtime::EventPointer, wind_event_runtime::EventRuntimeError> {
    let correlation = CorrelationId::new("corr_tool_pipeline")
        .map_err(|error| wind_event_runtime::EventRuntimeError::InvalidEvent(error.to_string()))?;
    let payload_map: Map<String, Value> = match payload {
        Value::Object(map) => map,
        other => {
            let mut map = Map::new();
            map.insert("value".to_string(), other);
            map
        }
    };
    let draft = events.draft(kind, session_id, &correlation, payload_map)?;
    events.append(tx, draft)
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
            if matches!(key.as_str(), "path" | "edits") {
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
                if let Some(path) = item.get("path").and_then(Value::as_str) {
                    paths.push(path.to_string());
                }
            }
        }
        _ => {}
    }
}

/// Captures process identity for the ledger as soon as a process starts.
struct ProcessCapture {
    storage: Arc<Storage>,
    operation: ToolOperation,
    attempt_id: String,
    clock: Arc<dyn Clock>,
}

impl ProcessCapture {
    fn new(
        storage: Arc<Storage>,
        operation: ToolOperation,
        attempt_id: String,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            storage,
            operation,
            attempt_id,
            clock,
        }
    }

    fn record(&self, process_id: &str, pid: u32) {
        let now = self.clock.now();
        let row = ProcessRegistryRow {
            process_id: process_id.to_string(),
            operation_id: self.operation.operation_id.clone(),
            attempt_id: Some(self.attempt_id.clone()),
            session_id: self.operation.session_id.clone(),
            turn_id: self.operation.turn_id.clone(),
            os_pid: pid,
            executable: self.operation.tool_id.clone(),
            state: "RUNNING".to_string(),
            started_at: now,
            ended_at: None,
            exit_code: None,
            runtime_generation: "live".to_string(),
        };
        let _ = self
            .storage
            .commit(move |tx| ProcessRegistryRepository.insert(tx, &row));
    }
}

fn operation_from_row(row: &ToolOperationRow) -> Result<ToolOperation, ToolError> {
    let arguments: Value = serde_json::from_str(&row.arguments_json)
        .map_err(|error| ToolError::Invariant(format!("operation arguments: {error}")))?;
    let side_effect_class = SideEffectClass::parse(&row.side_effect_class).ok_or_else(|| {
        ToolError::Invariant(format!("unknown side effect {}", row.side_effect_class))
    })?;
    Ok(ToolOperation {
        operation_id: row.operation_id.clone(),
        tool_call_id: row.tool_call_id.clone(),
        session_id: row.session_id.clone(),
        turn_id: row.turn_id.clone(),
        task_id: row.task_id.clone(),
        tool_id: row.tool_id.clone(),
        tool_version: row.tool_version,
        principal_id: row.principal_id.clone(),
        workspace_id: row.workspace_id.clone(),
        arguments,
        arguments_hash: row.arguments_hash.clone(),
        side_effect_class,
        state: row.state,
        created_at: row.created_at,
    })
}
