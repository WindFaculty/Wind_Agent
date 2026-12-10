import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import type {
  AcpAgentConfig,
  AgentInfo,
  ExternalAgentSetting,
  HostSettings,
  StorageMode,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost, setWorkspaceStorage } from "../../state/runtime";
import { useHostStore } from "../../state/hostStore";
import {
  DEFAULT_HOST_SETTINGS,
  clampCommandTimeout,
  clampMaxSteps,
  useSettingsStore,
} from "../../state/settingsStore";
import { useUiStore, type SettingsSection } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { HooksPanel } from "../extensions/HooksPanel";
import { LspSettingsPanel } from "../extensions/LspSettingsPanel";
import { McpPanel } from "../extensions/McpPanel";
import { MemoryPanel } from "../extensions/MemoryPanel";
import { SkillsPanel } from "../extensions/SkillsPanel";
import { WorkspaceWritePanel } from "../extensions/WorkspaceWritePanel";
import { arrowTabIndex } from "../planning/RadioGroup";
import { ModelSelectors } from "./ModelSelectors";

const SETTINGS_SECTIONS: SettingsSection[] = [
  "general",
  "skills",
  "mcp",
  "hooks",
  "memory",
  "lsp",
];

function blankAgent(): AcpAgentConfig {
  return { name: "", command: "", args: [] };
}

function mergeAgentSettings(
  current: ExternalAgentSetting[],
  agents: AgentInfo[],
): ExternalAgentSetting[] {
  return agents.map((agent) => {
    const existing = current.find((entry) => entry.agent === agent.name);
    return { agent: agent.name, enabled: existing?.enabled ?? agent.enabled };
  });
}

/**
 * Builds the settings/update payload for the General section.
 * settings/update replaces every field, so start from the host's current
 * settings and overlay only the fields this section owns; everything other
 * panels own (mcp_servers, skills, hooks, lsp, auto_model, routing, …) is
 * preserved even when `draft` predates their saves.
 */
export function buildGeneralSettingsUpdate(
  current: HostSettings,
  draft: HostSettings,
  agents: AgentInfo[],
  uiLayout: string,
): HostSettings {
  return {
    ...current,
    max_steps: clampMaxSteps(draft.max_steps),
    command_timeout_s: clampCommandTimeout(draft.command_timeout_s),
    worktree_check_command: draft.worktree_check_command,
    ui_layout: uiLayout,
    external_agents: mergeAgentSettings(draft.external_agents, agents),
    acp_agents: draft.acp_agents
      .map((entry) => ({
        name: entry.name.trim(),
        command: entry.command.trim(),
        args: entry.args.map((arg) => arg.trim()).filter((arg) => arg.length > 0),
      }))
      .filter((entry) => entry.name.length > 0 && entry.command.length > 0),
  };
}

