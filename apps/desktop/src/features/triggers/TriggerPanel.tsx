import { AlertTriangle, Pencil, Plus, RefreshCw, Trash2 } from "lucide-react";
import { useEffect, useId, useRef, useState, type FormEvent, type ReactNode } from "react";
import type {
  GithubPollEvent,
  OrchTrigger,
  OrchTriggerListResult,
  OrchTriggerState,
  TriggerKind,
} from "../../generated/protocol";
import { vi } from "../../i18n/vi";
import type { HostClient } from "../../ipc/host";
import { useSettingsStore } from "../../state/settingsStore";
import { useWorkspaceStore } from "../../state/workspaceStore";
import { Select } from "../../ui/Select";
import { ModalDialog } from "../extensions/ModalDialog";
import { LoadState, noParams, useManagerQuery } from "../manager/managerQuery";
import { activateOnEnter, RadioGroup } from "../planning/RadioGroup";
import {
  FALLBACK_EXTERNAL_AGENTS,
  GITHUB_POLL_EVENTS,
  WEBHOOK_EVENTS,
  blankTriggerDraft,
  buildTriggerUpsertParams,
  draftFromTrigger,
  effectiveTriggerSettings,
  externalAgentChoices,
  externalWorkersEnabled,
  formatPollResult,
  formatTriggerTime,
  orchestrationEnabled,
  pollTrigger,
  removeTrigger,
  saveTriggerListener,
  saveTriggersEnabled,
  triggerAgentOptions,
  triggerErrorMessage,
  triggerRunsCreated,
  upsertTrigger,
  validateTriggerDraft,
  type ExternalAgentChoice,
  type TriggerDraft,
  type TriggerErrors,
  type TriggerField,
} from "./triggerActions";

const strings = vi.triggers;

function webhookEventLabel(event: string): string {
  return (strings.webhookEvents as Record<string, string>)[event] ?? event;
}

function githubEventLabel(event: GithubPollEvent): string {
  return strings.githubEvents[event];
}

export function TriggerGlobalControls({
  enabled,
  orchestrationOn,
  saving,
  error,
  notice,
  onToggle,
}: {
  enabled: boolean;
  orchestrationOn: boolean;
  saving: boolean;
  error?: string;
  notice?: string;
  onToggle: (enabled: boolean) => void;
}) {
  const hintId = useId();
  return (
    <section className="panel" aria-label={strings.globalTitle} data-testid="trigger-global-controls">
      <h2>{strings.globalTitle}</h2>
      <label className="ext-checkbox-row">
        <input
          type="checkbox"
          checked={enabled}
          disabled={saving}
          aria-label={strings.enabledLabel}
          aria-describedby={hintId}
          onKeyDown={activateOnEnter}
          onChange={(event) => onToggle(event.currentTarget.checked)}
        />
        <span>{strings.enabledLabel}</span>
      </label>
      <p id={hintId} className="muted">{strings.enabledHint}</p>
      <p className="muted" data-testid="trigger-orchestration-requirement">
        {strings.orchestrationRequirement}
      </p>
      {!orchestrationOn ? (
        <p className="ext-notice-warn" role="status" data-testid="trigger-orchestration-warning">
          <AlertTriangle size={14} aria-hidden="true" />
          <span>{strings.orchestrationWarning}</span>
        </p>
      ) : (
        <p className="muted" role="status">{strings.orchestrationOn}</p>
      )}
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      {notice ? <p role="status">{notice}</p> : null}
    </section>
  );
}

