//! Production integration dispatch: config, plugin processes, the gate and
//! durable receipts (P03).
//!
//! This is the composition root for WA05: it reads `config/integrations.toml`
//! (or the packaged plugin next to the host), prepares every configured plugin
//! as a real, digest-checked process, registers it with the single
//! [`IntegrationHost`] and binds the gate to the durable SQLite store. A
//! capability whose backend is missing is *unavailable* — no fixture adapter is
//! ever substituted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use toml as _;

use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, OperationRecord,
    PluginLaunchSpec, PluginManifest, ProcessPlugin, ResourceLimits,
};
use wind_integration_sdk::{
    AdapterError, Health, IntegrationAdapter, IntegrationError as SdkIntegrationError, Receipt,
};
use wind_platform::database::Storage;
use wind_security::grants::{GrantScope, GrantSet, ResourceGrant};
use wind_security::CapabilityBroker;

use crate::bootstrap::error::AppError;
use wind_adapters::persistence::SqliteGateStore;

/// Default call deadline for one integration operation (10 minutes): Blender
/// imports/exports of a simple asset finish well inside it, and a hung plugin
/// is terminated instead of holding the host.
pub const DEFAULT_CALL_TIMEOUT_MS: u64 = 600_000;
/// Default handshake deadline.
pub const DEFAULT_HANDSHAKE_TIMEOUT_MS: u64 = 10_000;

/// `config/integrations.toml`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct IntegrationsConfig {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub plugin: Vec<PluginConfig>,
}

/// One integration plugin deployment.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginConfig {
    pub id: String,
    pub capability: String,
    /// Absolute path or a path relative to the workspace root.
    #[serde(default)]
    pub executable: Option<String>,
    #[serde(default)]
    pub arguments: Vec<String>,
    /// Independent sha256 pin. When absent, an `<executable>.sha256` sidecar is
    /// used; without either, the observed digest is recorded as unpinned.
    #[serde(default)]
    pub sha256: Option<String>,
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub protocol_version: Option<u32>,
    #[serde(default)]
    pub identity: Option<String>,
    #[serde(default)]
    pub call_timeout_ms: Option<u64>,
    #[serde(default)]
    pub handshake_timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_frame_bytes: Option<usize>,
    #[serde(default)]
    pub max_queue_depth: Option<usize>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

impl IntegrationsConfig {
    /// Load `config/integrations.toml`; a missing file yields the packaged
    /// default plugin. An unreadable or invalid file is a startup error.
    pub fn load(workspace_root: &Path) -> Result<Self, AppError> {
        let path = workspace_root.join("config").join("integrations.toml");
        if !path.is_file() {
            return Ok(Self {
                version: 1,
                plugin: vec![Self::default_blender_plugin()],
            });
        }
        let raw = std::fs::read_to_string(&path)
            .map_err(|error| AppError::Internal(format!("cannot read {}: {error}", path.display())))?;
        toml::from_str(&raw)
            .map_err(|error| AppError::Internal(format!("{}: {error}", path.display())))
    }

    fn default_blender_plugin() -> PluginConfig {
        let executable = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join("wind-blender-plugin.exe")))
            .map(|path| path.display().to_string());
        PluginConfig {
            id: "blender".to_string(),
            capability: "blender".to_string(),
            executable,
            arguments: Vec::new(),
            sha256: None,
            version: Some(env!("CARGO_PKG_VERSION").to_string()),
            protocol_version: Some(wind_integration_sdk::PROTOCOL_VERSION),
            identity: Some("ins_blender".to_string()),
            call_timeout_ms: None,
            handshake_timeout_ms: None,
            max_frame_bytes: None,
            max_queue_depth: None,
            enabled: Some(true),
        }
    }

    fn enabled_plugins(&self) -> impl Iterator<Item = &PluginConfig> {
        self.plugin
            .iter()
            .filter(|plugin| plugin.enabled.unwrap_or(true))
    }
}

