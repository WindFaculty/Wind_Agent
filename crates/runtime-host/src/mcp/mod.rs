//! Host-owned MCP client manager supporting stdio (via F2 `ProcessSupervisor`)
//! and streamable HTTP transports on `rmcp` 3.12.x (DES-G5-106..108,
//! SEC-G5-004/006/008, ADR-G5-003, REQ-M3A-004, NFR-M3A-006).

pub mod approvals;
pub mod credentials;
pub mod import;
pub mod naming;
pub mod net;
pub mod oauth;
pub mod tool;
pub mod transport;

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::Duration,
};

use rmcp::{
    RoleClient,
    model::{CallToolRequestParams, ToolAnnotations},
    service::{RunningService, ServiceError},
};
use serde_json::{Value, json};
use tokio::sync::{Mutex as AsyncMutex, Notify, RwLock as AsyncRwLock, broadcast};
use tokio_util::sync::CancellationToken;
use windagent_agent::Tool;
use windagent_extension_api::{
    McpServerConfig, McpServerState, McpServerView, McpStatusNotification, McpTransport,
};
use windagent_policy::{McpApprovalKey, canonical_schema_hash};
use windagent_redaction::redact_secrets;
use windagent_store::{AuditKind, AuditLog, AuditRecord};
use windagent_types::ErrorCode;
use windagent_types::Profile;

use crate::supervisor::{
    LongLivedSpec, ManagedEnv, ManagedProcess, ProcessKey, ProcessState, ProcessStateEvent,
    ProcessSupervisor, RestartPolicy,
};

use self::{
    approvals::McpApprovalStore,
    credentials::{
        ConnectorAccountSource, ConnectorCredentialScope, McpCredentialStore,
        scoped_connector_target,
    },
    naming::format_mcp_tool_name,
    net::sanitized_origin,
    oauth::{
        McpOAuthConfig, PreparedOAuthLogin, UrlOpener, clear_server_auth_credentials,
        default_url_opener, resolve_stored_auth_token_scoped,
    },
    tool::{DiscoveredMcpTool, McpCallError, McpToolAdapter},
    transport::{
        HttpConnectError, WindAgentMcpHandler, connect_stdio_pipes, connect_streamable_http,
        render_call_tool_result, resolve_http_headers_scoped, resolve_timeouts,
    },
};

const STATUS_CHANNEL_CAPACITY: usize = 256;

/// Pure read-only annotation classification per ADR-G5-003, DES-G5-107 & SEC-G5-004.
///
/// Only an explicit `readOnlyHint: true` from a live catalog — without
/// `destructiveHint: true` or `openWorldHint: true` — qualifies for auto-run.
#[must_use]
pub fn is_tool_read_only(annotations: Option<&ToolAnnotations>) -> bool {
    let Some(ann) = annotations else {
        return false;
    };
    ann.read_only_hint == Some(true)
        && ann.destructive_hint != Some(true)
        && ann.open_world_hint != Some(true)
}

/// Live runtime identity: one configured server, partitioned by the credential
/// scope key (`None` is the shared default; `Some(employee_id)` is an employee
/// with an owned, enabled connector account for that server).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RuntimeKey {
    server_id: String,
    scope_key: Option<String>,
}

fn runtime_key(server_id: &str, scope: Option<&ConnectorCredentialScope>) -> RuntimeKey {
    RuntimeKey {
        server_id: server_id.to_string(),
        scope_key: scope
            .filter(|scope| scope.has_employee_scoped_credential(server_id))
            .map(|scope| scope.employee_id.trim().to_string()),
    }
}

fn mcp_process_key(key: &RuntimeKey) -> ProcessKey {
    match &key.scope_key {
        None => ProcessKey::Mcp {
            server_id: key.server_id.clone(),
        },
        Some(scope_key) => ProcessKey::McpScoped {
            server_id: key.server_id.clone(),
            scope_key: scope_key.clone(),
        },
    }
}

/// Live runtime state for one configured MCP server and credential scope.
struct ServerRuntime {
    config: McpServerConfig,
    state: McpServerState,
    protocol_version: Option<String>,
    tools: Vec<DiscoveredMcpTool>,
    read_only_tools: u32,
    ask_tools: u32,
    error: Option<String>,
    /// Active rmcp client service (`Arc` so `call_tool` releases the map lock immediately).
    service: Option<Arc<RunningService<RoleClient, WindAgentMcpHandler>>>,
    /// F2 supervisor handle for stdio servers (holds `latest_io` for backoff restarts).
    managed: Option<Arc<std::sync::Mutex<ManagedProcess>>>,
    /// Notified whenever a background restart finishes attaching a new client.
    ready_notify: Arc<Notify>,
    /// Serialises connect/restart transitions for this server.
    connect_lock: Arc<AsyncMutex<()>>,
    /// Guard so mid-session crash recovery only retries once until manual restart / next session.
    degraded: bool,
}

impl ServerRuntime {
    fn new(config: McpServerConfig) -> Self {
        Self::with_connect_lock(config, Arc::new(AsyncMutex::new(())))
    }

    fn with_connect_lock(config: McpServerConfig, connect_lock: Arc<AsyncMutex<()>>) -> Self {
        let initial_state = if config.enabled {
            McpServerState::Stopped
        } else {
            McpServerState::Disabled
        };
        Self {
            config,
            state: initial_state,
            protocol_version: None,
            tools: Vec::new(),
            read_only_tools: 0,
            ask_tools: 0,
            error: None,
            service: None,
            managed: None,
            ready_notify: Arc::new(Notify::new()),
            connect_lock,
            degraded: false,
        }
    }

    fn status_notification(&self) -> McpStatusNotification {
        McpStatusNotification {
            server_id: self.config.id.clone(),
            state: self.state,
            protocol_version: self.protocol_version.clone(),
            tool_count: Some(self.tools.len() as u32),
            read_only_tools: self.read_only_tools,
            ask_tools: self.ask_tools,
            error: self.error.clone(),
        }
    }

    fn view(&self) -> McpServerView {
        McpServerView {
            id: self.config.id.clone(),
            transport: self.config.transport.clone(),
            enabled: self.config.enabled,
            timeouts: self.config.timeouts.clone(),
            state: self.state,
            protocol_version: self.protocol_version.clone(),
            tool_count: self.tools.len() as u32,
            read_only_tools: self.read_only_tools,
            ask_tools: self.ask_tools,
            error: self.error.clone(),
        }
    }
}

/// Host-owned MCP manager shared across all sessions (DES-G5-106).
pub struct McpManager {
    profile: Profile,
    supervisor: Arc<ProcessSupervisor>,
    credentials: Arc<dyn McpCredentialStore>,
    approvals: Arc<McpApprovalStore>,
    audit: Option<Arc<AuditLog>>,
    oauth_config: RwLock<McpOAuthConfig>,
    url_opener: RwLock<UrlOpener>,
    restart_policy: RwLock<RestartPolicy>,
    default_cwd: RwLock<Option<PathBuf>>,
    status_tx: broadcast::Sender<McpStatusNotification>,
    servers: AsyncRwLock<HashMap<RuntimeKey, ServerRuntime>>,
    connector_source: RwLock<Option<Arc<dyn ConnectorAccountSource>>>,
    shutdown: CancellationToken,
}

