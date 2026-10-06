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
//!
//! P06: `pipeline.rs` was split into capability-shaped modules. State changes
//! flow through `TransitionResult` from `wind-tooling`, so terminal events are
//! only emitted when the transition actually changed the row.

mod events;
mod execution;
mod ledger;
mod reconcile;

pub use reconcile::ReconcileReport;

use crate::messaging::EventStore;
use crate::tools::error::ToolError;
use crate::tools::registry::{OutputSpill, ToolRegistry};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use wind_code_intelligence::CodeIntelligencePort;
use wind_kernel::{Clock, IdKind, IdSource};
use wind_kernel::{OperationId, SessionId};
use wind_model::domain::CancelToken;
use wind_platform::database::Storage;
use wind_platform::messaging::EventBus;
use wind_platform::process::ProcessManager;
use wind_security::{
    ApprovalService, PolicyEngine, PolicyInput, PolicyOutcome, SandboxProfile, SandboxService,
};
use wind_tooling::domain::{
    arguments_hash, CanonicalToolCall, SideEffectClass, ToolOperation, ToolResult,
};
use wind_tooling::ToolOperationState;
use wind_workspace::ResolvedWorkspaceContext;

/// Runtime configuration of the pipeline.
#[derive(Debug, Clone)]
pub struct PipelineConfig {
    /// Restrict both advertised and dispatched tools to in-process reads.
    pub read_only: bool,
    pub default_sandbox_profile: SandboxProfile,
    pub process_sandbox_profile: SandboxProfile,
    pub approval_ttl_seconds: i64,
    pub max_attempts_per_operation: u32,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            read_only: false,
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
    /// P20.1: the code-intelligence index tools query. `None` in minimal
    /// compositions (intelligence tools then fail closed).
    intelligence: Option<Arc<dyn CodeIntelligencePort>>,
    /// P03: the capability + policy + execution broker. When attached, every
    /// authorized dispatch asks the broker for a typed decision and appends an
    /// audit record, so tool effects route through the one authority.
    broker: Option<Arc<wind_security::CapabilityBroker>>,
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
            intelligence: None,
            broker: None,
        }
    }

    /// P20.1: attach the workspace code-intelligence index. Mutation receipts
    /// refresh it (content-hash incremental) so later symbol queries never see
    /// stale facts.
    pub fn with_intelligence(mut self, intelligence: Arc<dyn CodeIntelligencePort>) -> Self {
        self.intelligence = Some(intelligence);
        self
    }

    /// P03: attach the capability + policy + execution broker. Once attached,
    /// every authorized dispatch is evaluated and audited through the broker.
    pub fn with_broker(mut self, broker: Arc<wind_security::CapabilityBroker>) -> Self {
        self.processes = broker.process_manager();
        self.broker = Some(broker);
        self
    }

    // P03: `with_integration_tools` was removed here rather than made to
    // publish nothing. It used to append plugin descriptors to a list that
    // only `tool_schemas()` read, which showed the model tools this pipeline
    // cannot run: `dispatch` resolves through the registry alone, and a plugin
    // tool is not a `Tool`. The model saw `blender.inspect_scene` and every
    // call came back `UnknownTool`. Plugin tools reach the model when - and
    // only when - there is a dispatch bridge from the tool loop to
    // `IntegrationRuntime::dispatch`. Until then they live behind the
    // `integration_dispatch` control method, the only path that can run them.
    //
    // The bridge will need the effect-class mapping this file used to carry, so
    // it is recorded rather than rediscovered. The two vocabularies answer
    // different questions - the SDK class says what may happen after an unknown
    // outcome, `SideEffectClass` says what the call does to the world - so the
    // mapping may only ever *raise* the declared effect: `ReadOnly` stays a
    // read, and `IdempotentWrite` / `ReversibleWrite` land on
    // `WorkspaceMutation` while `NonReversibleUnknown` / `LongRunning` land on
    // `ExternalSideEffect`. `capture.start` declares `LongRunning` and must not
    // become a read. The plugin process is confined by the integration host at
    // prepare time, so the pipeline adds no per-call process isolation.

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
    ///
    /// The list is the registry's alone. Integration plugin tools are
    /// deliberately absent: publishing one is not the same as being able to run
    /// it. `dispatch` below resolves a name through the registry, and a plugin
    /// descriptor is not a `Tool`, so an advertised integration tool was a
    /// promise the pipeline could not keep - the model called it and got
    /// `UnknownTool` back. The plugin process, the gate and the receipt belong
    /// to `IntegrationRuntime` in `wind-runtime`, reached today through the
    /// `integration_dispatch` control method. Publishing to the model has to
    /// wait for the dispatch bridge that makes it true.
    pub fn tool_schemas(&self) -> Vec<wind_model::domain::ToolSchema> {
        self.registry.model_schemas(|definition| {
            self.profile_for(definition.spawns_process, definition.side_effect_class)
                .is_some()
        })
    }

    /// The sandbox profile a tool is dispatched under, and the gate
    /// `tool_schemas()` applies before the model is told the tool exists:
    /// `None` withholds the schema.
    fn profile_for(
        &self,
        spawns_process: bool,
        side_effect_class: SideEffectClass,
    ) -> Option<SandboxProfile> {
        if self.config.read_only
            && (spawns_process || side_effect_class != SideEffectClass::ReadOnly)
        {
            return None;
        }
        if spawns_process
            || matches!(
                side_effect_class,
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
        let (tool, mut canonical_arguments) = match self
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
        // Before the hash, before the persisted operation and before the scope
        // check: `execute_authorized` below runs on `operation.arguments`, so a
        // rewrite made only for the policy would let a call be approved and
        // then fail inside the tool on the very path the policy just cleared.
        tool.relativize_paths(&mut canonical_arguments, &request.workspace);
        let definition = tool.definition().clone();
        if self
            .profile_for(definition.spawns_process, definition.side_effect_class)
            .is_none()
        {
            let error = ToolError::PolicyDenied("read-only execution profile".to_string());
            let _ = self.audit_rejected(call, &request.session_id, &error);
            return Err(error);
        }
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
            .profile_for(definition.spawns_process, definition.side_effect_class)
            .ok_or_else(|| ToolError::PolicyDenied("read-only execution profile".to_string()))?;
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
                if !authorized.changed {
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
        let operation = self
            .load_operation(operation_id)?
            .ok_or_else(|| ToolError::Invariant(format!("operation {operation_id} not found")))?;
        if operation.state == ToolOperationState::WaitingApproval {
            let decision = self
                .approval
                .latest_for_operation(operation_id)?
                .filter(|request| request.state == wind_security::ApprovalState::Approved);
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
            .profile_for(definition.spawns_process, definition.side_effect_class)
            .ok_or_else(|| ToolError::PolicyDenied("read-only execution profile".to_string()))?;
        let sandbox_plan = self.sandbox.preflight_operation(
            profile,
            definition.side_effect_class,
            definition.spawns_process,
        )?;
        self.execute_authorized(&operation, workspace, cancel, &sandbox_plan)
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

    /// P20.1: re-index after a workspace mutation. Failures are logged, never
    /// fatal: the mutation already committed and the next query re-reads what
    /// the index still knows.
    pub(crate) fn refresh_intelligence(&self, paths: &[String]) {
        let Some(intelligence) = &self.intelligence else {
            return;
        };
        let refresh = if paths.is_empty() {
            intelligence.refresh()
        } else {
            intelligence.refresh_changed(paths)
        };
        if let Err(error) = refresh {
            tracing::warn!(
                component = "wind-tools",
                event = "intelligence.refresh_failed",
                error = %error,
                "code intelligence index could not be refreshed after a mutation"
            );
        }
    }

    /// Reconcile edits made outside this process before planning a new task.
    pub fn refresh_for_task(&self) -> Result<(), ToolError> {
        if let Some(intelligence) = &self.intelligence {
            intelligence
                .refresh()
                .map_err(|error| ToolError::Conflict(error.to_string()))?;
        }
        Ok(())
    }

    /// P31: files currently present in the code-intelligence index. `0` when
    /// the composition has no intelligence port; used by startup diagnostics.
    pub fn indexed_files(&self) -> usize {
        self.intelligence
            .as_ref()
            .and_then(|intelligence| intelligence.index().ok())
            .map(|index| index.snapshot().files().len())
            .unwrap_or(0)
    }
}
