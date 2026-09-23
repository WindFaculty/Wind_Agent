//! MCP deployment manifest and schema validation (WA05.P2.T5).
//!
//! An MCP adapter validates the protocol version and every tool schema at
//! deployment time; a mismatch is a typed error, never a runtime guess. The
//! resulting tools are dispatched through the same gate as every other
//! integration.

use serde_json::Value;
use thiserror::Error;

use wind_integration_sdk::{
    is_usable_schema, EffectClass, IdempotencySpec, PermissionSpec, ResourceRequirement,
    ToolDefinition, VerificationKind, VerificationSpec,
};

/// MCP protocol version this adapter supports.
pub const MCP_PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Error)]
pub enum McpError {
    #[error("MCP protocol mismatch: expected {expected}, found {found}")]
    ProtocolMismatch { expected: u32, found: u32 },
    #[error("invalid MCP schema for {tool:?}: {reason}")]
    InvalidSchema { tool: String, reason: String },
    #[error("duplicate MCP tool {0:?}")]
    DuplicateTool(String),
    #[error("unknown MCP tool {0:?}")]
    ToolNotFound(String),
    #[error("MCP call failed: {0}")]
    Call(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
}

/// One tool advertised by an MCP server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpToolSchema {
    pub name: String,
    pub description: String,
    pub input_schema: Value,
    pub output_schema: Value,
    /// Effect class assigned by the deployment policy (MCP does not define it).
    pub effect: EffectClass,
    /// Optional resource the call must lease.
    pub resource: Option<ResourceRequirement>,
}

impl McpToolSchema {
    /// Convert to the shared integration tool contract.
    pub fn to_tool_definition(&self) -> ToolDefinition {
        let idempotency = if self.effect == EffectClass::IdempotentWrite {
            IdempotencySpec::keyed("request_id")
        } else {
            IdempotencySpec::none()
        };
        ToolDefinition {
            name: self.name.clone(),
            version: 1,
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
            output_schema: self.output_schema.clone(),
            effect_class: self.effect,
            resources: self.resource.clone().into_iter().collect(),
            timeout_ms: 10_000,
            cancelable: true,
            idempotency,
            verification: VerificationSpec::new(VerificationKind::Postcondition, &self.name),
            compensation: None,
            permissions: PermissionSpec {
                permissions: vec!["mcp.call".to_string()],
                untrusted_input: true,
            },
        }
    }
}

/// Deployment manifest of one MCP server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpManifest {
    pub server_id: String,
    pub protocol_version: u32,
    pub tools: Vec<McpToolSchema>,
    pub permissions: Vec<String>,
}

impl McpManifest {
    /// Validate the protocol version and every tool schema.
    pub fn validate(&self) -> Result<(), McpError> {
        if self.server_id.trim().is_empty() {
            return Err(McpError::InvalidSchema {
                tool: "<manifest>".to_string(),
                reason: "server_id must not be empty".to_string(),
            });
        }
        if self.protocol_version != MCP_PROTOCOL_VERSION {
            return Err(McpError::ProtocolMismatch {
                expected: MCP_PROTOCOL_VERSION,
                found: self.protocol_version,
            });
        }
        if self.tools.is_empty() {
            return Err(McpError::InvalidSchema {
                tool: "<manifest>".to_string(),
                reason: "an MCP server must advertise at least one tool".to_string(),
            });
        }
        let mut names = std::collections::BTreeSet::new();
        for tool in &self.tools {
            if tool.name.trim().is_empty() {
                return Err(McpError::InvalidSchema {
                    tool: tool.name.clone(),
                    reason: "tool name must not be empty".to_string(),
                });
            }
            if !is_usable_schema(&tool.input_schema) || !is_usable_schema(&tool.output_schema) {
                return Err(McpError::InvalidSchema {
                    tool: tool.name.clone(),
                    reason: "input and output schemas must be object schemas".to_string(),
                });
            }
            if !names.insert(tool.name.clone()) {
                return Err(McpError::DuplicateTool(tool.name.clone()));
            }
            // The converted definition must itself be valid (idempotency key,
            // resources, timeouts).
            tool.to_tool_definition()
                .validate()
                .map_err(|error| McpError::InvalidSchema {
                    tool: tool.name.clone(),
                    reason: error.to_string(),
                })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read_only(name: &str) -> McpToolSchema {
        McpToolSchema {
            name: name.to_string(),
            description: "echo".to_string(),
            input_schema: json!({"type": "object", "properties": {}}),
            output_schema: json!({"type": "object", "properties": {}}),
            effect: EffectClass::ReadOnly,
            resource: None,
        }
    }

    fn manifest() -> McpManifest {
        McpManifest {
            server_id: "fixture".to_string(),
            protocol_version: MCP_PROTOCOL_VERSION,
            tools: vec![read_only("mcp.echo")],
            permissions: vec!["mcp.call".to_string()],
        }
    }

    #[test]
    fn a_valid_manifest_passes() {
        assert!(manifest().validate().is_ok());
    }

    #[test]
    fn protocol_and_schema_mismatches_are_typed() {
        let mut bad_protocol = manifest();
        bad_protocol.protocol_version = 99;
        assert!(matches!(
            bad_protocol.validate(),
            Err(McpError::ProtocolMismatch { .. })
        ));

        let mut bad_schema = manifest();
        bad_schema.tools[0].input_schema = json!("nonsense");
        assert!(matches!(
            bad_schema.validate(),
            Err(McpError::InvalidSchema { .. })
        ));

        let mut duplicate = manifest();
        duplicate.tools.push(read_only("mcp.echo"));
        assert!(matches!(
            duplicate.validate(),
            Err(McpError::DuplicateTool(_))
        ));
    }
}
