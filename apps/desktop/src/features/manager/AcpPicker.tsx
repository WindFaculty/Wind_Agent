import { useEffect, useId, useRef, useState } from "react";
import type { AcpAgentInfo, AcpAgentsProbeResult, AcpDeclarationPin } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { activateOnEnter } from "../planning/RadioGroup";
import { LoadState, managerTime, noParams, useManagerQuery } from "./managerQuery";

const strings = vi.manager;
const refreshRegistry = { force_refresh: true };

export function AcpChoice({ agent, selected, result, pin, probing, onToggle, onProbe }: {
  agent: AcpAgentInfo;
  selected: boolean;
  result?: AcpAgentsProbeResult;
  pin?: AcpDeclarationPin;
  probing: boolean;
  onToggle: (enabled: boolean) => void;
  onProbe: () => void;
}) {
  const reasonId = useId();
  const unavailable = result?.reachable === false;
  // The list only exposes the resolved path. The host compares the full launch identity.
  const pathChanged = pin && agent.resolved_command !== undefined && pin.resolved_command !== agent.resolved_command;
  const eligible = agent.probed && agent.enabled && !unavailable && !result?.error && !pathChanged;
  const reason = unavailable
    ? strings.acpUnavailable
    : result?.error ? strings.acpDisabled
      : !agent.probed ? strings.acpUnprobed : !agent.enabled ? strings.acpDisabled : strings.acpProbed;
  return (
    <li>
      <label>
        <input type="checkbox" checked={selected} disabled={!eligible}
          aria-describedby={reasonId} onKeyDown={activateOnEnter}
          onChange={(event) => onToggle(event.currentTarget.checked)} />
        {agent.name}
      </label>
      <span className="muted"> · {strings.acpSources[agent.source]}</span>
      <div><code>{agent.resolved_command ?? agent.command}</code></div>
      <p id={reasonId} role="status">
        {reason}{result?.error ? ` · ${result.error}` : null}
        {pin ? ` · ${pathChanged ? strings.acpPinChanged : strings.acpPinRecorded}` : null}
      </p>
      {pathChanged ? <p>{strings.acpPinnedCommand} <code>{pin.resolved_command}</code></p> : null}
      <div className="manager-actions">
        <button type="button" className="small" aria-label={strings.probeLabel(agent.name)}
          disabled={probing} onClick={onProbe}>{strings.acpProbe}</button>
        {selected && !eligible ? (
          <button type="button" className="small" onClick={() => onToggle(false)}>{vi.manager.removeChoice(agent.name)}</button>
        ) : null}
      </div>
    </li>
  );
}

export function AcpPicker({ host, selected, onChange, error }: {
  host: HostClient;
  selected: string[];
  onChange: (selected: string[]) => void;
  error?: string;
}) {
  const errorId = useId();
  const [registryParams, setRegistryParams] = useState<{ force_refresh?: boolean }>(noParams);
  const [agentRevision, setAgentRevision] = useState(0);
  const agents = useManagerQuery(host, "acp/agents/list", noParams, agentRevision);
  const settings = useManagerQuery(host, "settings/get", noParams, agentRevision);
  const configs = settings.data?.settings.acp_agents;
  const registry = useManagerQuery(host, "acp/registry", registryParams);
  const [results, setResults] = useState<Record<string, AcpAgentsProbeResult>>({});
  const pending = useRef(new Set<string>());
  const [probing, setProbing] = useState<string[]>([]);
  const registryData = registry.data;
  useEffect(() => {
    if (registryData) setAgentRevision((value) => value + 1);
  }, [registryData]);

  async function probe(id: string) {
    if (pending.current.has(id)) return;
    pending.current.add(id);
    setProbing([...pending.current]);
    try {
      const result = await host.call("acp/agents/probe", { agent_id: id });
      setResults((current) => ({ ...current, [id]: result }));
    } catch {
      setResults((current) => ({ ...current, [id]: { agent_id: id, reachable: false, capabilities: [] } }));
    } finally {
      pending.current.delete(id);
      setProbing([...pending.current]);
      setAgentRevision((value) => value + 1);
    }
  }

  return (
    <fieldset aria-label={strings.acp} aria-describedby={error ? errorId : undefined}>
      <legend>{strings.acp}</legend>
      <p className="muted">{strings.acpHint}</p>
      {error ? <p id={errorId} role="alert" className="error-text">{error}</p> : null}
      {settings.error ? <LoadState label={strings.acpPins} error={settings.error} reload={settings.reload} /> : null}
      <div className="manager-actions" aria-label={strings.registry} role="group">
        <button type="button" className="small" onClick={() => {
          if (registryParams === refreshRegistry) registry.reload();
          else setRegistryParams(refreshRegistry);
        }}>{strings.refreshRegistry}</button>
        {registry.data ? <span role="status">
          {strings.registryCount(registry.data.agents.length)}
          {registry.data.stale ? ` · ${strings.cachedRegistry}` : null}
          {registry.data.stale && registry.data.fetched_at_ms !== undefined
            ? ` · ${managerTime(registry.data.fetched_at_ms)}` : null}
        </span> : (
          <LoadState label={strings.registry} error={registry.error} reload={registry.reload}
            message={registry.error === "registry_unavailable" ? strings.registryUnavailable : undefined} />
        )}
      </div>
      {agents.data ? (
        <ul className="manager-list">
          {agents.data.agents.map((agent) => (
            <AcpChoice key={agent.id} agent={agent} selected={selected.includes(agent.id)}
              result={results[agent.id]} probing={probing.includes(agent.id)}
              pin={configs?.find((config) => (config.id?.trim() ? config.id : config.name) === agent.id)?.declaration_pin}
              onProbe={() => void probe(agent.id)}
              onToggle={(checked) => onChange(checked ? [...selected, agent.id] : selected.filter((id) => id !== agent.id))} />
          ))}
          {selected.filter((id) => !agents.data?.agents.some((agent) => agent.id === id)).map((id) => (
            <li key={id}>
              <span>{strings.acpNotProbed(id)}</span>
              <button type="button" className="small" onClick={() => onChange(selected.filter((candidate) => candidate !== id))}>
                {strings.removeChoice(id)}
              </button>
            </li>
          ))}
          {agents.data.agents.length === 0 && selected.length === 0 ? <li>{strings.acpEmpty}</li> : null}
        </ul>
      ) : <LoadState label={strings.acp} error={agents.error} reload={agents.reload} />}
    </fieldset>
  );
}
