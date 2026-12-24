//! MCP tools as the agent calls them.

use std::sync::Arc;

use futures_util::future::BoxFuture;
use serde_json::Value;
use windagent_agent::session::Session;
use windagent_agent_api::tool::{DefaultPolicy, Tool, ToolContext, ToolManifest, ToolOutcome};
use windagent_extension::mcp::McpManager;
use windagent_extension::mcp::tool::{McpCallError, McpToolSet, SessionTool};
use windagent_policy::Action;
use windagent_policy_api::PermissionCategory;
use windagent_redaction::redact_secrets;
use windagent_session_api::ToolKind;

/// Starts the enabled servers and gives the session their tools and rules.
pub async fn wire_session(manager: &Arc<McpManager>, session: &Session) {
    let tools = manager.open_tools(employee_of(session).as_deref()).await;
    give(manager, session, tools);
    let manager = Arc::clone(manager);
    let _ = session.set_mcp_approval_sink(Arc::new(move |key| manager.remember_approval(key)));
}

/// Brings a session in line with the servers that run now.
pub async fn refresh_session(manager: &Arc<McpManager>, session: &Session) {
    let tools = manager.current_tools(employee_of(session).as_deref()).await;
    give(manager, session, tools);
}

fn employee_of(session: &Session) -> Option<String> {
    session.company_context()?.employee_id.clone()
}

fn give(manager: &Arc<McpManager>, session: &Session, set: McpToolSet) {
    let tools = set
        .tools
        .into_iter()
        .map(|tool| Arc::new(McpToolAdapter::new(tool, Arc::clone(manager))) as Arc<dyn Tool>)
        .collect();
    let _ = session.replace_mcp_tools(tools);
    let _ = session.update_mcp_rules(set.disabled_servers, set.approved);
}

/// Dynamic [`Tool`] registered per session for one MCP server tool.
struct McpToolAdapter {
    manifest: ToolManifest,
    server_id: String,
    scope_key: Option<String>,
    remote_name: String,
    schema_hash: String,
    read_only_hint: bool,
    manager: Arc<McpManager>,
}

impl McpToolAdapter {
    fn new(
        SessionTool {
            tool: discovered,
            scope_key,
        }: SessionTool,
        manager: Arc<McpManager>,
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