impl McpManager {
    /// Creates a new [`McpManager`] and starts its background supervisor
    /// watcher when a Tokio runtime is active.
    pub fn new(
        profile: Profile,
        supervisor: Arc<ProcessSupervisor>,
        credentials: Arc<dyn McpCredentialStore>,
        approvals: Arc<McpApprovalStore>,
        audit: Option<Arc<AuditLog>>,
        initial_configs: Vec<McpServerConfig>,
    ) -> Arc<Self> {
        let (status_tx, _) = broadcast::channel(STATUS_CHANNEL_CAPACITY);
        let mut map = HashMap::new();
        for cfg in initial_configs {
            let key = RuntimeKey {
                server_id: cfg.id.clone(),
                scope_key: None,
            };
            map.insert(key, ServerRuntime::new(cfg));
        }
        let manager = Arc::new(Self {
            profile,
            supervisor,
            credentials,
            approvals,
            audit,
            oauth_config: RwLock::new(McpOAuthConfig::default()),
            url_opener: RwLock::new(default_url_opener()),
            restart_policy: RwLock::new(RestartPolicy::default()),
            default_cwd: RwLock::new(None),
            status_tx,
            servers: AsyncRwLock::new(map),
            connector_source: RwLock::new(None),
            shutdown: CancellationToken::new(),
        });
        manager.spawn_supervisor_watcher();
        manager
    }

    /// Subscribe to `mcp/status` notifications emitted by this manager.
    #[must_use]
    pub fn subscribe_status(&self) -> broadcast::Receiver<McpStatusNotification> {
        self.status_tx.subscribe()
    }

    #[must_use]
    pub fn credentials(&self) -> &Arc<dyn McpCredentialStore> {
        &self.credentials
    }

    #[must_use]
    pub fn approvals(&self) -> &Arc<McpApprovalStore> {
        &self.approvals
    }

    #[must_use]
    pub fn profile(&self) -> Profile {
        self.profile
    }

    /// Installs the host's connector-account lookup used for employee-scoped
    /// MCP credential resolution (Phase 8).
    pub fn set_connector_account_source(&self, source: Arc<dyn ConnectorAccountSource>) {
        if let Ok(mut slot) = self.connector_source.write() {
            *slot = Some(source);
        }
    }

