//! Deterministic MCP fixture server.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{json, Value};

use wind_integration_sdk::{EffectClass, ResourceRequirement, ResourceScope};

use crate::protocol::{McpError, McpToolSchema, MCP_PROTOCOL_VERSION};

/// The mechanics of one MCP server. The advertised schemas live in the
/// deployment manifest; this port only performs calls.
pub trait McpServer {
    fn call(&mut self, tool: &str, arguments: &Value) -> Result<Value, McpError>;
    fn write_count(&self) -> usize {
        0
    }
}

/// Fixture server with a read-only echo and an idempotent state write.
#[derive(Debug, Clone)]
pub struct FixtureMcpServer {
    tools: Vec<McpToolSchema>,
    state: BTreeMap<String, Value>,
    writes: usize,
}

impl Default for FixtureMcpServer {
    fn default() -> Self {
        Self::new()
    }
}

impl FixtureMcpServer {
    pub fn new() -> Self {
        let echo = McpToolSchema {
            name: "mcp.echo".to_string(),
            description: "echo the arguments".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": true,
                "properties": {}
            }),
            output_schema: json!({"type": "object", "properties": {}}),
            effect: EffectClass::ReadOnly,
            resource: None,
        };
        let write = McpToolSchema {
            name: "mcp.write_state".to_string(),
            description: "write an idempotent state entry".to_string(),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["request_id", "key", "value"],
                "properties": {
                    "request_id": {"type": "string"},
                    "key": {"type": "string"},
                    "value": {"type": "string"}
                }
            }),
            output_schema: json!({"type": "object", "properties": {}}),
            effect: EffectClass::IdempotentWrite,
            resource: Some(ResourceRequirement::new(
                "file",
                "mcp-state",
                ResourceScope::Exclusive,
            )),
        };
        Self {
            tools: vec![echo, write],
            state: BTreeMap::new(),
            writes: 0,
        }
    }

    pub fn tools(&self) -> &[McpToolSchema] {
        &self.tools
    }

    pub fn protocol_version(&self) -> u32 {
        MCP_PROTOCOL_VERSION
    }

    pub fn write_count(&self) -> usize {
        self.writes
    }

    pub fn state(&self, key: &str) -> Option<&Value> {
        self.state.get(key)
    }
}

impl McpServer for FixtureMcpServer {
    fn call(&mut self, tool: &str, arguments: &Value) -> Result<Value, McpError> {
        match tool {
            "mcp.echo" => Ok(json!({"echo": arguments})),
            "mcp.write_state" => {
                let key = arguments
                    .get("key")
                    .and_then(Value::as_str)
                    .ok_or_else(|| McpError::Call("key is required".to_string()))?;
                let value = arguments.get("value").cloned().unwrap_or(Value::Null);
                // Idempotent by key: a repeat write with the same key is a no-op.
                let inserted = self.state.insert(key.to_string(), value).is_none();
                if inserted {
                    self.writes += 1;
                }
                Ok(json!({"key": key, "inserted": inserted}))
            }
            other => Err(McpError::ToolNotFound(other.to_string())),
        }
    }

    fn write_count(&self) -> usize {
        self.writes
    }
}

/// Shared fixture handle for tests.
#[derive(Clone)]
pub struct SharedMcp(pub Rc<RefCell<FixtureMcpServer>>);

impl SharedMcp {
    pub fn new(fixture: Rc<RefCell<FixtureMcpServer>>) -> Self {
        Self(fixture)
    }

    pub fn tools_snapshot(&self) -> Vec<McpToolSchema> {
        self.0.borrow().tools().to_vec()
    }
}

impl McpServer for SharedMcp {
    fn call(&mut self, tool: &str, arguments: &Value) -> Result<Value, McpError> {
        self.0.borrow_mut().call(tool, arguments)
    }

    fn write_count(&self) -> usize {
        self.0.borrow().write_count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixture_tools_are_valid_and_writes_are_idempotent() {
        let mut server = FixtureMcpServer::new();
        let manifest = crate::protocol::McpManifest {
            server_id: "fixture".to_string(),
            protocol_version: MCP_PROTOCOL_VERSION,
            tools: server.tools().to_vec(),
            permissions: vec!["mcp.call".to_string()],
        };
        manifest.validate().unwrap();
        server
            .call("mcp.write_state", &json!({"key": "a", "value": "1"}))
            .unwrap();
        server
            .call("mcp.write_state", &json!({"key": "a", "value": "2"}))
            .unwrap();
        assert_eq!(server.write_count(), 1, "same key is idempotent");
        assert!(server.state("a").is_some());
    }

    #[test]
    fn an_unadvertised_tool_is_refused_before_write() {
        let mut server = FixtureMcpServer::new();
        assert!(matches!(server.call("missing", &json!({})),
                         Err(McpError::ToolNotFound(name)) if name == "missing"));
        assert_eq!(server.write_count(), 0);
    }
}
