//! ACP registry cache, durable probe store and agent merging (DES-G5-310,
//! DES-G5-315, SEC-G5-106; ADR-G5-011 D6).
//!
//! The registry JSON is untrusted data. Only catalogue fields and validated
//! distribution parameters are read. Launch resolution lives in `windagent-agent`.
//! Fetching goes through the injectable [`RegistryFetcher`] trait so tests
//! run on local fixtures and never touch the network.

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use windagent_agent::external::{
    acp_preset, declaration_pin_for, launch_command_hash, pin_matches, probe_acp_agent,
    resolve_acp_command_current, split_package_spec, unpinned_package_spec_error,
};
use windagent_clock::now_ms;
use windagent_disk::ProfileRoot;
use windagent_extension_api::{
    AcpAgentConfig, AcpAgentInfo, AcpAgentSource, AcpAgentsProbeResult, AcpInstallMethod,
    RegistryAgent,
};
use windagent_setting_api::HostSettings;
use windagent_types::{ErrorCode, SafeU64};

/// ACP Registry v1 CDN endpoint, overridable with `WINDAGENT_ACP_REGISTRY_URL`.
pub(crate) mod ops;

pub const ACP_REGISTRY_URL: &str =
    "https://cdn.agentclientprotocol.com/registry/v1/latest/registry.json";
/// How long a cached registry counts as fresh before a refetch is attempted.
pub const REGISTRY_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REGISTRY_AGENTS: usize = 512;
const MAX_REGISTRY_ARG_BYTES: usize = 1024;
const MAX_REGISTRY_ARGS: usize = 64;
const REGISTRY_CACHE_FORMAT: u8 = 1;
const PROBE_ERROR_MAX_CHARS: usize = 300;

/// Source of registry JSON; production is HTTPS, tests inject fixtures.
pub trait RegistryFetcher: Send + Sync {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>>;
}

/// HTTPS with no redirects, bounded time and size. Local fixtures may use HTTP.
pub struct HttpRegistryFetcher;

