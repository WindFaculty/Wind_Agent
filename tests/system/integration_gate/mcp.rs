//! WA05-T01 (MCP): an MCP write without a grant is denied before the call.

use std::cell::RefCell;
use std::rc::Rc;

use serde_json::json;

use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, PluginManifest, ResourceLimits,
};
use wind_integration_mcp::{McpAdapter, McpManifest, SharedMcp, MCP_PROTOCOL_VERSION};
use wind_integration_sdk::{ReceiptStatus, PROTOCOL_VERSION};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

fn manifest() -> PluginManifest {
    PluginManifest {
        plugin_id: "mcp".to_string(),
        version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: vec!["mcp".to_string()],
        max_frame_bytes: 8_192,
        max_queue_depth: 16,
        deadline_ms: 10_000,
        resource_limits: ResourceLimits::default(),
        identity: "ins_mcp".to_string(),
    }
}

fn grant(resource: &str, scope: GrantScope) -> GrantSet {
    GrantSet {
        grants: vec![ResourceGrant {
            grant_id: "g1".to_string(),
            resource: resource.to_string(),
            scope,
            lease_id: None,
            fencing_token: None,
            expires_at_ms: None,
        }],
    }
}

#[test]
fn wa05_t01_an_mcp_write_without_a_grant_is_denied() {
    let fixture = Rc::new(RefCell::new(wind_integration_mcp::FixtureMcpServer::new()));
    let tools = fixture.borrow().tools().to_vec();
    let mcp_manifest = McpManifest {
        server_id: "fixture".to_string(),
        protocol_version: MCP_PROTOCOL_VERSION,
        tools,
        permissions: vec!["mcp.call".to_string()],
    };
    let adapter = McpAdapter::new(
        Box::new(SharedMcp::new(fixture.clone())),
        mcp_manifest,
        "ins_mcp",
    )
    .unwrap();

    let mut host = IntegrationHost::new();
    host.register_adapter(manifest(), Box::new(adapter)).unwrap();

    let denied = GateContext::new("w1", GrantSet::default(), 1_000);
    let error = host
        .dispatch(
            "mcp.write_state",
            1,
            json!({"request_id": "r1", "key": "a", "value": "1"}),
            &denied,
            "op_mcp_deny",
            "att_mcp_deny",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::PermissionDenied { .. })
    ));
    assert_eq!(fixture.borrow().write_count(), 0);

    let allowed = GateContext::new(
        "w1",
        grant("file:mcp-state", GrantScope::Exclusive),
        2_000,
    );
    let outcome = host
        .dispatch(
            "mcp.write_state",
            1,
            json!({"request_id": "r1", "key": "a", "value": "1"}),
            &allowed,
            "op_mcp_ok",
            "att_mcp_ok",
        )
        .unwrap();
    assert_eq!(outcome.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(fixture.borrow().write_count(), 1);
}
