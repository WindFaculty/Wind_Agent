//! What a session may call on MCP servers (DES-G5-107, SEC-G5-004, NFR-M3A-006).

use std::collections::HashSet;

use serde_json::Value;
use windagent_extension_api::McpApprovalKey;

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

/// One MCP tool as one session calls it.
#[derive(Debug, Clone)]
pub struct SessionTool {
    pub tool: DiscoveredMcpTool,
    /// The employee whose connection carries the call.
    pub scope_key: Option<String>,
}

/// The MCP tools of a session and the rules that go with them.
#[derive(Debug, Clone, Default)]
pub struct McpToolSet {
    pub tools: Vec<SessionTool>,
    pub disabled_servers: HashSet<String>,
    pub approved: HashSet<McpApprovalKey>,
}

/// Errors returned by a call to an MCP tool.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpCallError {
    Cancelled,
    Failed(String),
}
