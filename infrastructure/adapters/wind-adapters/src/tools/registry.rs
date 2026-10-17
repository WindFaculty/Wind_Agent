//! Tool registry and tool execution surface (G04-03).
//!
//! The registry owns descriptors and schema validation. It does **not** decide
//! permission: policy, approval and sandbox are evaluated by the pipeline.

use crate::tools::error::ToolError;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use wind_code_intelligence::{CodeIndex, CodeIntelligencePort};
use wind_kernel::ArtifactId;
use wind_model::domain::{CancelToken, ToolSchema};
use wind_tooling::domain::{ToolDefinition, ToolOperation};
use wind_workspace::ResolvedWorkspaceContext;

/// Tool execution product before normalization (ownership: `wind-tooling`).
pub use wind_tooling::domain::ToolOutcome;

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
    pub spill: Option<&'a dyn OutputSpill>,
    /// The enforceable sandbox plan produced by preflight. Tools must apply
    /// the OS mechanisms (or fail closed); they may never ignore it.
    pub sandbox: &'a wind_security::SandboxPlan,
    /// P20.1: read access to the Code Intelligence index. `None` in minimal
    /// compositions; intelligence tools then fail closed.
    pub intelligence: Option<&'a dyn CodeIntelligencePort>,
    /// P03: authoritative capability and execution broker.
    pub broker: &'a wind_security::CapabilityBroker,
}

impl ToolRunContext<'_> {
    pub fn arguments(&self) -> &Value {
        &self.operation.arguments
    }

    pub fn read_file(&self, path: &str) -> Result<Vec<u8>, ToolError> {
        self.broker
            .read_file(&self.file_request(path, false))
            .map_err(ToolError::from)
    }

    pub fn read_file_optional(&self, path: &str) -> Result<Option<Vec<u8>>, ToolError> {
        self.broker
            .read_file_optional(&self.file_request(path, false))
            .map_err(ToolError::from)
    }

    pub fn write_file(&self, path: &str, bytes: &[u8]) -> Result<(), ToolError> {
        let request = self.file_request(path, true).with_payload(bytes);
        self.broker
            .write_file(&request, bytes)
            .map(|_| ())
            .map_err(ToolError::from)
    }

    pub fn file_allowed(&self, path: &str, capability: wind_security::Capability) -> bool {
        let request = self.file_request(path, capability == wind_security::Capability::FileWrite);
        self.broker.evaluate(&request).is_allow()
    }

    fn file_request(&self, path: &str, write: bool) -> wind_security::CapabilityRequest {
        let resource = path
            .strip_prefix("\\\\?\\")
            .filter(|rest| {
                let bytes = rest.as_bytes();
                bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
            })
            .unwrap_or(path);
        wind_security::CapabilityRequest::new(
            format!("tool:{}", self.operation.tool_id),
            if write {
                wind_security::Capability::FileWrite
            } else {
                wind_security::Capability::FileRead
            },
            resource,
            serde_json::json!({"path": resource}),
        )
        .with_session(self.operation.session_id.as_str())
        .with_task(self.operation.tool_id.clone())
    }

    /// Run a managed process through the capability broker, verifying the
    /// exact invocation and returning the broker-owned outcome.
    pub fn run_managed_process(
        &mut self,
        spec: &wind_platform::process::ProcessSpec,
    ) -> Result<wind_platform::process::ProcessOutcome, ToolError> {
        let cwd_str = spec.cwd.display().to_string();
        let cwd_clean = cwd_str.strip_prefix("\\\\?\\").unwrap_or(&cwd_str);
        let request = wind_security::CapabilityRequest::new(
            format!("tool:{}", self.operation.tool_id),
            wind_security::Capability::ProcessRunTyped,
            spec.executable.clone(),
            serde_json::json!({
                "args": spec.args,
                "cwd": cwd_clean,
                "timeout_ms": spec.timeout_ms,
            }),
        )
        .with_session(self.operation.session_id.as_str())
        .with_task(self.operation.tool_id.clone());
        self.broker
            .run_typed_spec(&request, spec, self.cancel.as_kernel())
            .map_err(ToolError::from)
    }

    /// OS confinement to apply to any process this tool spawns. The plan is
    /// authoritative: when it names AppContainer the launcher must enforce it
    /// or refuse to spawn.
    pub fn process_sandbox(&self) -> wind_platform::process::ProcessSandbox {
        if self.sandbox.appcontainer_enforced() {
            wind_platform::process::ProcessSandbox::AppContainer(
                wind_platform::process::AppContainerPolicy {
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
            wind_platform::process::ProcessSandbox::None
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

    /// The P20 code-intelligence index, or a fail-closed error when this
    /// composition does not provide one. Tools never parse the repository
    /// themselves; they query this snapshot.
    pub fn intelligence_index(&self) -> Result<Arc<CodeIndex>, ToolError> {
        let port = self.intelligence.ok_or_else(|| {
            ToolError::IntelligenceUnavailable(
                "this composition has no code intelligence index".to_string(),
            )
        })?;
        port.index()
            .map_err(|error| ToolError::IntelligenceUnavailable(error.to_string()))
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

    /// Re-spell path arguments the model wrote as absolute paths inside the
    /// workspace into the workspace-relative form the resolver requires. See
    /// `crate::tools::paths` for why, and for the limits of the rewrite.
    ///
    /// The pipeline calls this on the canonical arguments **before** it builds
    /// the operation, so the persisted `arguments`, `arguments_hash`, the
    /// policy resource paths and the eventual `execute` all see the same
    /// value. Rewriting later would leave the hash and the audit record
    /// describing arguments the tool never saw.
    ///
    /// The default is no rewrite. Tools that take paths opt in, and only for
    /// the fields `resource_paths` reads - a blanket rewrite of every string
    /// that looks like a path would also rewrite an unrelated argument that
    /// happens to hold the same text.
    fn relativize_paths(&self, _arguments: &mut Value, _workspace: &ResolvedWorkspaceContext) {}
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
            .map(|definition| ToolSchema {
                name: definition.tool_id.clone(),
                description: definition.description.clone(),
                parameters: definition.input_schema.clone(),
            })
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
        wind_tooling::registry::validate_arguments(tool.definition(), &canonical).map_err(
            |reason| ToolError::SchemaInvalid {
                tool_id: tool_id.to_string(),
                reason,
            },
        )?;
        Ok((tool, canonical))
    }
}

/// Arguments must be a JSON object; null is normalized to `{}` once.
/// Ownership: `wind-tooling`; this wrapper keeps the `ToolError` contract.
pub fn canonicalize_arguments(arguments: &Value) -> Result<Value, ToolError> {
    wind_tooling::registry::canonicalize_arguments(arguments).map_err(ToolError::from)
}

/// All builtin tools (read, mutation, process, git-read).
pub fn builtin_registry() -> Result<ToolRegistry, ToolError> {
    let mut registry = ToolRegistry::new();
    for tool in crate::tools::concrete::builtin_tools() {
        registry.register(tool)?;
    }
    Ok(registry)
}

#[cfg(test)]
mod source_qa_tests {
    use super::*;

    #[test]
    fn a_write_without_path_is_a_schema_refusal() {
        let registry = builtin_registry().unwrap();
        assert!(
            matches!(registry.validate("write_file", &serde_json::json!({"content": "x"})),
                         Err(ToolError::SchemaInvalid { tool_id, .. }) if tool_id == "write_file")
        );
    }
}