/// Readiness of one configured capability, probed at open/status time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityView {
    pub integration_id: String,
    pub capability: String,
    pub state: String,
    pub detail: String,
    pub executable: Option<String>,
    pub executable_sha256: Option<String>,
    pub digest_pinned: bool,
    pub plugin_pid: Option<u32>,
    pub tools: Vec<String>,
    pub application_version: Option<String>,
}

impl CapabilityView {
    pub fn to_json(&self) -> Value {
        serde_json::json!({
            "integration_id": self.integration_id,
            "capability": self.capability,
            "state": self.state,
            "detail": self.detail,
            "executable": self.executable,
            "executable_sha256": self.executable_sha256,
            "digest_pinned": self.digest_pinned,
            "plugin_pid": self.plugin_pid,
            "tools": self.tools,
            "application_version": self.application_version,
        })
    }
}

/// Typed failure of one integration dispatch at the runtime boundary.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IntegrationRuntimeError {
    #[error("integration {integration} is unavailable: {reason}")]
    Unavailable { integration: String, reason: String },
    #[error("tool {tool}@{version} is not registered")]
    UnknownTool { tool: String, version: u32 },
    #[error("operation denied: {0}")]
    Denied(String),
    #[error("operation conflicted with another writer: {0}")]
    Conflict(String),
    #[error("operation was cancelled or timed out: {0}")]
    Timeout(String),
    #[error("operation failed: {0}")]
    Failed(String),
    #[error("integration store failure: {0}")]
    Store(String),
    #[error("integration runtime failure: {0}")]
    Internal(String),
}

/// One dispatch command resolved by the control plane.
#[derive(Debug, Clone)]
pub struct DispatchCommand {
    pub tool: String,
    pub version: u32,
    pub arguments: Value,
    pub operation_id: String,
    pub attempt_id: String,
    pub generation: u64,
    pub holder: Option<String>,
}

/// Result of a dispatch (fresh or deduplicated).
#[derive(Debug, Clone)]
pub struct DispatchOutcomeView {
    pub receipt: Receipt,
    pub output: Value,
    pub deduplicated: bool,
}

/// Durable operation + receipt view.
#[derive(Debug, Clone)]
pub struct OperationView {
    pub operation: OperationRecord,
    pub receipt: Option<Receipt>,
}

/// The production integration runtime.
pub struct IntegrationRuntime {
    host: Mutex<IntegrationHost<dyn IntegrationAdapter + Send>>,
    capabilities: Vec<CapabilityView>,
    enabled: BTreeMap<String, bool>,
    generation: u64,
    broker: Arc<CapabilityBroker>,
}

impl IntegrationRuntime {
    pub fn open(
        workspace_root: &Path,
        storage: Arc<Storage>,
        generation: u64,
    ) -> Result<Self, AppError> {
        Self::open_with(workspace_root, storage, generation, None)
    }

    pub fn open_with(
        workspace_root: &Path,
        storage: Arc<Storage>,
        generation: u64,
        config_override: Option<IntegrationsConfig>,
    ) -> Result<Self, AppError> {
        let config = match config_override {
            Some(config) => config,
            None => IntegrationsConfig::load(workspace_root)?,
        };
        let mut host = IntegrationHost::<dyn IntegrationAdapter + Send>::with_store_send(Box::new(
            SqliteGateStore::new(Arc::clone(&storage)),
        ));
        let mut capabilities = Vec::new();
        let mut enabled = BTreeMap::new();
        for plugin in config.enabled_plugins() {
            enabled.insert(plugin.id.clone(), true);
            match Self::prepare_plugin(workspace_root, plugin, &mut host) {
                Ok(view) => capabilities.push(view),
                Err(error) => capabilities.push(Self::unavailable_view(plugin, error)),
            }
        }
        let runtime = Self {
            host: Mutex::new(host),
            capabilities,
            enabled,
            generation: generation.max(1),
            broker: Arc::new(CapabilityBroker::permissive(workspace_root)),
        };
        runtime.reconcile_at_startup();
        Ok(runtime)
    }

    pub fn with_broker(mut self, broker: Arc<CapabilityBroker>) -> Self {
        self.broker = broker;
        self
    }