export function TriggerCard({
  trigger,
  state,
  busy,
  polling,
  onEdit,
  onPoll,
  onRemove,
}: {
  trigger: OrchTrigger;
  state?: OrchTriggerState;
  busy: boolean;
  polling: boolean;
  onEdit: () => void;
  onPoll: () => void;
  onRemove: () => void;
}) {
  const poll = trigger.github_poll;
  const webhook = trigger.webhook;
  const eventFilter = webhook?.event_filter ?? [];
  const events = poll?.events?.length ? poll.events : [];
  const mention = poll?.mention_login ?? webhook?.mention_login;
  const authRequired = state?.auth_required === true;
  const failures = state?.consecutive_failures ?? 0;
  const runs = triggerRunsCreated(state);
  const lastPoll = state?.last_poll_at_ms !== undefined
    ? formatTriggerTime(Number(state.last_poll_at_ms))
    : "";
  const nextPoll = state?.next_poll_at_ms !== undefined
    ? formatTriggerTime(Number(state.next_poll_at_ms))
    : "";
  const backoffUntil = state?.backoff_until_ms !== undefined
    ? formatTriggerTime(Number(state.backoff_until_ms))
    : "";

  return (
    <li className="ext-card" data-testid={`trigger-card-${trigger.id}`}>
      <div className="ext-card-main">
        <div className="ext-card-head">
          <strong>{trigger.name}</strong>
          <code>{trigger.id}</code>
          <span className="ext-chip">{strings.kinds[trigger.kind]}</span>
          <span className={`ext-chip${trigger.enabled ? " is-ok" : ""}`}>
            {trigger.enabled ? strings.enabledChip : strings.disabledChip}
          </span>
          {trigger.kind === "webhook" && trigger.has_secret ? (
            <span className="ext-chip is-ok" data-testid={`trigger-secret-${trigger.id}`}>
              {strings.secretStored}
            </span>
          ) : null}
          {authRequired ? (
            <span className="ext-chip is-danger" data-testid={`trigger-auth-${trigger.id}`}>
              <AlertTriangle size={12} aria-hidden="true" />
              <span>{strings.authRequired}</span>
            </span>
          ) : null}
          {failures > 0 ? (
            <span className="ext-chip is-warn">{strings.failures(failures)}</span>
          ) : null}
          {backoffUntil ? (
            <span className="ext-chip is-warn">{strings.backoffChip(backoffUntil)}</span>
          ) : null}
        </div>

        {trigger.kind === "github_poll" ? (
          <>
            <p className="muted">{strings.repoLine(poll?.repo ?? "—")}</p>
            <p className="muted">
              {strings.eventsLine(events.map(githubEventLabel).join(", ") || "—")}
            </p>
          </>
        ) : (
          <p className="muted">
            {strings.webhookEventsLine(
              eventFilter.length > 0
                ? eventFilter.map(webhookEventLabel).join(", ")
                : strings.webhookAllEvents,
            )}
          </p>
        )}
        {mention ? <p className="muted">{strings.mentionLogin(mention)}</p> : null}
        <p className="muted">
          {lastPoll ? strings.lastPoll(lastPoll) : strings.neverPolled}
          {nextPoll ? ` · ${strings.nextPoll(nextPoll)}` : ""}
        </p>
        {backoffUntil ? (
          <p className="muted">{strings.backoffUntil(backoffUntil)}</p>
        ) : null}
        {authRequired ? <p className="muted">{strings.authHint}</p> : null}
        {state?.last_error ? (
          <p className="error-text" role="note">{state.last_error}</p>
        ) : null}
        <p data-testid={`trigger-runs-${trigger.id}`}>
          <strong>{strings.runsCreated(runs)}</strong>
        </p>
      </div>
      <div className="ext-card-actions">
        <button
          type="button"
          className="ghost small"
          aria-label={`${strings.edit} ${trigger.name}`}
          disabled={busy || polling}
          onClick={onEdit}
        >
          <Pencil size={12} aria-hidden="true" />
          <span>{strings.edit}</span>
        </button>
        <button
          type="button"
          className="primary small"
          aria-label={`${strings.pollNow} ${trigger.name}`}
          disabled={busy || polling}
          onClick={onPoll}
        >
          <RefreshCw size={12} aria-hidden="true" />
          <span>{polling ? strings.polling : strings.pollNow}</span>
        </button>
        <button
          type="button"
          className="ghost small danger"
          aria-label={`${strings.remove} ${trigger.name}`}
          disabled={busy || polling}
          onClick={onRemove}
        >
          <Trash2 size={12} aria-hidden="true" />
          <span>{strings.remove}</span>
        </button>
      </div>
    </li>
  );
}

