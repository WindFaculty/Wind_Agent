//! Nghiệp vụ `agents/list` và `acp/*`: danh sách agent CLI, registry ACP,
//! agent ngoài đã gộp và phép thử kết nối. Handler v3 và v4 cùng gọi các hàm này.

use windagent_extension_api::{AcpAgentInfo, AcpAgentsProbeResult, AgentInfo, RegistryAgent};
use windagent_types::ErrorCode;

use super::AcpService;
use crate::base::Base;

/// Kết quả `acp/registry` ở dạng miền.
pub(crate) struct AgentRegistry {
    pub agents: Vec<RegistryAgent>,
    pub fetched_at_ms: Option<u64>,
    pub stale: bool,
}

pub(crate) async fn registry(
    acp: &AcpService,
    force_refresh: bool,
) -> Result<AgentRegistry, ErrorCode> {
    let (agents, fetched_at_ms, stale) = acp.registry(force_refresh).await?;
    Ok(AgentRegistry {
        agents,
        fetched_at_ms,
        stale,
    })
}

/// Shared external-agent detection (same code path as the adapters).
fn detect_agent(command: &str) -> Option<(String, Option<String>)> {
    windagent_agent::external::detect(command)
        .map(|(_, version)| (command.to_string(), Some(version.raw)))
}

pub(crate) async fn cli_agents(base: &Base) -> Vec<AgentInfo> {
    let settings = base.settings_snapshot();
    let enabled = |name: &str| {
        settings
            .external_agents
            .iter()
            .find(|entry| entry.agent == name)
            .map(|entry| entry.enabled)
            .unwrap_or(true)
    };
    let codex = tokio::task::spawn_blocking(|| detect_agent("codex"));
    let claude = tokio::task::spawn_blocking(|| detect_agent("claude"));
    let codex = codex.await.ok().flatten();
    let claude = claude.await.ok().flatten();
    let mut agents = Vec::new();
    if let Some((command, version)) = codex {
        agents.push(AgentInfo {
            name: "codex".to_string(),
            command,
            version,
            enabled: enabled("codex"),
        });
    }
    if let Some((command, version)) = claude {
        agents.push(AgentInfo {
            name: "claude_code".to_string(),
            command,
            version,
            enabled: enabled("claude_code"),
        });
    }
    for config in &settings.acp_agents {
        agents.push(AgentInfo {
            name: config.name.clone(),
            command: config.command.clone(),
            version: None,
            enabled: enabled(&config.name),
        });
    }
    agents
}

pub(crate) async fn external_agents(acp: &AcpService, base: &Base) -> Vec<AcpAgentInfo> {
    // Registry entries join the merge when available (fresh fetch or
    // cache); without either, presets and user configs still list.
    let registry_agents = match acp.registry(false).await {
        Ok((agents, _, _)) => agents,
        Err(_) => acp.cached_registry_agents(),
    };
    acp.merged_agent_infos(&base.settings_snapshot(), &registry_agents)
}

pub(crate) async fn probe(acp: &AcpService, base: &Base, agent_id: &str) -> AcpAgentsProbeResult {
    acp.probe_agent(agent_id, &base.settings_snapshot()).await
}