export function SettingsView({ workspaceId }: { workspaceId?: string }) {
  const version = useHostStore((state) => state.version);
  const profile = useHostStore((state) => state.profile);
  const mode = useHostStore((state) => state.mode);
  const settings = useSettingsStore((state) => state.settings);
  const saving = useSettingsStore((state) => state.saving);
  const error = useSettingsStore((state) => state.error);
  const load = useSettingsStore((state) => state.load);
  const save = useSettingsStore((state) => state.save);
  const theme = useUiStore((state) => state.theme);
  const density = useUiStore((state) => state.density);
  const section = useUiStore((state) => state.settingsSection);
  const setSection = useUiStore((state) => state.setSettingsSection);
  const storageMode = useWorkspaceStore((state) =>
    workspaceId ? state.workspaces[workspaceId]?.storageMode : undefined,
  );
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [agentsLoading, setAgentsLoading] = useState(true);
  const [agentsError, setAgentsError] = useState<string | null>(null);
  const [draft, setDraft] = useState<HostSettings>(settings);
  const [saved, setSaved] = useState(false);
  const [fieldError, setFieldError] = useState<string | null>(null);
  const [storageBusy, setStorageBusy] = useState(false);
  const [storageMessage, setStorageMessage] = useState<string | null>(null);
  const sectionRefs = useRef<Array<HTMLButtonElement | null>>([]);

  useEffect(() => {
    try {
      void load(activeHost());
    } catch {
      // Host is not ready; the runtime loads settings at startup.
    }
  }, [load]);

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

  useEffect(() => {
    if (agents.length === 0) return;
    setDraft((current) => ({
      ...current,
      external_agents: mergeAgentSettings(current.external_agents, agents),
    }));
  }, [agents]);

  function patch(next: Partial<HostSettings>) {
    setDraft((current) => ({ ...current, ...next }));
    setSaved(false);
    setFieldError(null);
  }

  function setAgentEnabled(agent: AgentInfo, enabled: boolean) {
    setDraft((current) => {
      const entries = mergeAgentSettings(current.external_agents, agents);
      const updated = entries.some((entry) => entry.agent === agent.name)
        ? entries.map((entry) => (entry.agent === agent.name ? { ...entry, enabled } : entry))
        : [...entries, { agent: agent.name, enabled }];
      return { ...current, external_agents: updated };
    });
    setSaved(false);
  }

  function setAcpAgent(index: number, next: Partial<AcpAgentConfig>) {
    setDraft((current) => ({
      ...current,
      acp_agents: current.acp_agents.map((entry, entryIndex) =>
        entryIndex === index ? { ...entry, ...next } : entry,
      ),
    }));
    setSaved(false);
  }

  function removeAcpAgent(index: number) {
    setDraft((current) => ({
      ...current,
      acp_agents: current.acp_agents.filter((_, entryIndex) => entryIndex !== index),
    }));
    setSaved(false);
  }

  async function changeStorage(mode: StorageMode) {
    if (!workspaceId) return;
    setStorageBusy(true);
    setStorageMessage(null);
    try {
      await setWorkspaceStorage(workspaceId, mode);
      setStorageMessage(vi.history.storageChanged);
    } catch {
      setStorageMessage(vi.history.storageFailed);
    } finally {
      setStorageBusy(false);
    }
  }

  async function submit() {
    if (draft.max_steps <= 0) {
      setFieldError(vi.settings.invalidMaxSteps);
      return;
    }
    if (draft.command_timeout_s < 1 || draft.command_timeout_s > 1800) {
      setFieldError(vi.settings.invalidTimeout);
      return;
    }
    // settings/update replaces every field: reload the host's current
    // settings first (as AppShell.saveLayout does) and overlay only the
    // fields this section owns, so panels that saved through their own RPCs
    // (skills, MCP, hooks, LSP, auto-model…) are not reverted by `draft`.
    try {
      await load(activeHost(), true);
    } catch {
      // Keep the cached copy; load() records the error itself.
    }
    const current = useSettingsStore.getState().settings;
    const next = buildGeneralSettingsUpdate(
      current,
      draft,
      agents,
      useUiStore.getState().serialize(),
    );
    try {
      await save(activeHost(), next);
      if (useSettingsStore.getState().error === undefined) {
        setDraft(useSettingsStore.getState().settings);
        setSaved(true);
      }
    } catch {
      setFieldError(vi.settings.saveFailed);
    }
  }

  const profileLabel =
    profile === "production" ? vi.settings.profileProduction : vi.settings.profileDev;

  function handleSectionKeyDown(event: KeyboardEvent<HTMLButtonElement>, index: number) {
    const nextIndex = arrowTabIndex(event.key, index, SETTINGS_SECTIONS.length);
    if (nextIndex === null) return;
    event.preventDefault();
    const nextSection = SETTINGS_SECTIONS[nextIndex];
    if (nextSection) setSection(nextSection);
    sectionRefs.current[nextIndex]?.focus();
  }

  return (
    <section className="page settings-view" aria-label={vi.settings.ariaLabel} data-testid="settings-view">
      <header className="page-header">
        <div>
          <h1>{vi.settings.title}</h1>
          <p className="muted">{vi.settings.hostOwned}</p>
        </div>
        <div className="segmented" role="tablist" aria-label={vi.settings.sectionNavLabel}>
          {SETTINGS_SECTIONS.map((candidate, index) => (
            <button
              key={candidate}
              ref={(element) => {
                sectionRefs.current[index] = element;
              }}
              type="button"
              role="tab"
              aria-selected={section === candidate}
              data-testid={`settings-section-${candidate}`}
              className={`ghost small${section === candidate ? " is-active" : ""}`}
              onClick={() => setSection(candidate)}
              onKeyDown={(event) => handleSectionKeyDown(event, index)}
            >
              {vi.settings.sections[candidate]}
            </button>
          ))}
        </div>
        {section === "general" ? (
          <button
            type="button"
            className="ghost small"
            onClick={() => {
              setDraft({ ...DEFAULT_HOST_SETTINGS });
              setSaved(false);
            }}
          >
            {vi.settings.reset}
          </button>
        ) : null}
      </header>

      {error ? <p className="error-text">{error}</p> : null}

      {section === "skills" ? (
        <SkillsPanel workspaceId={workspaceId} />
      ) : section === "mcp" ? (
        <McpPanel />
      ) : section === "hooks" ? (
        <HooksPanel workspaceId={workspaceId} />
      ) : section === "memory" ? (
        <MemoryPanel key={workspaceId} workspaceId={workspaceId} />
      ) : section === "lsp" ? (
        <LspSettingsPanel workspaceId={workspaceId} />
      ) : (
        <>

      <section className="panel">
        <h2>{vi.settings.profile}</h2>
        <dl className="settings-grid">
          <dt>{vi.settings.version}</dt>
          <dd>{version ?? vi.common.unknownError}</dd>
          <dt>{vi.settings.profile}</dt>
          <dd>{profileLabel}</dd>
          <dt>{vi.settings.mode}</dt>
          <dd>{mode === "mock" ? vi.settings.modeMock : vi.settings.modeTauri}</dd>
        </dl>
      </section>

      <section className="panel">
        <h2>{vi.appearance.title}</h2>
        <div className="settings-fields">
          <label>
            <span>{vi.appearance.theme}</span>
            <select
              value={theme}
              onChange={(event) =>
                useUiStore
                  .getState()
                  .setTheme(event.target.value as "system" | "dark" | "light")
              }
            >
              <option value="system">{vi.appearance.themeSystem}</option>
              <option value="dark">{vi.appearance.themeDark}</option>
              <option value="light">{vi.appearance.themeLight}</option>
            </select>
            <span className="muted">{vi.appearance.themeHint}</span>
          </label>
          <label>
            <span>{vi.appearance.density}</span>
            <select
              value={density}
              onChange={(event) =>
                useUiStore
                  .getState()
                  .setDensity(event.target.value as "compact" | "comfortable")
              }
            >
              <option value="compact">{vi.appearance.densityCompact}</option>
              <option value="comfortable">{vi.appearance.densityComfortable}</option>
            </select>
          </label>
        </div>
      </section>

      {workspaceId ? (
        <>
          <section className="panel">
            <h2>{vi.history.storage}</h2>
            <label className="storage-field">
              <span>{vi.history.storage}</span>
              <select
                value={storageMode ?? "app_data"}
                onChange={(event) => void changeStorage(event.target.value as StorageMode)}
                disabled={storageBusy}
              >
                <option value="app_data">{vi.history.storageAppData}</option>
                <option value="workspace">{vi.history.storageWorkspace}</option>
              </select>
            </label>
            {storageMessage ? <p className="muted">{storageMessage}</p> : null}
          </section>
          <WorkspaceWritePanel key={workspaceId} workspaceId={workspaceId} />
        </>
      ) : null}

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
              value={draft.max_steps}
              onChange={(event) => patch({ max_steps: Number(event.target.value) })}
            />
          </label>
          <label>
            <span>{vi.settings.commandTimeout}</span>
            <input
              type="number"
              min={1}
              max={1800}
              value={draft.command_timeout_s}
              onChange={(event) => patch({ command_timeout_s: Number(event.target.value) })}
            />
          </label>
          <label>
            <span>{vi.settings.worktreeCheck}</span>
            <input
              value={draft.worktree_check_command ?? ""}
              placeholder={vi.settings.worktreeCheckPlaceholder}
              onChange={(event) =>
                patch({
                  worktree_check_command:
                    event.target.value.length === 0 ? undefined : event.target.value,
                })
              }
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
        <div className="settings-save-row">
          <button type="button" className="primary" onClick={() => void submit()} disabled={saving}>
            {saving ? vi.settings.saving : vi.editor.save}
          </button>
          {saved ? <p className="muted">{vi.settings.saved}</p> : null}
        </div>
      </section>

      <section className="panel">
        <h2>{vi.settings.externalAgents}</h2>
        {agentsError ? <p className="error-text">{agentsError}</p> : null}
        {agentsLoading ? <p className="muted">{vi.common.loading}</p> : null}
        {!agentsLoading && agents.length === 0 ? (
          <p className="muted">{vi.settings.externalAgentsEmpty}</p>
        ) : (
          <ul className="agent-list">
            {agents.map((agent) => {
              const entry = draft.external_agents.find((setting) => setting.agent === agent.name);
              const enabled = entry?.enabled ?? agent.enabled;
              return (
                <li key={`${agent.name}-${agent.command}`}>
                  <span className="agent-toggle">
                    <input
                      type="checkbox"
                      checked={enabled}
                      aria-label={`${vi.settings.enabled} ${agent.name}`}
                      onChange={(event) => setAgentEnabled(agent, event.target.checked)}
                    />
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
                </li>
              );
            })}
          </ul>
        )}
      </section>

      <section className="panel">
        <h2>{vi.settings.acpAgents}</h2>
        {draft.acp_agents.length === 0 ? (
          <p className="muted">{vi.settings.acpAgentsEmpty}</p>
        ) : (
          <ul className="acp-list">
            {draft.acp_agents.map((agent, index) => (
              <li key={index} className="acp-row">
                <input
                  value={agent.name}
                  aria-label={vi.settings.acpName}
                  placeholder={vi.settings.acpName}
                  onChange={(event) => setAcpAgent(index, { name: event.target.value })}
                />
                <input
                  value={agent.command}
                  aria-label={vi.settings.acpCommand}
                  placeholder={vi.settings.acpCommand}
                  onChange={(event) => setAcpAgent(index, { command: event.target.value })}
                />
                <input
                  value={agent.args.join(" ")}
                  aria-label={vi.settings.acpArgs}
                  placeholder={vi.settings.acpArgsHint}
                  onChange={(event) =>
                    setAcpAgent(index, {
                      args: event.target.value.split(/\s+/).filter((arg) => arg.length > 0),
                    })
                  }
                />
                <button
                  type="button"
                  className="ghost small danger"
                  onClick={() => removeAcpAgent(index)}
                >
                  {vi.settings.removeAcpAgent}
                </button>
              </li>
            ))}
          </ul>
        )}
        <button
          type="button"
          className="ghost small"
          onClick={() =>
            setDraft((current) => ({ ...current, acp_agents: [...current.acp_agents, blankAgent()] }))
          }
        >
          {vi.settings.addAcpAgent}
        </button>
      </section>
        </>
      )}
    </section>
  );
}
