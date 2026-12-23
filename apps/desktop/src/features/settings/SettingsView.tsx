import { useEffect, useRef, useState, type KeyboardEvent } from "react";
import type {
  AcpAgentConfig,
  AgentInfo,
  ExternalAgentSetting,
  HostSettings,
  HostPermissionMode,
  SafetyBackend,
  SafetyJudgeSettings,
  SessionExecution,
  StorageMode,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import { activeHost, setWorkspaceStorage } from "../../state/runtime";
import { useDisabledKeys, useEnabledModels } from "../../state/catalogStore";
import { useHostStore } from "../../state/hostStore";
import {
  DEFAULT_HOST_SETTINGS,
  clampCommandTimeout,
  clampMaxSteps,
  useSettingsStore,
} from "../../state/settingsStore";
import { useUiStore, type SettingsSection } from "../../state/uiStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { Select } from "../../ui/Select";
import { HooksPanel } from "../extensions/HooksPanel";
import { LspSettingsPanel } from "../extensions/LspSettingsPanel";
import { CodeGraphSettingsPanel } from "../codegraph/CodeGraphSettingsPanel";
import { McpPanel } from "../extensions/McpPanel";
import { EmployeeDocsPanel } from "../company/EmployeeDocsPanel";
import { MemoryPanel } from "../extensions/MemoryPanel";
import { SkillsPanel } from "../extensions/SkillsPanel";
import { WorkspaceWritePanel } from "../extensions/WorkspaceWritePanel";
import { arrowTabIndex } from "../planning/RadioGroup";
import { ModelSelectors, modelKey, parseModelKey } from "./ModelSelectors";
import { BackgroundSettingsPanel } from "../manager/BackgroundSettingsPanel";
import { GitAiSettingsPanel } from "../review/GitAiSettingsPanel";
import { TriggerPanel } from "../triggers/TriggerPanel";

const SETTINGS_SECTIONS: SettingsSection[] = [
  "general",
  "git",
  "background",
  "triggers",
  "skills",
  "mcp",
  "hooks",
  "memory",
  "company",
  "lsp",
];

function blankAgent(): AcpAgentConfig {
  return { name: "", command: "", args: [] };
}

interface AcpDraftRow {
  original?: AcpAgentConfig;
  entry: AcpAgentConfig;
}

interface AcpDraft {
  original: AcpAgentConfig[];
  rows: AcpDraftRow[];
}

const safetyDefaults = {
  enabled: true,
  backend: "local" as const,
  model: "nimble:9b-q4_K_M",
  block_threshold: "0.05",
  deadline_ms: 1500,
  api_deadline_ms: 8000,
};

type GeneralDraft = Partial<Pick<HostSettings, "default_execution" | "host_permission_mode" | "safety_judge" | "max_steps" | "command_timeout_s" | "worktree_check_command">> & {
  external_agents?: ExternalAgentSetting[];
  acp_agents?: AcpDraft;
};

function mergeAcpDraft(current: AcpAgentConfig[], draft: AcpDraft): AcpAgentConfig[] {
  const editsByOriginal = new Map(draft.rows.map(({ original, entry }) => [original, entry]));
  const existing = current.flatMap((loaded) => {
    const original = (loaded.id ? draft.original.find((entry) => entry.id === loaded.id) : undefined)
      ?? draft.original.find((entry) => !entry.id && entry.name === loaded.name);
    if (!original) return [loaded];
    const entry = editsByOriginal.get(original);
    if (!entry) return [];
    if (entry === original) return [loaded];
    const next = {
      ...loaded,
      name: entry.name === original.name ? loaded.name : entry.name.trim(),
      command: entry.command === original.command ? loaded.command : entry.command.trim(),
      args: entry.args === original.args ? loaded.args : entry.args.map((arg) => arg.trim()).filter(Boolean),
    };
    return next.name && next.command ? [next] : [];
  });
  const added = draft.rows.filter((row) => !row.original).map(({ entry }) => ({
    ...entry,
    name: entry.name.trim(),
    command: entry.command.trim(),
    args: entry.args.map((arg) => arg.trim()).filter(Boolean),
  })).filter((entry) => entry.name && entry.command);
  return [...existing, ...added];
}

export function buildGeneralSettingsUpdate(
  current: HostSettings,
  draft: GeneralDraft,
  uiLayout: string,
): HostSettings {
  const { external_agents, acp_agents, ...fields } = draft;
  const external = external_agents ? [
    ...current.external_agents.map((entry) => ({
      ...entry, ...external_agents.find((update) => update.agent === entry.agent),
    })),
    ...external_agents.filter((update) => !current.external_agents.some((entry) => entry.agent === update.agent)),
  ] : current.external_agents;
  return {
    ...current,
    ...fields,
    ...(draft.safety_judge && { safety_judge: { ...current.safety_judge, ...draft.safety_judge } }),
    max_steps: draft.max_steps === undefined ? current.max_steps : clampMaxSteps(draft.max_steps),
    command_timeout_s: draft.command_timeout_s === undefined
      ? current.command_timeout_s : clampCommandTimeout(draft.command_timeout_s),
    ui_layout: uiLayout,
    external_agents: external,
    acp_agents: acp_agents ? mergeAcpDraft(current.acp_agents, acp_agents) : current.acp_agents,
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
  const [draft, setDraft] = useState<GeneralDraft>({});
  const models = useEnabledModels();
  const disabled = useDisabledKeys();
  const judge = { ...safetyDefaults, ...settings.safety_judge, ...draft.safety_judge };
  const judgeBackend: SafetyBackend = judge.backend ?? "local";
  const defaultExecution: SessionExecution = draft.default_execution ?? settings.default_execution ?? "vm";
  const permissionMode = draft.host_permission_mode ?? settings.host_permission_mode ?? "auto";
  const maxSteps = draft.max_steps ?? settings.max_steps;
  const commandTimeout = draft.command_timeout_s ?? settings.command_timeout_s;
  const worktreeCommand = "worktree_check_command" in draft ? draft.worktree_check_command : settings.worktree_check_command;
  const acp = draft.acp_agents ?? {
    original: settings.acp_agents,
    rows: settings.acp_agents.map((entry) => ({ original: entry, entry })),
  };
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

  function patch(next: GeneralDraft) {
    setDraft((current) => ({ ...current, ...next }));
    setSaved(false);
    setFieldError(null);
  }

  function patchJudge(change: SafetyJudgeSettings) {
    patch({ safety_judge: { ...draft.safety_judge, ...change } });
  }

  function setAgentEnabled(agent: AgentInfo, enabled: boolean) {
    setDraft((current) => {
      const entries = current.external_agents ?? [];
      return {
        ...current,
        external_agents: [...entries.filter((entry) => entry.agent !== agent.name), { agent: agent.name, enabled }],
      };
    });
    setSaved(false);
  }

  function setAcpAgent(index: number, next: Partial<AcpAgentConfig>) {
    patch({ acp_agents: {
      ...acp,
      rows: acp.rows.map((row, entryIndex) => entryIndex === index
        ? { ...row, entry: { ...row.entry, ...next } } : row),
    } });
  }

  function removeAcpAgent(index: number) {
    patch({ acp_agents: { ...acp, rows: acp.rows.filter((_, entryIndex) => entryIndex !== index) } });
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
    const threshold = Number(judge.block_threshold);
    if (!judge.block_threshold.trim() || !Number.isFinite(threshold) || threshold < 0 || threshold > 1) {
      setFieldError(vi.safety.invalidThreshold);
      return;
    }
    if (!judge.model.trim() || !Number.isSafeInteger(judge.deadline_ms) || judge.deadline_ms < 1) {
      setFieldError(vi.safety.invalidSettings);
      return;
    }
    if (
      judgeBackend !== "local"
      && (
        !judge.api_model
        || !Number.isSafeInteger(judge.api_deadline_ms)
        || (judge.api_deadline_ms ?? 0) < 1
      )
    ) {
      setFieldError(vi.safety.invalidApiSettings);
      return;
    }
    if (maxSteps <= 0) {
      setFieldError(vi.settings.invalidMaxSteps);
      return;
    }
    if (commandTimeout < 1 || commandTimeout > 1800) {
      setFieldError(vi.settings.invalidTimeout);
      return;
    }
    try {
      await useSettingsStore.getState().updateFresh(activeHost(), (current) =>
        buildGeneralSettingsUpdate(current, draft, useUiStore.getState().serialize()),
      );
      setDraft({});
      setSaved(true);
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
              setDraft({
                default_execution: "vm",
                host_permission_mode: "auto",
                safety_judge: safetyDefaults,
                max_steps: DEFAULT_HOST_SETTINGS.max_steps,
                command_timeout_s: DEFAULT_HOST_SETTINGS.command_timeout_s,
                worktree_check_command: undefined,
                external_agents: agents.map((agent) => ({ agent: agent.name, enabled: agent.enabled })),
                acp_agents: { ...acp, rows: [] },
              });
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
      ) : section === "git" ? (
        <GitAiSettingsPanel settings={settings} />
      ) : section === "background" ? (
        <BackgroundSettingsPanel host={activeHost()} />
      ) : section === "triggers" ? (
        <TriggerPanel host={activeHost()} workspaceId={workspaceId} />
      ) : section === "mcp" ? (
        <McpPanel />
      ) : section === "hooks" ? (
        <HooksPanel workspaceId={workspaceId} />
      ) : section === "memory" ? (
        <MemoryPanel key={workspaceId} workspaceId={workspaceId} />
      ) : section === "company" ? (
        <EmployeeDocsPanel />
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
            <Select<"system" | "dark" | "light">
              value={theme}
              options={[
                { value: "system", label: vi.appearance.themeSystem },
                { value: "dark", label: vi.appearance.themeDark },
                { value: "light", label: vi.appearance.themeLight },
              ]}
              onChange={(next) => useUiStore.getState().setTheme(next)}
            />
            <span className="muted">{vi.appearance.themeHint}</span>
          </label>
          <label>
            <span>{vi.appearance.density}</span>
            <Select<"compact" | "comfortable">
              value={density}
              options={[
                { value: "compact", label: vi.appearance.densityCompact },
                { value: "comfortable", label: vi.appearance.densityComfortable },
              ]}
              onChange={(next) => useUiStore.getState().setDensity(next)}
            />
          </label>
        </div>
      </section>

      {workspaceId ? (
        <>
          <section className="panel">
            <h2>{vi.history.storage}</h2>
            <label className="storage-field">
              <span>{vi.history.storage}</span>
              <Select<StorageMode>
                value={storageMode ?? "app_data"}
                disabled={storageBusy}
                options={[
                  { value: "app_data", label: vi.history.storageAppData },
                  { value: "workspace", label: vi.history.storageWorkspace },
                ]}
                onChange={(next) => void changeStorage(next)}
              />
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

      <CodeGraphSettingsPanel />

      <section className="panel" data-testid="host-safety">
        <h2>{vi.safety.title}</h2>
        <div className="settings-fields">
          <label>
            <span>{vi.settings.defaultExecution}</span>
            <Select<SessionExecution>
              value={defaultExecution}
              options={[
                { value: "vm", label: vi.settings.defaultExecutionVm },
                { value: "host", label: vi.settings.defaultExecutionHost },
              ]}
              onChange={(next) => patch({ default_execution: next })}
            />
            <span className="muted">{vi.settings.defaultExecutionHint}</span>
          </label>
          <label>
            <span>{vi.safety.mode}</span>
            <Select<HostPermissionMode>
              value={permissionMode}
              options={[
                { value: "auto", label: vi.safety.automatic },
                { value: "ask", label: vi.safety.ask },
              ]}
              onChange={(next) => patch({ host_permission_mode: next })}
            />
          </label>
          <label>
            <span>{vi.safety.enabled}</span>
            <input type="checkbox" checked={judge.enabled}
              onChange={(event) => patchJudge({ enabled: event.target.checked })} />
          </label>
          <label>
            <span>{vi.safety.backend}</span>
            <Select<SafetyBackend>
              value={judgeBackend}
              options={[
                { value: "local", label: vi.safety.backendLocal },
                { value: "api", label: vi.safety.backendApi },
                { value: "local_then_api", label: vi.safety.backendLocalThenApi },
              ]}
              onChange={(next) => patchJudge({ backend: next })}
            />
          </label>
          <label>
            <span>{vi.safety.model}</span>
            <input value={judge.model} onChange={(event) => patchJudge({ model: event.target.value })} />
          </label>
          {judgeBackend !== "local" ? (
            <>
              <label>
                <span>{vi.safety.apiModel}</span>
                <Select
                  value={judge.api_model ? modelKey(judge.api_model) : ""}
                  disabled={models.length === 0}
                  options={[
                    { value: "", label: vi.safety.apiModelNone },
                    ...(judge.api_model && disabled.has(modelKey(judge.api_model))
                      ? [{
                          value: modelKey(judge.api_model),
                          label: `${judge.api_model.model_id} · ${vi.models.disabled}`,
                          disabled: true,
                        }]
                      : []),
                    ...models.map((model) => ({
                      value: modelKey(model),
                      label: model.display_name,
                      description: model.provider_id,
                    })),
                  ]}
                  onChange={(next) => patchJudge({ api_model: parseModelKey(next) ?? undefined })}
                />
              </label>
              <label>
                <span>{vi.safety.apiDeadline}</span>
                <input type="number" min={1} step={1} value={judge.api_deadline_ms ?? 8000}
                  onChange={(event) => patchJudge({ api_deadline_ms: Number(event.target.value) })} />
              </label>
            </>
          ) : null}
          <label>
            <span>{vi.safety.threshold}</span>
            <input type="number" min={0} max={1} step="any" value={judge.block_threshold}
              onChange={(event) => patchJudge({ block_threshold: event.target.value })} />
          </label>
          <label>
            <span>{vi.safety.deadline}</span>
            <input type="number" min={1} step={1} value={judge.deadline_ms}
              onChange={(event) => patchJudge({ deadline_ms: Number(event.target.value) })} />
          </label>
        </div>
        <p className="muted">{permissionMode === "auto" && judge.enabled
          ? vi.safety.autoHint
          : vi.safety.askHint}</p>
      </section>

      <section className="panel">
        <h2>{vi.settings.title}</h2>
        <div className="settings-fields">
          <label>
            <span>{vi.settings.maxSteps}</span>
            <input
              type="number"
              min={1}
              value={maxSteps}
              onChange={(event) => patch({ max_steps: Number(event.target.value) })}
            />
          </label>
          <label>
            <span>{vi.settings.commandTimeout}</span>
            <input
              type="number"
              min={1}
              max={1800}
              value={commandTimeout}
              onChange={(event) => patch({ command_timeout_s: Number(event.target.value) })}
            />
          </label>
          <label>
            <span>{vi.settings.worktreeCheck}</span>
            <input
              value={worktreeCommand ?? ""}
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
            <Select
              value="vi"
              disabled
              options={[{ value: "vi", label: vi.settings.languageVi }]}
              onChange={() => {}}
            />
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
              const entry = draft.external_agents?.find((setting) => setting.agent === agent.name)
                ?? settings.external_agents.find((setting) => setting.agent === agent.name);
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
        {acp.rows.length === 0 ? (
          <p className="muted">{vi.settings.acpAgentsEmpty}</p>
        ) : (
          <ul className="acp-list">
            {acp.rows.map(({ entry: agent }, index) => (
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
            patch({ acp_agents: { ...acp, rows: [...acp.rows, { entry: blankAgent() }] } })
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