    pub fn broker(&self) -> Arc<CapabilityBroker> {
        Arc::clone(&self.broker)
    }

    fn prepare_plugin(
        workspace_root: &Path,
        plugin: &PluginConfig,
        host: &mut IntegrationHost<dyn IntegrationAdapter + Send>,
    ) -> Result<CapabilityView, String> {
        let spec = plugin.launch_spec(workspace_root)?;
        let call_timeout = Duration::from_millis(
            plugin.call_timeout_ms.unwrap_or(DEFAULT_CALL_TIMEOUT_MS),
        );
        let prepared = ProcessPlugin::prepare(spec, plugin.capability.clone(), call_timeout)
            .map_err(|error| error.to_string())?;
        let handshake = prepared.handshake().clone();
        let manifest = plugin.manifest(&handshake.integration_id)?;
        let tools: Vec<String> = prepared
            .tools()
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        let application_version = handshake.application_version.clone();
        let view = CapabilityView {
            integration_id: plugin.id.clone(),
            capability: plugin.capability.clone(),
            state: "READY".to_string(),
            detail: "plugin handshake and tool description accepted".to_string(),
            executable: Some(prepared.executable().display().to_string()),
            executable_sha256: Some(prepared.executable_digest().to_string()),
            digest_pinned: plugin.sha256.is_some(),
            plugin_pid: prepared.pid(),
            tools,
            application_version,
        };
        host.register_adapter(manifest, Box::new(prepared))
            .map_err(|error| error.to_string())?;
        Ok(view)
    }

    fn unavailable_view(plugin: &PluginConfig, reason: String) -> CapabilityView {
        CapabilityView {
            integration_id: plugin.id.clone(),
            capability: plugin.capability.clone(),
            state: "UNAVAILABLE".to_string(),
            detail: reason,
            executable: plugin.executable.clone(),
            executable_sha256: plugin.sha256.clone(),
            digest_pinned: plugin.sha256.is_some(),
            plugin_pid: None,
            tools: Vec::new(),
            application_version: None,
        }
    }

    /// Capability readiness as probed during open (no live plugin probe).
    pub fn capabilities(&self) -> Vec<CapabilityView> {
        self.capabilities.clone()
    }

    /// Live readiness: probe the plugin process and fold the result in.
    pub fn status(&self) -> Vec<CapabilityView> {
        let mut views = self.capabilities.clone();
        let mut host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        for view in views.iter_mut() {
            if !self.enabled.contains_key(&view.integration_id) {
                continue;
            }
            if view.state != "READY" {
                continue;
            }
            match host.adapter_health(&view.integration_id) {
                Ok(Health::Healthy) => view.state = "HEALTHY".to_string(),
                Ok(Health::Degraded) => view.state = "DEGRADED".to_string(),
                Ok(Health::Unavailable) => {
                    view.state = "UNAVAILABLE".to_string();
                    view.detail = "plugin reported UNAVAILABLE".to_string();
                }
                Err(error) => {
                    view.state = "UNAVAILABLE".to_string();
                    view.detail = error.to_string();
                }
            }
        }
        views
    }