impl RegistryFetcher for HttpRegistryFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let parsed = reqwest::Url::parse(url).map_err(|error| error.to_string())?;
            let loopback_http = parsed.scheme() == "http"
                && matches!(parsed.host_str(), Some("127.0.0.1" | "[::1]"));
            let mut builder = reqwest::Client::builder()
                .https_only(!loopback_http)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(15));
            if loopback_http {
                builder = builder.no_proxy();
            }
            let client = builder.build().map_err(|error| error.to_string())?;
            let response = client
                .get(parsed)
                .send()
                .await
                .map_err(|error| error.to_string())?
                .error_for_status()
                .map_err(|error| error.to_string())?;
            let mut stream = response.bytes_stream();
            let mut bytes = Vec::new();
            while let Some(chunk) = stream.next().await {
                let chunk = chunk.map_err(|error| error.to_string())?;
                if bytes.len().saturating_add(chunk.len()) > MAX_REGISTRY_BYTES {
                    return Err("registry ACP vượt quá giới hạn kích thước".to_string());
                }
                bytes.extend_from_slice(&chunk);
            }
            String::from_utf8(bytes).map_err(|error| error.to_string())
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct RegistryCacheFile {
    format_version: u8,
    fetched_at_ms: u64,
    agents: Vec<RegistryAgent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ProbeRecord {
    agent_id: String,
    command_hash: String,
    reported_version: Option<String>,
    protocol_version: u64,
    capabilities: Vec<String>,
    probed_at_ms: u64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ProbeStoreFile {
    records: Vec<ProbeRecord>,
}

fn now_ms_u64() -> u64 {
    now_ms().max(0) as u64
}

fn write_atomic(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // Unique temp name per write: concurrent writers must never share (and
    // interleave into) one temp file before the atomic rename.
    use std::sync::atomic::{AtomicU64, Ordering};
    static WRITE_COUNTER: AtomicU64 = AtomicU64::new(0);
    let counter = WRITE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("cache");
    let temp = path.with_file_name(format!("{file_name}.tmp{}-{counter}", std::process::id()));
    std::fs::write(&temp, contents)?;
    std::fs::rename(temp, path)
}

fn short_error(error: &str) -> String {
    error.chars().take(PROBE_ERROR_MAX_CHARS).collect()
}

fn agent_id_of(config: &AcpAgentConfig) -> String {
    config
        .id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .unwrap_or_else(|| config.name.clone())
}

/// Host-owned ACP registry/probe service, one per profile.
pub struct AcpService {
    root: ProfileRoot,
    fetcher: Arc<dyn RegistryFetcher>,
    url: String,
    /// Serializes probe.json and registry-cache writers (read-modify-write
    /// of probe.json included) so concurrent RPCs cannot lose records.
    cache_write_lock: std::sync::Mutex<()>,
}

impl AcpService {
    #[must_use]
    pub fn new(root: ProfileRoot) -> Self {
        let url = std::env::var("WINDAGENT_ACP_REGISTRY_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| ACP_REGISTRY_URL.to_string());
        Self {
            root,
            fetcher: Arc::new(HttpRegistryFetcher),
            url,
            cache_write_lock: std::sync::Mutex::new(()),
        }
    }

    #[must_use]
    pub fn with_fetcher(
        root: ProfileRoot,
        fetcher: Arc<dyn RegistryFetcher>,
        url: impl Into<String>,
    ) -> Self {
        Self {
            root,
            fetcher,
            url: url.into(),
            cache_write_lock: std::sync::Mutex::new(()),
        }
    }

    fn acp_dir(&self) -> PathBuf {
        self.root.root().join("acp")
    }

    fn registry_cache_path(&self) -> PathBuf {
        self.acp_dir().join("registry.json")
    }

    fn probe_store_path(&self) -> PathBuf {
        self.acp_dir().join("probe.json")
    }

    fn read_cache(&self) -> Option<RegistryCacheFile> {
        let raw = std::fs::read_to_string(self.registry_cache_path()).ok()?;
        let cache: RegistryCacheFile = serde_json::from_str(&raw).ok()?;
        (cache.format_version == REGISTRY_CACHE_FORMAT).then_some(cache)
    }

    fn write_cache(&self, agents: &[RegistryAgent], fetched_at_ms: u64) {
        let file = RegistryCacheFile {
            format_version: REGISTRY_CACHE_FORMAT,
            fetched_at_ms,
            agents: agents.to_vec(),
        };
        if let Ok(encoded) = serde_json::to_string_pretty(&file)
            && let Ok(_guard) = self.cache_write_lock.lock()
        {
            let _ = write_atomic(&self.registry_cache_path(), &encoded);
        }
    }

    /// Registry agents from disk only (no network): used where a fetch
    /// would block probe/gate decisions.
    #[must_use]
    pub fn cached_registry_agents(&self) -> Vec<RegistryAgent> {
        self.read_cache()
            .map(|cache| cache.agents)
            .unwrap_or_default()
    }

    /// `acp/registry`: fresh fetch wins, a fetch failure falls back to the
    /// cache marked `stale`, and no cache at all is `registry_unavailable`.
    pub async fn registry(
        &self,
        force_refresh: bool,
    ) -> Result<(Vec<RegistryAgent>, Option<u64>, bool), ErrorCode> {
        let cache = self.read_cache();
        if !force_refresh
            && let Some(cached) = &cache
            && now_ms_u64().saturating_sub(cached.fetched_at_ms) < REGISTRY_CACHE_TTL_MS
        {
            return Ok((
                self.registry_view(cached.agents.clone()),
                Some(cached.fetched_at_ms),
                false,
            ));
        }
        if let Ok(text) = self.fetcher.fetch(&self.url).await
            && let Ok(agents) = parse_registry_json(&text)
        {
            let fetched_at_ms = now_ms_u64();
            self.write_cache(&agents, fetched_at_ms);
            return Ok((self.registry_view(agents), Some(fetched_at_ms), false));
        }
        match cache {
            Some(cached) => Ok((
                self.registry_view(cached.agents),
                Some(cached.fetched_at_ms),
                true,
            )),
            None => Err(ErrorCode::RegistryUnavailable { agent_id: None }),
        }
    }

    fn registry_view(&self, mut agents: Vec<RegistryAgent>) -> Vec<RegistryAgent> {
        agents.retain_mut(|agent| {
            let Some(config) = self.registry_config(agent) else {
                return false;
            };
            let resolved = resolve_acp_command_current(&config, self.root.root()).is_ok();
            let (_, reason) = registry_availability(&config, resolved);
            agent.description = Some(match agent.description.take() {
                Some(description) => format!("{reason}\n{description}"),
                None => reason,
            });
            true
        });
        agents
    }

    fn registry_config(&self, agent: &RegistryAgent) -> Option<AcpAgentConfig> {
        let mut config = registry_agent_config(agent)?;
        if agent.install_method == AcpInstallMethod::Binary {
            let local = self.root.root().join(&config.command);
            if local.is_file() {
                config.resolved_command = Some(local.to_string_lossy().into_owned());
            }
        }
        Some(config)
    }

    fn probe_records(&self) -> Vec<ProbeRecord> {
        let raw = match std::fs::read_to_string(self.probe_store_path()) {
            Ok(raw) => raw,
            Err(_) => return Vec::new(),
        };
        serde_json::from_str::<ProbeStoreFile>(&raw)
            .map(|store| store.records)
            .unwrap_or_default()
    }

    fn store_probe_record(&self, record: ProbeRecord) {
        // The whole read-modify-write runs under the cache lock: without
        // it, concurrent probes would lose each other's records.
        let Ok(_guard) = self.cache_write_lock.lock() else {
            return;
        };
        let mut records = self.probe_records();
        records.retain(|existing| {
            existing.agent_id != record.agent_id || existing.command_hash != record.command_hash
        });
        records.push(record);
        if let Ok(encoded) = serde_json::to_string_pretty(&ProbeStoreFile { records }) {
            let _ = write_atomic(&self.probe_store_path(), &encoded);
        }
    }

    /// True only for a durable successful probe of the exact resolved
    /// command identity (DES-G5-310) — never inferred from a path existing.
    fn is_probed(&self, agent_id: &str, command_hash: &str) -> bool {
        self.probe_records()
            .iter()
            .any(|record| record.agent_id == agent_id && record.command_hash == command_hash)
    }

    /// Identity hash of the config's current resolution, when resolvable.
    /// For binary agents the hash includes the program file content, so an
    /// in-place upgrade (same path, new reported version) changes the key
    /// and the agent is treated as unprobed again (DES-G5-310).
    /// shortcut: list/gate do not re-handshake to re-read the reported
    /// version (that would spawn every agent on every list); upgrade to a
    /// live re-probe at gate time if shim-delegated upgrades must be caught.
    #[must_use]
    pub fn command_hash_for(&self, config: &AcpAgentConfig) -> Option<String> {
        let launch = resolve_acp_command_current(config, self.root.root()).ok()?;
        Some(launch_command_hash(&launch))
    }

    fn is_config_probed(&self, config: &AcpAgentConfig) -> bool {
        let Some(hash) = self.command_hash_for(config) else {
            return false;
        };
        self.is_probed(&agent_id_of(config), &hash)
    }

    /// Finds one agent config by stable id (user config wins, then preset,
    /// then the cached registry entry).
    #[must_use]
    pub fn find_agent_config(
        &self,
        agent_id: &str,
        settings: &HostSettings,
        registry_agents: &[RegistryAgent],
    ) -> Option<AcpAgentConfig> {
        if let Some(config) = settings
            .acp_agents
            .iter()
            .find(|config| agent_id_of(config) == agent_id || config.name == agent_id)
        {
            return Some(config.clone());
        }
        if let Some(preset) = acp_preset(agent_id) {
            return Some(preset);
        }
        registry_agents
            .iter()
            .find(|agent| agent.id == agent_id)
            .and_then(|agent| self.registry_config(agent))
    }

    /// Merged preset/registry/user view for `acp/agents/list` (DES-G5-315).
    #[must_use]
    pub fn merged_agent_infos(
        &self,
        settings: &HostSettings,
        registry_agents: &[RegistryAgent],
    ) -> Vec<AcpAgentInfo> {
        let mut configs: Vec<AcpAgentConfig> = Vec::new();
        let upsert = |configs: &mut Vec<AcpAgentConfig>, config: AcpAgentConfig| {
            let id = agent_id_of(&config);
            if let Some(existing) = configs
                .iter_mut()
                .find(|candidate| agent_id_of(candidate) == id)
            {
                *existing = config;
            } else {
                configs.push(config);
            }
        };
        // Single precedence everywhere an id is resolved (matching
        // `find_agent_config`): user > preset > registry. Registry data is
        // untrusted and must not shadow the host-authored presets.
        for agent in registry_agents {
            if let Some(config) = self.registry_config(agent) {
                upsert(&mut configs, config);
            }
        }
        for preset_id in ["opencode", "agy"] {
            if let Some(preset) = acp_preset(preset_id) {
                upsert(&mut configs, preset);
            }
        }
        for config in &settings.acp_agents {
            upsert(&mut configs, config.clone());
        }
        configs
            .iter()
            .map(|config| {
                let id = agent_id_of(config);
                let launch = resolve_acp_command_current(config, self.root.root()).ok();
                let probed = launch
                    .as_ref()
                    .is_some_and(|launch| self.is_probed(&id, &launch_command_hash(launch)));
                let mut name = config.name.clone();
                let mut command = config.command.clone();
                // The `agy` preset stays disabled until a live probe passes
                // (R7 found no source evidence for `agy acp`).
                // Floating npx/uvx specs (no exact version / dist-tag) are
                // never enabled for unattended runs (SEC-G5-106); the probe
                // result carries the human-readable reason.
                let enabled = if config.source == AcpAgentSource::Registry {
                    let (available, reason) = registry_availability(config, launch.is_some());
                    // AcpAgentInfo has no description/reason field.
                    name = format!("{name} ({reason})");
                    if let Some(runner) = config.install_method.and_then(registry_runner) {
                        command = runner.to_string();
                    }
                    available && external_enabled(settings, config)
                } else if unpinned_package_spec_error(config).is_some() {
                    false
                } else if config.source == AcpAgentSource::Preset && id == "agy" {
                    probed
                } else {
                    external_enabled(settings, config)
                };
                AcpAgentInfo {
                    id,
                    name,
                    source: config.source,
                    command,
                    resolved_command: launch
                        .map(|launch| launch.found.program.to_string_lossy().into_owned())
                        .or_else(|| config.resolved_command.clone()),
                    enabled,
                    probed,
                }
            })
            .collect()
    }

    /// `acp/agents/probe`: one live `initialize` handshake; a success is
    /// persisted under the resolved-command key before returning.
    pub async fn probe_agent(
        &self,
        agent_id: &str,
        settings: &HostSettings,
    ) -> AcpAgentsProbeResult {
        let failure = |error: String| AcpAgentsProbeResult {
            agent_id: agent_id.to_string(),
            reachable: false,
            protocol_version: None,
            capabilities: Vec::new(),
            error: Some(short_error(&error)),
        };
        let mut registry_agents = self.cached_registry_agents();
        let mut found = self.find_agent_config(agent_id, settings, &registry_agents);
        if found.is_none()
            && let Ok((fresh, _, _)) = self.registry(false).await
        {
            // Registry-only agent on a fresh profile: fetch (and cache)
            // the registry first, then retry, instead of failing probe.
            registry_agents = fresh;
            found = self.find_agent_config(agent_id, settings, &registry_agents);
        }
        let Some(config) = found else {
            return failure(format!("Không tìm thấy ACP agent `{agent_id}`."));
        };
        // One consistent resolution base (profile root), same as gate/list.
        let probe_cwd = self.root.root().to_path_buf();
        let _ = std::fs::create_dir_all(&probe_cwd);
        let probe_config = config.clone();
        let outcome = tokio::task::spawn_blocking(move || {
            let config = &probe_config;
            let hash = resolve_acp_command_current(config, &probe_cwd)
                .ok()
                .map(|launch| launch_command_hash(&launch));
            let outcome = probe_acp_agent(config, &probe_cwd);
            (outcome, hash)
        })
        .await
        .unwrap_or_else(|error| {
            (
                windagent_agent::external::AcpProbeOutcome {
                    error: Some(error.to_string()),
                    ..windagent_agent::external::AcpProbeOutcome::default()
                },
                None,
            )
        });
        let (outcome, command_hash) = outcome;
        if !outcome.reachable {
            return failure(
                outcome
                    .error
                    .unwrap_or_else(|| "agent không phản hồi".to_string()),
            );
        }
        if let Some(hash) = command_hash {
            self.store_probe_record(ProbeRecord {
                agent_id: agent_id_of(&config),
                command_hash: hash,
                reported_version: outcome.reported_version.clone(),
                protocol_version: outcome.protocol_version.unwrap_or(0),
                capabilities: outcome.capabilities.clone(),
                probed_at_ms: now_ms_u64(),
            });
        }
        AcpAgentsProbeResult {
            agent_id: agent_id.to_string(),
            reachable: true,
            protocol_version: outcome.protocol_version.map(SafeU64::new),
            capabilities: outcome.capabilities,
            // The handshake may pass interactively, but a floating
            // npx/uvx spec is still refused for unattended runs; say so
            // here (the wire type has no dedicated field).
            error: unpinned_package_spec_error(&config),
        }
    }

    /// Background delegation gate (DES-G5-315): every delegated agent must
    /// have a durable probe success for its current resolution, and a
    /// recorded declaration pin must still match (SEC-G5-106).
    pub fn delegate_gate(
        &self,
        settings: &HostSettings,
        delegates: &[String],
    ) -> Result<(), ErrorCode> {
        let registry_agents = self.cached_registry_agents();
        for delegate in delegates {
            let Some(config) = self.find_agent_config(delegate, settings, &registry_agents) else {
                return Err(ErrorCode::AcpNotProbed {
                    agent_id: delegate.clone(),
                });
            };
            let id = agent_id_of(&config);
            // Floating npx/uvx specs (missing version or dist-tag) are
            // never auto-allowed unattended, probe record or not
            // (SEC-G5-106): every run would re-resolve the newest release.
            if unpinned_package_spec_error(&config).is_some() {
                return Err(ErrorCode::AcpNotProbed { agent_id: id });
            }
            if !self.is_config_probed(&config) {
                return Err(ErrorCode::AcpNotProbed { agent_id: id });
            }
            if let Some(pin) = &config.declaration_pin {
                let matches = resolve_acp_command_current(&config, self.root.root())
                    .is_ok_and(|launch| pin_matches(pin, &launch));
                if !matches {
                    return Err(ErrorCode::AcpNotProbed { agent_id: id });
                }
            }
        }
        Ok(())
    }

    /// Records the declaration pin for user-configured delegated agents
    /// that do not have one yet (SEC-G5-106). Returns whether settings changed.
    #[must_use]
    pub fn ensure_declaration_pins(
        &self,
        settings: &mut HostSettings,
        delegates: &[String],
    ) -> bool {
        let mut changed = false;
        for config in &mut settings.acp_agents {
            if config.declaration_pin.is_some() {
                continue;
            }
            // A floating npx/uvx spec must never become a pin: it would
            // stay "pinned" to latest forever (SEC-G5-106).
            if unpinned_package_spec_error(config).is_some() {
                continue;
            }
            let id = agent_id_of(config);
            if !delegates
                .iter()
                .any(|delegate| delegate == &id || delegate == &config.name)
            {
                continue;
            }
            if let Ok(launch) = resolve_acp_command_current(config, self.root.root()) {
                config.declaration_pin = Some(declaration_pin_for(&launch));
                changed = true;
            }
        }
        changed
    }
}

fn external_enabled(settings: &HostSettings, config: &AcpAgentConfig) -> bool {
    let id = agent_id_of(config);
    let acp_name = format!("acp:{}", config.name);
    settings
        .external_agents
        .iter()
        .find(|entry| entry.agent == id || entry.agent == config.name || entry.agent == acp_name)
        .is_none_or(|entry| entry.enabled)
}

#[must_use]
fn registry_agent_config(agent: &RegistryAgent) -> Option<AcpAgentConfig> {
    // The catalogue shows the runner and its argv. The existing resolver
    // takes the package spec as `command` and constructs the runner argv.
    let (command, args) = if registry_runner(agent.install_method).is_some() {
        let (package, args) = agent.args.split_first()?;
        let package = if agent.install_method == AcpInstallMethod::Uvx {
            package.replacen("==", "@", 1)
        } else {
            package.clone()
        };
        (package, args.to_vec())
    } else {
        let basename = agent.command.rsplit('/').next().unwrap_or(&agent.command);
        (basename.to_string(), agent.args.clone())
    };
    Some(AcpAgentConfig {
        name: agent.name.clone(),
        command,
        args,
        id: Some(agent.id.clone()),
        env: Vec::new(),
        install_method: Some(agent.install_method),
        resolved_command: None,
        source: AcpAgentSource::Registry,
        declaration_pin: None,
    })
}

fn registry_runner(method: AcpInstallMethod) -> Option<&'static str> {
    match method {
        AcpInstallMethod::Npx => Some("npx"),
        AcpInstallMethod::Uvx => Some("uvx"),
        AcpInstallMethod::Binary => None,
    }
}

fn registry_install_method(key: &str) -> Option<AcpInstallMethod> {
    match key {
        "npx" => Some(AcpInstallMethod::Npx),
        "uvx" => Some(AcpInstallMethod::Uvx),
        "binary" => Some(AcpInstallMethod::Binary),
        _ => None,
    }
}

fn registry_availability(config: &AcpAgentConfig, resolved: bool) -> (bool, String) {
    let runner = config.install_method.and_then(registry_runner);
    if unpinned_package_spec_error(config).is_some() {
        (
            false,
            format!(
                "needs_install — Gói `{}` chưa ghim phiên bản chính xác.",
                config.command
            ),
        )
    } else if resolved {
        let reason = match runner {
            Some(runner) => {
                format!("available — Đã tìm thấy `{runner}`; gói được phân giải khi chạy.")
            }
            None => format!("available — Đã tìm thấy tệp thực thi `{}`.", config.command),
        };
        (true, reason)
    } else {
        let program = runner.unwrap_or(&config.command);
        (
            false,
            format!("needs_install — Cần cài `{program}` và thêm thư mục chứa tệp vào PATH."),
        )
    }
}

fn registry_token(value: &str) -> bool {
    value.starts_with(|ch: char| ch.is_ascii_alphanumeric())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && !value.ends_with('.')
}

fn registry_package(spec: &str, method: AcpInstallMethod) -> bool {
    if spec.len() > MAX_REGISTRY_ARG_BYTES || spec != spec.trim() {
        return false;
    }
    let normalized = if method == AcpInstallMethod::Uvx {
        spec.replacen("==", "@", 1)
    } else {
        spec.to_string()
    };
    let (name, version) = split_package_spec(&normalized);
    let valid_name = if let Some(scope_and_name) = name.strip_prefix('@') {
        method == AcpInstallMethod::Npx
            && scope_and_name
                .split_once('/')
                .is_some_and(|(scope, name)| registry_token(scope) && registry_token(name))
    } else {
        registry_token(&name)
    };
    valid_name
        && version.is_none_or(|version| {
            version.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'.' | b'_' | b'-' | b'+' | b'~' | b'*')
            })
        })
}

