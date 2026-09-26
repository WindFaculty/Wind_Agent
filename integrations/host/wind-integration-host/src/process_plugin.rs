//! A production integration adapter served by a real plugin process (P03).
//!
//! [`ProcessPlugin`] is the only adapter shape the production composition uses
//! for external integrations: the contract surface is *described by the plugin*
//! at startup (never hard-coded in the host), every call travels over the
//! framed RPC transport to a verified child process, and a crashed or hung
//! plugin is restarted lazily or terminated as a whole tree.
//!
//! Fixture adapters remain test-only: nothing in this module can serve a call
//! without a launched, digest-verified process that handshook and described
//! itself.

use std::sync::Arc;
use std::time::Duration;

use wind_integration_sdk::{
    AdapterCall, AdapterError, AdapterOutcome, Health, IntegrationAdapter, IntegrationHandshake,
    ToolDefinition, VerificationResult, VerificationSpec,
};

use wind_security::{BrokerError, CapabilityBroker};

use crate::launcher::{PluginLaunchSpec, PluginProcessLauncher};
use crate::plugin::PluginError;
use crate::rpc::PluginRpcClient;

/// Observed health of a process-backed integration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginHealth {
    pub health: Health,
    pub detail: String,
    pub pid: Option<u32>,
}

/// Typed construction/readiness failure for a process plugin.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProcessPluginError {
    #[error(transparent)]
    Plugin(#[from] PluginError),
    #[error(transparent)]
    Broker(#[from] BrokerError),
    #[error("plugin contract changed after restart: {0}")]
    ContractDrift(String),
}

/// One process-backed integration adapter.
pub struct ProcessPlugin {
    capability: String,
    spec: PluginLaunchSpec,
    broker: Arc<CapabilityBroker>,
    authorization_actor: String,
    launcher: PluginProcessLauncher,
    call_timeout: Duration,
    client: Option<PluginRpcClient>,
    handshake: IntegrationHandshake,
    tools: Vec<ToolDefinition>,
    last_verification: Option<VerificationResult>,
    detail: String,
}

impl ProcessPlugin {
    /// Launch the plugin, negotiate the handshake and fetch its tool surface.
    /// A launch, digest, handshake or contract failure fails closed: no tool
    /// catalog entry exists without a live, verified plugin.
    pub fn prepare(
        spec: PluginLaunchSpec,
        capability: impl Into<String>,
        call_timeout: Duration,
        broker: Arc<CapabilityBroker>,
        authorization_actor: impl Into<String>,
    ) -> Result<Self, ProcessPluginError> {
        spec.validate()?;
        let authorization_actor = authorization_actor.into();
        let mut launcher = PluginProcessLauncher::new();
        let (client, handshake, tools) = Self::connect(
            &mut launcher,
            &spec,
            call_timeout,
            broker.as_ref(),
            &authorization_actor,
        )?;
        Ok(Self {
            capability: capability.into(),
            spec,
            broker,
            authorization_actor,
            launcher,
            call_timeout,
            client: Some(client),
            handshake,
            tools,
            last_verification: None,
            detail: "running".to_string(),
        })
    }

    pub fn plugin_id(&self) -> &str {
        &self.spec.plugin_id
    }

    pub fn executable(&self) -> &std::path::Path {
        &self.spec.executable
    }

    pub fn executable_digest(&self) -> &str {
        &self.spec.expected_sha256
    }

    pub fn pid(&self) -> Option<u32> {
        self.client.as_ref().map(|client| client.pid())
    }

    pub fn detail(&self) -> &str {
        &self.detail
    }

    /// Bounded, redacted stderr from the live plugin (diagnostics only).
    pub fn stderr_diagnostic(&self) -> String {
        self.client
            .as_ref()
            .map(|client| client.stderr_diagnostic())
            .unwrap_or_default()
    }

    /// Health probe: process liveness plus the plugin's own report.
    pub fn probe_health(&mut self) -> PluginHealth {
        let pid = self.pid();
        match self.ensure_client() {
            Err(error) => {
                self.detail = adapter_message(&error);
                PluginHealth {
                    health: Health::Unavailable,
                    detail: self.detail.clone(),
                    pid: None,
                }
            }
            Ok(()) => {
                let Some(client) = self.client.as_mut() else {
                    self.detail = "plugin client is not connected".to_string();
                    return PluginHealth {
                        health: Health::Unavailable,
                        detail: self.detail.clone(),
                        pid: None,
                    };
                };
                match client.health() {
                    Ok((health, detail)) => {
                        self.detail = detail.clone();
                        PluginHealth {
                            health,
                            detail,
                            pid: Some(client.pid()),
                        }
                    }
                    Err(error) => {
                        client.stop();
                        self.client = None;
                        self.detail = error.to_string();
                        PluginHealth {
                            health: Health::Unavailable,
                            detail: self.detail.clone(),
                            pid,
                        }
                    }
                }
            }
        }
    }

    /// The plugin's process is stopped; the next call relaunches it.
    pub fn stop(&mut self) {
        if let Some(client) = self.client.as_mut() {
            client.stop();
        }
        self.client = None;
        self.detail = "stopped".to_string();
    }

    fn connect(
        launcher: &mut PluginProcessLauncher,
        spec: &PluginLaunchSpec,
        call_timeout: Duration,
        broker: &CapabilityBroker,
        authorization_actor: &str,
    ) -> Result<(PluginRpcClient, IntegrationHandshake, Vec<ToolDefinition>), ProcessPluginError>
    {
        broker.authorize_plugin(authorization_actor, &spec.executable, &spec.arguments)?;
        let process = launcher.launch(spec)?;
        let mut client = PluginRpcClient::new(process, call_timeout);
        let (handshake, tools) = client.describe()?;
        if handshake.instance_id != spec.identity {
            client.stop();
            return Err(ProcessPluginError::ContractDrift(
                "handshake identity does not match the runtime-assigned identity".to_string(),
            ));
        }
        Ok((client, handshake, tools))
    }

    fn ensure_client(&mut self) -> Result<(), AdapterError> {
        if let Some(client) = self.client.as_mut() {
            if client.is_alive() {
                return Ok(());
            }
        }
        if let Some(mut dead) = self.client.take() {
            dead.stop();
        }
        let mut launcher = std::mem::take(&mut self.launcher);
        let connected = Self::connect(
            &mut launcher,
            &self.spec,
            self.call_timeout,
            self.broker.as_ref(),
            &self.authorization_actor,
        );
        self.launcher = launcher;
        match connected {
            Ok((mut client, handshake, tools)) => {
                if tools != self.tools {
                    client.stop();
                    return Err(AdapterError::Protocol(
                        "plugin tool contract changed after restart".to_string(),
                    ));
                }
                self.handshake = handshake;
                self.client = Some(client);
                self.detail = "running".to_string();
                Ok(())
            }
            Err(error) => {
                self.client = None;
                self.detail = error.to_string();
                Err(AdapterError::Crashed(error.to_string()))
            }
        }
    }
}

impl IntegrationAdapter for ProcessPlugin {
    fn handshake(&self) -> &IntegrationHandshake {
        &self.handshake
    }

    fn tools(&self) -> Vec<ToolDefinition> {
        self.tools.clone()
    }

    fn capability(&self) -> &str {
        &self.capability
    }

    fn ensure_ready(&mut self) -> Result<(), AdapterError> {
        self.ensure_client()
    }

    fn invoke(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        self.ensure_client()?;
        let Some(client) = self.client.as_mut() else {
            return Err(AdapterError::Crashed(
                "plugin client is not connected".to_string(),
            ));
        };
        match client.invoke(call) {
            Ok((outcome, verification)) => {
                self.last_verification = Some(verification);
                Ok(outcome)
            }
            Err(error) => {
                let adapter = map_plugin_error(&error);
                if matches!(
                    error,
                    PluginError::TransportClosed(_)
                        | PluginError::CallTimedOut { .. }
                        | PluginError::CallCancelled
                ) {
                    client.stop();
                    self.client = None;
                }
                Err(adapter)
            }
        }
    }

    fn verify(&self, _spec: &VerificationSpec, _outcome: &AdapterOutcome) -> VerificationResult {
        self.last_verification
            .clone()
            .unwrap_or(VerificationResult::Unverifiable {
                reason: "the plugin did not report a postcondition verification".to_string(),
            })
    }

    fn reconcile_crash(&mut self, call: &AdapterCall) -> Result<AdapterOutcome, AdapterError> {
        self.ensure_client()?;
        let Some(client) = self.client.as_mut() else {
            return Err(AdapterError::Crashed(
                "plugin client is not connected".to_string(),
            ));
        };
        match client.reconcile(call) {
            Ok((outcome, verification)) => {
                self.last_verification = Some(verification);
                Ok(outcome)
            }
            Err(error) => Err(map_plugin_error(&error)),
        }
    }

    fn health_check(&mut self) -> Result<Health, AdapterError> {
        let health = self.probe_health();
        Ok(health.health)
    }
}

impl Drop for ProcessPlugin {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Map a launcher error into the SDK adapter vocabulary.
pub fn map_plugin_error(error: &PluginError) -> AdapterError {
    match error {
        PluginError::CallTimedOut { ms } => AdapterError::Timeout { ms: *ms },
        PluginError::CallCancelled => AdapterError::Crashed("call cancelled".to_string()),
        PluginError::TransportClosed(reason) => AdapterError::Crashed(reason.clone()),
        PluginError::Protocol(reason) => AdapterError::Protocol(reason.clone()),
        PluginError::CapabilityUnavailable(_) | PluginError::Unavailable(_) => {
            AdapterError::Unsupported(error.to_string())
        }
        other => AdapterError::Crashed(other.to_string()),
    }
}

fn adapter_message(error: &AdapterError) -> String {
    wind_integration_sdk::safe_diagnostic(&error.to_string(), 512)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_errors_map_to_the_adapter_vocabulary() {
        assert!(matches!(
            map_plugin_error(&PluginError::CallTimedOut { ms: 10 }),
            AdapterError::Timeout { .. }
        ));
        assert!(matches!(
            map_plugin_error(&PluginError::TransportClosed("eof".to_string())),
            AdapterError::Crashed(_)
        ));
        assert!(matches!(
            map_plugin_error(&PluginError::Protocol("bad".to_string())),
            AdapterError::Protocol(_)
        ));
    }
}
