//! The integration host: catalog + plugin registry + the single gate.
//!
//! This is the only path from a planner/renderer to an integration. A caller
//! dispatches by tool name; the host pins the version, ensures the plugin is
//! running (lazily) and hands the call to the gate. There is no API to reach an
//! adapter directly.

use std::collections::BTreeMap;

use thiserror::Error;

use wind_integration_sdk::{
    IntegrationAdapter, IntegrationError, Receipt, ToolCatalog,
};

use crate::gate::{ExecutionGate, GateContext, GateError, GateOutcome, GateRequest};
use crate::plugin::{PluginError, PluginManifest, PluginRegistry, PluginSpec};

#[derive(Debug, Error)]
pub enum HostError {
    #[error(transparent)]
    Plugin(#[from] PluginError),
    #[error(transparent)]
    Gate(#[from] GateError),
    #[error(transparent)]
    Integration(#[from] IntegrationError),
    #[error("no adapter registered for integration {0}")]
    UnknownIntegration(String),
}

/// Single dispatch surface for all integrations.
pub struct IntegrationHost {
    catalog: ToolCatalog,
    registry: PluginRegistry,
    gate: ExecutionGate,
    adapters: BTreeMap<String, Box<dyn IntegrationAdapter>>,
    capability_of_integration: BTreeMap<String, String>,
}

impl Default for IntegrationHost {
    fn default() -> Self {
        Self::new()
    }
}

impl IntegrationHost {
    pub fn new() -> Self {
        Self {
            catalog: ToolCatalog::new(),
            registry: PluginRegistry::new(),
            gate: ExecutionGate::new(),
            adapters: BTreeMap::new(),
            capability_of_integration: BTreeMap::new(),
        }
    }

    pub fn catalog(&self) -> &ToolCatalog {
        &self.catalog
    }

    pub fn registry(&self) -> &PluginRegistry {
        &self.registry
    }

    pub fn gate(&self) -> &ExecutionGate {
        &self.gate
    }

    /// Register an adapter under a validated plugin manifest. The manifest's
    /// declared capabilities must include the adapter's capability; the first
    /// is used for discovery.
    pub fn register_adapter(
        &mut self,
        manifest: PluginManifest,
        adapter: Box<dyn IntegrationAdapter>,
    ) -> Result<(), HostError> {
        let capability = adapter.capability().to_string();
        if !manifest
            .capabilities
            .iter()
            .any(|declared| declared == &capability)
        {
            return Err(PluginError::ManifestRejected(format!(
                "manifest does not declare capability {capability:?}"
            ))
            .into());
        }
        let plugin_id = manifest.plugin_id.clone();
        let handshake = adapter.handshake().clone();
        self.registry.register(PluginSpec {
            manifest,
            handshake,
        })?;

        for tool in adapter.tools() {
            tool.validate()?;
            self.catalog
                .register(capability.clone(), plugin_id.clone(), tool)?;
        }
        self.capability_of_integration
            .insert(plugin_id.clone(), capability);
        self.adapters.insert(plugin_id, adapter);
        Ok(())
    }

    /// Dispatch a tool by name and version through the gate.
    #[allow(clippy::too_many_arguments)]
    pub fn dispatch(
        &mut self,
        tool: &str,
        version: u32,
        arguments: serde_json::Value,
        context: &GateContext,
        operation_id: &str,
        attempt_id: &str,
    ) -> Result<GateOutcome, HostError> {
        let pinned = self.catalog.pin(tool, version)?;
        let integration_id = pinned.integration_id.clone();

        // Unsupported operation fails before the gate opens a process.
        let adapter = self
            .adapters
            .get_mut(&integration_id)
            .ok_or_else(|| HostError::UnknownIntegration(integration_id.clone()))?;
        if !adapter.handshake().supports_operation(tool) {
            return Err(IntegrationError::UnsupportedOperation {
                integration: integration_id.clone(),
                operation: tool.to_string(),
            }
            .into());
        }

        // Lazy start by capability (trusted runtime controls the process).
        self.registry.ensure_running(&integration_id)?;

        let request = GateRequest {
            operation_id: operation_id.to_string(),
            attempt_id: attempt_id.to_string(),
            integration_id,
            tool: pinned.tool,
            arguments,
        };
        let adapter = self
            .adapters
            .get_mut(&request.integration_id)
            .ok_or_else(|| HostError::UnknownIntegration(request.integration_id.clone()))?;
        let result = self.gate.execute(&request, context, adapter.as_mut());
        // A crashed plugin is marked unhealthy; the host itself survives and
        // the next dispatch lazily restarts it.
        if matches!(result, Err(GateError::AdapterCrashed(_))) {
            let _ = self.registry.mark_crashed(&request.integration_id);
        }
        Ok(result?)
    }

    pub fn release(&mut self, operation_id: &str) -> Result<(), HostError> {
        Ok(self.gate.release(operation_id)?)
    }

    pub fn receipts(&self) -> Vec<Receipt> {
        self.gate.receipts()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_integration_sdk::fixtures;
    use wind_integration_sdk::{
        AdapterCall, AdapterError, AdapterOutcome, IntegrationHandshake, VerificationResult,
        VerificationSpec,
    };
    use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};

    struct FixtureAdapter {
        handshake: IntegrationHandshake,
        calls: usize,
    }

    impl IntegrationAdapter for FixtureAdapter {
        fn handshake(&self) -> &IntegrationHandshake {
            &self.handshake
        }
        fn tools(&self) -> Vec<wind_integration_sdk::ToolDefinition> {
            vec![fixtures::read_only_tool()]
        }
        fn capability(&self) -> &str {
            "browser"
        }
        fn invoke(&mut self, _call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
            self.calls += 1;
            Ok(AdapterOutcome::NoEffect {
                observed_at: fixtures::fixed_time(),
            })
        }
        fn verify(&self, _spec: &VerificationSpec, _outcome: &AdapterOutcome) -> VerificationResult {
            VerificationResult::Satisfied
        }
    }

    fn manifest() -> PluginManifest {
        PluginManifest {
            plugin_id: "browser".to_string(),
            version: "1.0.0".to_string(),
            protocol_version: wind_integration_sdk::PROTOCOL_VERSION,
            capabilities: vec!["browser".to_string()],
            max_frame_bytes: 4096,
            max_queue_depth: 8,
            deadline_ms: 5_000,
            resource_limits: crate::plugin::ResourceLimits::default(),
            identity: "ins_browser".to_string(),
        }
    }

    fn grants() -> GrantSet {
        GrantSet {
            grants: vec![ResourceGrant {
                grant_id: "g1".to_string(),
                resource: "browser_tab:fixture".to_string(),
                scope: GrantScope::Shared,
                lease_id: None,
                fencing_token: None,
                expires_at_ms: None,
            }],
        }
    }

    #[test]
    fn dispatch_pins_and_runs_through_the_gate() {
        let mut host = IntegrationHost::new();
        host.register_adapter(
            manifest(),
            Box::new(FixtureAdapter {
                handshake: fixtures::healthy_handshake("browser", &["browser.observe"]),
                calls: 0,
            }),
        )
        .unwrap();
        let context = GateContext::new("w1", grants(), 1_000);
        let outcome = host
            .dispatch(
                "browser.observe",
                1,
                serde_json::json!({}),
                &context,
                "op_1",
                "att_1",
            )
            .unwrap();
        assert_eq!(outcome.receipt.status, wind_integration_sdk::ReceiptStatus::Succeeded);
        assert_eq!(host.receipts().len(), 1);

        // Unknown tools and operations are typed errors, not panics.
        assert!(host
            .dispatch("missing", 1, serde_json::json!({}), &context, "op_2", "att_2")
            .is_err());
        assert!(host
            .dispatch("browser.observe", 9, serde_json::json!({}), &context, "op_3", "att_3")
            .is_err());
    }
}
