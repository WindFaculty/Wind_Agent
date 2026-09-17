//! WA05.P5.T2: one conformance harness validates every adapter.

use serde_json::json;

use wind_integration_browser::{BrowserAdapter, FixtureBrowser};
use wind_integration_desktop::{DesktopAdapter, FixtureDesktopBridge};
use wind_integration_mcp::{
    FixtureMcpServer, McpAdapter, McpManifest, MCP_PROTOCOL_VERSION,
};
use wind_integration_sdk::{
    check_definition, check_fault_vocabulary, check_handshake, check_receipt, check_schema_roundtrip,
    fixtures, AdapterError, IntegrationAdapter,
};

#[test]
fn wa05_p5_every_adapter_passes_handshake_and_definition_conformance() {
    let browser = BrowserAdapter::new(Box::new(FixtureBrowser::seed()));
    let desktop = DesktopAdapter::new(Box::new(FixtureDesktopBridge::seed()));

    let server = FixtureMcpServer::new();
    let mcp_manifest = McpManifest {
        server_id: "fixture".to_string(),
        protocol_version: MCP_PROTOCOL_VERSION,
        tools: server.tools().to_vec(),
        permissions: vec!["mcp.call".to_string()],
    };
    let mcp = McpAdapter::new(Box::new(server), mcp_manifest, "ins_mcp").unwrap();

    let adapters: Vec<&dyn IntegrationAdapter> = vec![&browser, &desktop, &mcp];
    for adapter in adapters {
        assert!(
            check_handshake(adapter.handshake()).is_empty(),
            "handshake conformance failed for {}",
            adapter.handshake().integration_id
        );
        let tools = adapter.tools();
        assert!(!tools.is_empty());
        for tool in tools {
            assert!(
                check_definition(&tool).is_empty(),
                "definition conformance failed for {}",
                tool.name
            );
        }
    }
}

#[test]
fn wa05_p5_receipt_schema_and_fault_vocabulary_conform() {
    let settled = fixtures::succeeded_receipt("op_1");
    assert!(check_receipt(&settled).is_empty());

    let mut reconcile = settled.clone();
    reconcile.status = wind_integration_sdk::ReceiptStatus::OutcomeUnknown;
    reconcile.effect_status = wind_integration_sdk::EffectStatus::Unknown;
    reconcile.external_operation_id = Some("ext_1".to_string());
    assert!(check_receipt(&reconcile).is_empty());

    // Missing external id on an unknown effect is a real conformance failure.
    reconcile.external_operation_id = None;
    assert!(!check_receipt(&reconcile).is_empty());

    assert!(check_fault_vocabulary(
        true,
        &AdapterError::Crashed("boom".to_string())
    )
    .is_empty());
    assert!(!check_fault_vocabulary(
        false,
        &AdapterError::Crashed("boom".to_string())
    )
    .is_empty());
}

#[test]
fn wa05_p5_schema_roundtrip_rejects_the_negative_fixture() {
    let browser = BrowserAdapter::new(Box::new(FixtureBrowser::seed()));
    let interact = browser
        .tools()
        .into_iter()
        .find(|tool| tool.name == "browser.interact")
        .unwrap();
    let positive = json!({
        "request_id": "req_1",
        "selector": "#submit",
        "frame_id": "frame-main",
        "document_revision": 1,
        "action": "click"
    });
    let negative = json!({
        "request_id": "req_1",
        "selector": "#submit",
        "frame_id": "frame-main",
        "document_revision": 1,
        "action": "teleport"
    });
    assert!(check_schema_roundtrip(&interact, &positive, &negative).is_empty());
}
