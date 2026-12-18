import { useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import type { BackgroundSettings, ModelCatalogEntry, Schedule, WorkspaceSummary } from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useEnabledModels } from "../../state/catalogStore";
import { DEFAULT_HOST_SETTINGS, useSettingsStore } from "../../state/settingsStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { Select } from "../../ui/Select";
import { ModalDialog } from "../extensions/ModalDialog";
import { activateOnEnter, RadioGroup } from "../planning/RadioGroup";
import { modelKey, parseModelKey } from "../settings/ModelSelectors";
import { AcpPicker } from "./AcpPicker";
import { capKeys, makeScheduleDraft, saveSchedule, type ScheduleDraft, type ScheduleErrors, type ScheduleField } from "./managerActions";
import { LoadState, noParams, useManagerQuery } from "./managerQuery";

const strings = vi.manager;

export function ScheduleWarning({ warnings }: { warnings?: Schedule["warnings"] }) {
  return warnings?.length ? <p className="banner banner-warn" role="status">{strings.secretWarning}</p> : null;
}

export function ScheduleFields({ draft, setDraft, models, workspaces, defaults, shared, errors, warnings }: {
  draft: ScheduleDraft;
  setDraft: (draft: ScheduleDraft) => void;
  models: ModelCatalogEntry[];
  workspaces: Pick<WorkspaceSummary, "workspace_id" | "name">[];
  defaults: BackgroundSettings;
  shared: boolean;
  errors: ScheduleErrors;
  warnings?: Schedule["warnings"];
}) {
  const prefix = useId();
  const model = draft.model_ref ? modelKey(draft.model_ref) : "";
  const missingModel = model && !models.some((entry) => modelKey(entry) === model);
  function patch(change: Partial<ScheduleDraft>) {
    setDraft({ ...draft, ...change });
  }
  function field(name: ScheduleField, label: string, input: (props: {
    id: string; "aria-invalid": boolean; "aria-describedby"?: string;
  }) => ReactNode) {
    const id = `${prefix}-${name}`;
    return (
      <div className="manager-field">
        <label htmlFor={id}>{label}</label>
        {input({ id, "aria-invalid": !!errors[name], "aria-describedby": errors[name] ? `${id}-error` : undefined })}
        {errors[name] ? <p id={`${id}-error`} className="error-text" role="alert">{errors[name]}</p> : null}
      </div>
    );
  }
  return (
    <>
      {field("name", strings.name, (props) => <input {...props} value={draft.name}
        onChange={(event) => patch({ name: event.currentTarget.value })} />)}
      <label>
        <input type="checkbox" checked={draft.enabled} onKeyDown={activateOnEnter}
          onChange={(event) => patch({ enabled: event.currentTarget.checked })} /> {strings.enabled}
      </label>
      <RadioGroup label={strings.trigger} options={strings.triggers} value={draft.triggerType}
        prefix={<legend>{strings.trigger}</legend>} onChange={(triggerType) => patch({ triggerType })} />
      {draft.triggerType === "at" ? field("at", strings.at, (props) => (
        <input type="datetime-local" {...props} value={draft.at} onChange={(event) => patch({ at: event.currentTarget.value })} />
      )) : null}
      {draft.triggerType === "every" ? field("every", strings.every, (props) => (
        <input type="number" min={60} {...props} value={draft.every} onChange={(event) => patch({ every: event.currentTarget.value })} />
      )) : null}
      {draft.triggerType === "cron" ? (
        <>
          {field("cron", strings.cron, (props) => <input {...props} value={draft.cron}
            onChange={(event) => patch({ cron: event.currentTarget.value })} />)}
          {field("timezone", strings.timezone, (props) => <input {...props} value={draft.timezone}
            onChange={(event) => patch({ timezone: event.currentTarget.value })} />)}
          <p className="muted">{strings.timezoneHint}</p>
        </>
      ) : null}
      {field("workspace_id", strings.workspace, (props) => (
        <Select
          {...props}
          value={draft.workspace_id}
          options={[
            { value: "", label: strings.chooseWorkspace },
            ...(draft.workspace_id && !workspaces.some((workspace) => workspace.workspace_id === draft.workspace_id)
              ? [{ value: draft.workspace_id, label: draft.workspace_id }]
              : []),
            ...workspaces.map((workspace) => ({
              value: workspace.workspace_id,
              label: workspace.name,
            })),
          ]}
          onChange={(next) => patch({ workspace_id: next })}
        />
      ))}
      {field("prompt", strings.prompt, (props) => <textarea {...props} rows={5} value={draft.prompt}
        onChange={(event) => patch({ prompt: event.currentTarget.value })} />)}
      <ScheduleWarning warnings={warnings} />
      {field("model_ref", strings.model, (props) => (
        <Select
          {...props}
          value={model}
          options={[
            { value: "", label: strings.defaultModel },
            ...(missingModel ? [{ value: model, label: model }] : []),
            ...models.map((entry) => ({
              value: modelKey(entry),
              label: entry.display_name,
              description: entry.provider_id,
            })),
          ]}
          onChange={(next) => patch({ model_ref: parseModelKey(next) ?? undefined })}
        />
      ))}
      <RadioGroup label={strings.mode} options={vi.planning.modes} value={draft.mode}
        prefix={<legend>{strings.mode}</legend>} onChange={(mode) => patch({ mode })} />
      <RadioGroup label={strings.isolation} options={strings.isolations} value={draft.isolation}
        disabledOptions={shared ? undefined : ["shared"]}
        prefix={<legend>{strings.isolation}</legend>} onChange={(isolation) => patch({ isolation })} />
      <p className="muted">{strings.worktreeHint} {shared ? strings.sharedHint : strings.sharedUnavailable}</p>
      {errors.isolation ? <p role="alert" className="error-text">{errors.isolation}</p> : null}
      <fieldset aria-label={strings.caps}>
        <legend>{strings.caps}</legend>
        {capKeys.map((key) => (
          <div key={key}>{field(key, strings.capLabels[key], (props) => (
            <input {...props} type="number" min={1} value={draft[key]}
              placeholder={strings.defaultCap(defaults[key] ?? DEFAULT_HOST_SETTINGS.background![key]!)}
              onChange={(event) => patch({ [key]: event.currentTarget.value })} />
          ))}</div>
        ))}
      </fieldset>
    </>
  );
}

