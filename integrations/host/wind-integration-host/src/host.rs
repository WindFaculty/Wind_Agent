//! The integration host: catalog + plugin registry + the single gate.
//!
//! This is the only path from a planner/renderer to an integration. A caller
//! dispatches by tool name; the host pins the version, ensures the plugin is
//! running (lazily) and hands the call to the gate. There is no API to reach an
//! adapter directly.

use std::collections::BTreeMap;

use thiserror::Error;

use wind_integration_sdk::{
    AdapterCall, AdapterOutcome, Health, IntegrationAdapter, IntegrationError, Receipt, ToolCatalog,
};

use crate::gate::{
    reconciled_receipt, unknown_receipt, ExecutionGate, GateContext, GateError, GateOutcome,
    GateRequest,
};
use crate::plugin::{PluginError, PluginManifest, PluginRegistry, PluginSpec};
use crate::store::{MemoryGateStore, OperationRecord, StoreError};

#[derive(Debug, Error)]
pub enum HostError {
    #[error(transparent)]
    Plugin(#[from] PluginError),
    #[error(transparent)]
    Gate(#[from] GateError),
    #[error(transparent)]
    Integration(#[from] IntegrationError),
    #[error(transparent)]
    Adapter(#[from] wind_integration_sdk::AdapterError),
    #[error("no adapter registered for integration {0}")]
    UnknownIntegration(String),
    #[error("operation {0} was not persisted by the gate")]
    UnknownOperation(String),
    #[error(transparent)]
    Store(#[from] StoreError),
}

/// Outcome of one startup reconciliation pass over persisted operations that
/// never received a receipt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub examined: u64,
    pub reconciled: u64,
    pub needs_attention: u64,
}

/// Adapter storage abstraction: the host can own type-erased adapters
/// (`IntegrationHost`, test fixtures) or `Send` adapters
/// (`IntegrationHost<dyn IntegrationAdapter + Send>`, the cross-thread
/// production host).
pub trait AdapterSlot {
    fn as_adapter(&mut self) -> &mut dyn IntegrationAdapter;
}

impl AdapterSlot for dyn IntegrationAdapter {
    fn as_adapter(&mut self) -> &mut dyn IntegrationAdapter {
        self
    }
}

impl AdapterSlot for dyn IntegrationAdapter + Send {
    fn as_adapter(&mut self) -> &mut dyn IntegrationAdapter {
        self
    }
}

/// Single dispatch surface for all integrations.
pub struct IntegrationHost<A: ?Sized + AdapterSlot = dyn IntegrationAdapter> {
    catalog: ToolCatalog,
    registry: PluginRegistry,
    gate: ExecutionGate,
    adapters: BTreeMap<String, Box<A>>,
    capability_of_integration: BTreeMap<String, String>,
}

impl Default for IntegrationHost {
    fn default() -> Self {
        Self::new()
    }
}

impl IntegrationHost {
    pub fn new() -> Self {
        Self::from_store(Box::new(MemoryGateStore::new()))
    }

    /// Build the host over a durable gate store (the production binding).
    pub fn with_store(store: Box<dyn crate::store::GateStore + Send>) -> Self {
        Self::from_store(store)
    }
}

impl IntegrationHost<dyn IntegrationAdapter + Send> {
    /// Build the cross-thread production host over a durable gate store.
    pub fn with_store_send(store: Box<dyn crate::store::GateStore + Send>) -> Self {
        Self::from_store(store)
    }
}

impl<A: ?Sized + AdapterSlot> IntegrationHost<A> {
    fn from_store(store: Box<dyn crate::store::GateStore + Send>) -> Self {
        Self {
            catalog: ToolCatalog::new(),
            registry: PluginRegistry::new(),
            gate: ExecutionGate::with_store(store),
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
        mut adapter: Box<A>,
    ) -> Result<(), HostError> {
        let adapter_ref = adapter.as_adapter();
        let capability = adapter_ref.capability().to_string();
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
        let handshake = adapter_ref.handshake().clone();
        self.registry.register(PluginSpec {
            manifest,
            handshake,
        })?;

        for tool in adapter_ref.tools() {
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
        if !adapter.as_adapter().handshake().supports_operation(tool) {
            return Err(IntegrationError::UnsupportedOperation {
                integration: integration_id.clone(),
                operation: tool.to_string(),
            }
            .into());
        }
        // Readiness is authoritative at the adapter: a process plugin starts or
        // reconnects here, and an unavailable backend fails the call clearly
        // instead of being replaced by a fixture.
        adapter.as_adapter().ensure_ready()?;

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
        let result = self.gate.execute(&request, context, adapter.as_adapter());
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

    pub fn receipts(&self) -> Result<Vec<Receipt>, HostError> {
        Ok(self.gate.receipts()?)
    }

    /// The persisted operation record, if the gate ever saw this operation.
    pub fn operation(&self, operation_id: &str) -> Result<Option<OperationRecord>, HostError> {
        Ok(self.gate.store().operation(operation_id)?)
    }

    /// The persisted receipt, if one was recorded.
    pub fn receipt(&self, operation_id: &str) -> Result<Option<Receipt>, HostError> {
        Ok(self.gate.store().receipt(operation_id)?)
    }

    /// Live health of one integration. A plugin crash is reported, not hidden.
    pub fn adapter_health(&mut self, integration_id: &str) -> Result<Health, HostError> {
        let adapter = self
            .adapters
            .get_mut(integration_id)
            .ok_or_else(|| HostError::UnknownIntegration(integration_id.to_string()))?;
        Ok(adapter.as_adapter().health_check()?)
    }

    /// Reconcile every persisted operation that never received a receipt. The
    /// adapter proves (or disproves) the external effect from the recorded
    /// intent; nothing is re-invoked. An adapter that cannot prove the state
    /// leaves the operation in NEEDS_ATTENTION with a typed receipt.
    pub fn reconcile_pending(&mut self) -> Result<ReconcileReport, HostError> {
        let pending = self.gate.store().pending_operations()?;
        let mut report = ReconcileReport::default();
        for record in pending {
            report.examined += 1;
            match self.reconcile_operation(&record.operation_id) {
                Ok(receipt) if receipt.status == wind_integration_sdk::ReceiptStatus::Succeeded => {
                    report.reconciled += 1;
                }
                Ok(_) => report.needs_attention += 1,
                Err(error) => return Err(error),
            }
        }
        Ok(report)
    }

    /// The pending reconciliation work list (for status/diagnostics).
    pub fn pending_operations(&self) -> Result<Vec<OperationRecord>, HostError> {
        Ok(self.gate.store().pending_operations()?)
    }

    /// Reconcile exactly one interrupted operation and return its durable
    /// receipt. The adapter is asked to prove the external state from the
    /// recorded intent; the effect is never re-run.
    pub fn reconcile_operation(&mut self, operation_id: &str) -> Result<Receipt, HostError> {
        let record = self
            .gate
            .store()
            .operation(operation_id)?
            .ok_or_else(|| HostError::UnknownOperation(operation_id.to_string()))?;
        let Some(adapter) = self.adapters.get_mut(&record.integration_id) else {
            let receipt = unknown_receipt(
                &record,
                "unknown",
                "no adapter is registered for this integration",
            );
            self.gate.settle_reconciled(operation_id, receipt.clone())?;
            return Ok(receipt);
        };
        let adapter = adapter.as_adapter();
        let version = adapter.handshake().integration_version.clone();
        let call = AdapterCall {
            operation_id: record.operation_id.clone(),
            attempt_id: record.attempt_id.clone(),
            tool: record.tool.clone(),
            tool_version: record.tool_version,
            arguments: record.arguments.clone(),
        };
        let receipt = match adapter.reconcile_crash(&call) {
            Ok(AdapterOutcome::Completed { observation }) => {
                let mut receipt = reconciled_receipt(&record, &version, observation);
                receipt.revisions.push("reconciled_from_output".to_string());
                receipt
            }
            Ok(AdapterOutcome::NoEffect { .. }) => unknown_receipt(
                &record,
                &version,
                "reconcile proved no external effect; manual decision required",
            ),
            Ok(AdapterOutcome::Reconcile { reason, .. }) => {
                unknown_receipt(&record, &version, &reason)
            }
            Ok(other) => {
                unknown_receipt(&record, &version, format!("reconcile outcome: {other:?}"))
            }
            Err(error) => unknown_receipt(&record, &version, error.to_string()),
        };
        self.gate.settle_reconciled(operation_id, receipt.clone())?;
        Ok(receipt)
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
        fn verify(
            &self,
            _spec: &VerificationSpec,
            _outcome: &AdapterOutcome,
        ) -> VerificationResult {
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
        assert_eq!(
            outcome.receipt.status,
            wind_integration_sdk::ReceiptStatus::Succeeded
        );
        assert_eq!(host.receipts().unwrap().len(), 1);

        // Unknown tools and operations are typed errors, not panics.
        assert!(host
            .dispatch(
                "missing",
                1,
                serde_json::json!({}),
                &context,
                "op_2",
                "att_2"
            )
            .is_err());
        assert!(host
            .dispatch(
                "browser.observe",
                9,
                serde_json::json!({}),
                &context,
                "op_3",
                "att_3"
            )
            .is_err());
    }
}