    /// Dispatch one tool call through the production gate. The plugin process
    /// is real; the operation and receipt are durable.
    pub fn dispatch(&self, command: &DispatchCommand) -> Result<DispatchOutcomeView, IntegrationRuntimeError> {
        let mut host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        // An unavailable capability must fail the call even when its tools were
        // never registered; the tool namespace is the capability prefix.
        if let Some(view) = self.capabilities.iter().find(|view| {
            view.state == "UNAVAILABLE"
                && command
                    .tool
                    .starts_with(&format!("{}.", view.capability))
        }) {
            return Err(IntegrationRuntimeError::Unavailable {
                integration: view.integration_id.clone(),
                reason: view.detail.clone(),
            });
        }
        let pinned = host
            .catalog()
            .pin(&command.tool, command.version)
            .map_err(|_| IntegrationRuntimeError::UnknownTool {
                tool: command.tool.clone(),
                version: command.version,
            })?;
        if let Some(view) = self
            .capabilities
            .iter()
            .find(|view| view.integration_id == pinned.integration_id)
        {
            if view.state == "UNAVAILABLE" {
                return Err(IntegrationRuntimeError::Unavailable {
                    integration: view.integration_id.clone(),
                    reason: view.detail.clone(),
                });
            }
        }
        // Generation fence: a stale owner coming back after a newer claim can
        // never overwrite it, even before the gate's own compare-and-set.
        if let Some(existing) = host.operation(&command.operation_id) {
            if existing.generation > command.generation.max(1) {
                return Err(IntegrationRuntimeError::Conflict(format!(
                    "stale generation {} for operation {} is owned by generation {}",
                    command.generation.max(1),
                    command.operation_id,
                    existing.generation
                )));
            }
        }
        let grants = grants_for(&pinned.tool, &command.arguments)?;
        let context = GateContext::new(
            command
                .holder
                .clone()
                .unwrap_or_else(|| command.operation_id.clone()),
            grants,
            now_ms(),
        )
        .with_generation(if command.generation == 0 {
            self.generation
        } else {
            command.generation
        });
        match host.dispatch(            &command.tool,
            command.version,
            command.arguments.clone(),
            &context,
            &command.operation_id,
            &command.attempt_id,
        ) {
            Ok(outcome) => Ok(DispatchOutcomeView {
                receipt: outcome.receipt,
                output: outcome.output,
                deduplicated: outcome.deduplicated,
            }),
            Err(error) => Err(map_host_error(error)),
        }
    }

    /// Durable operation + receipt read-back.
    pub fn operation(&self, operation_id: &str) -> Option<OperationView> {
        let host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        let operation = host.operation(operation_id)?;
        Some(OperationView {
            operation,
            receipt: host.receipt(operation_id),
        })
    }

    /// Resolve one interrupted operation. With no explicit id, every pending
    /// operation is examined. Returns the receipts after reconciliation.
    pub fn reconcile(&self, operation_id: Option<&str>) -> Result<Vec<Receipt>, IntegrationRuntimeError> {
        let mut host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        match operation_id {
            Some(operation_id) => {
                host.reconcile_operation(operation_id)
                    .map(|receipt| vec![receipt])
                    .map_err(map_host_error)
            }
            None => {
                let pending = host.pending_operations();
                let mut receipts = Vec::new();
                for record in pending {
                    if let Ok(receipt) = host.reconcile_operation(&record.operation_id) {
                        receipts.push(receipt);
                    }
                }
                Ok(receipts)
            }
        }
    }

    /// Startup reconciliation: prove or disprove effects of interrupted
    /// operations. Nothing is re-invoked; failures are logged, never hidden.
    fn reconcile_at_startup(&self) {
        let report = {
            let mut host = match self.host.lock() {
                Ok(host) => host,
                Err(poisoned) => poisoned.into_inner(),
            };
            host.reconcile_pending()
        };
        match report {
            Ok(report) if report.examined > 0 => tracing::warn!(
                component = "wind-runtime",
                event = "integrations.reconciled",
                examined = report.examined,
                reconciled = report.reconciled,
                needs_attention = report.needs_attention,
                "interrupted integration operations were reconciled from durable evidence"
            ),
            Ok(_) => {}
            Err(error) => tracing::error!(
                component = "wind-runtime",
                event = "integrations.reconcile_failed",
                error = %error,
                "startup reconciliation of integration operations failed"
            ),
        }
    }
}