    fn connector_scope_for(&self, employee_id: &str) -> Option<ConnectorCredentialScope> {
        let source = self
            .connector_source
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())?;
        source.scope_for_employee(employee_id)
    }

    /// Overrides the OAuth configuration (e.g., pre-registered client_id or
    /// callback timeout).
    pub fn set_oauth_config(&self, config: McpOAuthConfig) {
        if let Ok(mut slot) = self.oauth_config.write() {
            *slot = config;
        }
    }

    /// Overrides the URL opener used by `mcp/login` (always injected in tests).
    pub fn set_url_opener(&self, opener: UrlOpener) {
        if let Ok(mut slot) = self.url_opener.write() {
            *slot = opener;
        }
    }

    /// Overrides the backoff restart policy used when spawning stdio servers.
    pub fn set_restart_policy(&self, policy: RestartPolicy) {
        if let Ok(mut slot) = self.restart_policy.write() {
            *slot = policy;
        }
    }

    /// Sets an optional default working directory for stdio MCP servers.
    pub fn set_default_cwd(&self, cwd: Option<PathBuf>) {
        if let Ok(mut slot) = self.default_cwd.write() {
            *slot = cwd;
        }
    }

    /// Stores a PAT fallback token for `server_id` in Credential Manager / mock store.
    pub fn set_pat(&self, server_id: &str, pat: &str) -> Result<(), String> {
        let target = naming::derive_pat_credential_target(self.profile, server_id)?;
        self.credentials.write(&target, pat.trim())
    }

    /// Remembers "always allow" for `(server, tool, schema_hash)` persistently.
    pub fn remember_approval(&self, key: McpApprovalKey) -> io::Result<()> {
        self.approvals.remember(key)
    }

    fn emit_status(&self, notification: McpStatusNotification) {
        let _ = self.status_tx.send(notification);
    }

    fn audit(&self, action: &str, data: Value) {
        let Some(audit) = &self.audit else {
            return;
        };
        let mut payload = json!({ "component": "mcp", "action": action });
        if let (Some(target), Some(source)) = (payload.as_object_mut(), data.as_object()) {
            for (k, v) in source {
                target.insert(k.clone(), v.clone());
            }
        }
        let _ = audit.append(AuditRecord::new(AuditKind::Process, payload));
    }

    /// Reconciles configured servers with `HostSettings.mcp_servers`.
    ///
    /// Does NOT eagerly start servers on host startup (lazy lifecycle per DES-G5-106).
    /// Stops any server that was removed, disabled, or whose transport config changed.
    pub async fn sync_configs(&self, configs: &[McpServerConfig]) {
        // Serialise with in-flight connects/restarts/logouts: take every
        // existing server's connect lock, always in server-id order.
        let locks: Vec<Arc<AsyncMutex<()>>> = {
            let servers = self.servers.read().await;
            let mut by_server: BTreeMap<String, Arc<AsyncMutex<()>>> = BTreeMap::new();
            for (key, rt) in servers.iter() {
                by_server
                    .entry(key.server_id.clone())
                    .or_insert_with(|| Arc::clone(&rt.connect_lock));
            }
            by_server.into_values().collect()
        };
        let mut _guards = Vec::with_capacity(locks.len());
        for lock in &locks {
            _guards.push(lock.lock().await);
        }

        let incoming_ids: HashSet<String> = configs.iter().map(|c| c.id.clone()).collect();
        let mut to_close: Vec<RuntimeKey> = Vec::new();
        let mut notifications: Vec<McpStatusNotification> = Vec::new();

        {
            let mut servers = self.servers.write().await;
            let existing_keys: Vec<RuntimeKey> = servers.keys().cloned().collect();
            for key in existing_keys {
                if !incoming_ids.contains(&key.server_id) {
                    to_close.push(key.clone());
                    servers.remove(&key);
                }
            }
            for cfg in configs {
                let default_key = RuntimeKey {
                    server_id: cfg.id.clone(),
                    scope_key: None,
                };
                let mut created_default = false;
                if !servers.contains_key(&default_key) {
                    let template = servers.values().find(|rt| rt.config.id == cfg.id);
                    let rt = match template {
                        Some(template) => ServerRuntime::with_connect_lock(
                            cfg.clone(),
                            Arc::clone(&template.connect_lock),
                        ),
                        None => ServerRuntime::new(cfg.clone()),
                    };
                    notifications.push(rt.status_notification());
                    servers.insert(default_key.clone(), rt);
                    created_default = true;
                }
                let keys: Vec<RuntimeKey> = servers
                    .keys()
                    .filter(|key| key.server_id == cfg.id)
                    .cloned()
                    .collect();
                for key in keys {
                    if created_default && key == default_key {
                        continue;
                    }
                    let Some(rt) = servers.get_mut(&key) else {
                        continue;
                    };
                    let transport_changed =
                        rt.config.transport != cfg.transport || rt.config.timeouts != cfg.timeouts;
                    let was_enabled = rt.config.enabled;
                    rt.config = cfg.clone();
                    if !cfg.enabled {
                        if was_enabled || rt.service.is_some() || rt.managed.is_some() {
                            to_close.push(key.clone());
                        }
                        rt.service = None;
                        rt.managed = None;
                        rt.tools.clear();
                        rt.read_only_tools = 0;
                        rt.ask_tools = 0;
                        rt.error = None;
                        rt.degraded = false;
                        rt.state = McpServerState::Disabled;
                        if key.scope_key.is_none() {
                            notifications.push(rt.status_notification());
                        }
                    } else if !was_enabled || transport_changed {
                        if transport_changed {
                            to_close.push(key.clone());
                        }
                        rt.service = None;
                        rt.managed = None;
                        rt.tools.clear();
                        rt.read_only_tools = 0;
                        rt.ask_tools = 0;
                        rt.error = None;
                        rt.degraded = false;
                        rt.state = McpServerState::Stopped;
                        if transport_changed {
                            rt.protocol_version = None;
                        }
                        if key.scope_key.is_none() {
                            notifications.push(rt.status_notification());
                        }
                    }
                }
            }
        }

        for key in to_close {
            self.supervisor.close(&mcp_process_key(&key));
        }
        for notif in notifications {
            self.emit_status(notif);
        }
    }

    async fn ensure_runtime_entry(&self, key: &RuntimeKey) -> Result<(), String> {
        if key.scope_key.is_none() {
            return Ok(());
        }
        let mut servers = self.servers.write().await;
        if servers.contains_key(key) {
            return Ok(());
        }
        let (config, connect_lock) = {
            let default_key = RuntimeKey {
                server_id: key.server_id.clone(),
                scope_key: None,
            };
            let Some(template) = servers
                .get(&default_key)
                .or_else(|| servers.values().find(|rt| rt.config.id == key.server_id))
            else {
                return Err(format!("Server MCP '{}' không tồn tại", key.server_id));
            };
            (template.config.clone(), Arc::clone(&template.connect_lock))
        };
        servers.insert(
            key.clone(),
            ServerRuntime::with_connect_lock(config, connect_lock),
        );
        Ok(())
    }

    fn scope_for_key(&self, key: &RuntimeKey) -> Option<ConnectorCredentialScope> {
        key.scope_key
            .as_deref()
            .and_then(|employee_id| self.connector_scope_for(employee_id))
    }

    fn scope_for_session(
        &self,
        session: &windagent_agent::Session,
    ) -> Option<ConnectorCredentialScope> {
        session
            .company_context()
            .and_then(|ctx| ctx.employee_id.clone())
            .and_then(|employee_id| self.connector_scope_for(&employee_id))
    }

    fn emit_runtime_status(&self, key: &RuntimeKey, notification: McpStatusNotification) {
        if key.scope_key.is_none() {
            self.emit_status(notification);
        }
    }

    /// Returns snapshots of all configured MCP servers for `mcp/list`.
    /// Status and listing report the shared/default runtime for each server.
    pub async fn list_views(&self) -> Vec<McpServerView> {
        let servers = self.servers.read().await;
        let mut views: Vec<McpServerView> = servers
            .iter()
            .filter(|(key, _)| key.scope_key.is_none())
            .map(|(_, rt)| rt.view())
            .collect();
        views.sort_by(|a, b| a.id.cmp(&b.id));
        views
    }

    /// Returns the set of currently disabled server IDs (for `Rules::disabled_mcp_servers`).
    pub async fn disabled_server_ids(&self) -> HashSet<String> {
        let servers = self.servers.read().await;
        servers
            .values()
            .filter(|rt| !rt.config.enabled)
            .map(|rt| rt.config.id.clone())
            .collect()
    }

    /// Lazily starts all enabled MCP servers that are not yet ready and builds
    /// dynamic [`McpToolAdapter`] instances for a session (DES-G5-106, DES-G5-107).
    pub async fn tools_for_session(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        self.tools_for_session_scoped(None).await
    }

    async fn tools_for_session_scoped(
        self: &Arc<Self>,
        scope: Option<&ConnectorCredentialScope>,
    ) -> Vec<Arc<dyn Tool>> {
        let enabled_ids: Vec<String> = {
            let servers = self.servers.read().await;
            let mut ids: Vec<String> = servers
                .values()
                .filter(|rt| rt.config.enabled)
                .map(|rt| rt.config.id.clone())
                .collect();
            ids.sort();
            ids.dedup();
            ids
        };

        for server_id in &enabled_ids {
            let key = runtime_key(server_id, scope);
            if key.scope_key.is_some()
                && let Err(_error) = self.ensure_runtime_entry(&key).await
            {
                continue;
            }
            // Reset degraded flag on a new session wiring attempt per DES-G5-106.
            let should_connect = {
                let mut servers = self.servers.write().await;
                match servers.get_mut(&key) {
                    Some(rt) if rt.config.enabled => {
                        rt.degraded = false;
                        rt.service.is_none()
                    }
                    _ => false,
                }
            };
            if should_connect {
                let target_scope = if key.scope_key.is_some() { scope } else { None };
                let _ = self.connect_runtime(&key, target_scope).await;
            }
        }

        self.active_tool_adapters_scoped(scope).await
    }

    /// Returns dynamic [`McpToolAdapter`] tools for all currently `Ready` enabled servers
    /// without triggering new connections.
    pub async fn active_tool_adapters(self: &Arc<Self>) -> Vec<Arc<dyn Tool>> {
        self.active_tool_adapters_scoped(None).await
    }

    async fn active_tool_adapters_scoped(
        self: &Arc<Self>,
        scope: Option<&ConnectorCredentialScope>,
    ) -> Vec<Arc<dyn Tool>> {
        let servers = self.servers.read().await;
        let mut server_ids: Vec<String> = servers.keys().map(|key| key.server_id.clone()).collect();
        server_ids.sort();
        server_ids.dedup();
        let mut adapters: Vec<Arc<dyn Tool>> = Vec::new();
        for server_id in server_ids {
            let key = runtime_key(&server_id, scope);
            let Some(rt) = servers.get(&key) else {
                continue;
            };
            if !rt.config.enabled || rt.state != McpServerState::Ready {
                continue;
            }
            for tool in &rt.tools {
                adapters.push(Arc::new(McpToolAdapter::new(
                    tool,
                    Arc::clone(self),
                    key.scope_key.clone(),
                )));
            }
        }
        adapters
    }

    /// Wires live MCP tools and current policy rules (disabled servers +
    /// remembered approvals) onto a `Session`.
    pub async fn wire_session(self: &Arc<Self>, session: &windagent_agent::Session) {
        let scope = self.scope_for_session(session);
        let tools = self.tools_for_session_scoped(scope.as_ref()).await;
        let disabled = self.disabled_server_ids().await;
        let approved = self.approvals.snapshot();
        let _ = session.replace_mcp_tools(tools);
        let _ = session.update_mcp_rules(disabled, approved);
        let manager = Arc::clone(self);
        let _ = session.set_mcp_approval_sink(Arc::new(move |key| {
            if let Err(error) = manager.remember_approval(key) {
                manager.audit(
                    "remember_approval_failed",
                    json!({ "error": redact_secrets(&error.to_string()).0 }),
                );
            }
        }));
    }

    /// Refreshes active MCP tools & policy rules on an already-created session
    /// without starting disconnected servers.
    pub async fn refresh_session(self: &Arc<Self>, session: &windagent_agent::Session) {
        let scope = self.scope_for_session(session);
        let tools = self.active_tool_adapters_scoped(scope.as_ref()).await;
        let disabled = self.disabled_server_ids().await;
        let approved = self.approvals.snapshot();
        let _ = session.replace_mcp_tools(tools);
        let _ = session.update_mcp_rules(disabled, approved);
    }

    /// Connects (or ensures connected) one enabled MCP server, fetching its live
    /// tool catalog and emitting `mcp/status` transitions (DES-G5-106).
    pub async fn connect_server(&self, server_id: &str) -> Result<Vec<DiscoveredMcpTool>, String> {
        self.connect_server_scoped(server_id, None).await
    }

    async fn connect_server_scoped(
        &self,
        server_id: &str,
        scope: Option<&ConnectorCredentialScope>,
    ) -> Result<Vec<DiscoveredMcpTool>, String> {
        let key = runtime_key(server_id, scope);
        let target_scope = if key.scope_key.is_some() { scope } else { None };
        self.connect_runtime(&key, target_scope).await
    }

    async fn connect_runtime(
        &self,
        key: &RuntimeKey,
        scope: Option<&ConnectorCredentialScope>,
    ) -> Result<Vec<DiscoveredMcpTool>, String> {
        let server_id = key.server_id.as_str();
        let (config, connect_lock) = {
            let servers = self.servers.read().await;
            let rt = servers
                .get(key)
                .ok_or_else(|| format!("Không tìm thấy server MCP '{server_id}'"))?;
            if !rt.config.enabled {
                return Err(format!("Server MCP '{server_id}' đang tắt"));
            }
            (rt.config.clone(), Arc::clone(&rt.connect_lock))
        };

        let _guard = connect_lock.lock().await;

        // Re-check after acquiring per-server lock.
        {
            let servers = self.servers.read().await;
            let Some(rt) = servers.get(key) else {
                return Err(format!("Server MCP '{server_id}' đã bị xóa"));
            };
            if !rt.config.enabled {
                return Err(format!("Server MCP '{server_id}' đang tắt"));
            }
            if rt.state == McpServerState::Ready && rt.service.is_some() {
                return Ok(rt.tools.clone());
            }
        }

        // Transition to Starting.
        self.set_state_and_emit(key, McpServerState::Starting, None, None)
            .await;

        let timeouts = resolve_timeouts(config.timeouts.as_ref());
        match &config.transport {
            McpTransport::Stdio { command, args, env } => {
                let mut managed_env = ManagedEnv::new();
                for var in env {
                    let target =
                        match scope.and_then(|scope| scope.scoped_target(server_id, &var.name)) {
                            Some(scoped) if self.credentials.exists(&scoped) => scoped,
                            _ => var.credential.clone(),
                        };
                    managed_env = managed_env.credential(var.name.clone(), target);
                }
                let restart_policy = self.restart_policy.read().map(|p| *p).unwrap_or_default();
                let mut spec = LongLivedSpec::mcp(server_id, command.clone(), args.clone())
                    .with_env(managed_env)
                    .with_restart(restart_policy);
                spec.key = mcp_process_key(key);
                spec.owner = spec.key.default_owner();
                if let Ok(cwd_slot) = self.default_cwd.read()
                    && let Some(cwd) = cwd_slot.as_ref()
                {
                    spec = spec.with_cwd(cwd.clone());
                }

                let mut managed = match self.supervisor.spawn_long_lived(spec) {
                    Ok(proc) => proc,
                    Err(error) => {
                        let clean = redact_secrets(&error.to_string()).0;
                        self.set_failed(key, clean.clone()).await;
                        return Err(clean);
                    }
                };
                let (Some(stdin), Some(stdout)) = (managed.take_stdin(), managed.take_stdout())
                else {
                    self.supervisor.close(&mcp_process_key(key));
                    let msg = "Supervisor không cấp được pipe stdio cho server MCP".to_string();
                    self.set_failed(key, msg.clone()).await;
                    return Err(msg);
                };
                let managed = Arc::new(std::sync::Mutex::new(managed));

                // Register `managed` before handshake so restart watcher can take `latest_io`.
                {
                    let mut servers = self.servers.write().await;
                    if let Some(rt) = servers.get_mut(key) {
                        rt.managed = Some(Arc::clone(&managed));
                    }
                }

                match connect_stdio_pipes(stdin, stdout, timeouts.start).await {
                    Ok((service, protocol_version)) => {
                        self.finish_connect(key, service, protocol_version, timeouts.catalog)
                            .await
                    }
                    Err(error) => {
                        self.supervisor.close(&mcp_process_key(key));
                        let clean = redact_secrets(&error).0;
                        self.set_failed(key, clean.clone()).await;
                        Err(clean)
                    }
                }
            }
            McpTransport::Http { url, headers } => {
                self.audit(
                    "http_connect",
                    json!({
                        "server_id": server_id,
                        "origin": sanitized_origin(url),
                    }),
                );

                let auth_from_store = match resolve_stored_auth_token_scoped(
                    self.profile,
                    server_id,
                    url,
                    &self.credentials,
                    scope,
                )
                .await
                {
                    Ok(token) => token,
                    Err(reason) => {
                        let clean = redact_secrets(&reason).0;
                        self.set_needs_auth(key, Some(clean.clone())).await;
                        return Err(clean);
                    }
                };

                let (header_bearer, custom_headers) = match resolve_http_headers_scoped(
                    headers,
                    self.credentials.as_ref(),
                    scope,
                    server_id,
                ) {
                    Ok(pair) => pair,
                    Err(error) => {
                        let clean = redact_secrets(&error).0;
                        self.set_failed(key, clean.clone()).await;
                        return Err(clean);
                    }
                };
                let effective_bearer = auth_from_store.or(header_bearer);

                match connect_streamable_http(url, effective_bearer, custom_headers, timeouts).await
                {
                    Ok((service, protocol_version)) => {
                        self.finish_connect(key, service, protocol_version, timeouts.catalog)
                            .await
                    }
                    Err(HttpConnectError::AuthRequired { message, .. }) => {
                        let clean = redact_secrets(&message).0;
                        self.set_needs_auth(key, Some(clean.clone())).await;
                        Err(clean)
                    }
                    Err(HttpConnectError::Failed(message)) => {
                        let clean = redact_secrets(&message).0;
                        self.set_failed(key, clean.clone()).await;
                        Err(clean)
                    }
                }
            }
        }
    }

    async fn finish_connect(
        &self,
        key: &RuntimeKey,
        service: RunningService<RoleClient, WindAgentMcpHandler>,
        protocol_version: String,
        catalog_timeout: Duration,
    ) -> Result<Vec<DiscoveredMcpTool>, String> {
        let server_id = key.server_id.as_str();
        let raw_tools = match tokio::time::timeout(catalog_timeout, service.peer().list_all_tools())
            .await
        {
            Ok(Ok(tools)) => tools,
            Ok(Err(error)) => {
                let clean = redact_secrets(&format!("Đọc danh mục tool MCP thất bại: {error}")).0;
                self.set_failed(key, clean.clone()).await;
                return Err(clean);
            }
            Err(_) => {
                let msg = format!(
                    "Đọc danh mục tool MCP quá thời hạn ({} ms)",
                    catalog_timeout.as_millis()
                );
                self.set_failed(key, msg.clone()).await;
                return Err(msg);
            }
        };

        let mut seen_names = HashSet::new();
        let mut discovered = Vec::with_capacity(raw_tools.len());
        let mut read_only_tools: u32 = 0;
        let mut ask_tools: u32 = 0;
        let mut duplicate_warning: Option<String> = None;

        for raw in raw_tools {
            let remote_name = raw.name.to_string();
            let registered_name = format_mcp_tool_name(server_id, &remote_name);
            if !seen_names.insert(registered_name.clone()) {
                duplicate_warning = Some(format!(
                    "Bỏ qua tool trùng tên sau làm sạch: {registered_name}"
                ));
                continue;
            }
            let input_schema = raw.schema_as_json_value();
            let schema_hash = canonical_schema_hash(&input_schema);
            let read_only_hint = is_tool_read_only(raw.annotations.as_ref());
            if read_only_hint {
                read_only_tools += 1;
            } else {
                ask_tools += 1;
            }
            discovered.push(DiscoveredMcpTool {
                registered_name,
                server_id: server_id.to_string(),
                remote_name,
                description: raw.description.map(|d| d.to_string()).unwrap_or_default(),
                input_schema,
                schema_hash,
                read_only_hint,
            });
        }

        let service = Arc::new(service);
        let notification = {
            let mut servers = self.servers.write().await;
            let rejected = match servers.get(key) {
                None => Some(format!("Server MCP '{server_id}' đã bị xóa")),
                Some(rt) if !rt.config.enabled => {
                    Some(format!("Server MCP '{server_id}' đã bị tắt"))
                }
                Some(_) => None,
            };
            if let Some(reason) = rejected {
                drop(servers);
                drop(service);
                self.supervisor.close(&mcp_process_key(key));
                return Err(reason);
            }
            let Some(rt) = servers.get_mut(key) else {
                return Err(format!("Server MCP '{server_id}' đã bị xóa"));
            };
            rt.service = Some(service);
            rt.protocol_version = Some(protocol_version);
            rt.tools = discovered.clone();
            rt.read_only_tools = read_only_tools;
            rt.ask_tools = ask_tools;
            rt.error = duplicate_warning;
            rt.degraded = false;
            rt.state = McpServerState::Ready;
            rt.ready_notify.notify_waiters();
            rt.status_notification()
        };
        self.emit_runtime_status(key, notification);
        Ok(discovered)
    }

    /// Calls a tool on `server_id` with minimal overhead on the hot path
    /// (NFR-M3A-006 <= 5 ms), respecting `McpTimeouts.tool_ms` and cancellation.
    ///
    /// If the transport is closed (server crashed mid-session), reconnects and
    /// reloads the catalog once and retries the call once (DES-G5-106).
    pub async fn call_tool(
        &self,
        server_id: &str,
        remote_tool: &str,
        expected_schema_hash: &str,
        args: Value,
        cancel: &CancellationToken,
    ) -> Result<(String, bool), McpCallError> {
        self.call_tool_scoped(
            server_id,
            None,
            remote_tool,
            expected_schema_hash,
            args,
            cancel,
        )
        .await
    }

    /// Like [`Self::call_tool`], resolving the runtime for `scope_key`
    /// (`Some(employee_id)` for an employee-scoped connection, `None` for the
    /// shared default).
    pub async fn call_tool_scoped(
        &self,
        server_id: &str,
        scope_key: Option<&str>,
        remote_tool: &str,
        expected_schema_hash: &str,
        args: Value,
        cancel: &CancellationToken,
    ) -> Result<(String, bool), McpCallError> {
        if cancel.is_cancelled() {
            return Err(McpCallError::Cancelled);
        }
        let key = RuntimeKey {
            server_id: server_id.to_string(),
            scope_key: scope_key.map(str::to_string),
        };

        // Hot path: read-lock, clone Arc<RunningService> + timeout, drop lock immediately.
        let (service_opt, tool_timeout, is_enabled, is_degraded) = {
            let servers = self.servers.read().await;
            let Some(rt) = servers.get(&key) else {
                return Err(McpCallError::Failed(format!(
                    "Server MCP '{server_id}' không tồn tại"
                )));
            };
            (
                rt.service.clone(),
                resolve_timeouts(rt.config.timeouts.as_ref()).tool,
                rt.config.enabled,
                rt.degraded,
            )
        };

        if !is_enabled {
            return Err(McpCallError::Failed(format!(
                "Server MCP '{server_id}' đang tắt"
            )));
        }

        let service = match service_opt {
            Some(svc) if !svc.peer().is_transport_closed() => svc,
            _ => {
                if is_degraded {
                    return Err(McpCallError::Failed(format!(
                        "Server MCP '{server_id}' đang ở trạng thái suy biến; hãy khởi động lại bằng mcp/restart"
                    )));
                }
                self.reconnect_once_for_call(&key, remote_tool, expected_schema_hash)
                    .await?
            }
        };

        let args_map = match args {
            Value::Object(map) => Some(map),
            Value::Null => None,
            other => {
                return Err(McpCallError::Failed(format!(
                    "Đối số tool MCP phải là JSON object, nhận được {other}"
                )));
            }
        };

        match self
            .invoke_once(
                &service,
                remote_tool,
                args_map.clone(),
                tool_timeout,
                cancel,
            )
            .await
        {
            Ok(res) => Ok(res),
            Err(InvokeError::Cancelled) => Err(McpCallError::Cancelled),
            Err(InvokeError::TransportClosed(_)) => {
                // DES-G5-106: reconnect & reload catalog once, retry call once.
                let already_degraded = {
                    let servers = self.servers.read().await;
                    servers.get(&key).map(|rt| rt.degraded).unwrap_or(true)
                };
                if already_degraded {
                    self.mark_degraded(&key, "Kết nối MCP đã đóng sau lần thử lại")
                        .await;
                    return Err(McpCallError::Failed(format!(
                        "Server MCP '{server_id}' bị ngắt kết nối và đã suy biến"
                    )));
                }
                let recovered = match self
                    .reconnect_once_for_call(&key, remote_tool, expected_schema_hash)
                    .await
                {
                    Ok(svc) => svc,
                    Err(err) => {
                        self.mark_degraded(&key, "Nối lại MCP thất bại").await;
                        return Err(err);
                    }
                };
                match self
                    .invoke_once(&recovered, remote_tool, args_map, tool_timeout, cancel)
                    .await
                {
                    Ok(res) => Ok(res),
                    Err(InvokeError::Cancelled) => Err(McpCallError::Cancelled),
                    Err(InvokeError::TransportClosed(msg)) | Err(InvokeError::Other(msg)) => {
                        let clean = redact_secrets(&msg).0;
                        self.mark_degraded(&key, &clean).await;
                        Err(McpCallError::Failed(clean))
                    }
                }
            }
            Err(InvokeError::Other(msg)) => Err(McpCallError::Failed(redact_secrets(&msg).0)),
        }
    }

    async fn invoke_once(
        &self,
        service: &RunningService<RoleClient, WindAgentMcpHandler>,
        remote_tool: &str,
        args_map: Option<serde_json::Map<String, Value>>,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<(String, bool), InvokeError> {
        let mut params = CallToolRequestParams::new(remote_tool.to_string());
        if let Some(map) = args_map {
            params = params.with_arguments(map);
        }
        let call = service.peer().call_tool(params);
        let result = tokio::select! {
            () = cancel.cancelled() => return Err(InvokeError::Cancelled),
            res = tokio::time::timeout(timeout, call) => match res {
                Ok(inner) => inner,
                Err(_) => return Err(InvokeError::Other(format!(
                    "Lời gọi tool MCP '{remote_tool}' quá thời hạn ({} ms)",
                    timeout.as_millis()
                ))),
            }
        };
        match result {
            Ok(call_result) => Ok(render_call_tool_result(&call_result)),
            Err(error @ (ServiceError::TransportClosed | ServiceError::TransportSend(_))) => {
                Err(InvokeError::TransportClosed(error.to_string()))
            }
            Err(error) => {
                if service.peer().is_transport_closed() {
                    Err(InvokeError::TransportClosed(error.to_string()))
                } else {
                    Err(InvokeError::Other(format!("Lỗi tool MCP: {error}")))
                }
            }
        }
    }

    async fn reconnect_once_for_call(
        &self,
        key: &RuntimeKey,
        remote_tool: &str,
        expected_schema_hash: &str,
    ) -> Result<Arc<RunningService<RoleClient, WindAgentMcpHandler>>, McpCallError> {
        let server_id = key.server_id.as_str();
        // First wait briefly in case the F2 supervisor auto-restart watcher already
        // re-attached a healthy client.
        let (ready_notify, is_stdio) = {
            let servers = self.servers.read().await;
            let Some(rt) = servers.get(key) else {
                return Err(McpCallError::Failed(format!(
                    "Server MCP '{server_id}' không tồn tại"
                )));
            };
            (
                Arc::clone(&rt.ready_notify),
                matches!(rt.config.transport, McpTransport::Stdio { .. }),
            )
        };

        if is_stdio {
            // Wait up to 3s for supervisor's backoff restart watcher to attach fresh IO.
            let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
            loop {
                {
                    let servers = self.servers.read().await;
                    if let Some(rt) = servers.get(key)
                        && rt.state == McpServerState::Ready
                        && let Some(svc) = &rt.service
                        && !svc.peer().is_transport_closed()
                    {
                        break;
                    }
                    if let Some(rt) = servers.get(key)
                        && rt.state == McpServerState::Failed
                    {
                        break;
                    }
                }
                let now = tokio::time::Instant::now();
                if now >= wait_deadline {
                    break;
                }
                let _ = tokio::time::timeout(
                    wait_deadline.saturating_duration_since(now),
                    ready_notify.notified(),
                )
                .await;
            }
        }

        // If still not ready, clear stale service and reconnect explicitly once.
        let need_explicit_connect = {
            let mut servers = self.servers.write().await;
            match servers.get_mut(key) {
                Some(rt)
                    if rt.state == McpServerState::Ready
                        && rt
                            .service
                            .as_ref()
                            .is_some_and(|s| !s.peer().is_transport_closed()) =>
                {
                    false
                }
                Some(rt) => {
                    rt.service = None;
                    true
                }
                None => {
                    return Err(McpCallError::Failed(format!(
                        "Server MCP '{server_id}' không tồn tại"
                    )));
                }
            }
        };

        if need_explicit_connect {
            let scope = self.scope_for_key(key);
            self.connect_runtime(key, scope.as_ref())
                .await
                .map_err(McpCallError::Failed)?;
        }

        // Verify the tool still exists with the same schema hash (SEC-G5-004).
        let servers = self.servers.read().await;
        let Some(rt) = servers.get(key) else {
            return Err(McpCallError::Failed(format!(
                "Server MCP '{server_id}' không tồn tại"
            )));
        };
        let Some(tool) = rt.tools.iter().find(|t| t.remote_name == remote_tool) else {
            return Err(McpCallError::Failed(format!(
                "Tool '{remote_tool}' không còn tồn tại trên server MCP '{server_id}' sau khi nối lại"
            )));
        };
        if tool.schema_hash != expected_schema_hash {
            return Err(McpCallError::Failed(format!(
                "Schema của tool '{remote_tool}' trên server MCP '{server_id}' đã thay đổi sau khi nối lại; cần xác nhận lại"
            )));
        }
        rt.service
            .clone()
            .ok_or_else(|| McpCallError::Failed(format!("Server MCP '{server_id}' chưa sẵn sàng")))
    }

    async fn mark_degraded(&self, key: &RuntimeKey, reason: &str) {
        self.supervisor.close(&mcp_process_key(key));
        let notification = {
            let mut servers = self.servers.write().await;
            let Some(rt) = servers.get_mut(key) else {
                return;
            };
            rt.service = None;
            rt.managed = None;
            rt.degraded = true;
            rt.state = McpServerState::Failed;
            rt.error = Some(redact_secrets(reason).0);
            rt.ready_notify.notify_waiters();
            rt.status_notification()
        };
        self.emit_runtime_status(key, notification);
    }

    /// Stops an MCP server and starts reconnecting it in the background
    /// (`mcp/restart`, DES-G5-009). Returns `Starting` right after the old
    /// process is closed; progress is reported through `mcp/status`.
    /// `on_done` runs after the background connect finishes, whatever the result.
    pub async fn restart_server<F>(
        self: &Arc<Self>,
        server_id: &str,
        on_done: F,
    ) -> Result<McpServerState, ErrorCode>
    where
        F: std::future::Future<Output = ()> + Send + 'static,
    {
        let connect_lock = {
            let servers = self.servers.read().await;
            let Some(rt) = servers.values().find(|rt| rt.config.id == server_id) else {
                return Err(ErrorCode::NotFound);
            };
            Arc::clone(&rt.connect_lock)
        };
        let guard = connect_lock.lock().await;
        let (keys, notifications) = {
            let mut servers = self.servers.write().await;
            let keys: Vec<RuntimeKey> = servers
                .keys()
                .filter(|key| key.server_id == server_id)
                .cloned()
                .collect();
            let Some(first) = keys.first() else {
                return Err(ErrorCode::NotFound);
            };
            if servers.get(first).is_some_and(|rt| !rt.config.enabled) {
                return Err(ErrorCode::InvalidParams);
            }
            let mut notifications = Vec::new();
            for key in &keys {
                let Some(rt) = servers.get_mut(key) else {
                    continue;
                };
                rt.service = None;
                rt.managed = None;
                rt.protocol_version = None;
                rt.tools.clear();
                rt.read_only_tools = 0;
                rt.ask_tools = 0;
                rt.error = None;
                rt.degraded = false;
                rt.state = McpServerState::Starting;
                if key.scope_key.is_none() {
                    notifications.push(rt.status_notification());
                }
            }
            (keys, notifications)
        };
        for notif in notifications {
            self.emit_status(notif);
        }
        for key in &keys {
            self.supervisor.close(&mcp_process_key(key));
        }
        drop(guard);
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            for key in keys {
                let scope = manager.scope_for_key(&key);
                let _ = manager.connect_runtime(&key, scope.as_ref()).await;
            }
            on_done.await;
        });
        Ok(McpServerState::Starting)
    }

    /// Starts the OAuth login flow for an HTTP MCP server (`mcp/login`).
    ///
    /// Opens the authorization URL via the injected `UrlOpener` and spawns a
    /// background task that awaits the loopback callback, exchanges the code,
    /// stores the token in [`McpCredentialStore`], and reconnects the server
    /// (emitting `mcp/status`).
    pub async fn start_login(self: &Arc<Self>, server_id: &str) -> Result<bool, ErrorCode> {
        let url = self.http_url_for_login(server_id).await?;
        let oauth_cfg = self
            .oauth_config
            .read()
            .map(|c| c.clone())
            .unwrap_or_default();
        let prepared = PreparedOAuthLogin::prepare(
            self.profile,
            server_id,
            &url,
            Arc::clone(&self.credentials),
            &oauth_cfg,
        )
        .await
        .map_err(|reason| {
            let clean = redact_secrets(&reason).0;
            self.audit(
                "oauth_login_prepare_failed",
                json!({ "server_id": server_id, "error": clean }),
            );
            ErrorCode::ProviderAuth
        })?;

        let opener = self
            .url_opener
            .read()
            .map(|o| Arc::clone(&o))
            .unwrap_or_else(|_| default_url_opener());
        opener(&prepared.auth_url).map_err(|reason| {
            let clean = redact_secrets(&reason).0;
            self.audit(
                "oauth_open_url_failed",
                json!({ "server_id": server_id, "error": clean }),
            );
            ErrorCode::Internal
        })?;

        let manager = Arc::clone(self);
        let server_id_owned = server_id.to_string();
        tokio::spawn(async move {
            manager
                .complete_oauth_login(&server_id_owned, prepared)
                .await;
        });

        Ok(true)
    }

    /// Synchronous helper for tests: runs the full OAuth login flow and awaits
    /// callback + token exchange + reconnect.
    pub async fn login_and_wait(&self, server_id: &str) -> Result<(), String> {
        let url = self
            .http_url_for_login(server_id)
            .await
            .map_err(|code| code.as_str().to_string())?;
        let oauth_cfg = self
            .oauth_config
            .read()
            .map(|c| c.clone())
            .unwrap_or_default();
        let prepared = PreparedOAuthLogin::prepare(
            self.profile,
            server_id,
            &url,
            Arc::clone(&self.credentials),
            &oauth_cfg,
        )
        .await?;
        let opener = self
            .url_opener
            .read()
            .map(|o| Arc::clone(&o))
            .unwrap_or_else(|_| default_url_opener());
        opener(&prepared.auth_url)?;
        prepared.wait_for_callback_and_exchange().await?;
        self.audit("oauth_login_ok", json!({ "server_id": server_id }));
        self.connect_all_runtimes(server_id).await;
        Ok(())
    }

    async fn connect_all_runtimes(&self, server_id: &str) {
        let mut keys: Vec<RuntimeKey> = {
            let servers = self.servers.read().await;
            servers
                .keys()
                .filter(|key| key.server_id == server_id)
                .cloned()
                .collect()
        };
        keys.sort_by_key(|key| key.scope_key.is_some());
        for key in keys {
            let scope = self.scope_for_key(&key);
            let _ = self.connect_runtime(&key, scope.as_ref()).await;
        }
    }

    async fn complete_oauth_login(&self, server_id: &str, prepared: PreparedOAuthLogin) {
        match prepared.wait_for_callback_and_exchange().await {
            Ok(()) => {
                self.audit("oauth_login_ok", json!({ "server_id": server_id }));
                let enabled = {
                    let servers = self.servers.read().await;
                    servers
                        .values()
                        .find(|rt| rt.config.id == server_id)
                        .is_some_and(|rt| rt.config.enabled)
                };
                if enabled {
                    self.connect_all_runtimes(server_id).await;
                }
            }
            Err(error) => {
                let clean = redact_secrets(&error).0;
                self.audit(
                    "oauth_login_failed",
                    json!({ "server_id": server_id, "error": clean }),
                );
                let default_key = RuntimeKey {
                    server_id: server_id.to_string(),
                    scope_key: None,
                };
                self.set_needs_auth(&default_key, Some(clean)).await;
            }
        }
    }

    async fn http_url_for_login(&self, server_id: &str) -> Result<String, ErrorCode> {
        let servers = self.servers.read().await;
        let Some(rt) = servers.values().find(|rt| rt.config.id == server_id) else {
            return Err(ErrorCode::NotFound);
        };
        match &rt.config.transport {
            McpTransport::Http { url, .. } => Ok(url.clone()),
            McpTransport::Stdio { .. } => Err(ErrorCode::InvalidParams),
        }
    }

    /// Removes stored OAuth/PAT credentials (default and employee-scoped) and
    /// closes/drops the server's runtimes (`mcp/logout`).
    pub async fn logout(&self, server_id: &str) -> Result<(), ErrorCode> {
        let connect_lock = {
            let servers = self.servers.read().await;
            let Some(rt) = servers.values().find(|rt| rt.config.id == server_id) else {
                return Err(ErrorCode::NotFound);
            };
            Arc::clone(&rt.connect_lock)
        };
        let _guard = connect_lock.lock().await;
        clear_server_auth_credentials(self.profile, server_id, self.credentials.as_ref())
            .map_err(|_| ErrorCode::Internal)?;
        let mut scoped_targets: HashSet<String> = self
            .connector_source
            .read()
            .ok()
            .and_then(|slot| slot.as_ref().cloned())
            .map(|source| source.scoped_credential_targets_for_server(server_id))
            .unwrap_or_default()
            .into_iter()
            .collect();
        let keys: Vec<RuntimeKey> = {
            let servers = self.servers.read().await;
            servers
                .keys()
                .filter(|key| key.server_id == server_id)
                .cloned()
                .collect()
        };
        for key in &keys {
            if let Some(employee_id) = &key.scope_key {
                scoped_targets.insert(scoped_connector_target(employee_id, server_id, "oauth"));
                scoped_targets.insert(scoped_connector_target(employee_id, server_id, "pat"));
            }
        }
        for target in scoped_targets {
            self.credentials
                .delete(&target)
                .map_err(|_| ErrorCode::Internal)?;
        }
        for key in &keys {
            self.supervisor.close(&mcp_process_key(key));
        }
        let notification = {
            let mut servers = self.servers.write().await;
            // Drop every employee-scoped runtime for this server.
            servers.retain(|key, _| key.server_id != server_id || key.scope_key.is_none());
            let default_key = RuntimeKey {
                server_id: server_id.to_string(),
                scope_key: None,
            };
            let Some(rt) = servers.get_mut(&default_key) else {
                return Err(ErrorCode::NotFound);
            };
            rt.service = None;
            rt.managed = None;
            rt.tools.clear();
            rt.read_only_tools = 0;
            rt.ask_tools = 0;
            rt.error = None;
            rt.degraded = false;
            rt.state = if rt.config.enabled {
                McpServerState::Stopped
            } else {
                McpServerState::Disabled
            };
            rt.status_notification()
        };
        self.audit("logout", json!({ "server_id": server_id }));
        self.emit_status(notification);
        Ok(())
    }

    /// Stops one MCP server (all credential scopes) and closes its Job Objects.
    pub async fn stop_server(&self, server_id: &str) {
        let keys: Vec<RuntimeKey> = {
            let servers = self.servers.read().await;
            servers
                .keys()
                .filter(|key| key.server_id == server_id)
                .cloned()
                .collect()
        };
        for key in &keys {
            self.supervisor.close(&mcp_process_key(key));
        }
        let notification = {
            let mut servers = self.servers.write().await;
            let mut notification = None;
            for key in &keys {
                let Some(rt) = servers.get_mut(key) else {
                    continue;
                };
                rt.service = None;
                rt.managed = None;
                rt.tools.clear();
                rt.read_only_tools = 0;
                rt.ask_tools = 0;
                rt.state = if rt.config.enabled {
                    McpServerState::Stopped
                } else {
                    McpServerState::Disabled
                };
                if key.scope_key.is_none() {
                    notification = Some(rt.status_notification());
                }
            }
            notification
        };
        if let Some(notification) = notification {
            self.emit_status(notification);
        }
    }

    /// Shuts down all MCP connections and stops the supervisor watcher.
    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        let keys: Vec<RuntimeKey> = {
            let mut servers = self.servers.write().await;
            let keys: Vec<RuntimeKey> = servers.keys().cloned().collect();
            for rt in servers.values_mut() {
                rt.service = None;
                rt.managed = None;
            }
            keys
        };
        for key in keys {
            self.supervisor.close(&mcp_process_key(&key));
        }
    }

    async fn set_state_and_emit(
        &self,
        key: &RuntimeKey,
        state: McpServerState,
        error: Option<String>,
        clear_service: Option<bool>,
    ) {
        let notification = {
            let mut servers = self.servers.write().await;
            let Some(rt) = servers.get_mut(key) else {
                return;
            };
            rt.state = state;
            rt.error = error;
            if clear_service == Some(true) {
                rt.service = None;
            }
            rt.status_notification()
        };
        self.emit_runtime_status(key, notification);
    }

    async fn set_failed(&self, key: &RuntimeKey, error: String) {
        let notification = {
            let mut servers = self.servers.write().await;
            let Some(rt) = servers.get_mut(key) else {
                return;
            };
            rt.service = None;
            rt.state = McpServerState::Failed;
            rt.error = Some(redact_secrets(&error).0);
            rt.ready_notify.notify_waiters();
            rt.status_notification()
        };
        self.emit_runtime_status(key, notification);
    }

    async fn set_needs_auth(&self, key: &RuntimeKey, error: Option<String>) {
        let notification = {
            let mut servers = self.servers.write().await;
            let Some(rt) = servers.get_mut(key) else {
                return;
            };
            rt.service = None;
            rt.state = McpServerState::NeedsAuth;
            rt.error = error.map(|e| redact_secrets(&e).0);
            rt.ready_notify.notify_waiters();
            rt.status_notification()
        };
        self.emit_runtime_status(key, notification);
    }

    fn spawn_supervisor_watcher(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let mut rx = self.supervisor.subscribe();
        let weak = Arc::downgrade(self);
        let shutdown = self.shutdown.child_token();
        handle.spawn(async move {
            loop {
                tokio::select! {
                    () = shutdown.cancelled() => break,
                    event = rx.recv() => match event {
                        Ok(ev) => {
                            let Some(manager) = weak.upgrade() else { break };
                            manager.handle_supervisor_event(ev).await;
                        }
                        Err(broadcast::error::RecvError::Closed) => break,
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                    }
                }
            }
        });
    }

    async fn handle_supervisor_event(&self, event: ProcessStateEvent) {
        let key = match event.key {
            ProcessKey::Mcp { server_id } => RuntimeKey {
                server_id,
                scope_key: None,
            },
            ProcessKey::McpScoped {
                server_id,
                scope_key,
            } => RuntimeKey {
                server_id,
                scope_key: Some(scope_key),
            },
            _ => return,
        };
        match event.state {
            ProcessState::Restarting { attempt, .. } => {
                self.set_state_and_emit(
                    &key,
                    McpServerState::Starting,
                    Some(format!("Đang khởi động lại (lần {attempt})")),
                    Some(true),
                )
                .await;
            }
            ProcessState::Starting => {}
            ProcessState::Running { restart_count, .. } if restart_count > 0 => {
                // Supervisor respawned the crashed stdio server with backoff:
                // take its fresh stdio pipes and re-attach an rmcp client.
                let (io_opt, timeouts) = {
                    let servers = self.servers.read().await;
                    let Some(rt) = servers.get(&key) else {
                        return;
                    };
                    if !rt.config.enabled || rt.degraded {
                        return;
                    }
                    let io = rt
                        .managed
                        .as_ref()
                        .and_then(|m| m.lock().ok())
                        .and_then(|proc| proc.take_latest_io());
                    (io, resolve_timeouts(rt.config.timeouts.as_ref()))
                };
                if let Some(child_io) = io_opt {
                    match connect_stdio_pipes(child_io.stdin, child_io.stdout, timeouts.start).await
                    {
                        Ok((service, protocol_version)) => {
                            let _ = self
                                .finish_connect(&key, service, protocol_version, timeouts.catalog)
                                .await;
                        }
                        Err(error) => {
                            self.set_failed(&key, error).await;
                        }
                    }
                }
            }
            ProcessState::Running { .. } => {}
            ProcessState::Failed { reason, .. } => {
                self.set_failed(&key, reason).await;
            }
            ProcessState::Stopped => {
                let notification = {
                    let mut servers = self.servers.write().await;
                    let Some(rt) = servers.get_mut(&key) else {
                        return;
                    };
                    if rt.state == McpServerState::Disabled || rt.state == McpServerState::Failed {
                        return;
                    }
                    rt.service = None;
                    rt.state = McpServerState::Stopped;
                    rt.status_notification()
                };
                self.emit_runtime_status(&key, notification);
            }
        }
    }
}

enum InvokeError {
    Cancelled,
    TransportClosed(String),
    Other(String),
}
