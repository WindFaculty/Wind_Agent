//! WA05: tool-schema registry, version pinning and fail-closed dispatch,
//! exercised through the public `IntegrationHost` surface only.
//!
//! 1. `test_tool_schema_registration_and_version_pinning` — a valid adapter is
//!    registered and its tools are promoted into the catalog, pinned at v1;
//! 2. `test_uninstalled_plugin_blocks_tool_promotion_and_dispatch` — an
//!    uninstalled plugin promotes no tools and a dispatch fails closed;
//! 3. `test_missing_grant_denies_before_adapter_execution` — a missing
//!    `ResourceGrant` denies at the gate without reaching the adapter;
//! 4. `test_settled_operation_idempotency` — a settled operation returns its
//!    receipt without re-invoking the adapter;
//! 5. `test_manifest_capability_mismatch_rejects_registration` — a manifest
//!    that does not declare the adapter's capability is rejected;
//! 6. `test_malformed_tool_definition_rejects_registration` — an invalid tool
//!    definition never reaches the catalog.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::json;

use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, PluginError, PluginManifest, PluginState,
    ResourceLimits,
};
use wind_integration_sdk::{
    fixtures, AdapterCall, AdapterError, AdapterOutcome, IntegrationAdapter, IntegrationError,
    IntegrationHandshake, ReceiptStatus, ToolDefinition, VerificationResult, VerificationSpec,
    PROTOCOL_VERSION,
};
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

fn manifest_for(plugin_id: &str, capability: &str) -> PluginManifest {
    PluginManifest {
        plugin_id: plugin_id.to_string(),
        version: "1.0.0".to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: vec![capability.to_string()],
        max_frame_bytes: 8_192,
        max_queue_depth: 16,
        deadline_ms: 10_000,
        resource_limits: ResourceLimits::default(),
        identity: format!("ins_{plugin_id}"),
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

/// A deterministic adapter that counts every invocation, so a test can prove a
/// denied or replayed operation never reaches the adapter.
struct CountingAdapter {
    handshake: IntegrationHandshake,
    capability: String,
    tools: Vec<ToolDefinition>,
    invocations: Arc<AtomicUsize>,
}

impl CountingAdapter {
    fn new(
        capability: &str,
        operations: &[&str],
        tools: Vec<ToolDefinition>,
        invocations: Arc<AtomicUsize>,
    ) -> Self {
        Self {
            handshake: fixtures::healthy_handshake(capability, operations),
            capability: capability.to_string(),
            tools,
            invocations,
        }
    }
}

impl IntegrationAdapter for CountingAdapter {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        self.tools.clone()
    }

    fn capability(&self) -> &str {
        &self.capability
    }

    fn invoke(&mut self, _call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        self.invocations.fetch_add(1, Ordering::SeqCst);
        Ok(AdapterOutcome::NoEffect {
            observed_at: fixtures::fixed_time(),
        })
    }

    fn verify(&self, _spec: &VerificationSpec, _outcome: &AdapterOutcome) -> VerificationResult {
        VerificationResult::Satisfied
    }
}

#[test]
fn test_tool_schema_registration_and_version_pinning() {
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest_for("browser", "browser"),
        Box::new(CountingAdapter::new(
            "browser",
            &["browser.observe"],
            vec![fixtures::read_only_tool()],
            Arc::new(AtomicUsize::new(0)),
        )),
    )
    .unwrap();

    // The adapter's tools are promoted into the catalog under its capability.
    let entry = host
        .catalog()
        .find("browser.observe", 1)
        .expect("browser.observe@1 is in the catalog");
    assert_eq!(entry.capability, "browser");
    assert_eq!(entry.integration_id, "browser");
    assert_eq!(entry.tool.qualified_id(), "browser.observe@1");
    assert_eq!(host.catalog().by_capability("browser").len(), 1);

    // Pinning copies v1 so a later adapter update cannot change the pin.
    let pinned = host.catalog().pin("browser.observe", 1).unwrap();
    assert_eq!(pinned.tool.version, 1);
    assert_eq!(pinned.schema_version, 1);
    assert_eq!(pinned.integration_id, "browser");
    assert_eq!(
        pinned.tool.description,
        fixtures::read_only_tool().description
    );

    // The plugin is registered but stays stopped until the first dispatch.
    assert_eq!(
        host.registry().state_of("browser"),
        Some(PluginState::Stopped)
    );
    assert_eq!(
        host.registry().plugin_for_capability("browser"),
        Some("browser")
    );
}

