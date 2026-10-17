//! Tooling composition: the single tool pipeline, approval runtime, sandbox,
//! output spill and the coding loop. This is the only place where the
//! executor, policy, approval and workspace authority are wired together.

use crate::bootstrap::error::AppError;
use crate::composition::adapters::{DispatchAdapter, SpillAdapter};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use wind_adapters::agent::planner::IntelligencePlanner;
use wind_adapters::agent::repository::StorageTurnRepository;
use wind_adapters::agent::verification_targets::IntelligenceVerificationTargets;
use wind_adapters::agent::working_set::StorageWorkingSetStore;
use wind_adapters::intelligence::index::WorkspaceIntelligence;
use wind_adapters::messaging::EventStore;
use wind_adapters::persistence::SqliteApprovalStore;
use wind_adapters::tools::{
    builtin_registry, DispatchOutcome, OutputSpill, PipelineConfig, ToolPipeline,
};
use wind_agent::{
    CodingBudget, CodingLoop, VerificationMode, VerificationRunner, VerifierPort, WorkingSetStore,
};
use wind_kernel::OperationId;
use wind_kernel::{Clock, IdSource};
use wind_model::domain::{CancelToken, ToolSchema};
use wind_platform::database::Storage;
use wind_platform::messaging::EventBus;
use wind_platform::os::detect_sandbox_capabilities;
use wind_security::{
    ApprovalService, CapabilityBroker, PolicyConfig, PolicyEngine, SandboxCapabilities,
    SandboxConfig, SandboxService,
};
use wind_tooling::domain::ToolResult;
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
    pub read_only: bool,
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
    /// Phase A: consecutive uncommitted provider failures a coding turn
    /// survives before it gives up (default 3).
    #[serde(default)]
    pub max_request_timeouts: Option<u32>,
    /// P20.5: `auto` (default), `ask` or `manual`.
    #[serde(default)]
    pub verification_mode: Option<String>,
    /// P21.2: `auto` (default) enforces the anti-hallucination mutation gate
    /// when the code index is available; `off` disables it.
    #[serde(default)]
    pub mutation_gate: Option<String>,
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

/// `config/policy.toml` for a workspace, falling back to the global config
/// directory. Split out of [`ToolingConfig::load`] because the capability
/// broker is built before the tooling pipeline and needs the same policy: the
/// network allowlist in `[network] provider_domains` is the operator's way to
/// open a fail-closed provider gate, and a gate nobody can open is the failure
/// this repo already paid for twice.
pub fn load_policy_config(workspace_root: &Path) -> Result<PolicyConfig, AppError> {
    let policy_path = workspace_root.join("config").join("policy.toml");
    let policy_path = if policy_path.is_file() {
        policy_path
    } else {
        std::env::var_os("WIND_GLOBAL_CONFIG_DIR")
            .map(std::path::PathBuf::from)
            .or_else(|| {
                std::env::var_os("APPDATA")
                    .map(|root| std::path::PathBuf::from(root).join("WindAgent/config"))
            })
            .map(|root| root.join("policy.toml"))
            .unwrap_or(policy_path)
    };
    let policy_toml: Option<PolicyConfig> = read_optional_value(&policy_path)?;
    Ok(policy_toml.unwrap_or_default())
}

