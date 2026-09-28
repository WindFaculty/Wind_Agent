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
    /// P20.1: the code-intelligence index tools query. `None` in minimal
    /// compositions (intelligence tools then fail closed).
    intelligence: Option<Arc<dyn CodeIntelligencePort>>,
    /// P03: the capability + policy + execution broker. When attached, every
    /// authorized dispatch asks the broker for a typed decision and appends an
    /// audit record, so tool effects route through the one authority.
    broker: Option<Arc<wind_security::CapabilityBroker>>,
    /// P03: the descriptors an integration plugin published, kept for
    /// `tool_schemas()` only. They are not `Tool`s: the plugin process, the
    /// gate and the receipt belong to `IntegrationRuntime` in `wind-runtime`,
    /// so registering them here would let `validate()` accept a call this
    /// pipeline cannot execute. Fixed at construction - nothing here probes or
    /// launches a plugin.
    integration_tools: Vec<wind_integration_sdk::ToolDefinition>,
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
            integration_tools: Vec::new(),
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

    /// P03: also publish the tools an integration plugin already describes, so
    /// `tool_schemas()` can tell the model they exist. `IntegrationRuntime`
    /// in `wind-runtime` owns the process, the gate and the receipt; the
    /// pipeline only needs the descriptor.
    ///
    /// Fail closed on identity: a name the registry already owns stays with
    /// the registry, and a repeated name keeps its first occurrence. A plugin
    /// cannot shadow a builtin it was not granted, and misconfigured plugin
    /// metadata must not be able to stop the runtime from starting, so a
    /// shadowed descriptor is dropped with a warning rather than returned as an
    /// error. Both name sets are fixed at construction, so the check runs once
    /// here and never again per model turn.
    pub fn with_integration_tools(
        mut self,
        tools: impl IntoIterator<Item = wind_integration_sdk::ToolDefinition>,
    ) -> Self {
        for tool in tools {
            if self.registry.contains(&tool.name) {
                tracing::warn!(
                    component = "wind-tools",
                    event = "tool.integration_name_collision",
                    tool = %tool.name,
                    "integration tool dropped: the tool registry already owns this name"
                );
                continue;
            }
            if self
                .integration_tools
                .iter()
                .any(|kept| kept.name == tool.name)
            {
                tracing::warn!(
                    component = "wind-tools",
                    event = "tool.integration_duplicate",
                    tool = %tool.name,
                    "integration tool dropped: an earlier tool already publishes this name"
                );
                continue;
            }
            self.integration_tools.push(tool);
        }
        self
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
    ///
    /// Integration tools are decided by the same `profile_for` gate as the
    /// registry's, so publishing one can never skip the capability check a
    /// builtin would have had to pass.
    pub fn tool_schemas(&self) -> Vec<wind_model::domain::ToolSchema> {
        let mut schemas = self.registry.model_schemas(|definition| {
            self.profile_for(definition.spawns_process, definition.side_effect_class)
                .is_some()
        });
        // An integration tool is executed by a plugin process the integration
        // host already launched and confined when the plugin was prepared,
        // never spawned per call from here: the per-operation `spawns_process`
        // flag is therefore false and the mapped effect class alone picks the
        // profile, exactly as for a builtin that does not spawn.
        schemas.extend(
            self.integration_tools
                .iter()
                .filter(|tool| {
                    self.profile_for(false, integration_side_effect(tool.effect_class))
                        .is_some()
                })
                .map(|tool| wind_model::domain::ToolSchema {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    parameters: tool.input_schema.clone(),
                }),
        );
        // `model_schemas` sorted the registry half; the merged set is sorted
        // again with the same key, which is a no-op when no integration tool
        // is published.
        schemas.sort_by(|left, right| left.name.cmp(&right.name));
        schemas
    }

    /// The sandbox profile a tool is dispatched under, and the gate
    /// `tool_schemas()` applies before the model is told the tool exists:
    /// `None` withholds the schema.
    ///
    /// Takes the two attributes the decision reads so a builtin descriptor and
    /// an integration descriptor are gated by this one function.
    fn profile_for(
        &self,
        spawns_process: bool,
        side_effect_class: SideEffectClass,
    ) -> Option<SandboxProfile> {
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
            .unwrap_or(self.config.default_sandbox_profile);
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

/// The integration effect class expressed in the vocabulary `profile_for`
/// reads. The two vocabularies answer different questions - the SDK class
/// says what may happen after an unknown outcome, the tool class says what the
/// call does to the world - so the mapping is deliberately conservative: only
/// `READ_ONLY` is trusted to be a read, and every other class lands on a
/// class that is not the read profile's.
///
/// `LONG_RUNNING` is the case that matters today: `capture.start` declares it,
/// and it must not become a read. The plugin process is confined by the
/// integration host at prepare time, so the pipeline adds no per-call process
/// isolation, and the call still reaches the policy engine with a non-read
/// class when the dispatch bridge lands.
fn integration_side_effect(effect: wind_integration_sdk::EffectClass) -> SideEffectClass {
    use wind_integration_sdk::EffectClass;
    match effect {
        EffectClass::ReadOnly => SideEffectClass::ReadOnly,
        EffectClass::IdempotentWrite | EffectClass::ReversibleWrite => {
            SideEffectClass::WorkspaceMutation
        }
        EffectClass::NonReversibleUnknown | EffectClass::LongRunning => {
            SideEffectClass::ExternalSideEffect
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The mapping may only ever *raise* the declared effect. A plugin that
    /// says `LONG_RUNNING` or `NON_REVERSIBLE_UNKNOWN` would otherwise inherit
    /// the read profile and the read policy class, which is the one way a
    /// published schema could understate what the call does.
    #[test]
    fn integration_effect_classes_never_understate_the_effect() {
        for effect in wind_integration_sdk::EffectClass::ALL {
            let mapped = integration_side_effect(*effect);
            assert_eq!(
                mapped.mutates(),
                effect.mutates(),
                "{effect} maps to {mapped:?}, which changes what the gate believes"
            );
        }
    }
}