fn registry_args(distribution: &Value) -> Option<Vec<String>> {
    let Some(raw) = distribution.get("args") else {
        return Some(Vec::new());
    };
    let args = raw.as_array()?;
    if args.len() > MAX_REGISTRY_ARGS {
        return None;
    }
    args.iter()
        .map(|arg| {
            let arg = arg.as_str()?;
            (arg.len() <= MAX_REGISTRY_ARG_BYTES
                && arg.bytes().all(|byte| {
                    byte.is_ascii_alphanumeric()
                        || matches!(
                            byte,
                            b'-' | b'_' | b'.' | b':' | b'/' | b'=' | b'@' | b'+' | b','
                        )
                }))
            .then(|| arg.to_string())
        })
        .collect()
}

fn registry_binary(
    distribution: &Value,
    description: Option<&str>,
) -> Option<(String, Vec<String>, String)> {
    let cmd = distribution.get("cmd")?.as_str()?;
    if cmd.len() > MAX_REGISTRY_ARG_BYTES
        || !cmd
            .strip_prefix("./")
            .unwrap_or(cmd)
            .split('/')
            .all(registry_token)
    {
        return None;
    }
    let basename = cmd.rsplit('/').next()?;
    let stem = basename.split('.').next()?.to_ascii_lowercase();
    if matches!(
        stem.as_str(),
        "cmd" | "powershell" | "pwsh" | "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh"
    ) {
        return None;
    }
    let archive_url = distribution.get("archive")?.as_str()?;
    if archive_url.len() > 2048
        || !archive_url.starts_with("https://")
        || archive_url.chars().any(|ch| {
            ch.is_whitespace()
                || ch.is_control()
                || matches!(ch, '"' | '\'' | '<' | '>' | '`' | '\\' | '|')
        })
    {
        return None;
    }
    let url = reqwest::Url::parse(archive_url).ok()?;
    if !url.username().is_empty() || url.password().is_some() || url.host_str().is_none() {
        return None;
    }
    let sha256 = distribution.get("sha256")?.as_str()?;
    if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    // RegistryAgent has no archive fields. Keep the installation metadata in
    // its description so it is available offline too.
    let metadata = format!("Tệp cài đặt: {archive_url}\nSHA-256: {sha256}");
    let description = match description {
        Some(description) => format!("{description}\n{metadata}"),
        None => metadata,
    };
    Some((cmd.to_string(), registry_args(distribution)?, description))
}

