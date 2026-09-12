//! Tool registry and tool execution surface (G04-03).
//!
//! The registry owns descriptors and schema validation. It does **not** decide
//! permission: policy, approval and sandbox are evaluated by the pipeline.

use crate::error::ToolError;
use crate::process::ProcessManager;
use crate::schema;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use wind_contracts::dto::{EffectStatus, ToolEvidence, ToolSchema};
use wind_contracts::model::CancelToken;
use wind_contracts::tool::{ToolDefinition, ToolOperation};
use wind_domain::ArtifactId;
use wind_workspace::ResolvedWorkspaceContext;

/// Output spill port: content that exceeds the inline limit goes to the
/// artifact store; tools receive only the artifact id back.
pub trait OutputSpill: Send + Sync {
    fn spill(
        &self,
        operation: &ToolOperation,
        attempt_id: &str,
        kind: &str,
        bytes: Vec<u8>,
    ) -> Result<ArtifactId, ToolError>;
}

/// Everything a concrete tool may access. The pipeline constructs it; tools
/// cannot reach storage, policy, approval or the raw workspace path.
pub struct ToolRunContext<'a> {
    pub operation: &'a ToolOperation,
    pub workspace: &'a ResolvedWorkspaceContext,
    pub attempt_id: &'a str,
    pub cancel: &'a CancelToken,
    pub process: &'a ProcessManager,
    pub spill: Option<&'a dyn OutputSpill>,
    /// The enforceable sandbox plan produced by preflight. Tools must apply
    /// the OS mechanisms (or fail closed); they may never ignore it.
    pub sandbox: &'a wind_sandbox::SandboxPlan,
}

impl ToolRunContext<'_> {
    pub fn arguments(&self) -> &Value {
        &self.operation.arguments
    }

    /// OS confinement to apply to any process this tool spawns. The plan is
    /// authoritative: when it names AppContainer the launcher must enforce it
    /// or refuse to spawn.
    pub fn process_sandbox(&self) -> crate::windows_sandbox::ProcessSandbox {
        if self.sandbox.appcontainer_enforced() {
            crate::windows_sandbox::ProcessSandbox::AppContainer(
                crate::windows_sandbox::AppContainerPolicy {
                    workspace_root: self.workspace.canonical_root.clone(),
                    workspace_write: self.sandbox.workspace_write,
                    network_allowed: self.sandbox.network_allowed,
                    read_roots: self
                        .workspace
                        .filesystem_scope
                        .read_roots
                        .iter()
                        .filter(|root| **root != self.workspace.canonical_root)
                        .cloned()
                        .collect(),
                },
            )
        } else {
            crate::windows_sandbox::ProcessSandbox::None
        }
    }

    pub fn path_resolver(&self) -> wind_workspace::PathResolver<'_> {
        self.workspace.path_resolver()
    }

    pub fn spill_output(
        &self,
        kind: &str,
        bytes: Vec<u8>,
    ) -> Result<Option<ArtifactId>, ToolError> {
        match self.spill {
            Some(spill) => Ok(Some(spill.spill(
                self.operation,
                self.attempt_id,
                kind,
                bytes,
            )?)),
            None => Ok(None),
        }
    }
}

/// Tool execution product before normalization.
#[derive(Debug, Clone)]
pub struct ToolOutcome {
    pub output: Value,
    pub summary: String,
    pub effect_status: EffectStatus,
    pub evidence: Vec<ToolEvidence>,
}

impl ToolOutcome {
    pub fn new(output: Value, summary: impl Into<String>, effect_status: EffectStatus) -> Self {
        Self {
            output,
            summary: summary.into(),
            effect_status,
            evidence: Vec::new(),
        }
    }

    pub fn with_evidence(mut self, kind: &str, value: Value) -> Self {
        self.evidence.push(ToolEvidence {
            kind: kind.to_string(),
            value,
        });
        self
    }
}

/// One executable tool.
pub trait Tool: Send + Sync {
    fn definition(&self) -> &ToolDefinition;

    fn execute(&self, ctx: &mut ToolRunContext<'_>) -> Result<ToolOutcome, ToolError>;

    /// Workspace-relative paths this operation touches, used for policy scope
    /// and pre-dispatch checkpoints.
    fn resource_paths(&self, _arguments: &Value) -> Vec<String> {
        Vec::new()
    }
}

/// Registry of enabled tools.
#[derive(Default, Clone)]
pub struct ToolRegistry {
    tools: BTreeMap<String, Arc<dyn Tool>>,
}

impl ToolRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<(), ToolError> {
        let id = tool.definition().tool_id.clone();
        if self.tools.contains_key(&id) {
            return Err(ToolError::Invariant(format!(
                "duplicate tool registration: {id}"
            )));
        }
        self.tools.insert(id, tool);
        Ok(())
    }

    pub fn resolve(&self, tool_id: &str) -> Option<Arc<dyn Tool>> {
        self.tools.get(tool_id).cloned()
    }

    pub fn contains(&self, tool_id: &str) -> bool {
        self.tools.contains_key(tool_id)
    }

    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .values()
            .map(|tool| tool.definition().clone())
            .collect()
    }

    /// Model-facing schemas for the tools the caller allows.
    pub fn model_schemas(&self, allowed: impl Fn(&ToolDefinition) -> bool) -> Vec<ToolSchema> {
        let mut schemas: Vec<ToolSchema> = self
            .tools
            .values()
            .map(|tool| tool.definition())
            .filter(|definition| allowed(definition))
            .map(ToolDefinition::model_schema)
            .collect();
        schemas.sort_by(|left, right| left.name.cmp(&right.name));
        schemas
    }

    /// Resolve + validate arguments. Returns the tool and canonical arguments.
    pub fn validate(
        &self,
        tool_id: &str,
        arguments: &Value,
    ) -> Result<(Arc<dyn Tool>, Value), ToolError> {
        let tool = self
            .resolve(tool_id)
            .ok_or_else(|| ToolError::UnknownTool(tool_id.to_string()))?;
        let canonical = canonicalize_arguments(arguments)?;
        schema::validate(&tool.definition().input_schema, &canonical).map_err(|reason| {
            ToolError::SchemaInvalid {
                tool_id: tool_id.to_string(),
                reason,
            }
        })?;
        Ok((tool, canonical))
    }
}

/// Arguments must be a JSON object; null is normalized to `{}` once.
pub fn canonicalize_arguments(arguments: &Value) -> Result<Value, ToolError> {
    match arguments {
        Value::Null => Ok(Value::Object(Map::new())),
        Value::Object(_) => Ok(arguments.clone()),
        _ => Err(ToolError::InvalidArguments(
            "tool arguments must be a JSON object".to_string(),
        )),
    }
}

/// All builtin tools (read, mutation, process, git-read).
pub fn builtin_registry() -> Result<ToolRegistry, ToolError> {
    let mut registry = ToolRegistry::new();
    for tool in crate::tools::builtin_tools() {
        registry.register(tool)?;
    }
    Ok(registry)
}