export function TriggerForm({
  draft,
  editing,
  hasSecret,
  errors,
  busy,
  workspaces,
  agentChoices,
  externalWorkersEnabled: externalEnabled,
  onChange,
  onSubmit,
  onCancel,
}: {
  draft: TriggerDraft;
  editing: boolean;
  hasSecret: boolean;
  errors: TriggerErrors;
  busy: boolean;
  workspaces: readonly { workspace_id: string; name: string }[];
  agentChoices: readonly ExternalAgentChoice[];
  externalWorkersEnabled: boolean;
  onChange: (next: TriggerDraft) => void;
  onSubmit: (event: FormEvent) => void;
  onCancel: () => void;
}) {
  const prefix = useId();
  const agentOptions = triggerAgentOptions(externalEnabled, agentChoices, draft.agent);
  const externalAgent = draft.agent.trim() !== "internal";

  function patch(change: Partial<TriggerDraft>) {
    onChange({ ...draft, ...change });
  }

  function field(
    key: TriggerField,
    label: string,
    input: (props: {
      id: string;
      "aria-invalid": boolean;
      "aria-describedby"?: string;
    }) => ReactNode,
    hint?: string,
  ) {
    const id = `${prefix}-${key}`;
    const hintId = hint ? `${id}-hint` : undefined;
    return (
      <div key={key} className="manager-field">
        <label htmlFor={id}>{label}</label>
        {input({
          id,
          "aria-invalid": Boolean(errors[key]),
          "aria-describedby": [errors[key] ? `${id}-error` : undefined, hintId]
            .filter(Boolean)
            .join(" ") || undefined,
        })}
        {hint ? <p id={hintId} className="muted">{hint}</p> : null}
        {errors[key] ? (
          <p id={`${id}-error`} className="error-text" role="alert">{errors[key]}</p>
        ) : null}
      </div>
    );
  }

  function toggleGithubEvent(event: GithubPollEvent, checked: boolean) {
    const next = checked
      ? GITHUB_POLL_EVENTS.filter((item) => item === event || draft.events.includes(item))
      : draft.events.filter((item) => item !== event);
    patch({ events: [...next] });
  }

  function toggleWebhookEvent(event: string, checked: boolean) {
    patch({
      event_filter: checked
        ? WEBHOOK_EVENTS.filter((item) => item === event || draft.event_filter.includes(item))
        : draft.event_filter.filter((item) => item !== event),
    });
  }

  return (
    <section className="panel" data-testid="trigger-upsert-form" aria-label={strings.formAriaLabel}>
      <h2>{editing ? strings.formEditTitle(draft.name.trim() || draft.id || "") : strings.formCreateTitle}</h2>
      <form className="settings-fields" noValidate onSubmit={onSubmit}>
        {field("name", strings.form.name, (props) => (
          <input
            {...props}
            value={draft.name}
            onChange={(event) => patch({ name: event.currentTarget.value })}
          />
        ))}
        <label className="ext-checkbox-row">
          <input
            type="checkbox"
            checked={draft.enabled}
            onKeyDown={activateOnEnter}
            onChange={(event) => patch({ enabled: event.currentTarget.checked })}
          />
          <span>{strings.form.enabled}</span>
        </label>
        {field("workspace_id", strings.form.workspace, (props) => (
          <Select
            {...props}
            value={draft.workspace_id}
            options={[
              { value: "", label: strings.form.chooseWorkspace },
              ...(draft.workspace_id &&
              !workspaces.some((workspace) => workspace.workspace_id === draft.workspace_id)
                ? [{ value: draft.workspace_id, label: draft.workspace_id }]
                : []),
              ...workspaces.map((workspace) => ({
                value: workspace.workspace_id,
                label: workspace.name || workspace.workspace_id,
              })),
            ]}
            onChange={(workspace_id) => patch({ workspace_id })}
          />
        ))}
        <div className="manager-field">
          <label htmlFor={`${prefix}-kind`}>{strings.form.kind}</label>
          <Select<TriggerKind>
            id={`${prefix}-kind`}
            value={draft.kind}
            options={[
              { value: "github_poll", label: strings.kinds.github_poll },
              { value: "webhook", label: strings.kinds.webhook },
            ]}
            onChange={(kind) => patch({ kind })}
          />
        </div>

        {draft.kind === "github_poll" ? (
          <>
            {field("repo", strings.form.repo, (props) => (
              <input
                {...props}
                value={draft.repo}
                placeholder={strings.form.repoPlaceholder}
                onChange={(event) => patch({ repo: event.currentTarget.value })}
              />
            ))}
            <fieldset
              className="ext-full-span"
              aria-label={strings.form.events}
              aria-describedby={errors.events ? `${prefix}-events-error` : undefined}
            >
              <legend>{strings.form.events}</legend>
              {GITHUB_POLL_EVENTS.map((event) => (
                <label key={event} className="ext-checkbox-row">
                  <input
                    type="checkbox"
                    data-testid={`trigger-event-${event}`}
                    checked={draft.events.includes(event)}
                    onKeyDown={activateOnEnter}
                    onChange={(input) => toggleGithubEvent(event, input.currentTarget.checked)}
                  />
                  <span>{githubEventLabel(event)}</span>
                </label>
              ))}
              {errors.events ? (
                <p id={`${prefix}-events-error`} className="error-text" role="alert">
                  {errors.events}
                </p>
              ) : null}
            </fieldset>
            {field(
              "poll_interval_secs",
              strings.form.pollInterval,
              (props) => (
                <input
                  {...props}
                  type="number"
                  min={0}
                  max={3600}
                  value={draft.poll_interval_secs}
                  onChange={(event) => patch({ poll_interval_secs: event.currentTarget.value })}
                />
              ),
              strings.form.pollIntervalHint,
            )}
            {field(
              "branch",
              strings.form.branch,
              (props) => (
                <input
                  {...props}
                  value={draft.branch}
                  onChange={(event) => patch({ branch: event.currentTarget.value })}
                />
              ),
              strings.form.branchHint,
            )}
            {field(
              "mention_login",
              strings.form.mentionLogin,
              (props) => (
                <input
                  {...props}
                  value={draft.mention_login}
                  onChange={(event) => patch({ mention_login: event.currentTarget.value })}
                />
              ),
              strings.form.mentionLoginHint,
            )}
          </>
        ) : (
          <>
            <fieldset
              className="ext-full-span"
              aria-label={strings.form.eventFilter}
              aria-describedby={errors.event_filter ? `${prefix}-event-filter-error` : undefined}
            >
              <legend>{strings.form.eventFilter}</legend>
              {WEBHOOK_EVENTS.map((event) => (
                <label key={event} className="ext-checkbox-row">
                  <input
                    type="checkbox"
                    data-testid={`trigger-webhook-event-${event}`}
                    checked={draft.event_filter.includes(event)}
                    onKeyDown={activateOnEnter}
                    onChange={(input) => toggleWebhookEvent(event, input.currentTarget.checked)}
                  />
                  <span>{webhookEventLabel(event)}</span>
                </label>
              ))}
              {errors.event_filter ? (
                <p id={`${prefix}-event-filter-error`} className="error-text" role="alert">
                  {errors.event_filter}
                </p>
              ) : null}
            </fieldset>
            {field("mention_login", strings.form.mentionLogin, (props) => (
              <input
                {...props}
                value={draft.mention_login}
                onChange={(event) => patch({ mention_login: event.currentTarget.value })}
              />
            ), strings.form.mentionLoginHint)}
            {field("webhook_secret", strings.form.secret, (props) => (
              <input
                {...props}
                type="password"
                autoComplete="off"
                value={draft.webhook_secret}
                placeholder={
                  editing && hasSecret
                    ? strings.form.secretKeepPlaceholder
                    : strings.form.secretPlaceholder
                }
                onChange={(event) => patch({ webhook_secret: event.currentTarget.value })}
              />
            ))}
            {editing && hasSecret ? (
              <p className="muted" data-testid="trigger-secret-saved">
                {strings.form.secretSaved} {strings.form.secretKeep}
              </p>
            ) : null}
            {field("webhook_bind", strings.form.webhookBind, (props) => (
              <Select
                {...props}
                value={draft.webhook_bind}
                options={[
                  { value: "127.0.0.1", label: "127.0.0.1 (IPv4 loopback)" },
                  { value: "::1", label: "::1 (IPv6 loopback)" },
                ]}
                onChange={(webhook_bind) => patch({ webhook_bind })}
              />
            ))}
            {field(
              "webhook_port",
              strings.form.webhookPort,
              (props) => (
                <input
                  {...props}
                  type="number"
                  min={0}
                  max={65535}
                  value={draft.webhook_port}
                  onChange={(event) => patch({ webhook_port: event.currentTarget.value })}
                />
              ),
              strings.form.webhookPortHint,
            )}
            {field(
              "webhook_rate_limit_per_min",
              strings.form.webhookRate,
              (props) => (
                <input
                  {...props}
                  type="number"
                  min={1}
                  max={600}
                  value={draft.webhook_rate_limit_per_min}
                  onChange={(event) =>
                    patch({ webhook_rate_limit_per_min: event.currentTarget.value })
                  }
                />
              ),
            )}
            <p className="muted ext-full-span">{strings.form.webhookListenerNote}</p>
          </>
        )}

        {field(
          "allowed_actors",
          strings.form.allowedActors,
          (props) => (
            <textarea
              {...props}
              rows={2}
              value={draft.allowed_actors}
              placeholder={strings.form.allowedActorsPlaceholder}
              onChange={(event) => patch({ allowed_actors: event.currentTarget.value })}
            />
          ),
          strings.form.allowedActorsHint,
        )}

        <div className="manager-field">
          <label htmlFor={`${prefix}-agent`}>{strings.form.agent}</label>
          <Select
            id={`${prefix}-agent`}
            value={draft.agent}
            options={agentOptions}
            aria-invalid={Boolean(errors.agent)}
            onChange={(agent) =>
              patch({
                agent,
                ...(agent !== "internal" ? { isolation: "worktree" } : {}),
              })
            }
          />
          {errors.agent ? <p className="error-text" role="alert">{errors.agent}</p> : null}
          <p className="muted">
            {externalEnabled ? strings.form.agentExternalHint : strings.form.externalDisabled}
          </p>
        </div>

        <div className="manager-field">
          <RadioGroup
            label={strings.form.isolation}
            options={strings.form.isolationOptions}
            value={draft.isolation}
            disabledOptions={externalAgent ? ["shared"] : undefined}
            prefix={<legend>{strings.form.isolation}</legend>}
            onChange={(isolation) => patch({ isolation })}
          />
          <p className="muted">{strings.form.isolationHint}</p>
          {errors.isolation ? (
            <p className="error-text" role="alert">{errors.isolation}</p>
          ) : null}
        </div>

        {field("objective_template", strings.form.objective, (props) => (
          <textarea
            {...props}
            rows={3}
            value={draft.objective_template}
            onChange={(event) => patch({ objective_template: event.currentTarget.value })}
          />
        ), strings.form.templateVarsMeta)}
        {field("task_title_template", strings.form.taskTitle, (props) => (
          <input
            {...props}
            value={draft.task_title_template}
            onChange={(event) => patch({ task_title_template: event.currentTarget.value })}
          />
        ), strings.form.templateVarsMeta)}
        {field("task_spec_template", strings.form.taskSpec, (props) => (
          <textarea
            {...props}
            rows={6}
            value={draft.task_spec_template}
            onChange={(event) => patch({ task_spec_template: event.currentTarget.value })}
          />
        ), strings.form.templateVarsSpec)}

        {field("max_runs_per_hour", strings.form.maxRuns, (props) => (
          <input
            {...props}
            type="number"
            min={0}
            max={1000}
            value={draft.max_runs_per_hour}
            onChange={(event) => patch({ max_runs_per_hour: event.currentTarget.value })}
          />
        ))}
        {field("cooldown_secs", strings.form.cooldown, (props) => (
          <input
            {...props}
            type="number"
            min={0}
            max={86400}
            value={draft.cooldown_secs}
            onChange={(event) => patch({ cooldown_secs: event.currentTarget.value })}
          />
        ))}

        {errors.form ? (
          <p className="error-text ext-full-span" role="alert">{errors.form}</p>
        ) : null}

        <div className="ext-dialog-actions ext-full-span">
          <button type="button" className="ghost" onClick={onCancel} disabled={busy}>
            {strings.form.cancel}
          </button>
          <button type="submit" className="primary" disabled={busy}>
            {busy
              ? strings.saving
              : editing
                ? strings.form.submitEdit
                : strings.form.submitCreate}
          </button>
        </div>
      </form>
    </section>
  );
}

