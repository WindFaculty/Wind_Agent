//! Plugin manifests, lazy start and crash isolation (WA05.P2.T3).
//!
//! The trusted runtime assigns plugin identity, environment and resource
//! limits. A plugin manifest cannot grant itself permissions: it only declares
//! what it can do, and the gate still checks the caller's grant set.

use std::collections::BTreeMap;

use thiserror::Error;

use crate::launcher::{PluginLaunchSpec, PluginProcess, PluginProcessLauncher};
use wind_integration_sdk::{IntegrationError, IntegrationHandshake, PROTOCOL_VERSION};

/// Resource limits the trusted runtime applies to a plugin process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceLimits {
    pub memory_mb: u64,
    pub cpu_share: u8,
}

impl Default for ResourceLimits {
    fn default() -> Self {
        Self {
            memory_mb: 512,
            cpu_share: 50,
        }
    }
}

/// Deployment manifest of one integration plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginManifest {
    pub plugin_id: String,
    pub version: String,
    pub protocol_version: u32,
    pub capabilities: Vec<String>,
    pub max_frame_bytes: usize,
    pub max_queue_depth: usize,
    pub deadline_ms: u64,
    pub resource_limits: ResourceLimits,
    /// Identity assigned by the trusted runtime (never self-chosen).
    pub identity: String,
}

impl PluginManifest {
    pub fn validate(&self) -> Result<(), PluginError> {
        if self.plugin_id.trim().is_empty() {
            return Err(PluginError::ManifestRejected(
                "plugin_id must not be empty".to_string(),
            ));
        }
        if self.version.trim().is_empty() {
            return Err(PluginError::ManifestRejected(
                "version must not be empty".to_string(),
            ));
        }
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(PluginError::ManifestRejected(format!(
                "protocol {} is not supported (want {PROTOCOL_VERSION})",
                self.protocol_version
            )));
        }
        if self.capabilities.is_empty() {
            return Err(PluginError::ManifestRejected(
                "a plugin must declare at least one capability".to_string(),
            ));
        }
        if self.max_frame_bytes == 0 || self.max_queue_depth == 0 {
            return Err(PluginError::ManifestRejected(
                "frame and queue limits must be positive".to_string(),
            ));
        }
        if self.deadline_ms == 0 {
            return Err(PluginError::ManifestRejected(
                "deadline_ms must be positive".to_string(),
            ));
        }
        if self.resource_limits.memory_mb == 0 || self.resource_limits.cpu_share > 100 {
            return Err(PluginError::ManifestRejected(
                "resource limits are out of range".to_string(),
            ));
        }
        if self.identity.trim().is_empty() {
            return Err(PluginError::ManifestRejected(
                "identity must be assigned by the trusted runtime".to_string(),
            ));
        }
        Ok(())
    }
}

