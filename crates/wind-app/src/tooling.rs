//! G04 composition: the single tool pipeline, approval runtime, sandbox,
//! output spill and the coding loop. This is the only place where the
//! executor, policy, approval and workspace authority are wired together.

use crate::error::AppError;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use wind_agent_runtime::{
    CodingBudget, CodingLoop, ToolDispatch, ToolDispatchOutcome, VerificationRunner,
    WorkspaceContext,
};
use wind_artifacts::{ArtifactStore, WriteRequest};
use wind_contracts::dto::{CanonicalToolCall, ToolResult, ToolSchema};
use wind_contracts::model::CancelToken;
use wind_contracts::tool::ToolOperation;
use wind_contracts::{Clock, IdSource};
use wind_domain::{ArtifactId, CorrelationId, ErrorCode, OperationId, RuntimeError, SessionId};
use wind_event_runtime::{EventBus, EventStore};
use wind_platform::os::detect_sandbox_capabilities;
use wind_security::{
    ApprovalService, PolicyConfig, PolicyEngine, SandboxCapabilities, SandboxConfig, SandboxService,
};
use wind_storage::Storage;
use wind_tool_runtime::{
    builtin_registry, DispatchOutcome, DispatchRequest, OutputSpill, PipelineConfig,
    ProcessManager, ToolError, ToolPipeline,
};
use wind_workspace::ResolvedWorkspaceContext;

/// Capabilities granted to coding contexts. Extra capabilities are opt-in via
/// `config/tools.toml`.
pub const DEFAULT_CAPABILITIES: &[&str] = &["fs.read", "fs.write", "process.exec", "git.read"];