impl PluginConfig {
    fn launch_spec(&self, workspace_root: &Path) -> Result<PluginLaunchSpec, String> {
        let executable_raw = self
            .executable
            .as_deref()
            .ok_or_else(|| "plugin executable is not configured".to_string())?;
        let path = PathBuf::from(executable_raw);
        let executable = if path.is_absolute() {
            path
        } else {
            workspace_root.join(path)
        };
        if !executable.is_file() {
            return Err(format!("plugin executable {} does not exist", executable.display()));
        }
        let sidecar_pin = executable.with_extension(format!(
            "{}sha256",
            executable
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| format!("{ext}."))
                .unwrap_or_default()
        ));
        let sha256 = match self.sha256.clone() {
            Some(pin) => pin,
            None => read_digest_sidecar(&sidecar_pin)
                .unwrap_or_else(|| wind_integration_host::PluginProcessLauncher::verify_binary(&executable).unwrap_or_default()),
        };
        Ok(PluginLaunchSpec {
            plugin_id: self.id.clone(),
            executable,
            arguments: self.arguments.clone(),
            working_directory: None,
            expected_sha256: sha256,
            expected_version: self
                .version
                .clone()
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string()),
            expected_protocol_version: self
                .protocol_version
                .unwrap_or(wind_integration_sdk::PROTOCOL_VERSION),
            identity: self
                .identity
                .clone()
                .unwrap_or_else(|| format!("ins_{}", self.id)),
            handshake_deadline: Duration::from_millis(
                self.handshake_timeout_ms.unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT_MS),
            ),
            handshake_max_bytes: self.max_frame_bytes.unwrap_or(64 * 1024),
            stderr_cap_bytes: 8 * 1024,
        })
    }

    fn manifest(&self, integration_id: &str) -> Result<PluginManifest, String> {
        let mut capabilities = vec![self.capability.clone()];
        if integration_id != self.capability {
            // The registry verifies that the handshake's integration id is a
            // declared capability of the plugin.
            capabilities.push(integration_id.to_string());
        }
        Ok(PluginManifest {
            plugin_id: self.id.clone(),
            version: self
                .version
                .clone()
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string()),
            protocol_version: self
                .protocol_version
                .unwrap_or(wind_integration_sdk::PROTOCOL_VERSION),
            capabilities,
            max_frame_bytes: self.max_frame_bytes.unwrap_or(256 * 1024),
            max_queue_depth: self.max_queue_depth.unwrap_or(16),
            deadline_ms: self.call_timeout_ms.unwrap_or(DEFAULT_CALL_TIMEOUT_MS),
            resource_limits: ResourceLimits::default(),
            identity: self
                .identity
                .clone()
                .unwrap_or_else(|| format!("ins_{}", self.id)),
        })
    }
}

fn read_digest_sidecar(path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(path).ok()?;
    let token = raw.split_whitespace().next()?.trim().to_ascii_lowercase();
    if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(token)
    } else {
        None
    }
}

/// Local-user grants for every resource a pinned tool declares, resolved
/// against the call arguments. The trusted host is the principal; the gate
/// still checks and leases each resource. The canonical identity comes from the
/// same gate function the arbiter uses, so a grant can never drift from the
/// lease.
fn grants_for(
    tool: &wind_integration_sdk::ToolDefinition,
    arguments: &Value,
) -> Result<GrantSet, IntegrationRuntimeError> {
    let mut grants = Vec::new();
    for requirement in &tool.resources {
        let name = wind_integration_host::gate::resolve_resource_name(requirement, arguments)
            .map_err(|error| IntegrationRuntimeError::Internal(error.to_string()))?;
        let canonical = wind_integration_host::gate::canonical_resource(&requirement.kind, &name)
            .map_err(|error| IntegrationRuntimeError::Internal(error.to_string()))?;
        grants.push(ResourceGrant {
            grant_id: format!("local:{canonical}"),
            resource: canonical,
            scope: match requirement.scope {
                wind_integration_sdk::ResourceScope::Shared => GrantScope::Shared,
                wind_integration_sdk::ResourceScope::Exclusive => GrantScope::Exclusive,
            },
            lease_id: None,
            fencing_token: None,
            expires_at_ms: None,
        });
    }
    Ok(GrantSet { grants })
}