function McpChoices({ host, selected, onChange }: {
  host: HostClient; selected: string[]; onChange: (selected: string[]) => void;
}) {
  const query = useManagerQuery(host, "mcp/list", noParams);
  const options = [...new Set([...(query.data?.servers.map((server) => server.id) ?? []), ...selected])];
  return (
    <fieldset aria-label={strings.mcp}>
      <legend>{strings.mcp}</legend>
      <p className="muted">{strings.mcpHint}</p>
      {!query.data ? <LoadState label={strings.mcp} error={query.error} reload={query.reload} /> : null}
      {query.data && options.length === 0 ? <p>{strings.noMcp}</p> : null}
      {options.map((id) => (
        <label key={id} className="manager-check">
          <input type="checkbox" checked={selected.includes(id)} onKeyDown={activateOnEnter}
            onChange={(event) => onChange(event.currentTarget.checked ? [...selected, id] : selected.filter((item) => item !== id))} />
          {id}
        </label>
      ))}
    </fieldset>
  );
}

export function ScheduleEditor({ host, schedule, close, onSave }: {
  host: HostClient;
  schedule?: Schedule;
  close: () => void;
  onSave: () => void;
}) {
  const recent = useWorkspaceStore((state) => state.recent);
  const open = useWorkspaceStore((state) => state.workspaces);
  const active = useWorkspaceStore((state) => state.activeWorkspaceId);
  const models = useEnabledModels();
  const background = useSettingsStore((state) => state.settings.background);
  const shared = useSettingsStore((state) => state.settings.checkpoints?.enabled !== false);
  const [draft, setDraft] = useState(() => makeScheduleDraft(schedule, active));
  const [saved, setSaved] = useState(schedule);
  const [notice, setNotice] = useState(false);
  const [errors, setErrors] = useState<ScheduleErrors>({});
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const workspaces = new Map(recent.map((item) => [item.workspace_id, item.name]));
  for (const [id, entry] of Object.entries(open)) workspaces.set(id, entry.name);

  function edit(next: ScheduleDraft) {
    setDraft(next);
    setNotice(false);
    setErrors({});
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    if (pending.current) return;
    pending.current = true;
    setBusy(true);
    setNotice(false);
    try {
      const result = await saveSchedule(host, draft, shared, saved?.trigger);
      setErrors(result.errors);
      if (result.schedule) {
        setSaved(result.schedule);
        setDraft(makeScheduleDraft(result.schedule));
        setNotice(true);
        onSave();
      }
    } finally {
      pending.current = false;
      setBusy(false);
    }
  }

  return (
    <ModalDialog title={saved?.id ? strings.editSchedule : strings.newSchedule} onClose={close} busy={busy}
      className="ext-dialog manager-dialog">
      <form noValidate onSubmit={(event) => void submit(event)}>
        <fieldset disabled={busy} className="manager-editor">
          <ScheduleFields draft={draft} setDraft={edit} models={models}
            workspaces={[...workspaces].map(([workspace_id, name]) => ({ workspace_id, name }))}
            defaults={background ?? {}} shared={shared} errors={errors}
            warnings={saved?.prompt === draft.prompt ? saved.warnings : undefined} />
          <AcpPicker host={host} selected={draft.delegate_agents ?? []} error={errors.delegate_agents}
            onChange={(delegate_agents) => edit({ ...draft, delegate_agents })} />
          <McpChoices host={host} selected={draft.mcp_servers ?? []}
            onChange={(mcp_servers) => edit({ ...draft, mcp_servers })} />
        </fieldset>
        {errors.form ? <p role="alert" className="error-text">{errors.form}</p> : null}
        {notice ? <p role="status">{strings.scheduleSaved}</p> : null}
        <div className="ext-dialog-actions">
          <button type="button" onClick={close} disabled={busy}>{strings.close}</button>
          <button type="submit" className="primary" disabled={busy}>{vi.editor.save}</button>
        </div>
      </form>
    </ModalDialog>
  );
}