/// `config/agents.toml` (G04-14).
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct AgentDefinitions {
    #[serde(default)]
    pub general: Option<AgentDefinition>,
    #[serde(default)]
    pub coder: Option<AgentDefinition>,
    #[serde(default)]
    pub tester: Option<AgentDefinition>,
    #[serde(default)]
    pub default: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentDefinition {
    pub instruction: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

/// `config/tools.toml`.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ToolsConfig {
    #[serde(default)]
    pub default_sandbox_profile: Option<String>,
    #[serde(default)]
    pub process_sandbox_profile: Option<String>,
    #[serde(default)]
    pub approval_ttl_seconds: Option<i64>,
    #[serde(default)]
    pub max_model_calls: Option<u32>,
    #[serde(default)]
    pub max_tool_calls: Option<u32>,
    #[serde(default)]
    pub max_repair_rounds: Option<u32>,
    #[serde(default)]
    pub max_wall_ms: Option<u64>,
}

/// Resolved G04 configuration (files are optional; defaults are safe).
#[derive(Debug, Clone)]
pub struct ToolingConfig {
    pub tools: ToolsConfig,
    pub policy: PolicyConfig,
    pub sandbox: SandboxConfig,
    pub agents: AgentDefinitions,
    pub capabilities: BTreeSet<String>,
}

impl ToolingConfig {
    pub fn load(workspace_root: &Path) -> Result<Self, AppError> {
        let config_dir = workspace_root.join("config");
        let tools: ToolsConfig = read_optional(&config_dir.join("tools.toml"))?;
        let policy_toml: Option<PolicyConfig> =
            read_optional_value(&config_dir.join("policy.toml"))?;
        let sandbox_toml: Option<SandboxConfig> =
            read_optional_value(&config_dir.join("sandbox.toml"))?;
        let agents: AgentDefinitions = read_optional(&config_dir.join("agents.toml"))?;
        let mut capabilities: BTreeSet<String> = DEFAULT_CAPABILITIES
            .iter()
            .map(|name| name.to_string())
            .collect();
        if let Some(definition) = agents.default.as_deref().and_then(|name| match name {
            "coder" => agents.coder.as_ref(),
            "tester" => agents.tester.as_ref(),
            _ => agents.general.as_ref(),
        }) {
            capabilities.extend(definition.capabilities.iter().cloned());
        }
        Ok(Self {
            tools,
            policy: policy_toml.unwrap_or_default(),
            sandbox: sandbox_toml.unwrap_or_default(),
            agents,
            capabilities,
        })
    }

    pub fn pipeline_config(&self) -> Result<PipelineConfig, AppError> {
        let mut config = PipelineConfig::default();
        if let Some(profile) = self
            .tools
            .default_sandbox_profile
            .as_deref()
            .and_then(wind_security::SandboxProfile::parse)
        {
            config.default_sandbox_profile = profile;
        }
        if let Some(profile) = self
            .tools
            .process_sandbox_profile
            .as_deref()
            .and_then(wind_security::SandboxProfile::parse)
        {
            config.process_sandbox_profile = profile;
        }
        if let Some(ttl) = self.tools.approval_ttl_seconds {
            config.approval_ttl_seconds = ttl;
        }
        Ok(config)
    }

    pub fn coding_budget(&self) -> CodingBudget {
        let mut budget = CodingBudget::default();
        if let Some(value) = self.tools.max_model_calls {
            budget.max_model_calls = value;
        }
        if let Some(value) = self.tools.max_tool_calls {
            budget.max_tool_calls = value;
        }
        if let Some(value) = self.tools.max_repair_rounds {
            budget.max_repair_rounds = value;
        }
        if let Some(value) = self.tools.max_wall_ms {
            budget.max_wall_ms = value;
        }
        budget
    }

    /// Trusted coding instruction: `config/agents.toml` `[coder].instruction`
    /// when present, otherwise the built-in coding default. This is the
    /// TaskTurn instruction channel; file/tool content can never replace it.
    pub fn coding_instruction(&self) -> String {
        self.agents
            .coder
            .as_ref()
            .map(|definition| definition.instruction.trim().to_string())
            .filter(|instruction| !instruction.is_empty())
            .unwrap_or_else(|| wind_agent_runtime::DEFAULT_CODING_INSTRUCTION.to_string())
    }
}

fn read_optional<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> Result<T, AppError> {
    match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text)
            .map_err(|error| AppError::Internal(format!("{}: {error}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(error) => Err(AppError::Internal(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

fn read_optional_value<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<Option<T>, AppError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(toml::from_str(&text).map_err(|error| {
            AppError::Internal(format!("{}: {error}", path.display()))
        })?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(AppError::Internal(format!(
            "cannot read {}: {error}",
            path.display()
        ))),
    }
}

/// Spills large tool output to the G02 artifact store.
struct SpillAdapter {
    storage: Arc<Storage>,
    ids: Arc<dyn IdSource>,
    clock: Arc<dyn Clock>,
    events: EventStore,
    bus: Arc<EventBus>,
    grace: std::time::Duration,
}

impl OutputSpill for SpillAdapter {
    fn spill(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        kind: &str,
        bytes: Vec<u8>,
    ) -> Result<ArtifactId, ToolError> {
        let correlation = CorrelationId::new("corr_tool_spill")
            .map_err(|error| ToolError::Invariant(error.to_string()))?;
        let store = ArtifactStore::new(
            Arc::clone(&self.storage),
            Arc::clone(&self.ids),
            Arc::clone(&self.clock),
            self.events.clone(),
            Arc::clone(&self.bus),
            self.grace,
        );
        let view = store
            .write(WriteRequest {
                session_id: operation.session_id.clone(),
                turn_id: operation.turn_id.clone(),
                kind: kind.to_string(),
                mime_type: None,
                provenance: Some(format!(
                    "operation:{}:attempt:{}",
                    operation.operation_id, attempt_id
                )),
                correlation_id: correlation,
                bytes,
            })
            .map_err(|error| ToolError::Io(error.to_string()))?;
        Ok(view.artifact_id)
    }
}

/// Adapter from the agent loop port to the tool pipeline.
pub struct DispatchAdapter {
    pipeline: Arc<ToolPipeline>,
}

impl DispatchAdapter {
    pub fn new(pipeline: Arc<ToolPipeline>) -> Self {
        Self { pipeline }
    }

    pub fn pipeline(&self) -> &Arc<ToolPipeline> {
        &self.pipeline
    }
}

impl ToolDispatch for DispatchAdapter {
    fn tool_schemas(&self) -> Vec<ToolSchema> {
        self.pipeline.tool_schemas()
    }

    fn tool_effect_class(
        &self,
        tool_name: &str,
    ) -> Option<(wind_contracts::tool::SideEffectClass, bool)> {
        self.pipeline.registry().resolve(tool_name).map(|tool| {
            let definition = tool.definition();
            (definition.side_effect_class, definition.spawns_process)
        })
    }

    fn dispatch_call(
        &self,
        call: &CanonicalToolCall,
        session_id: &SessionId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        let workspace = crate::agent_workspace::AgentWorkspace::resolve(workspace)
            .ok_or_else(workspace_handle_error)?;
        let request = DispatchRequest {
            tool_call: call.clone(),
            session_id: session_id.clone(),
            workspace: workspace.clone(),
        };
        match self.pipeline.dispatch(&request, cancel) {
            Ok(DispatchOutcome::Completed(result)) => Ok(ToolDispatchOutcome::Completed(result)),
            Ok(DispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }) => Ok(ToolDispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }),
            Err(error) => Err(error.to_runtime_error("corr_tool_dispatch")),
        }
    }

    fn resume_operation(
        &self,
        operation_id: &OperationId,
        workspace: &dyn WorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolDispatchOutcome, RuntimeError> {
        let workspace = crate::agent_workspace::AgentWorkspace::resolve(workspace)
            .ok_or_else(workspace_handle_error)?;
        match self
            .pipeline
            .resume_after_approval(operation_id, workspace, cancel)
        {
            Ok(DispatchOutcome::Completed(result)) => Ok(ToolDispatchOutcome::Completed(result)),
            Ok(DispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }) => Ok(ToolDispatchOutcome::WaitingApproval {
                operation_id,
                approval_id,
            }),
            Err(error) => Err(error.to_runtime_error("corr_tool_dispatch")),
        }
    }
}

fn workspace_handle_error() -> RuntimeError {
    RuntimeError::new(
        ErrorCode::Internal,
        "agent workspace handle is not a resolved workspace context",
        "corr_tool_dispatch",
    )
}

/// All G04 runtime services.
pub struct Tooling {
    pub config: ToolingConfig,
    pub pipeline: Arc<ToolPipeline>,
    pub approval: ApprovalService,
    pub dispatch: Arc<DispatchAdapter>,
    pub verifier: Arc<VerificationRunner>,
    pub coding: Arc<CodingLoop>,
    pub sandbox: SandboxService,
}

impl Tooling {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        workspace_root: &Path,
        storage: Arc<Storage>,
        events: EventStore,
        bus: Arc<EventBus>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        artifact_grace: std::time::Duration,
        runtime: Arc<wind_agent_runtime::AgentRuntime>,
    ) -> Result<Self, AppError> {
        let config = ToolingConfig::load(workspace_root)?;
        let coding_instruction = config.coding_instruction();
        let policy = Arc::new(PolicyEngine::new(config.policy.clone()).map_err(|error| {
            AppError::Internal(format!("policy configuration rejected: {error}"))
        })?);
        let host = detect_sandbox_capabilities();
        let sandbox = SandboxService::new(
            config.sandbox.clone(),
            SandboxCapabilities::from_host(
                host.os,
                host.process_tree_job_object,
                host.appcontainer,
            ),
        )
        .map_err(|error| AppError::Internal(format!("sandbox configuration rejected: {error}")))?;
        let approval =
            ApprovalService::new(Arc::clone(&storage), Arc::clone(&ids), Arc::clone(&clock));
        let processes = Arc::new(ProcessManager::new(format!("gen-{}", std::process::id())));
        let spill: Arc<dyn OutputSpill> = Arc::new(SpillAdapter {
            storage: Arc::clone(&storage),
            ids: Arc::clone(&ids),
            clock: Arc::clone(&clock),
            events: events.clone(),
            bus: Arc::clone(&bus),
            grace: artifact_grace,
        });
        let pipeline =
            Arc::new(ToolPipeline::new(
                Arc::clone(&storage),
                events,
                bus,
                Arc::new(builtin_registry().map_err(|error| {
                    AppError::Internal(format!("tool registry rejected: {error}"))
                })?),
                policy,
                approval.clone(),
                sandbox.clone(),
                processes,
                Arc::clone(&ids),
                Arc::clone(&clock),
                Some(spill),
                config.pipeline_config()?,
            ));
        let dispatch = Arc::new(DispatchAdapter::new(Arc::clone(&pipeline)));
        let verifier = Arc::new(VerificationRunner::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            dispatch.clone(),
        ));
        let coding = Arc::new(
            CodingLoop::new(
                runtime,
                dispatch.clone(),
                Some(Arc::clone(&verifier)),
                config.coding_budget(),
            )
            .with_instruction(Some(coding_instruction)),
        );
        Ok(Self {
            config,
            pipeline,
            approval,
            dispatch,
            verifier,
            coding,
            sandbox,
        })
    }

    /// Tool definitions advertised to the model.
    pub fn tool_schemas(&self) -> Vec<ToolSchema> {
        self.pipeline.tool_schemas()
    }

    /// Crash recovery for the tool ledger.
    pub fn reconcile(&self) -> Result<wind_tool_runtime::ReconcileReport, AppError> {
        self.pipeline
            .reconcile()
            .map_err(|error| AppError::Internal(error.to_string()))
    }

    /// Resume an approved operation and produce its receipt.
    pub fn resume_operation(
        &self,
        operation_id: &OperationId,
        workspace: &ResolvedWorkspaceContext,
        cancel: &CancelToken,
    ) -> Result<ToolResult, AppError> {
        self.approval
            .expire_due()
            .map_err(|error| AppError::Internal(error.to_string()))?;
        match self
            .pipeline
            .resume_after_approval(operation_id, workspace, cancel)
        {
            Ok(DispatchOutcome::Completed(result)) => Ok(result),
            Ok(DispatchOutcome::WaitingApproval { approval_id, .. }) => Err(AppError::Internal(
                format!("operation still waits for approval {approval_id}"),
            )),
            Err(error) => Err(AppError::Internal(error.to_string())),
        }
    }

    /// Pending approval requests.
    pub fn pending_approvals(&self) -> Result<Vec<wind_security::ApprovalRequestRow>, AppError> {
        self.approval
            .pending()
            .map_err(|error| AppError::Internal(error.to_string()))
    }

    /// Record an approval decision.
    pub fn decide_approval(
        &self,
        approval_id: &str,
        principal_id: &wind_domain::PrincipalId,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<wind_security::ApprovalDecisionRow, AppError> {
        self.approval
            .decide(approval_id, principal_id, approved, reason)
            .map_err(|error| AppError::Internal(error.to_string()))
    }
}