export function RemoveTriggerDialog({
  name,
  busy,
  error,
  onCancel,
  onConfirm,
}: {
  name: string;
  busy: boolean;
  error?: string;
  onCancel: () => void;
  onConfirm: () => void;
}) {
  const confirmRef = useRef<HTMLButtonElement>(null);
  return (
    <ModalDialog
      title={strings.removeTitle}
      busy={busy}
      onClose={onCancel}
      initialFocusRef={confirmRef}
      testId="trigger-remove-dialog"
    >
      <p>{strings.removeBody(name)}</p>
      {error ? <p className="error-text" role="alert">{error}</p> : null}
      <div className="ext-dialog-actions">
        <button type="button" className="ghost" onClick={onCancel} disabled={busy}>
          {strings.cancel}
        </button>
        <button
          type="button"
          className="danger"
          ref={confirmRef}
          disabled={busy}
          onClick={onConfirm}
        >
          {strings.confirmRemove}
        </button>
      </div>
    </ModalDialog>
  );
}

function mergeWorkspaceChoices(
  listed: readonly { workspace_id: string; name: string }[],
  recent: readonly { workspace_id: string; name: string }[],
  current: string | undefined,
  preferred: string | undefined,
): { workspace_id: string; name: string }[] {
  const names = new Map<string, string>();
  for (const workspace of [...listed, ...recent]) {
    if (!names.has(workspace.workspace_id)) {
      names.set(workspace.workspace_id, workspace.name || workspace.workspace_id);
    }
  }
  const result: { workspace_id: string; name: string }[] = [];
  const seen = new Set<string>();
  const add = (id: string | undefined, name?: string) => {
    if (!id || seen.has(id)) return;
    seen.add(id);
    result.push({ workspace_id: id, name: name || names.get(id) || id });
  };
  add(preferred, preferred ? names.get(preferred) : undefined);
  add(current, current ? names.get(current) : undefined);
  for (const workspace of listed) add(workspace.workspace_id, workspace.name);
  for (const workspace of recent) add(workspace.workspace_id, workspace.name);
  return result;
}

