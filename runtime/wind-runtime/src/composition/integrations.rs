//! Production integration dispatch: config, plugin processes, the gate and
//! durable receipts (P03).
//!
//! This is the composition root for WA05: it reads `config/integrations.toml`
//! (or the packaged plugin next to the host), prepares every configured plugin
//! as a real, digest-checked process, registers it with the single
//! [`IntegrationHost`] and binds the gate to the durable SQLite store. A
//! capability whose backend is missing is *unavailable* â€” no fixture adapter is
//! ever substituted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use toml as _;

use wind_integration_host::{
    GateContext, GateError, HostError, IntegrationHost, OperationRecord, PluginLaunchSpec,
    PluginManifest, ProcessPlugin, ResourceLimits,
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
        let raw = std::fs::read_to_string(&path).map_err(|error| {
            AppError::Internal(format!("cannot read {}: {error}", path.display()))
        })?;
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
    plugin_specs: BTreeMap<String, PluginLaunchSpec>,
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
        let broker = Arc::new(CapabilityBroker::permissive(workspace_root));
        Self::open_with(workspace_root, storage, generation, broker, None)
    }

    pub fn open_with(
        workspace_root: &Path,
        storage: Arc<Storage>,
        generation: u64,
        broker: Arc<CapabilityBroker>,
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
        let mut plugin_specs = BTreeMap::new();
        let mut enabled = BTreeMap::new();
        for plugin in config.enabled_plugins() {
            enabled.insert(plugin.id.clone(), true);
            match Self::prepare_plugin(workspace_root, plugin, &mut host, &broker) {
                Ok((view, spec)) => {
                    plugin_specs.insert(plugin.id.clone(), spec);
                    capabilities.push(view);
                }
                Err(error) => capabilities.push(Self::unavailable_view(plugin, error)),
            }
        }
        let runtime = Self {
            host: Mutex::new(host),
            capabilities,
            plugin_specs,
            enabled,
            generation: generation.max(1),
            broker,
        };
        runtime.reconcile_at_startup();
        Ok(runtime)
    }

    pub fn broker(&self) -> Arc<CapabilityBroker> {
        Arc::clone(&self.broker)
    }

    fn prepare_plugin(
        workspace_root: &Path,
        plugin: &PluginConfig,
        host: &mut IntegrationHost<dyn IntegrationAdapter + Send>,
        broker: &Arc<CapabilityBroker>,
    ) -> Result<(CapabilityView, PluginLaunchSpec), String> {
        let spec = plugin.launch_spec(workspace_root)?;
        let launch_spec = spec.clone();
        let call_timeout =
            Duration::from_millis(plugin.call_timeout_ms.unwrap_or(DEFAULT_CALL_TIMEOUT_MS));
        let prepared = ProcessPlugin::prepare(
            spec,
            plugin.capability.clone(),
            call_timeout,
            Arc::clone(broker),
            format!("integration:{}", plugin.id),
        )
        .map_err(|error| error.to_string())?;
        let handshake = prepared.handshake().clone();
        let manifest = plugin.manifest(&handshake.integration_id)?;
        let tools: Vec<String> = prepared.tools().into_iter().map(|tool| tool.name).collect();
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
        Ok((view, launch_spec))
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

    /// Every tool descriptor the registered plugins published, so the model can
    /// be told what exists. A descriptor for a plugin that later dies stays in
    /// the catalog; dispatch then fails closed with `Unavailable` rather than
    /// the tool quietly vanishing mid-conversation.
    pub fn tool_definitions(&self) -> Vec<wind_integration_sdk::ToolDefinition> {
        let Ok(host) = self.host.lock() else {
            return Vec::new();
        };
        host.catalog()
            .entries()
            .iter()
            .map(|entry| entry.tool.clone())
            .collect()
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
    pub fn dispatch(
        &self,
        command: &DispatchCommand,
    ) -> Result<DispatchOutcomeView, IntegrationRuntimeError> {
        let mut host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        // An unavailable capability must fail the call even when its tools were
        // never registered; the tool namespace is the capability prefix.
        if let Some(view) = self.capabilities.iter().find(|view| {
            view.state == "UNAVAILABLE"
                && command.tool.starts_with(&format!("{}.", view.capability))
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
        if let Some(existing) = host
            .operation(&command.operation_id)
            .map_err(map_host_error)?
        {
            if existing.generation > command.generation.max(1) {
                return Err(IntegrationRuntimeError::Conflict(format!(
                    "stale generation {} for operation {} is owned by generation {}",
                    command.generation.max(1),
                    command.operation_id,
                    existing.generation
                )));
            }
        }
        let launch_spec = self
            .plugin_specs
            .get(&pinned.integration_id)
            .ok_or_else(|| {
                IntegrationRuntimeError::Denied(format!(
                    "integration {} has no trusted launch specification",
                    pinned.integration_id
                ))
            })?;
        self.broker
            .authorize_plugin(
                &format!("integration:{}", pinned.integration_id),
                &launch_spec.executable,
                &launch_spec.arguments,
            )
            .map_err(|error| {
                IntegrationRuntimeError::Denied(format!(
                    "integration {} plugin authorization failed: {error}",
                    pinned.integration_id
                ))
            })?;
        let grants = grants_for(
            self.broker.as_ref(),
            &pinned.tool,
            &command.arguments,
            &command.operation_id,
            &command.attempt_id,
        )?;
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
        match host.dispatch(
            &command.tool,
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
    pub fn operation(
        &self,
        operation_id: &str,
    ) -> Result<Option<OperationView>, IntegrationRuntimeError> {
        let host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        let operation = host.operation(operation_id).map_err(map_host_error)?;
        let Some(operation) = operation else {
            return Ok(None);
        };
        let receipt = host.receipt(operation_id).map_err(map_host_error)?;
        Ok(Some(OperationView { operation, receipt }))
    }

    /// Resolve one interrupted operation. With no explicit id, every pending
    /// operation is examined. Returns the receipts after reconciliation.
    pub fn reconcile(
        &self,
        operation_id: Option<&str>,
    ) -> Result<Vec<Receipt>, IntegrationRuntimeError> {
        let mut host = match self.host.lock() {
            Ok(host) => host,
            Err(poisoned) => poisoned.into_inner(),
        };
        match operation_id {
            Some(operation_id) => host
                .reconcile_operation(operation_id)
                .map(|receipt| vec![receipt])
                .map_err(map_host_error),
            None => {
                let pending = host.pending_operations().map_err(map_host_error)?;
                let mut receipts = Vec::new();
                for record in pending {
                    receipts.push(
                        host.reconcile_operation(&record.operation_id)
                            .map_err(map_host_error)?,
                    );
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
            return Err(format!(
                "plugin executable {} does not exist",
                executable.display()
            ));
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
            None => read_digest_sidecar(&sidecar_pin).ok_or_else(|| {
                format!(
                    "plugin {} has no sha256 pin or {}.sha256 sidecar",
                    self.id,
                    sidecar_pin.display()
                )
            })?,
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
                self.handshake_timeout_ms
                    .unwrap_or(DEFAULT_HANDSHAKE_TIMEOUT_MS),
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

/// Build the grant set one dispatch runs under.
///
/// Two invariants, both fail-closed:
///
/// 1. **Every tool declares every resource it touches.** A tool with an empty
///    `resources` list is refused. The gate derives *both* the grant set and
///    the lease set from `tool.resources`, so an empty list would dispatch
///    holding no grant, no lease and no revalidation â€” two concurrent
///    `capture.stop` calls on one recording would both commit. Inheriting the
///    integration's primary capability instead would be worse: it would mint a
///    capability the tool never declared, at a scope it never declared, with
///    still no lease, and it would do so for every future adapter â€” turning one
///    adapter's omission into a platform-wide fail-open. The pattern to follow
///    is the browser/blender/unreal/desktop one: declare what the operation
///    touches, keyed by the argument that names it (`{{blend_path}}`,
///    `{{dest}}`, `{{recording_id}}`), Exclusive for what it writes and Shared
///    for what it only reads.
/// 2. **The two kind tables must agree.** The match below maps a declared kind
///    to a capability; the gate's `resource_kind` turns that same kind into the
///    canonical identity that is granted *and* leased. A kind mapped here but
///    unknown to the gate yields a grant the gate cannot reproduce, so the
///    broker authorizes an operation the gate then refuses.
fn grants_for(
    broker: &CapabilityBroker,
    tool: &wind_integration_sdk::ToolDefinition,
    arguments: &Value,
    operation_id: &str,
    attempt_id: &str,
) -> Result<GrantSet, IntegrationRuntimeError> {
    if tool.resources.is_empty() {
        return Err(IntegrationRuntimeError::Denied(format!(
            "integration tool {} has no mappable resource",
            tool.name
        )));
    }
    let mut grants = Vec::new();
    // One approval token authorizes one dispatch, but a tool may declare several
    // resources and the broker's `consume_approval` is single-use. Without this
    // the first requirement spends the token and every later requirement of the
    // same call fails with "already consumed", which made `capture.start` — it
    // declares both `screen` and `recording` — impossible to dispatch at all.
    //
    // The token is dropped from the arguments after the broker has accepted it,
    // so later requirements are decided by policy alone. Nothing widens: the
    // grant is already gone from the registry, so a second call finds no token
    // to verify and no grant to consume.
    let mut approval_spent = false;
    for requirement in &tool.resources {
        let capability = match requirement.kind.as_str() {
            "file" | "binary_asset" | "blend_file" | "asset_file" => match tool.effect_class {
                wind_integration_sdk::EffectClass::ReadOnly => wind_security::Capability::FileRead,
                wind_integration_sdk::EffectClass::IdempotentWrite
                | wind_integration_sdk::EffectClass::ReversibleWrite
                | wind_integration_sdk::EffectClass::NonReversibleUnknown
                | wind_integration_sdk::EffectClass::LongRunning => {
                    wind_security::Capability::FileWrite
                }
            },
            "browser_context" | "browser_tab" => wind_security::Capability::BrowserAction,
            "desktop" => wind_security::Capability::DesktopAction,
            "screen" => wind_security::Capability::ScreenCapture,
            "audio" => wind_security::Capability::AudioCapture,
            "recording" => match tool.effect_class {
                wind_integration_sdk::EffectClass::ReadOnly => wind_security::Capability::FileRead,
                _ => wind_security::Capability::FileWrite,
            },
            kind => {
                return Err(IntegrationRuntimeError::Denied(format!(
                    "integration resource kind {kind:?} is not mapped to a capability"
                )))
            }
        };
        let name = wind_integration_host::gate::resolve_resource_name(requirement, arguments)
            .map_err(|error| IntegrationRuntimeError::Internal(error.to_string()))?;
        let canonical = if matches!(
            capability,
            wind_security::Capability::FileRead | wind_security::Capability::FileWrite
        ) {
            None
        } else {
            Some(
                wind_integration_host::gate::canonical_resource(&requirement.kind, &name)
                    .map_err(|error| IntegrationRuntimeError::Internal(error.to_string()))?,
            )
        };
        let resource = match capability {
            wind_security::Capability::FileRead | wind_security::Capability::FileWrite => {
                name.clone()
            }
            _ => canonical.clone().ok_or_else(|| {
                IntegrationRuntimeError::Denied(format!(
                    "integration resource kind {:?} has no canonical identity",
                    requirement.kind
                ))
            })?,
        };
        // The first requirement verifies the token; later ones see it already
        // spent and are decided on policy alone. `approval_spent` is set only
        // after the broker accepted the call, so a denied first requirement
        // still fails the whole dispatch.
        let mut scoped = arguments.clone();
        if approval_spent {
            if let Some(object) = scoped.as_object_mut() {
                object.remove("approval_id");
                object.remove("approval_token");
            }
        }
        let request = wind_security::CapabilityRequest::new(
            format!("integration:{}", tool.name),
            capability,
            resource,
            scoped,
        )
        .with_session(operation_id)
        .with_task(attempt_id);
        match broker.authorize_request(&request) {
            Ok(_) => {
                if !approval_spent
                    && arguments
                        .get("approval_id")
                        .or_else(|| arguments.get("approval_token"))
                        .is_some()
                {
                    approval_spent = true;
                }
            }
            Err(wind_security::BrokerError::ApprovalRequired { reason: _, .. })
                if requirement.optional =>
            {
                continue;
            }
            Err(wind_security::BrokerError::Denied { reason, .. })
            | Err(wind_security::BrokerError::ApprovalRequired { reason, .. }) => {
                return Err(IntegrationRuntimeError::Denied(reason))
            }
            Err(error) => return Err(IntegrationRuntimeError::Internal(error.to_string())),
        }
        let canonical = match canonical {
            Some(canonical) => canonical,
            None => wind_integration_host::gate::canonical_resource(&requirement.kind, &name)
                .map_err(|error| IntegrationRuntimeError::Internal(error.to_string()))?,
        };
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
        HostError::Gate(GateError::Store(reason)) => IntegrationRuntimeError::Store(reason),
        HostError::Store(error) => IntegrationRuntimeError::Store(error.to_string()),
        HostError::Gate(GateError::AdapterTimeout(ms)) => {
            IntegrationRuntimeError::Timeout(format!("adapter timed out after {ms} ms"))
        }
        HostError::Adapter(AdapterError::Timeout { ms }) => {
            IntegrationRuntimeError::Timeout(format!("plugin timed out after {ms} ms"))
        }
        HostError::Adapter(AdapterError::Crashed(reason)) => {
            IntegrationRuntimeError::Failed(reason)
        }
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
#[path = "integrations_tests.rs"]
mod tests;
