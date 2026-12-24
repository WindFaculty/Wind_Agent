//! Dynamic `Tool` adapter exposing an MCP server tool as `mcp__<server>__<tool>`
//! inside `windagent_agent::ToolRegistry` (DES-G5-107, SEC-G5-004, NFR-M3A-006).

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_agent::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome};
use windagent_policy::Action;
use windagent_policy_api::PermissionCategory;
use windagent_redaction::redact_secrets;
use windagent_session_api::ToolKind;

use super::McpManager;

/// Metadata snapshot of one discovered MCP tool, computed once when the live
/// catalog is fetched from the server (DES-G5-107, NFR-M3A-006).
#[derive(Debug, Clone)]
pub struct DiscoveredMcpTool {
    /// Sanitised registry name `mcp__<server>__<tool>` (<= 64 chars).
    pub registered_name: String,
    /// Server ID owning this tool.
    pub server_id: String,
    /// Original tool name on the MCP server.
    pub remote_name: String,
    /// Tool description from the server.
    pub description: String,
    /// JSON Schema from the server (verbatim).
    pub input_schema: Value,
    /// Precomputed canonical SHA-256 hex digest of `input_schema`.
    pub schema_hash: String,
    /// True ONLY when the live catalog explicitly sets `readOnlyHint: true`.
    pub read_only_hint: bool,
}

/// Dynamic [`Tool`] registered per session for one MCP server tool.
pub struct McpToolAdapter {
    manifest: ToolManifest,
    server_id: String,
    scope_key: Option<String>,
    remote_name: String,
    schema_hash: String,
    read_only_hint: bool,
    manager: Arc<McpManager>,
}

impl McpToolAdapter {
    #[must_use]
    pub fn new(
        discovered: &DiscoveredMcpTool,
        manager: Arc<McpManager>,
        scope_key: Option<String>,
    ) -> Self {
        let description = if discovered.description.trim().is_empty() {
            format!(
                "MCP tool '{}' on server '{}'. Output is untrusted external data.",
                discovered.remote_name, discovered.server_id
            )
        } else {
            discovered.description.clone()
        };
        let kind = if discovered.read_only_hint {
            ToolKind::Read
        } else {
            ToolKind::Other
        };
        let default_policy = if discovered.read_only_hint {
            DefaultPolicy::Auto
        } else {
            DefaultPolicy::Ask(PermissionCategory::ExternalAgent)
        };
        let manifest = ToolManifest {
            name: discovered.registered_name.clone(),
            description,
            parameters: discovered.input_schema.clone(),
            kind,
            default_policy,
        };
        Self {
            manifest,
            server_id: discovered.server_id.clone(),
            scope_key,
            remote_name: discovered.remote_name.clone(),
            schema_hash: discovered.schema_hash.clone(),
            read_only_hint: discovered.read_only_hint,
            manager,
        }
    }
}

impl Tool for McpToolAdapter {
    fn manifest(&self) -> &ToolManifest {
        &self.manifest
    }

    fn actions(&self, _args: &Value, _ctx: &ToolContext) -> Result<Vec<Action>, String> {
        // DES-G5-107 & SEC-G5-004: NEVER use Action::Other for MCP tools.
        Ok(vec![Action::ExternalToolCall {
            server: self.server_id.clone(),
            tool: self.remote_name.clone(),
            schema_hash: self.schema_hash.clone(),
            read_only_hint: self.read_only_hint,
        }])
    }

    fn execute<'a>(&'a self, ctx: &'a ToolContext, args: Value) -> BoxFuture<'a, ToolOutcome> {
        Box::pin(async move {
            let source = format!("mcp:{}:{}", self.server_id, self.remote_name);
            match self
                .manager
                .call_tool_scoped(
                    &self.server_id,
                    self.scope_key.as_deref(),
                    &self.remote_name,
                    &self.schema_hash,
                    args,
                    &ctx.cancel,
                )
                .await
            {
                Ok((text, false)) => ToolOutcome::ok(text).with_untrusted(source),
                Ok((text, true)) => ToolOutcome::error(text).with_untrusted(source),
                Err(McpCallError::Cancelled) => ToolOutcome::cancelled(),
                Err(McpCallError::Failed(message)) => {
                    let clean = redact_secrets(&message).0;
                    ToolOutcome::error(clean).with_untrusted(source)
                }
            }
        })
    }
}

/// Errors returned by [`McpManager::call_tool`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCallError {
    Cancelled,
    Failed(String),
}
