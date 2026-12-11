//! ACP registry cache, durable probe store and agent merging (DES-G5-310,
//! DES-G5-315, SEC-G5-106; ADR-G5-011 D6).
//!
//! The registry JSON is untrusted data: only `id`, name, install method and
//! declared parameters are read, and resolution to an absolute argv happens
//! in `windagent-agent` — a shell string from the wire is never executed.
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
    resolve_acp_command_current, unpinned_package_spec_error,
};
use windagent_protocol::v3::{
    AcpAgentConfig, AcpAgentInfo, AcpAgentSource, AcpAgentsProbeResult, AcpInstallMethod,
    ErrorCode, HostSettings, RegistryAgent, SafeU64,
};
use windagent_store::{ProfileRoot, now_ms};

/// CDN endpoint of the ACP Registry. The exact URL/schema were not verified
/// against a live registry at design time (R7), so the fetcher sits behind
/// a trait and `WINDAGENT_ACP_REGISTRY_URL` may override it.
pub const ACP_REGISTRY_URL: &str = "https://agentclientprotocol.com/registry.json";
/// How long a cached registry counts as fresh before a refetch is attempted.
pub const REGISTRY_CACHE_TTL_MS: u64 = 24 * 60 * 60 * 1000;
const MAX_REGISTRY_BYTES: usize = 4 * 1024 * 1024;
const MAX_REGISTRY_AGENTS: usize = 512;
const PROBE_ERROR_MAX_CHARS: usize = 300;

/// Source of registry JSON; production is HTTPS, tests inject fixtures.
pub trait RegistryFetcher: Send + Sync {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>>;
}

/// Production fetcher: HTTPS only, no redirects, bounded time and size.
pub struct HttpRegistryFetcher;

impl RegistryFetcher for HttpRegistryFetcher {
    fn fetch<'a>(&'a self, url: &'a str) -> BoxFuture<'a, Result<String, String>> {
        Box::pin(async move {
            let client = reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(|error| error.to_string())?;
            let parsed = reqwest::Url::parse(url).map_err(|error| error.to_string())?;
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
        serde_json::from_str(&raw).ok()
    }

    fn write_cache(&self, agents: &[RegistryAgent], fetched_at_ms: u64) {
        let file = RegistryCacheFile {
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
            return Ok((cached.agents.clone(), Some(cached.fetched_at_ms), false));
        }
        if let Ok(text) = self.fetcher.fetch(&self.url).await
            && let Ok(agents) = parse_registry_json(&text)
        {
            let fetched_at_ms = now_ms_u64();
            self.write_cache(&agents, fetched_at_ms);
            return Ok((agents, Some(fetched_at_ms), false));
        }
        match cache {
            Some(cached) => Ok((cached.agents, Some(cached.fetched_at_ms), true)),
            None => Err(ErrorCode::RegistryUnavailable { agent_id: None }),
        }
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
            .map(registry_agent_config)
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
            upsert(&mut configs, registry_agent_config(agent));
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
                let probed = self.is_config_probed(config);
                // The `agy` preset stays disabled until a live probe passes
                // (R7 found no source evidence for `agy acp`).
                // Floating npx/uvx specs (no exact version / dist-tag) are
                // never enabled for unattended runs (SEC-G5-106); the probe
                // result carries the human-readable reason.
                let enabled = if unpinned_package_spec_error(config).is_some() {
                    false
                } else if config.source == AcpAgentSource::Preset && id == "agy" {
                    probed
                } else {
                    external_enabled(settings, config)
                };
                AcpAgentInfo {
                    id,
                    name: config.name.clone(),
                    source: config.source,
                    command: config.command.clone(),
                    resolved_command: resolve_acp_command_current(config, self.root.root())
                        .ok()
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
pub fn registry_agent_config(agent: &RegistryAgent) -> AcpAgentConfig {
    AcpAgentConfig {
        name: agent.name.clone(),
        command: agent.command.clone(),
        args: agent.args.clone(),
        id: Some(agent.id.clone()),
        env: Vec::new(),
        install_method: Some(agent.install_method),
        resolved_command: None,
        source: AcpAgentSource::Registry,
        declaration_pin: None,
    }
}

fn registry_install_method(value: &Value) -> Option<AcpInstallMethod> {
    let text = value.as_str()?.trim().to_ascii_lowercase();
    match text.as_str() {
        "binary" | "executable" | "bin" => Some(AcpInstallMethod::Binary),
        "npx" => Some(AcpInstallMethod::Npx),
        "uvx" => Some(AcpInstallMethod::Uvx),
        _ => None,
    }
}

/// Tolerant reader for registry JSON (SEC-G5-106): accepts a bare array or
/// an `{agents:[...]}`/`{registry:[...]}` envelope, reads only the
/// whitelisted fields, and skips entries it cannot interpret instead of
/// guessing. Unknown fields (including any shell-shaped string) are dropped.
pub fn parse_registry_json(text: &str) -> Result<Vec<RegistryAgent>, String> {
    let value: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let entries = match &value {
        Value::Array(items) => items.clone(),
        Value::Object(_) => value
            .get("agents")
            .or_else(|| value.get("registry"))
            .and_then(Value::as_array)
            .cloned()
            .ok_or_else(|| "registry JSON thiếu danh sách agents".to_string())?,
        _ => return Err("registry JSON không hợp lệ".to_string()),
    };
    let mut agents = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entry in &entries {
        if agents.len() >= MAX_REGISTRY_AGENTS {
            break;
        }
        let Some(id) = entry.get("id").and_then(Value::as_str).map(str::trim) else {
            continue;
        };
        if id.is_empty() || !seen.insert(id.to_string()) {
            continue;
        }
        let Some(command) = ["command", "package", "binary", "path"]
            .iter()
            .find_map(|key| entry.get(*key).and_then(Value::as_str))
            .map(str::trim)
            .filter(|command| !command.is_empty())
        else {
            continue;
        };
        let install_method = ["install_method", "installMethod", "type", "method"]
            .iter()
            .find_map(|key| entry.get(*key))
            .and_then(registry_install_method)
            .unwrap_or(AcpInstallMethod::Binary);
        let args = entry
            .get("args")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        agents.push(RegistryAgent {
            id: id.to_string(),
            name: entry
                .get("name")
                .and_then(Value::as_str)
                .map_or_else(|| id.to_string(), str::to_string),
            install_method,
            command: command.to_string(),
            args,
            description: entry
                .get("description")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    }
    Ok(agents)
}

#[cfg(test)]
mod tests;