export function TriggerPanel({ host, workspaceId }: { host: HostClient; workspaceId?: string }) {
  const listQuery = useManagerQuery(host, "orch/trigger.list", noParams);
  const settings = useSettingsStore((state) => state.settings);
  const savingSettings = useSettingsStore((state) => state.saving);
  const recent = useWorkspaceStore((state) => state.recent);
  const activeWorkspaceId = useWorkspaceStore((state) => state.activeWorkspaceId);

  const [workspaces, setWorkspaces] = useState<{ workspace_id: string; name: string }[]>([]);
  const [agents, setAgents] = useState<ExternalAgentChoice[]>([...FALLBACK_EXTERNAL_AGENTS]);
  const [editor, setEditor] = useState<{
    trigger?: OrchTrigger;
    draft: TriggerDraft;
    hasSecret: boolean;
  } | null>(null);
  const [errors, setErrors] = useState<TriggerErrors>({});
  const [saving, setSaving] = useState(false);
  const [globalBusy, setGlobalBusy] = useState(false);
  const [globalError, setGlobalError] = useState<string | undefined>();
  const [actionError, setActionError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [pollingId, setPollingId] = useState<string | null>(null);
  const [removing, setRemoving] = useState<OrchTrigger | null>(null);
  const [removeBusy, setRemoveBusy] = useState(false);
  const [removeError, setRemoveError] = useState<string | undefined>();

  useEffect(() => {
    void useSettingsStore.getState().load(host);
  }, [host]);

  useEffect(() => {
    let live = true;
    void host.call("workspace/list", {}).then(
      (result) => {
        if (!live) return;
        setWorkspaces(
          result.workspaces.map((workspace) => ({
            workspace_id: workspace.workspace_id,
            name: workspace.name,
          })),
        );
      },
      () => {},
    );
    return () => {
      live = false;
    };
  }, [host]);

  useEffect(() => {
    let live = true;
    void Promise.allSettled([
      host.call("agents/list", {}),
      host.call("acp/agents/list", {}),
    ]).then(([agentsResult, acpResult]) => {
      if (!live) return;
      const agentList = agentsResult.status === "fulfilled" ? agentsResult.value : [];
      const acpList =
        acpResult.status === "fulfilled" ? acpResult.value.agents : [];
      const choices = externalAgentChoices(agentList, acpList);
      if (choices.length > 0) setAgents(choices);
    });
    return () => {
      live = false;
    };
  }, [host]);

  const triggerSettings = effectiveTriggerSettings(settings);
  const externalEnabled = externalWorkersEnabled(settings);
  const list: OrchTriggerListResult | undefined = listQuery.data;
  const triggers = list?.triggers ?? [];
  const statesById = new Map<string, OrchTriggerState>();
  for (const state of list?.states ?? []) statesById.set(state.trigger_id, state);

  const defaultWorkspaceId =
    workspaceId ?? activeWorkspaceId ?? recent[0]?.workspace_id ?? "";

  async function toggleGlobal(enabled: boolean) {
    setGlobalBusy(true);
    setGlobalError(undefined);
    setActionError(null);
    setNotice(null);
    try {
      await saveTriggersEnabled(host, enabled);
    } catch (error) {
      setGlobalError(triggerErrorMessage(error, strings.settingsSaveFailed));
    } finally {
      setGlobalBusy(false);
    }
  }

  function openCreate() {
    setErrors({});
    setActionError(null);
    setNotice(null);
    setEditor({
      draft: blankTriggerDraft(defaultWorkspaceId, triggerSettings),
      hasSecret: false,
    });
  }

  function openEdit(trigger: OrchTrigger) {
    setErrors({});
    setActionError(null);
    setNotice(null);
    setEditor({
      trigger,
      draft: draftFromTrigger(trigger, triggerSettings),
      hasSecret: trigger.has_secret === true,
    });
  }

  async function submitForm(event: FormEvent) {
    event.preventDefault();
    if (!editor || saving) return;
    const validation = validateTriggerDraft(editor.draft, {
      editing: Boolean(editor.trigger),
      hasSecret: editor.hasSecret,
      externalWorkersEnabled: externalEnabled,
    });
    setErrors(validation);
    if (Object.keys(validation).length > 0) return;
    setSaving(true);
    setActionError(null);
    setNotice(null);
    try {
      if (editor.draft.kind === "webhook") {
        await saveTriggerListener(host, editor.draft);
      }
      await upsertTrigger(host, buildTriggerUpsertParams(editor.draft));
      const savedName = editor.draft.name.trim();
      setEditor(null);
      setErrors({});
      setNotice(strings.saved(savedName));
      listQuery.reload();
    } catch (error) {
      setErrors({ form: triggerErrorMessage(error, strings.saveFailed) });
    } finally {
      setSaving(false);
    }
  }

  async function pollOne(trigger: OrchTrigger) {
    if (pollingId) return;
    setPollingId(trigger.id);
    setActionError(null);
    setNotice(null);
    try {
      const result = await pollTrigger(host, trigger.id);
      const summary = formatPollResult(result);
      if (result.status === "error") {
        setActionError(`${trigger.name}: ${summary}`);
      } else {
        setNotice(strings.pollDone(trigger.name, summary));
      }
      listQuery.reload();
    } catch (error) {
      setActionError(triggerErrorMessage(error, strings.pollFailed));
    } finally {
      setPollingId(null);
    }
  }

  async function confirmRemove() {
    if (!removing || removeBusy) return;
    setRemoveBusy(true);
    setRemoveError(undefined);
    const target = removing;
    try {
      await removeTrigger(host, target.id);
      setRemoving(null);
      setNotice(strings.removed(target.name));
      listQuery.reload();
    } catch (error) {
      setRemoveError(triggerErrorMessage(error, strings.removeFailed));
    } finally {
      setRemoveBusy(false);
    }
  }

  const workspaceChoices = mergeWorkspaceChoices(
    workspaces,
    recent,
    editor?.draft.workspace_id,
    workspaceId,
  );

  return (
    <div className="ext-stack" data-testid="trigger-panel" aria-label={strings.ariaLabel}>
      <TriggerGlobalControls
        enabled={triggerSettings.enabled}
        orchestrationOn={orchestrationEnabled(settings)}
        saving={savingSettings || globalBusy}
        error={globalError}
        onToggle={(enabled) => void toggleGlobal(enabled)}
      />

      <section className="panel" aria-label={strings.title}>
        <div className="panel-heading">
          <div>
            <h2>{strings.title}</h2>
            <p className="muted">{strings.lead}</p>
            <p className="muted" data-testid="trigger-listener-summary">
              {strings.listenerSummary(
                triggerSettings.webhook_bind,
                triggerSettings.webhook_port,
              )}
            </p>
          </div>
          <div className="manager-actions">
            <button
              type="button"
              className="ghost small"
              onClick={() => listQuery.reload()}
            >
              <RefreshCw size={12} aria-hidden="true" />
              <span>{strings.reload}</span>
            </button>
            <button type="button" className="primary small" onClick={openCreate}>
              <Plus size={14} aria-hidden="true" />
              <span>{strings.addButton}</span>
            </button>
          </div>
        </div>

        {actionError ? <p className="error-text" role="alert">{actionError}</p> : null}
        {notice ? <p role="status">{notice}</p> : null}

        {listQuery.error ? (
          <LoadState
            label={strings.title}
            error={listQuery.error}
            reload={listQuery.reload}
            message={strings.loadFailed}
          />
        ) : !list ? (
          <p className="muted" role="status">{vi.common.loading}</p>
        ) : triggers.length === 0 ? (
          <p className="muted" data-testid="trigger-empty">{strings.empty}</p>
        ) : (
          <ul className="ext-card-list" aria-label={strings.listAriaLabel}>
            {triggers.map((trigger) => (
              <TriggerCard
                key={trigger.id}
                trigger={trigger}
                state={statesById.get(trigger.id)}
                busy={false}
                polling={pollingId === trigger.id}
                onEdit={() => openEdit(trigger)}
                onPoll={() => void pollOne(trigger)}
                onRemove={() => {
                  setRemoveError(undefined);
                  setRemoving(trigger);
                }}
              />
            ))}
          </ul>
        )}
      </section>

      {editor ? (
        <TriggerForm
          draft={editor.draft}
          editing={Boolean(editor.trigger)}
          hasSecret={editor.hasSecret}
          errors={errors}
          busy={saving}
          workspaces={workspaceChoices}
          agentChoices={agents}
          externalWorkersEnabled={externalEnabled}
          onChange={(next) => {
            setEditor((current) => (current ? { ...current, draft: next } : current));
            setErrors({});
          }}
          onSubmit={(event) => void submitForm(event)}
          onCancel={() => {
            setEditor(null);
            setErrors({});
          }}
        />
      ) : null}

      {removing ? (
        <RemoveTriggerDialog
          name={removing.name}
          busy={removeBusy}
          error={removeError}
          onCancel={() => {
            if (!removeBusy) setRemoving(null);
          }}
          onConfirm={() => void confirmRemove()}
        />
      ) : null}
    </div>
  );
}