fn map_host_error(error: HostError) -> IntegrationRuntimeError {
    match error {
        HostError::Gate(GateError::PermissionDenied { resource, reason }) => {
            IntegrationRuntimeError::Denied(format!("{resource}: {reason}"))
        }
        HostError::Gate(GateError::ResourceConflict(reason)) => {
            IntegrationRuntimeError::Conflict(reason)
        }
        HostError::Gate(GateError::LeaseInvalid(resource)) => {
            IntegrationRuntimeError::Conflict(format!("lease invalid for {resource}"))
        }
        HostError::Gate(GateError::StaleGeneration(reason)) => {
            IntegrationRuntimeError::Conflict(reason)
        }
        HostError::Gate(GateError::AdapterTimeout(ms)) => {
            IntegrationRuntimeError::Timeout(format!("adapter timed out after {ms} ms"))
        }
        HostError::Adapter(AdapterError::Timeout { ms }) => {
            IntegrationRuntimeError::Timeout(format!("plugin timed out after {ms} ms"))
        }
        HostError::Adapter(AdapterError::Crashed(reason)) => IntegrationRuntimeError::Failed(reason),
        HostError::Adapter(other) => IntegrationRuntimeError::Failed(other.to_string()),
        HostError::Plugin(error) => match error {
            wind_integration_host::PluginError::CallTimedOut { ms } => {
                IntegrationRuntimeError::Timeout(format!("plugin call timed out after {ms} ms"))
            }
            wind_integration_host::PluginError::CallCancelled => {
                IntegrationRuntimeError::Timeout("plugin call was cancelled".to_string())
            }
            other => IntegrationRuntimeError::Failed(other.to_string()),
        },
        HostError::Integration(SdkIntegrationError::UnknownTool { name, version }) => {
            IntegrationRuntimeError::UnknownTool {
                tool: name,
                version,
            }
        }
        HostError::Integration(other) => IntegrationRuntimeError::Internal(other.to_string()),
        HostError::Gate(other) => IntegrationRuntimeError::Internal(other.to_string()),
        HostError::UnknownIntegration(id) => IntegrationRuntimeError::Unavailable {
            integration: id,
            reason: "no adapter is registered".to_string(),
        },
        HostError::UnknownOperation(id) => IntegrationRuntimeError::Internal(format!(
            "operation {id} was not persisted by the gate"
        )),
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_missing_config_yields_the_packaged_blender_plugin() {
        let dir = tempfile::tempdir().unwrap();
        let config = IntegrationsConfig::load(dir.path()).unwrap();
        assert_eq!(config.plugin.len(), 1);
        assert_eq!(config.plugin[0].id, "blender");
        assert!(config.plugin[0].enabled.unwrap_or(true));
    }

    #[test]
    fn grants_cover_every_declared_resource() {
        use wind_integration_sdk::{
            IdempotencySpec, PermissionSpec, ResourceRequirement, ResourceScope, ToolDefinition,
            VerificationKind, VerificationSpec,
        };
        let tool = ToolDefinition {
            name: "asset.export".to_string(),
            version: 1,
            description: "export an asset".to_string(),
            input_schema: serde_json::json!({"type": "object"}),
            output_schema: serde_json::json!({"type": "object"}),
            effect_class: wind_integration_sdk::EffectClass::IdempotentWrite,
            resources: vec![ResourceRequirement::new(
                "blend_file",
                "{{blend_path}}",
                ResourceScope::Shared,
            )],
            timeout_ms: 1_000,
            cancelable: true,
            idempotency: IdempotencySpec::keyed("asset_revision"),
            verification: VerificationSpec::new(VerificationKind::ArtifactReopen, "asset"),
            compensation: None,
            permissions: PermissionSpec::new(&["asset:write"]),
        };
        let blend = "C:/assets/cube.blend";
        let arguments = serde_json::json!({
            "asset_revision": "rev-1",
            "blend_path": blend,
            "target_path": "C:/assets/cube.glb",
            "format": "glb",
        });
        let grants = grants_for(&tool, &arguments).unwrap();
        assert_eq!(grants.grants.len(), 1);
        assert_eq!(
            grants.grants[0].resource,
            "binary_asset:c:/assets/cube.blend",
            "the resource identity is the real path, not the template"
        );
        assert_eq!(grants.grants[0].scope, GrantScope::Shared);
    }

    #[test]
    fn unreadable_config_is_a_startup_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("config")).unwrap();
        std::fs::write(dir.path().join("config/integrations.toml"), "not toml").unwrap();
        assert!(IntegrationsConfig::load(dir.path()).is_err());
    }
}