/// Reads only whitelisted fields from ACP Registry v1 (SEC-G5-106).
pub fn parse_registry_json(text: &str) -> Result<Vec<RegistryAgent>, String> {
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let platform = if cfg!(all(target_os = "linux", target_env = "musl")) {
        format!("{platform}-musl")
    } else {
        platform.replace("macos-", "darwin-")
    };
    parse_registry_json_for_platform(text, &platform)
}

fn parse_registry_json_for_platform(
    text: &str,
    platform: &str,
) -> Result<Vec<RegistryAgent>, String> {
    if text.len() > MAX_REGISTRY_BYTES {
        return Err("registry ACP vượt quá giới hạn kích thước".to_string());
    }
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let entries = value
        .get("agents")
        .and_then(Value::as_array)
        .ok_or_else(|| "registry JSON thiếu danh sách agents".to_string())?;
    let mut agents = Vec::new();
    let mut seen = HashSet::new();
    for entry in entries {
        if agents.len() >= MAX_REGISTRY_AGENTS {
            break;
        }
        let Some(id) = entry.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.len() > 128 || !registry_token(id) || seen.contains(id) {
            continue;
        }
        let Some(distribution) = entry.get("distribution") else {
            continue;
        };
        let description = entry
            .get("description")
            .and_then(Value::as_str)
            .filter(|text| text.len() <= 4096 && !text.chars().any(char::is_control));
        let launch = ["npx", "uvx", "binary"].into_iter().find_map(|key| {
            let method = registry_install_method(key)?;
            let dist = distribution.get(key)?;
            if method == AcpInstallMethod::Binary {
                let (cmd, args, description) = registry_binary(dist.get(platform)?, description)?;
                return Some((method, cmd, args, Some(description)));
            }
            let package = dist.get("package")?.as_str()?;
            if !registry_package(package, method) {
                return None;
            }
            let mut args = registry_args(dist)?;
            args.insert(0, package.to_string());
            Some((
                method,
                key.to_string(),
                args,
                description.map(str::to_string),
            ))
        });
        if let Some((install_method, command, args, description)) = launch {
            seen.insert(id);
            agents.push(RegistryAgent {
                id: id.to_string(),
                name: entry
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| {
                        !name.trim().is_empty()
                            && name.len() <= 256
                            && !name.chars().any(char::is_control)
                    })
                    .unwrap_or(id)
                    .to_string(),
                install_method,
                command,
                args,
                description,
            });
        }
    }
    Ok(agents)
}

#[cfg(test)]
mod tests;