#[test]
fn test_uninstalled_plugin_blocks_tool_promotion_and_dispatch() {
    let mut host = IntegrationHost::new();
    let context = GateContext::new("w1", GrantSet::default(), 1_000);

    // Nothing is installed: no tool may be promoted and dispatch fails closed.
    let error = host
        .dispatch(
            "browser.observe",
            1,
            json!({}),
            &context,
            "op_uninstalled",
            "att_uninstalled",
        )
        .unwrap_err();
    match error {
        HostError::Integration(IntegrationError::UnknownTool { name, version }) => {
            assert_eq!(name, "browser.observe");
            assert_eq!(version, 1);
        }
        other => panic!("expected a typed UnknownTool, got {other:?}"),
    }
    assert!(
        host.catalog().is_empty(),
        "uninstalled tools are never promoted"
    );
    assert!(host.registry().is_empty());
    assert!(
        host.receipts().unwrap().is_empty(),
        "nothing reached the gate"
    );

    // A different, installed integration still does not promote browser tools.
    host.register_adapter(
        manifest_for("desktop", "desktop"),
        Box::new(CountingAdapter::new(
            "desktop",
            &["desktop.observe"],
            vec![fixtures::idempotent_tool()],
            Arc::new(AtomicUsize::new(0)),
        )),
    )
    .unwrap();
    assert!(host.catalog().find("browser.observe", 1).is_none());
    let error = host
        .dispatch(
            "browser.observe",
            1,
            json!({}),
            &context,
            "op_uninstalled2",
            "att_uninstalled2",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Integration(IntegrationError::UnknownTool { .. })
    ));
}

#[test]
fn test_missing_grant_denies_before_adapter_execution() {
    let invocations = Arc::new(AtomicUsize::new(0));
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest_for("browser", "browser"),
        Box::new(CountingAdapter::new(
            "browser",
            &["browser.observe"],
            vec![fixtures::read_only_tool()],
            invocations.clone(),
        )),
    )
    .unwrap();

    // The tool needs browser_tab:fixture; the context holds no grant for it.
    let context = GateContext::new("w1", GrantSet::default(), 1_000);
    let error = host
        .dispatch(
            "browser.observe",
            1,
            json!({}),
            &context,
            "op_denied",
            "att_denied",
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Gate(GateError::PermissionDenied { .. })
    ));
    assert_eq!(
        invocations.load(Ordering::SeqCst),
        0,
        "denied work must never reach the adapter"
    );

    // The denial is durable: the audit trail records a denied receipt.
    let receipt = host
        .receipts()
        .unwrap()
        .into_iter()
        .find(|receipt| receipt.operation_id == "op_denied")
        .expect("a denied receipt is recorded");
    assert_eq!(receipt.status, ReceiptStatus::Denied);
}

#[test]
fn test_settled_operation_idempotency() {
    let invocations = Arc::new(AtomicUsize::new(0));
    let mut host = IntegrationHost::new();
    host.register_adapter(
        manifest_for("browser", "browser"),
        Box::new(CountingAdapter::new(
            "browser",
            &["browser.observe"],
            vec![fixtures::read_only_tool()],
            invocations.clone(),
        )),
    )
    .unwrap();
    let context = GateContext::new(
        "w1",
        grant("browser_tab:fixture", GrantScope::Shared),
        1_000,
    );

    let first = host
        .dispatch(
            "browser.observe",
            1,
            json!({}),
            &context,
            "op_settled",
            "att_1",
        )
        .unwrap();
    assert_eq!(first.receipt.status, ReceiptStatus::Succeeded);
    assert!(!first.deduplicated);
    assert_eq!(invocations.load(Ordering::SeqCst), 1);

    // Re-dispatching the same settled operation returns its receipt verbatim.
    let replay = host
        .dispatch(
            "browser.observe",
            1,
            json!({}),
            &context,
            "op_settled",
            "att_2",
        )
        .unwrap();
    assert!(
        replay.deduplicated,
        "a settled operation is not re-executed"
    );
    assert_eq!(replay.receipt.status, ReceiptStatus::Succeeded);
    assert_eq!(replay.receipt.operation_id, "op_settled");
    assert_eq!(
        invocations.load(Ordering::SeqCst),
        1,
        "the adapter is invoked exactly once"
    );
}

#[test]
fn test_manifest_capability_mismatch_rejects_registration() {
    let mut host = IntegrationHost::new();

    // The adapter advertises "browser" but the manifest declares "desktop".
    let mut mismatched = manifest_for("browser", "browser");
    mismatched.capabilities = vec!["desktop".to_string()];
    let error = host
        .register_adapter(
            mismatched,
            Box::new(CountingAdapter::new(
                "browser",
                &["browser.observe"],
                vec![fixtures::read_only_tool()],
                Arc::new(AtomicUsize::new(0)),
            )),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Plugin(PluginError::ManifestRejected(_))
    ));
    assert!(host.catalog().is_empty(), "no tool is promoted");
    assert!(host.registry().is_empty(), "no plugin is registered");
}

#[test]
fn test_malformed_tool_definition_rejects_registration() {
    let mut host = IntegrationHost::new();
    let error = host
        .register_adapter(
            manifest_for("browser", "browser"),
            Box::new(CountingAdapter::new(
                "browser",
                &["browser.observe"],
                vec![fixtures::invalid_tool()],
                Arc::new(AtomicUsize::new(0)),
            )),
        )
        .unwrap_err();
    assert!(matches!(
        error,
        HostError::Integration(IntegrationError::InvalidManifest { .. })
    ));
    assert!(
        host.catalog().is_empty(),
        "a malformed tool is never catalogued"
    );
}
