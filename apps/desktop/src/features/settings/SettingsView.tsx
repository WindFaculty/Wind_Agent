import { useEffect, useState } from "react";
import type { AgentInfo } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost } from "../../state/runtime";
import { useHostStore } from "../../state/hostStore";
import { useSettingsStore } from "../../state/settingsStore";
import { ModelSelectors } from "./ModelSelectors";

export function SettingsView() {
  const version = useHostStore((state) => state.version);
  const mode = useHostStore((state) => state.mode);
  const settings = useSettingsStore();
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [agentsLoading, setAgentsLoading] = useState(true);
  const [agentsError, setAgentsError] = useState<string | null>(null);
  const [saved, setSaved] = useState(false);
  const [fieldError, setFieldError] = useState<string | null>(null);

  useEffect(() => {
    let live = true;
    setAgentsLoading(true);
    setAgentsError(null);
    try {
      void activeHost()
        .call("agents/list", {})
        .then((result) => {
          if (!live) return;
          setAgents(result);
          setAgentsLoading(false);
        })
        .catch(() => {
          if (!live) return;
          setAgentsError(vi.settings.agentLoadFailed);
          setAgentsLoading(false);
        });
    } catch {
      setAgentsError(vi.settings.agentLoadFailed);
      setAgentsLoading(false);
    }
    return () => {
      live = false;
    };
  }, []);

  function changeNumber(kind: "maxSteps" | "commandTimeoutSeconds", value: string) {
    const parsed = Number(value);
    setSaved(false);
    if (!Number.isFinite(parsed) || parsed <= 0) {
      setFieldError(
        kind === "maxSteps" ? vi.settings.invalidMaxSteps : vi.settings.invalidTimeout,
      );
      return;
    }
    if (kind === "commandTimeoutSeconds" && parsed > 1800) {
      setFieldError(vi.settings.invalidTimeout);
      return;
    }
    setFieldError(null);
    settings.update({ [kind]: parsed });
    setSaved(true);
  }

  return (
    <section className="page settings-view" aria-label={vi.settings.ariaLabel}>
      <header className="page-header">
        <div>
          <h1>{vi.settings.title}</h1>
          <p className="muted">{vi.settings.localOnly}</p>
        </div>
        <button
          type="button"
          className="ghost small"
          onClick={() => {
            settings.reset();
            setSaved(true);
          }}
        >
          {vi.settings.reset}
        </button>
      </header>

      <section className="panel">
        <h2>{vi.settings.profile}</h2>
        <dl className="settings-grid">
          <dt>{vi.settings.version}</dt>
          <dd>{version ?? vi.common.unknownError}</dd>
          <dt>{vi.settings.mode}</dt>
          <dd>{mode === "mock" ? vi.settings.modeMock : vi.settings.modeTauri}</dd>
        </dl>
        <p className="muted hint">{vi.settings.profileGap}</p>
      </section>

      <section className="panel">
        <h2>{vi.settings.defaultModel}</h2>
        <ModelSelectors />
      </section>

      <section className="panel">
        <h2>{vi.settings.title}</h2>
        <div className="settings-fields">
          <label>
            <span>{vi.settings.maxSteps}</span>
            <input
              type="number"
              min={1}
              value={settings.maxSteps}
              onChange={(event) => changeNumber("maxSteps", event.target.value)}
            />
          </label>
          <label>
            <span>{vi.settings.commandTimeout}</span>
            <input
              type="number"
              min={1}
              max={1800}
              value={settings.commandTimeoutSeconds}
              onChange={(event) => changeNumber("commandTimeoutSeconds", event.target.value)}
            />
          </label>
          <label>
            <span>{vi.settings.worktreeCheck}</span>
            <input
              value={settings.worktreeCheckCommand}
              placeholder={vi.settings.worktreeCheckPlaceholder}
              onChange={(event) => {
                settings.update({ worktreeCheckCommand: event.target.value });
                setSaved(true);
              }}
            />
          </label>
          <label>
            <span>{vi.settings.language}</span>
            <select value="vi" disabled>
              <option value="vi">{vi.settings.languageVi}</option>
            </select>
            <span className="muted">{vi.settings.languageDisabled}</span>
          </label>
        </div>
        {fieldError ? <p className="error-text">{fieldError}</p> : null}
        {saved ? <p className="muted">{vi.settings.saved}</p> : null}
      </section>

      <section className="panel">
        <h2>{vi.settings.externalAgents}</h2>
        {agentsError ? <p className="error-text">{agentsError}</p> : null}
        {agentsLoading ? <p className="muted">{vi.common.loading}</p> : null}
        {!agentsLoading && agents.length === 0 ? (
          <p className="muted">{vi.settings.externalAgentsEmpty}</p>
        ) : (
          <ul className="agent-list">
            {agents.map((agent) => (
              <li key={`${agent.name}-${agent.command}`}>
                <span className="agent-toggle">
                  <input type="checkbox" checked disabled aria-label={agent.name} />
                </span>
                <span className="agent-main">
                  <strong>{agent.name}</strong>
                  <code>{agent.command}</code>
                </span>
                <span className="muted">
                  {agent.version
                    ? vi.settings.agentVersion(agent.version)
                    : vi.settings.agentUnknownVersion}
                </span>
                <span className="muted hint">{vi.settings.agentReadOnly}</span>
              </li>
            ))}
          </ul>
        )}
      </section>
    </section>
  );
}