/// A manifest plus the handshake the integration advertised.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginSpec {
    pub manifest: PluginManifest,
    pub handshake: IntegrationHandshake,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginState {
    Stopped,
    Running,
    Crashed,
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PluginError {
    #[error("manifest rejected: {0}")]
    ManifestRejected(String),
    #[error("handshake rejected: {0}")]
    HandshakeRejected(String),
    #[error("plugin {0} is already registered")]
    DuplicatePlugin(String),
    #[error("unknown plugin {0}")]
    UnknownPlugin(String),
    #[error("no plugin provides capability {0}")]
    UnsupportedCapability(String),
    #[error("plugin {0} is unavailable")]
    Unavailable(String),
    #[error("plugin {0} is crashed")]
    Crashed(String),
    #[error("plugin launch spec rejected: {0}")]
    LaunchSpecRejected(String),
    #[error("plugin binary digest mismatch: expected {expected}, found {actual}")]
    BinaryMismatch { expected: String, actual: String },
    #[error("plugin launch failed: {0}")]
    LaunchFailed(String),
    #[error("plugin handshake failed: {0}")]
    HandshakeFailed(String),
    #[error("plugin version/protocol mismatch: {0}")]
    VersionMismatch(String),
    #[error("plugin {0} has no launch spec")]
    NoLaunchSpec(String),
    #[error("plugin call timed out after {ms} ms; the process tree was cleaned up")]
    CallTimedOut { ms: u64 },
    #[error("plugin call was cancelled; the process tree was cleaned up")]
    CallCancelled,
    #[error("plugin transport closed: {0}")]
    TransportClosed(String),
    #[error("plugin reply rejected: {0}")]
    Protocol(String),
    #[error("capability {0} is unavailable")]
    CapabilityUnavailable(String),
}

impl From<IntegrationError> for PluginError {
    fn from(error: IntegrationError) -> Self {
        PluginError::HandshakeRejected(error.to_string())
    }
}

struct PluginEntry {
    spec: PluginSpec,
    capability: String,
    state: PluginState,
    /// Trusted launch spec; `None` keeps the legacy contract-only behavior for
    /// in-process fixture adapters.
    launch_spec: Option<PluginLaunchSpec>,
    /// The owned, live OS process while the plugin runs.
    process: Option<PluginProcess>,
}

/// Registry of known plugins with lazy start by capability.
#[derive(Default)]
pub struct PluginRegistry {
    entries: BTreeMap<String, PluginEntry>,
}

impl PluginRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Validate and register a plugin. The handshake instance identity must
    /// match the runtime-assigned manifest identity.
    pub fn register(&mut self, spec: PluginSpec) -> Result<(), PluginError> {
        spec.manifest.validate()?;
        if self.entries.contains_key(&spec.manifest.plugin_id) {
            return Err(PluginError::DuplicatePlugin(spec.manifest.plugin_id));
        }
        if spec.handshake.instance_id != spec.manifest.identity {
            return Err(PluginError::ManifestRejected(
                "handshake instance_id does not match the runtime-assigned identity".to_string(),
            ));
        }
        if spec.handshake.protocol_version != spec.manifest.protocol_version {
            return Err(PluginError::HandshakeRejected(
                "handshake protocol differs from the manifest".to_string(),
            ));
        }
        let capability = spec
            .manifest
            .capabilities
            .first()
            .cloned()
            .ok_or_else(|| PluginError::ManifestRejected("no capability".to_string()))?;
        if !spec
            .manifest
            .capabilities
            .iter()
            .any(|declared| declared == &spec.handshake.integration_id)
        {
            return Err(PluginError::ManifestRejected(format!(
                "handshake integration {:?} is not declared in the manifest",
                spec.handshake.integration_id
            )));
        }
        self.entries.insert(
            spec.manifest.plugin_id.clone(),
            PluginEntry {
                spec,
                capability,
                state: PluginState::Stopped,
                launch_spec: None,
                process: None,
            },
        );
        Ok(())
    }

    pub fn state_of(&self, plugin_id: &str) -> Option<PluginState> {
        self.entries.get(plugin_id).map(|entry| entry.state)
    }

    /// The plugin that serves a capability, if any.
    pub fn plugin_for_capability(&self, capability: &str) -> Option<&str> {
        self.entries
            .values()
            .find(|entry| entry.capability == capability)
            .map(|entry| entry.spec.manifest.plugin_id.as_str())
    }

    pub fn declared_capabilities(&self, plugin_id: &str) -> Option<&[String]> {
        self.entries
            .get(plugin_id)
            .map(|entry| entry.spec.manifest.capabilities.as_slice())
    }

    /// Lazily start a plugin's process before its first dispatch. A crashed
    /// plugin may be restarted; an unavailable one is refused.
    pub fn ensure_running(&mut self, plugin_id: &str) -> Result<PluginState, PluginError> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        match entry.state {
            PluginState::Unavailable => Err(PluginError::Unavailable(plugin_id.to_string())),
            PluginState::Running => Ok(PluginState::Running),
            PluginState::Stopped | PluginState::Crashed => {
                entry.state = PluginState::Running;
                Ok(PluginState::Running)
            }
        }
    }

    /// Pin the trusted launch spec for a plugin. The binary digest, version and
    /// identity are validated before anything can be spawned.
    pub fn set_launch_spec(
        &mut self,
        plugin_id: &str,
        launch_spec: PluginLaunchSpec,
    ) -> Result<(), PluginError> {
        launch_spec.validate()?;
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        entry.launch_spec = Some(launch_spec);
        Ok(())
    }

    /// PID of the live plugin process, if one is running.
    pub fn running_pid(&self, plugin_id: &str) -> Option<u32> {
        self.entries
            .get(plugin_id)
            .and_then(|entry| entry.process.as_ref())
            .map(|process| process.pid)
    }

    /// Non-destructive liveness probe. A `Running` plugin whose process exited
    /// is marked `Crashed` (the host survives; the next start relaunches it).
    pub fn check_liveness(&mut self, plugin_id: &str) -> Result<PluginState, PluginError> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        if entry.state == PluginState::Running {
            if let Some(process) = entry.process.as_mut() {
                if process.has_crashed() {
                    entry.process = None;
                    entry.state = PluginState::Crashed;
                }
            }
        }
        Ok(entry.state)
    }

    /// Start the real OS process for a plugin through the concrete launcher.
    /// Unlike the legacy [`PluginRegistry::ensure_running`], this refuses to
    /// report `Running` without a verified binary, a live child and a matching
    /// handshake (AC07). A crashed plugin is restarted with a new launch id.
    pub fn ensure_running_process(
        &mut self,
        plugin_id: &str,
        launcher: &mut PluginProcessLauncher,
    ) -> Result<PluginState, PluginError> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        match entry.state {
            PluginState::Unavailable => {
                return Err(PluginError::Unavailable(plugin_id.to_string()))
            }
            PluginState::Running => {
                if let Some(process) = entry.process.as_mut() {
                    if process.is_alive() {
                        return Ok(PluginState::Running);
                    }
                }
                // A stale "Running" with no live process is a crash.
                entry.process = None;
                entry.state = PluginState::Crashed;
            }
            PluginState::Stopped | PluginState::Crashed => {}
        }
        let spec = entry
            .launch_spec
            .clone()
            .ok_or_else(|| PluginError::NoLaunchSpec(plugin_id.to_string()))?;
        let process = launcher.launch(&spec)?;
        entry.process = Some(process);
        entry.state = PluginState::Running;
        Ok(PluginState::Running)
    }

    /// Record a crash: the host survives and the next dispatch restarts lazily.
    pub fn mark_crashed(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        if let Some(process) = entry.process.as_mut() {
            let _ = process.stop();
        }
        entry.process = None;
        entry.state = PluginState::Crashed;
        Ok(())
    }

    pub fn mark_unavailable(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        if let Some(process) = entry.process.as_mut() {
            let _ = process.stop();
        }
        entry.process = None;
        entry.state = PluginState::Unavailable;
        Ok(())
    }

    pub fn stop(&mut self, plugin_id: &str) -> Result<(), PluginError> {
        let entry = self
            .entries
            .get_mut(plugin_id)
            .ok_or_else(|| PluginError::UnknownPlugin(plugin_id.to_string()))?;
        if let Some(process) = entry.process.as_mut() {
            process.stop()?;
        }
        entry.process = None;
        entry.state = PluginState::Stopped;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wind_integration_sdk::fixtures;

    fn manifest() -> PluginManifest {
        PluginManifest {
            plugin_id: "browser".to_string(),
            version: "1.0.0".to_string(),
            protocol_version: PROTOCOL_VERSION,
            capabilities: vec!["browser".to_string()],
            max_frame_bytes: 4096,
            max_queue_depth: 8,
            deadline_ms: 5_000,
            resource_limits: ResourceLimits::default(),
            identity: "ins_browser".to_string(),
        }
    }

    fn spec() -> PluginSpec {
        PluginSpec {
            manifest: manifest(),
            handshake: fixtures::healthy_handshake("browser", &["browser.observe"]),
        }
    }

    #[test]
    fn registration_validates_identity_and_protocol() {
        let mut registry = PluginRegistry::new();
        registry.register(spec()).unwrap();
        assert_eq!(registry.state_of("browser"), Some(PluginState::Stopped));

        let mut bad = spec();
        bad.handshake.instance_id = "forged".to_string();
        let mut other = PluginRegistry::new();
        assert!(matches!(
            other.register(bad),
            Err(PluginError::ManifestRejected(_))
        ));
    }

    #[test]
    fn lazy_start_and_crash_recovery() {
        let mut registry = PluginRegistry::new();
        registry.register(spec()).unwrap();
        assert_eq!(
            registry.ensure_running("browser").unwrap(),
            PluginState::Running
        );
        registry.mark_crashed("browser").unwrap();
        assert_eq!(
            registry.ensure_running("browser").unwrap(),
            PluginState::Running,
            "a crashed plugin can be lazily restarted"
        );
        registry.mark_unavailable("browser").unwrap();
        assert!(registry.ensure_running("browser").is_err());
    }

    #[test]
    fn stopping_a_running_plugin_records_stopped() {
        let mut registry = PluginRegistry::new();
        registry.register(spec()).unwrap();
        assert_eq!(
            registry.ensure_running("browser").unwrap(),
            PluginState::Running
        );
        registry.stop("browser").unwrap();
        assert_eq!(registry.state_of("browser"), Some(PluginState::Stopped));
    }

    #[test]
    fn capability_lookup_and_invalid_manifests() {
        let mut registry = PluginRegistry::new();
        registry.register(spec()).unwrap();
        assert_eq!(registry.plugin_for_capability("browser"), Some("browser"));
        assert!(registry.plugin_for_capability("desktop").is_none());

        let mut invalid = spec();
        invalid.manifest.deadline_ms = 0;
        assert!(invalid.manifest.validate().is_err());
        assert!(registry.register(invalid).is_err());
        assert!(matches!(
            registry.ensure_running("missing"),
            Err(PluginError::UnknownPlugin(_))
        ));
    }
}
