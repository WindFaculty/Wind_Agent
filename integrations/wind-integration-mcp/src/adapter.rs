//! MCP adapter: validated schemas routed through the shared integration gate.

use serde_json::json;

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterObservation, AdapterOutcome, IntegrationAdapter,
    IntegrationHandshake, ToolDefinition, VerificationResult, VerificationSpec,
};
use wind_kernel::Timestamp;

use crate::protocol::{McpError, McpManifest};

/// Adapter over an MCP server. The manifest is validated at deployment; the
/// tools it publishes are then dispatched like any other integration.
pub struct McpAdapter {
    server: Box<dyn crate::fixture::McpServer>,
    manifest: McpManifest,
    handshake: IntegrationHandshake,
}

impl McpAdapter {
    pub fn new(
        server: Box<dyn crate::fixture::McpServer>,
        manifest: McpManifest,
        instance_id: &str,
    ) -> Result<Self, McpError> {
        manifest.validate()?;
        let operations: Vec<&str> = manifest
            .tools
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        let mut handshake = wind_integration_sdk::fixtures::healthy_handshake("mcp", &operations);
        handshake.instance_id = instance_id.to_string();
        Ok(Self {
            server,
            manifest,
            handshake,
        })
    }

    pub fn manifest(&self) -> &McpManifest {
        &self.manifest
    }
}

impl IntegrationAdapter for McpAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn capability(&self) -> &str {
        "mcp"
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        self.manifest
            .tools
            .iter()
            .map(|tool| tool.to_tool_definition())
            .collect()
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        let value = self
            .server
            .call(&call.tool, &call.arguments)
            .map_err(|error| match error {
                McpError::ToolNotFound(name) => AdapterError::Unsupported(name),
                McpError::Call(reason) => AdapterError::Invalid(reason),
                other => AdapterError::Protocol(other.to_string()),
            })?;
        Ok(AdapterOutcome::Completed {
            observation: AdapterObservation {
                external_operation_id: None,
                revisions: Vec::new(),
                artifacts: Vec::new(),
                observed_at: Timestamp::now_utc(),
                payload: json!({"result": value}),
            },
        })
    }

    fn verify(&self, _spec: &VerificationSpec, outcome: &AdapterOutcome) -> VerificationResult {
        match outcome {
            AdapterOutcome::Completed { .. } | AdapterOutcome::NoEffect { .. } => {
                VerificationResult::Satisfied
            }
            AdapterOutcome::Blocked { reason } => VerificationResult::Failed {
                reason: reason.clone(),
            },
            _ => VerificationResult::Unverifiable {
                reason: "no verifiable MCP result".to_string(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureMcpServer;

    fn adapter() -> McpAdapter {
        let server = FixtureMcpServer::new();
        let manifest = McpManifest {
            server_id: "fixture".to_string(),
            protocol_version: crate::protocol::MCP_PROTOCOL_VERSION,
            tools: server.tools().to_vec(),
            permissions: vec!["mcp.call".to_string()],
        };
        McpAdapter::new(Box::new(server), manifest, "ins_mcp").unwrap()
    }

    #[test]
    fn tools_are_published_and_calls_route_through_the_port() {
        let mut adapter = adapter();
        assert_eq!(adapter.tools().len(), 2);
        for tool in adapter.tools() {
            tool.validate().unwrap();
        }
        let outcome = adapter
            .invoke(&AdapterCall {
                operation_id: "op".to_string(),
                attempt_id: "att".to_string(),
                tool: "mcp.echo".to_string(),
                tool_version: 1,
                arguments: json!({"hello": "world"}),
            })
            .unwrap();
        assert!(matches!(outcome, AdapterOutcome::Completed { .. }));
    }

    #[test]
    fn a_bad_manifest_is_rejected_at_deployment() {
        let server = FixtureMcpServer::new();
        let manifest = McpManifest {
            server_id: "fixture".to_string(),
            protocol_version: 99,
            tools: server.tools().to_vec(),
            permissions: vec![],
        };
        assert!(McpAdapter::new(Box::new(server), manifest, "ins_mcp").is_err());
    }
}
