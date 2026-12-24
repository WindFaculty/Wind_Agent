//! `agent.*`: command-line agents on the host and external ACP agents.

use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::extension::{
    Agent, AgentExternalList, AgentExternalListResult, AgentExternalProbe,
    AgentExternalProbeParams, AgentExternalProbeResult, AgentList, AgentListResult,
    AgentRegistryEntry, AgentRegistryList, AgentRegistryListParams, AgentRegistryListResult,
    ExtensionEvent, ExtensionTopic, ExternalAgent,
};
use windagent_protocol::v3;
use windagent_rpc::Router;

use super::super::{Bridge, Result, convert};
use super::publish;

pub(super) fn register(router: &mut Router<Bridge>) {
    router.handle::<AgentList, _, _>(|b, _| async move { list(&b).await });
    router.handle::<AgentRegistryList, _, _>(|b, p| async move { registry_list(&b, p).await });
    router.handle::<AgentExternalList, _, _>(|b, _| async move { external_list(&b).await });
    router.handle::<AgentExternalProbe, _, _>(|b, p| async move { external_probe(&b, p).await });
}

fn external_agent(agent: v3::AcpAgentInfo) -> ExternalAgent {
    ExternalAgent {
        agent_id: agent.id,
        name: agent.name,
        source: convert::agent_source(agent.source),
        command: agent.command,
        resolved_command: agent.resolved_command,
        enabled: agent.enabled,
        probed: agent.probed,
    }
}

async fn list(bridge: &Bridge) -> Result<AgentListResult> {
    let _sending = bridge.extensions.sending.lock().await;
    let listed: v3::AgentsListResult = bridge.v3("agents/list", &v3::AgentsListParams {}).await?;
    let items: Vec<Agent> = listed
        .0
        .into_iter()
        .map(|agent| Agent {
            name: agent.name,
            command: agent.command,
            version: agent.version,
            enabled: agent.enabled,
        })
        .collect();
    {
        let mut snapshot = bridge.extensions.agents();
        match snapshot.as_ref() {
            None => *snapshot = Some(items.clone()),
            Some(previous) => {
                for agent in &items {
                    let old = previous.iter().find(|old| old.name == agent.name);
                    if old != Some(agent) {
                        publish(bridge, &ExtensionEvent::AgentUpdated(agent.clone()));
                    }
                }
                *snapshot = Some(items.clone());
            }
        }
    }
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    Ok(AgentListResult { items, watermark })
}

async fn registry_list(
    bridge: &Bridge,
    params: AgentRegistryListParams,
) -> Result<AgentRegistryListResult> {
    let request = v3::AcpRegistryParams {
        force_refresh: params.force_refresh,
    };
    let result: v3::AcpRegistryResult = bridge.v3("acp/registry", &request).await?;
    Ok(AgentRegistryListResult {
        items: result
            .agents
            .into_iter()
            .map(|agent| AgentRegistryEntry {
                agent_id: agent.id,
                name: agent.name,
                install_method: convert::agent_install_method(agent.install_method),
                command: agent.command,
                args: agent.args,
                description: agent.description,
            })
            .collect(),
        fetched_at_ms: result.fetched_at_ms.map(convert::num),
        stale: result.stale,
    })
}

async fn external_list(bridge: &Bridge) -> Result<AgentExternalListResult> {
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    let listed: v3::AcpAgentsListResult = bridge
        .v3("acp/agents/list", &v3::AcpAgentsListParams {})
        .await?;
    Ok(AgentExternalListResult {
        items: listed.agents.into_iter().map(external_agent).collect(),
        watermark,
    })
}

async fn external_probe(
    bridge: &Bridge,
    params: AgentExternalProbeParams,
) -> Result<AgentExternalProbeResult> {
    let request = v3::AcpAgentsProbeParams {
        agent_id: params.agent_id.clone(),
    };
    let probe: v3::AcpAgentsProbeResult = bridge.v3("acp/agents/probe", &request).await?;
    let listed: v3::AcpAgentsListResult = bridge
        .v3("acp/agents/list", &v3::AcpAgentsListParams {})
        .await?;
    let Some(found) = listed
        .agents
        .into_iter()
        .find(|agent| agent.id == params.agent_id)
    else {
        if !probe.reachable {
            return Err(ApiError::new(
                ErrorCode::NotFound,
                "Không tìm thấy agent ngoài này.",
            ));
        }
        return Err(super::super::error::internal(
            "probed agent missing from the list",
        ));
    };
    let agent = external_agent(found);
    publish(bridge, &ExtensionEvent::AgentExternalUpdated(agent.clone()));
    Ok(AgentExternalProbeResult {
        agent,
        reachable: probe.reachable,
        protocol_version: probe
            .protocol_version
            .map(|value| u32::try_from(value.get()).unwrap_or(u32::MAX)),
        capabilities: probe.capabilities,
        error: probe.error,
    })
}
