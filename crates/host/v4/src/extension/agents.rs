//! `agent.*`: command-line agents on the host and external ACP agents.

use windagent_api_v4::error::{ApiError, ErrorCode};
use windagent_api_v4::ns::extension::{
    Agent, AgentExternalList, AgentExternalListResult, AgentExternalProbe,
    AgentExternalProbeParams, AgentExternalProbeResult, AgentList, AgentListResult,
    AgentRegistryEntry, AgentRegistryList, AgentRegistryListParams, AgentRegistryListResult,
    ExtensionEvent, ExtensionTopic, ExternalAgent,
};
use windagent_rpc::Router;

use super::super::{Bridge, Result, convert};
use super::publish;
use windagent_host_base::acp::ops;

pub(super) fn register(router: &mut Router<Bridge>) {
    router.handle::<AgentList, _, _>(|b, _| async move { list(&b).await });
    router.handle::<AgentRegistryList, _, _>(|b, p| async move { registry_list(&b, p).await });
    router.handle::<AgentExternalList, _, _>(|b, _| async move { external_list(&b).await });
    router.handle::<AgentExternalProbe, _, _>(|b, p| async move { external_probe(&b, p).await });
}

fn external_agent(agent: windagent_extension_api::AcpAgentInfo) -> ExternalAgent {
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
    let listed = ops::cli_agents(bridge.state.models().base().as_ref()).await;
    let items: Vec<Agent> = listed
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
    let result = ops::registry(
        bridge.state.acp.as_ref(),
        params.force_refresh.unwrap_or(false),
    )
    .await
    .map_err(super::super::error::from_code)?;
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
        fetched_at_ms: result
            .fetched_at_ms
            .map(|ms| convert::num(windagent_types::SafeU64::new(ms))),
        stale: result.stale,
    })
}

async fn external_list(bridge: &Bridge) -> Result<AgentExternalListResult> {
    let watermark = bridge.hub.watermark::<ExtensionTopic>(None);
    let listed = ops::external_agents(
        bridge.state.acp.as_ref(),
        bridge.state.models().base().as_ref(),
    )
    .await;
    Ok(AgentExternalListResult {
        items: listed.into_iter().map(external_agent).collect(),
        watermark,
    })
}

async fn external_probe(
    bridge: &Bridge,
    params: AgentExternalProbeParams,
) -> Result<AgentExternalProbeResult> {
    let state = &bridge.state;
    let base = state.models().base();
    let probe = ops::probe(state.acp.as_ref(), base.as_ref(), &params.agent_id).await;
    let listed = ops::external_agents(state.acp.as_ref(), base.as_ref()).await;
    let Some(found) = listed.into_iter().find(|agent| agent.id == params.agent_id) else {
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