impl ToolingConfig {
    pub fn load(workspace_root: &Path) -> Result<Self, AppError> {
        let config_dir = workspace_root.join("config");
        let tools: ToolsConfig = read_optional(&config_dir.join("tools.toml"))?;
        let policy_toml = load_policy_config(workspace_root)?;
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
            policy: policy_toml,
            sandbox: sandbox_toml.unwrap_or_default(),
            agents,
            capabilities,
        })
    }

    pub fn pipeline_config(&self) -> Result<PipelineConfig, AppError> {
        let mut config = PipelineConfig {
            read_only: self.tools.read_only,
            ..PipelineConfig::default()
        };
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
        if let Some(value) = self.tools.max_request_timeouts {
            budget.max_request_timeouts = value;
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
            .unwrap_or_else(|| wind_agent::DEFAULT_CODING_INSTRUCTION.to_string())
    }

    /// P20.5 automatic verification policy (`auto` by default; an unknown value
    /// is rejected at startup rather than silently downgraded).
    pub fn verification_mode(&self) -> Result<VerificationMode, AppError> {
        match self.tools.verification_mode.as_deref() {
            None => Ok(VerificationMode::Auto),
            Some(value) => VerificationMode::parse(value).ok_or_else(|| {
                AppError::Internal(format!(
                    "config/tools.toml verification_mode {value:?} is not auto/ask/manual"
                ))
            }),
        }
    }

    /// P21.2 anti-hallucination gate switch (`auto` by default; an unknown
    /// value is rejected at startup).
    pub fn mutation_gate_enabled(&self) -> Result<bool, AppError> {
        match self.tools.mutation_gate.as_deref() {
            None | Some("auto") => Ok(true),
            Some("off") => Ok(false),
            Some(value) => Err(AppError::Internal(format!(
                "config/tools.toml mutation_gate {value:?} is not auto/off"
            ))),
        }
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

/// All G04 runtime services.
pub struct Tooling {
    pub config: ToolingConfig,
    pub pipeline: Arc<ToolPipeline>,
    pub approval: ApprovalService,
    pub dispatch: Arc<DispatchAdapter>,
    pub verifier: Arc<VerificationRunner>,
    pub coding: Arc<CodingLoop>,
    pub sandbox: SandboxService,
    /// P03: the capability + policy + execution broker, wired into the runtime
    /// so every file/process/network effect can route through one authority.
    pub broker: Arc<CapabilityBroker>,
}

impl Tooling {
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        workspace_root: &Path,
        broker: Arc<CapabilityBroker>,
        storage: Arc<Storage>,
        events: EventStore,
        bus: Arc<EventBus>,
        ids: Arc<dyn IdSource>,
        clock: Arc<dyn Clock>,
        artifact_grace: std::time::Duration,
        artifact_min_free_bytes: u64,
        runtime: Arc<wind_agent::AgentRuntime>,
        verification_mode: Option<VerificationMode>,
        verification_targets: Option<Arc<dyn wind_agent::VerificationTargetPort>>,
        intelligence: Option<Arc<WorkspaceIntelligence>>,
        context_planner: Option<Arc<IntelligencePlanner>>,
        mutation_gate: Option<Arc<dyn wind_agent::MutationGatePort>>,
    ) -> Result<Self, AppError> {
        let config = ToolingConfig::load(workspace_root)?;
        let processes = broker.process_manager();
        let coding_instruction = config.coding_instruction();
        let verification_mode = match verification_mode {
            Some(mode) => mode,
            None => config.verification_mode()?,
        };
        // P20/P21: the code-intelligence index backs the symbol tools, the
        // targeted verification planner and the mutation gate. It is created
        // once by the composition root; a workspace that cannot host an index
        // is not fatal: those features then fail closed or stay off.
        let policy = Arc::new(PolicyEngine::new(config.policy.clone()).map_err(|error| {
            AppError::Internal(format!("policy configuration rejected: {error}"))
        })?);
        let host = detect_sandbox_capabilities();
        tracing::info!(
            event = "sandbox.appcontainer.probe",
            available = host.appcontainer_probe.available,
            session_id = ?host.appcontainer_probe.session_id,
            interactive_session = host.appcontainer_probe.interactive_session,
            profile_path_exists = host.appcontainer_probe.profile_path_exists,
            profile_hive_loaded = ?host.appcontainer_probe.profile_hive_loaded,
            existing_profile_registered = ?host.appcontainer_probe.existing_profile_registered,
            api_result = ?host.appcontainer_probe.api_result,
            cleanup_result = ?host.appcontainer_probe.cleanup_result,
            "AppContainer startup capability probe"
        );
        let sandbox = SandboxService::new(
            config.sandbox.clone(),
            SandboxCapabilities::from_host(
                host.os,
                host.process_tree_job_object,
                host.appcontainer,
            ),
        )
        .map_err(|error| AppError::Internal(format!("sandbox configuration rejected: {error}")))?;
        let approval = ApprovalService::new(
            Arc::clone(&storage),
            Arc::clone(&ids),
            Arc::clone(&clock),
            Arc::new(SqliteApprovalStore),
        );
        let spill: Arc<dyn OutputSpill> = Arc::new(SpillAdapter {
            storage: Arc::clone(&storage),
            ids: Arc::clone(&ids),
            clock: Arc::clone(&clock),
            events: events.clone(),
            bus: Arc::clone(&bus),
            grace: artifact_grace,
            min_free_bytes: artifact_min_free_bytes,
        });
        let repository_events = events.clone();
        let mut pipeline =
            ToolPipeline::new(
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
            );
        if let Some(intelligence) = &intelligence {
            pipeline = pipeline.with_intelligence(intelligence.clone());
        }
        // P03: every dispatch routes its decision and audit through the one
        // shared broker, so tool effects cannot bypass the capability authority.
        pipeline = pipeline.with_broker(Arc::clone(&broker));
        let pipeline = Arc::new(pipeline);
        let dispatch = Arc::new(DispatchAdapter::new(Arc::clone(&pipeline)));
        let repository = Arc::new(StorageTurnRepository::new(
            Arc::clone(&storage),
            repository_events,
            Arc::clone(&clock),
        ));
        let verifier = Arc::new(VerificationRunner::new(
            repository,
            Arc::clone(&ids),
            Arc::clone(&clock),
            dispatch.clone(),
        ));
        let verifier_port: Arc<dyn VerifierPort> = Arc::clone(&verifier) as Arc<dyn VerifierPort>;
        // P19.3: the durable working set lives in the session database and is
        // revalidated against this workspace on load.
        let working_sets: Arc<dyn WorkingSetStore> = Arc::new(StorageWorkingSetStore::new(
            Arc::clone(&storage),
            Arc::clone(&clock),
            Some(workspace_root.to_path_buf()),
        ));
        let mut coding = CodingLoop::new(
            runtime,
            dispatch.clone(),
            Some(verifier_port),
            config.coding_budget(),
        )
        .with_instruction(Some(coding_instruction))
        .with_working_set_store(working_sets)
        .with_verification_mode(verification_mode);
        // P20.4: an injected planner (tests) wins; otherwise the
        // code-intelligence planner when an index is available.
        let planner: Option<Arc<dyn wind_agent::VerificationTargetPort>> =
            match (verification_targets, &intelligence) {
                (Some(planner), _) => Some(planner),
                (None, Some(intelligence)) => Some(Arc::new(IntelligenceVerificationTargets::new(
                    Arc::clone(intelligence),
                ))),
                (None, None) => None,
            };
        if let Some(planner) = planner {
            coding = coding.with_verification_targets(planner);
        }
        // P21.2: the anti-hallucination gate is part of the loop contract; the
        // composition root decides whether an index-backed gate exists. A test
        // override always wins; `mutation_gate = "off"` disables the gate.
        let gate = match (mutation_gate, config.mutation_gate_enabled()?) {
            (Some(gate), _) => Some(gate),
            (None, true) => {
                context_planner.map(|planner| planner as Arc<dyn wind_agent::MutationGatePort>)
            }
            (None, false) => None,
        };
        if let Some(gate) = gate {
            coding = coding.with_mutation_gate(gate);
        }
        let coding = Arc::new(coding);
        Ok(Self {
            config,
            pipeline,
            approval,
            dispatch,
            verifier,
            coding,
            sandbox,
            broker,
        })
    }

    /// P03: the shared capability + policy + execution broker.
    pub fn broker(&self) -> Arc<CapabilityBroker> {
        Arc::clone(&self.broker)
    }

    /// Tool definitions advertised to the model.
    pub fn tool_schemas(&self) -> Vec<ToolSchema> {
        self.pipeline.tool_schemas()
    }

    /// P31: files currently in the code-intelligence index (`0` when disabled).
    pub fn indexed_files(&self) -> usize {
        self.pipeline.indexed_files()
    }

    /// Crash recovery for the tool ledger.
    pub fn reconcile(&self) -> Result<wind_adapters::tools::ReconcileReport, AppError> {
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
        principal_id: &wind_kernel::PrincipalId,
        approved: bool,
        reason: Option<&str>,
    ) -> Result<wind_security::ApprovalDecisionRow, AppError> {
        self.approval
            .decide(approval_id, principal_id, approved, reason)
            .map_err(|error| AppError::Internal(error.to_string()))
    }
}
